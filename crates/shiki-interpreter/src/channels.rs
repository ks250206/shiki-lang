//! One channel implementation for threaded and cooperative schedulers
//! (ADR 0181). An attempt never waits: the caller parks and repeats it.
//!
//! A channel of capacity 0 holds no message while it is idle. A waiting
//! sender lends its message as an offer that a receiver takes at once. A
//! waiting receiver is registered, and a sender hands its message to that
//! one receiver. A receiver that ends before it took the message passes it
//! on, so neither side can lose one.
//!
//! A task may notice its cancellation late. Its partners therefore ask before
//! they choose it, and an operation found cancelled ends at that moment. A
//! wait that ends for any other reason decides under the same locks whether a
//! transfer came first.
//!
//! Locks are taken in the order queue, ticket, ownership graph. No attempt
//! holds two queues.
use crate::ownership::LIMIT;
use crate::pubsub::Storage;
use crate::value::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The capacity of `Channel.new`, where 0 is a rendezvous.
pub(crate) fn capacity(n: i64) -> Result<usize, String> {
    match n {
        0..=1024 => Ok(n as usize),
        _ => Err("expected a capacity of 0..1024".into()),
    }
}

pub(crate) const CANCELLED: &str = "timeout or cancellation";

/// Whether a task is cancelled, asked on the thread of another task.
pub(crate) type Probe = Box<dyn Fn() -> bool + Send + Sync>;

/// The scheduler of the task that performs an operation.
pub(crate) trait Scheduler {
    /// Wake every waiter.
    fn changed(&self);
    fn probe(&self) -> Probe;
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Waiting,
    /// A message waits for this receiver in the channel of this node.
    Claimed(usize),
    /// The operation ended. For a sender, its message was taken.
    Done,
    /// The channel closed before anyone took the offer.
    Refused,
    /// A partner found the task cancelled. No message was transferred.
    Cancelled,
}

/// One operation waiting on channels of capacity 0. The probe is set before
/// the operation is registered at a channel.
struct Ticket {
    phase: Mutex<Phase>,
    probe: OnceLock<Probe>,
}

impl Ticket {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            phase: Mutex::new(Phase::Waiting),
            probe: OnceLock::new(),
        })
    }
    fn phase(&self) -> Phase {
        *lock(&self.phase)
    }
    /// Whether a partner may choose this operation, whose locked phase is
    /// `phase`. A cancelled one ends here.
    fn waits(&self, phase: &mut Phase) -> bool {
        if *phase == Phase::Waiting && self.probe.get().is_some_and(|cancelled| cancelled()) {
            *phase = Phase::Cancelled;
        }
        *phase == Phase::Waiting
    }
}

struct Queue<I> {
    capacity: usize,
    /// Messages of no particular receiver. At capacity 0, only those whose
    /// receiver was cancelled after the transfer.
    items: VecDeque<I>,
    /// Bytes of `items` and `handoffs`.
    bytes: usize,
    closed: bool,
    offers: VecDeque<(Arc<Ticket>, I)>,
    receivers: VecDeque<Arc<Ticket>>,
    handoffs: Vec<(Arc<Ticket>, I)>,
}

pub(crate) struct Channel<N: Storage> {
    node: N,
    queue: Mutex<Queue<N::Item>>,
}

impl<N: Storage> Channel<N> {
    pub(crate) fn new(node: N, capacity: usize) -> Self {
        Self {
            node,
            queue: Mutex::new(Queue {
                capacity,
                items: VecDeque::new(),
                bytes: 0,
                closed: false,
                offers: VecDeque::new(),
                receivers: VecDeque::new(),
                handoffs: Vec::new(),
            }),
        }
    }

    pub(crate) fn id(&self) -> usize {
        self.node.id()
    }

    pub(crate) fn len(&self) -> usize {
        lock(&self.queue).items.len()
    }

    pub(crate) fn is_closed(&self) -> bool {
        lock(&self.queue).closed
    }

    /// Refuse every offer. Messages already handed over stay available.
    pub(crate) fn close(&self) {
        let mut queue = lock(&self.queue);
        queue.closed = true;
        let refused = std::mem::take(&mut queue.offers);
        for (ticket, item) in &refused {
            let mut phase = lock(&ticket.phase);
            if ticket.waits(&mut phase) {
                *phase = Phase::Refused;
            }
            drop(phase);
            self.node.remove(item);
        }
        drop(queue);
        drop(refused);
    }

    /// Give `item` to the oldest waiting receiver, or return it.
    fn hand_over(
        &self,
        queue: &mut Queue<N::Item>,
        item: N::Item,
        prepare: impl FnOnce(&N::Item) -> Result<(), String>,
    ) -> Result<Option<N::Item>, String> {
        while let Some(receiver) = queue.receivers.front() {
            let receiver = receiver.clone();
            let mut phase = lock(&receiver.phase);
            if receiver.waits(&mut phase) {
                prepare(&item)?;
                *phase = Phase::Claimed(self.id());
                drop(phase);
                queue.receivers.pop_front();
                queue.handoffs.push((receiver, item));
                return Ok(None);
            }
            drop(phase);
            // It ended, or another channel of its select was faster.
            queue.receivers.pop_front();
        }
        Ok(Some(item))
    }

    /// Whether a sender waits. The offers of cancelled senders before it move
    /// to `revoked`, which the caller drops after unlocking the queue.
    fn has_offer(&self, queue: &mut Queue<N::Item>, revoked: &mut Vec<N::Item>) -> bool {
        while let Some((sender, item)) = queue.offers.pop_front() {
            if sender.waits(&mut lock(&sender.phase)) {
                queue.offers.push_front((sender, item));
                return true;
            }
            self.node.remove(&item);
            revoked.push(item);
        }
        false
    }
}

/// One `Channel.send` or `Channel.try_send`. Dropping it withdraws an offer
/// that nobody took.
pub(crate) struct Sender<N: Storage, S: Scheduler> {
    channel: Arc<Channel<N>>,
    item: Option<N::Item>,
    offer: Option<Arc<Ticket>>,
    scheduler: S,
}

impl<N: Storage, S: Scheduler> Sender<N, S> {
    pub(crate) fn new(
        channel: Arc<Channel<N>>,
        value: &Value,
        scheduler: S,
    ) -> Result<Self, String> {
        Ok(Self {
            channel,
            item: Some(N::measure(value)?),
            offer: None,
            scheduler,
        })
    }

    /// End a wait that failed: withdraw the offer, unless it was taken first.
    /// True means that the message was transferred.
    pub(crate) fn abandon(&mut self) -> bool {
        self.withdraw();
        let offer = self.offer.as_ref();
        offer.is_some_and(|t| t.phase() == Phase::Done)
    }

    /// Whoever removes the offer from the queue decides its fate.
    fn withdraw(&self) {
        let Some(offer) = &self.offer else { return };
        let mut queue = lock(&self.channel.queue);
        let at = queue.offers.iter().position(|(t, _)| Arc::ptr_eq(t, offer));
        let withdrawn = at.and_then(|at| queue.offers.remove(at));
        if let Some((_, item)) = &withdrawn {
            self.channel.node.remove(item);
        }
        drop(queue);
    }

    /// Whether the message was transferred. With `wait`, a channel of
    /// capacity 0 keeps the message as an offer until the next attempt.
    pub(crate) fn attempt(&mut self, wait: bool) -> Result<bool, String> {
        if let Some(offer) = &self.offer {
            return match offer.phase() {
                Phase::Done => Ok(true),
                Phase::Refused => Err("channel closed".into()),
                Phase::Cancelled => Err(CANCELLED.into()),
                _ => Ok(false),
            };
        }
        let channel = self.channel.clone();
        let mut revoked = Vec::new();
        let mut queue = lock(&channel.queue);
        if queue.closed {
            return Err("channel closed".into());
        }
        let bytes = N::read(self.item.as_ref().unwrap()).1;
        let fits = queue.bytes + bytes <= LIMIT;
        if queue.capacity > 0 {
            if queue.items.len() == queue.capacity || !fits {
                return Ok(false);
            }
            let item = self.item.take().unwrap();
            channel.node.attach(&item)?;
            queue.bytes += bytes;
            queue.items.push_back(item);
            return Ok(true);
        }
        // A receiver may still be waiting beside an older offer that did not
        // fit when it was made. That receiver is for the offer.
        if fits && !channel.has_offer(&mut queue, &mut revoked) {
            let item = self.item.take().unwrap();
            self.item = channel.hand_over(&mut queue, item, |i| channel.node.attach(i))?;
            if self.item.is_none() {
                queue.bytes += bytes;
                return Ok(true);
            }
        }
        if !wait {
            return Ok(false);
        }
        let item = self.item.take().unwrap();
        channel.node.attach(&item)?;
        let ticket = Ticket::new();
        let _ = ticket.probe.set(self.scheduler.probe());
        self.offer = Some(ticket.clone());
        queue.offers.push_back((ticket, item));
        // Receivers wait although the messages on their way to others use up
        // the bytes: an offer is not charged, so one of them takes this one.
        let wake = !queue.receivers.is_empty();
        drop(queue);
        if wake {
            self.scheduler.changed();
        }
        Ok(false)
    }
}

impl<N: Storage, S: Scheduler> Drop for Sender<N, S> {
    fn drop(&mut self) {
        self.withdraw();
    }
}

/// What a receive ended with: the index of the channel that answered, and its
/// message or None because it is closed and drained.
pub(crate) type Answer = (usize, Option<Value>);

/// One `Channel.recv`, `try_recv`, `select` or `select_from`. Dropping it
/// passes a message that it did not take to the next receiver.
pub(crate) struct Receiver<N: Storage, S: Scheduler> {
    channels: Vec<Arc<Channel<N>>>,
    start: usize,
    ticket: Arc<Ticket>,
    scheduler: S,
}

impl<N: Storage, S: Scheduler> Receiver<N, S> {
    /// Scan `channels` from the remainder of `start`.
    pub(crate) fn new(
        channels: Vec<Arc<Channel<N>>>,
        start: i64,
        scheduler: S,
    ) -> Result<Self, String> {
        if !(1..=32).contains(&channels.len()) {
            return Err("expected 1..32 channels".into());
        }
        Ok(Self {
            start: start.rem_euclid(channels.len() as i64) as usize,
            channels,
            ticket: Ticket::new(),
            scheduler,
        })
    }

    /// End a wait that failed, unless a sender chose this receiver first:
    /// then take its message.
    pub(crate) fn abandon(&mut self) -> Option<Answer> {
        // The ticket is unlocked again before a queue is locked.
        let claimed = {
            let mut phase = lock(&self.ticket.phase);
            match *phase {
                Phase::Claimed(id) => Some(id),
                _ => {
                    *phase = Phase::Done;
                    None
                }
            }
        };
        let answer = claimed.map(|id| self.claimed(id));
        self.unregister();
        answer
    }

    /// The answer, or None while there is none. With `wait`, a sender may
    /// choose this receiver until the next attempt.
    pub(crate) fn attempt(&mut self, wait: bool) -> Result<Option<Answer>, String> {
        let answer = self.scan(wait)?;
        if answer.is_some() {
            self.unregister();
        }
        Ok(answer)
    }

    fn scan(&self, wait: bool) -> Result<Option<Answer>, String> {
        match self.ticket.phase() {
            Phase::Claimed(id) => return Ok(Some(self.claimed(id))),
            Phase::Cancelled => return Err(CANCELLED.into()),
            _ => {}
        }
        for offset in 0..self.channels.len() {
            let i = (self.start + offset) % self.channels.len();
            let channel = &self.channels[i];
            let mut revoked = Vec::new();
            let mut queue = lock(&channel.queue);
            let ready = !queue.items.is_empty()
                || channel.has_offer(&mut queue, &mut revoked)
                // While a transfer can still be cancelled, its message may
                // come back.
                || queue.closed && queue.handoffs.is_empty();
            if ready {
                {
                    let mut phase = lock(&self.ticket.phase);
                    match *phase {
                        // A sender on an earlier channel was faster.
                        Phase::Claimed(id) => {
                            drop((phase, queue));
                            return Ok(Some(self.claimed(id)));
                        }
                        Phase::Cancelled => return Err(CANCELLED.into()),
                        _ => *phase = Phase::Done,
                    }
                }
                let item = if let Some(item) = queue.items.pop_front() {
                    queue.bytes -= N::read(&item).1;
                    Some(item)
                } else if let Some((sender, item)) = queue.offers.pop_front() {
                    *lock(&sender.phase) = Phase::Done;
                    Some(item)
                } else {
                    None
                };
                if let Some(item) = &item {
                    channel.node.remove(item);
                }
                return Ok(Some((i, item.map(N::take))));
            }
            if wait
                && queue.capacity == 0
                && !queue.receivers.iter().any(|r| Arc::ptr_eq(r, &self.ticket))
            {
                self.ticket.probe.get_or_init(|| self.scheduler.probe());
                queue.receivers.push_back(self.ticket.clone());
            }
        }
        Ok(None)
    }

    /// Take the message that a sender left for this receiver.
    fn claimed(&self, id: usize) -> Answer {
        *lock(&self.ticket.phase) = Phase::Done;
        let i = (0..self.channels.len())
            .map(|offset| (self.start + offset) % self.channels.len())
            .find(|&i| self.channels[i].id() == id)
            .unwrap();
        let channel = &self.channels[i];
        let mut queue = lock(&channel.queue);
        let item = self.handoff(&mut queue).unwrap();
        queue.bytes -= N::read(&item).1;
        channel.node.remove(&item);
        (i, Some(N::take(item)))
    }

    fn handoff(&self, queue: &mut Queue<N::Item>) -> Option<N::Item> {
        let mut handoffs = queue.handoffs.iter();
        let at = handoffs.position(|(t, _)| Arc::ptr_eq(t, &self.ticket))?;
        Some(queue.handoffs.remove(at).1)
    }

    fn unregister(&self) {
        for channel in &self.channels {
            let mut queue = lock(&channel.queue);
            queue.receivers.retain(|r| !Arc::ptr_eq(r, &self.ticket));
        }
    }
}

impl<N: Storage, S: Scheduler> Drop for Receiver<N, S> {
    fn drop(&mut self) {
        let phase = std::mem::replace(&mut *lock(&self.ticket.phase), Phase::Done);
        if phase == Phase::Done {
            return;
        }
        self.unregister();
        let Phase::Claimed(id) = phase else { return };
        let Some(channel) = self.channels.iter().find(|c| c.id() == id) else {
            return;
        };
        let mut queue = lock(&channel.queue);
        if let Some(item) = self.handoff(&mut queue)
            && let Ok(Some(item)) = channel.hand_over(&mut queue, item, |_| Ok(()))
        {
            queue.items.push_back(item);
        }
        drop(queue);
        self.scheduler.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shiki_syntax::Literal;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    /// Messages are integers. A negative one cannot be linked, and one of
    /// 1000 or more is charged that many bytes.
    struct Node(usize);
    struct Item(Value, usize);
    impl Storage for Node {
        type Item = Item;
        fn id(&self) -> usize {
            self.0
        }
        fn measure(value: &Value) -> Result<Item, String> {
            Ok(Item(value.clone(), value.integer().max(8) as usize))
        }
        fn attach(&self, item: &Item) -> Result<(), String> {
            if item.0.integer() < 0 {
                return Err("cyclic resource ownership".into());
            }
            Ok(())
        }
        fn remove(&self, _: &Item) {}
        fn read(item: &Item) -> (&Value, usize) {
            (&item.0, item.1)
        }
        fn take(item: Item) -> Value {
            item.0
        }
    }

    type Shared = Arc<Channel<Node>>;
    fn channel(id: usize) -> Shared {
        Arc::new(Channel::new(Node(id), 0))
    }
    /// A task that can be cancelled. It counts how often it woke the others.
    #[derive(Clone, Default)]
    struct Task {
        cancelled: Arc<AtomicBool>,
        woken: std::rc::Rc<Cell<usize>>,
    }
    impl Task {
        fn cancel(&self) {
            self.cancelled.store(true, SeqCst);
        }
        fn send(&self, c: &Shared, n: i64) -> Sender<Node, Task> {
            let value = Value::Lit(Literal::Int(n));
            Sender::new(c.clone(), &value, self.clone()).unwrap()
        }
        fn receive(&self, channels: &[&Shared]) -> Receiver<Node, Task> {
            let channels = channels.iter().map(|&c| c.clone()).collect();
            Receiver::new(channels, 0, self.clone()).unwrap()
        }
    }
    impl Scheduler for Task {
        fn changed(&self) {
            self.woken.set(self.woken.get() + 1);
        }
        fn probe(&self) -> Probe {
            let cancelled = self.cancelled.clone();
            Box::new(move || cancelled.load(SeqCst))
        }
    }
    fn sender(c: &Shared, n: i64) -> Sender<Node, Task> {
        Task::default().send(c, n)
    }
    fn receiver(channels: &[&Shared]) -> Receiver<Node, Task> {
        Task::default().receive(channels)
    }
    fn number(answer: Answer) -> (usize, Option<i64>) {
        (answer.0, answer.1.map(|v| v.integer()))
    }
    fn take(r: &mut Receiver<Node, Task>, wait: bool) -> Option<(usize, Option<i64>)> {
        r.attempt(wait).unwrap().map(number)
    }
    fn taken(s: &Sender<Node, Task>) -> bool {
        s.offer.as_ref().is_some_and(|t| t.phase() == Phase::Done)
    }
    fn chosen(r: &Receiver<Node, Task>) -> bool {
        matches!(r.ticket.phase(), Phase::Claimed(_))
    }
    /// Nothing waits and nothing is stored.
    fn idle(c: &Shared) {
        let q = lock(&c.queue);
        let waiting = (q.offers.len(), q.receivers.len(), q.handoffs.len());
        assert_eq!((q.items.len(), q.bytes, waiting), (0, 0, (0, 0, 0)));
    }

    #[test]
    fn capacities() {
        assert_eq!((capacity(0), capacity(1024)), (Ok(0), Ok(1024)));
        for n in [-1, 1025, i64::MIN, i64::MAX] {
            assert_eq!(capacity(n), Err("expected a capacity of 0..1024".into()));
        }
    }

    #[test]
    fn either_side_may_wait_and_the_oldest_is_first() {
        let c = channel(1);
        assert_eq!(sender(&c, 1).attempt(false), Ok(false));
        let (mut a, mut b) = (sender(&c, 1), sender(&c, 2));
        assert_eq!((a.attempt(true), b.attempt(true)), (Ok(false), Ok(false)));
        assert_eq!((taken(&a), c.len()), (false, 0));
        assert_eq!(take(&mut receiver(&[&c]), false), Some((0, Some(1))));
        assert!(taken(&a) && !taken(&b));
        assert_eq!((a.attempt(true), b.attempt(true)), (Ok(true), Ok(false)));
        assert_eq!(take(&mut receiver(&[&c]), true), Some((0, Some(2))));
        assert_eq!(b.attempt(true), Ok(true));
        let (mut a, mut b) = (receiver(&[&c]), receiver(&[&c]));
        assert_eq!((take(&mut a, true), take(&mut b, true)), (None, None));
        // Another attempt neither registers twice nor loses the place.
        assert_eq!(take(&mut a, true), None);
        for n in [3, 4] {
            assert_eq!(sender(&c, n).attempt(false), Ok(true));
        }
        assert_eq!(sender(&c, 5).attempt(false), Ok(false));
        assert_eq!((c.len(), chosen(&a)), (0, true));
        assert_eq!(take(&mut b, true), Some((0, Some(4))));
        assert_eq!(take(&mut a, true), Some((0, Some(3))));
        idle(&c);
    }

    #[test]
    fn a_select_gets_one_message() {
        let (a, b, d) = (channel(1), channel(2), channel(3));
        let mut r = receiver(&[&a, &b, &a]);
        assert_eq!(take(&mut r, true), None);
        assert_eq!(sender(&b, 1).attempt(false), Ok(true));
        // It no longer waits at the first channel, whose sender keeps its
        // message although the scan would start there.
        let mut late = sender(&a, 2);
        assert_eq!(late.attempt(true), Ok(false));
        assert_eq!(take(&mut r, true), Some((1, Some(1))));
        assert!(!taken(&late));
        // Scan order decides among waiting senders.
        let mut other = sender(&d, 3);
        assert_eq!(other.attempt(true), Ok(false));
        assert_eq!(take(&mut receiver(&[&b, &d, &a]), true), Some((1, Some(3))));
        drop((late, other, r));
        [&a, &b, &d].into_iter().for_each(idle);
    }

    #[test]
    fn a_cancelled_operation_leaves_no_trace_and_loses_no_message() {
        let (a, b) = (channel(1), channel(2));
        let mut s = sender(&a, 1);
        assert_eq!(s.attempt(true), Ok(false));
        drop(s);
        let mut r = receiver(&[&a, &b]);
        assert_eq!(take(&mut r, true), None);
        drop(r);
        [&a, &b].into_iter().for_each(idle);
        // The message passes to the next receiver.
        let (mut r, mut next) = (receiver(&[&a]), receiver(&[&a]));
        assert_eq!((take(&mut r, true), take(&mut next, true)), (None, None));
        assert_eq!(sender(&a, 2).attempt(false), Ok(true));
        drop(r);
        assert_eq!(take(&mut next, true), Some((0, Some(2))));
        idle(&a);
        // Without one it stays, also when the channel closes, and a receiver
        // that comes meanwhile does not take the channel for drained.
        let mut r = receiver(&[&a]);
        assert_eq!(take(&mut r, true), None);
        assert_eq!(sender(&a, 3).attempt(false), Ok(true));
        a.close();
        assert_eq!(take(&mut receiver(&[&a]), false), None);
        drop(r);
        assert_eq!(a.len(), 1);
        assert_eq!(take(&mut receiver(&[&a]), false), Some((0, Some(3))));
        assert_eq!(take(&mut receiver(&[&a]), false), Some((0, None)));
        idle(&a);
    }

    #[test]
    fn close_refuses_offers_and_ends_receivers() {
        let c = channel(1);
        let mut s = sender(&c, 1);
        assert_eq!(s.attempt(true), Ok(false));
        c.close();
        c.close();
        assert_eq!(take(&mut receiver(&[&c]), true), Some((0, None)));
        assert_eq!(s.attempt(true), Err("channel closed".into()));
        assert_eq!(sender(&c, 1).attempt(false), Err("channel closed".into()));
        assert!(c.is_closed());
        idle(&c);
        let (a, b) = (channel(2), channel(3));
        let mut r = receiver(&[&a, &b]);
        assert_eq!(take(&mut r, true), None);
        b.close();
        assert_eq!(take(&mut r, true), Some((1, None)));
        [&a, &b].into_iter().for_each(idle);
    }

    #[test]
    fn transfers_keep_the_byte_and_ownership_limits() {
        let c = channel(1);
        assert!(sender(&c, -1).attempt(true).is_err());
        let (mut a, mut b) = (receiver(&[&c]), receiver(&[&c]));
        assert_eq!((take(&mut a, true), take(&mut b, true)), (None, None));
        // A refused message leaves the receiver waiting.
        assert!(sender(&c, -1).attempt(true).is_err());
        assert!(!chosen(&a));
        assert_eq!(sender(&c, 40_000).attempt(false), Ok(true));
        assert_eq!(sender(&c, 40_000).attempt(false), Ok(false));
        let task = Task::default();
        let mut s = task.send(&c, 40_001);
        assert_eq!((s.attempt(true), task.woken.get()), (Ok(false), 1));
        assert_eq!(take(&mut b, true), Some((0, Some(40_001))));
        assert_eq!(s.attempt(true), Ok(true));
        assert_eq!(take(&mut a, true), Some((0, Some(40_000))));
        idle(&c);
    }

    /// The second message did not fit, so its sender waits although a
    /// receiver does too. Later messages that fit stay behind it.
    #[test]
    fn a_message_that_fits_does_not_overtake_a_larger_offer() {
        let c = channel(1);
        let (mut a, mut b) = (receiver(&[&c]), receiver(&[&c]));
        assert_eq!((take(&mut a, true), take(&mut b, true)), (None, None));
        assert_eq!(sender(&c, 40_000).attempt(true), Ok(true));
        let mut large = sender(&c, 40_001);
        assert_eq!(large.attempt(true), Ok(false));
        assert_eq!(sender(&c, 1).attempt(false), Ok(false));
        let mut small = sender(&c, 2);
        assert_eq!(small.attempt(true), Ok(false));
        assert_eq!(take(&mut b, true), Some((0, Some(40_001))));
        assert_eq!(take(&mut a, true), Some((0, Some(40_000))));
        assert!(taken(&large) && !taken(&small));
        assert_eq!(take(&mut receiver(&[&c]), true), Some((0, Some(2))));
        idle(&c);
        // The receiver is free again once the large offer is cancelled.
        let (mut a, mut b) = (receiver(&[&c]), receiver(&[&c]));
        assert_eq!((take(&mut a, true), take(&mut b, true)), (None, None));
        assert_eq!(sender(&c, 40_000).attempt(true), Ok(true));
        let task = Task::default();
        let mut large = task.send(&c, 40_001);
        assert_eq!(large.attempt(true), Ok(false));
        task.cancel();
        assert_eq!(sender(&c, 3).attempt(false), Ok(true));
        assert_eq!(take(&mut b, true), Some((0, Some(3))));
        assert_eq!(take(&mut a, true), Some((0, Some(40_000))));
        idle(&c);
    }

    /// Partners do not choose a task that has not noticed its cancellation.
    #[test]
    fn a_cancelled_operation_is_never_chosen() {
        let (a, b) = (channel(1), channel(2));
        let task = Task::default();
        let mut late = task.send(&a, 1);
        assert_eq!(late.attempt(true), Ok(false));
        let mut live = sender(&a, 2);
        assert_eq!(live.attempt(true), Ok(false));
        task.cancel();
        assert_eq!(take(&mut receiver(&[&a]), false), Some((0, Some(2))));
        assert_eq!(late.attempt(true), Err(CANCELLED.into()));
        assert!(!late.abandon() && live.abandon());
        assert_eq!(take(&mut receiver(&[&a]), false), None);

        let task = Task::default();
        let mut late = task.receive(&[&b, &a]);
        assert_eq!(take(&mut late, true), None);
        let mut live = receiver(&[&a]);
        assert_eq!(take(&mut live, true), None);
        task.cancel();
        assert_eq!(sender(&b, 3).attempt(false), Ok(false));
        assert_eq!(sender(&a, 4).attempt(false), Ok(true));
        assert_eq!(late.attempt(true).err(), Some(CANCELLED.into()));
        assert_eq!(take(&mut live, true), Some((0, Some(4))));
        drop(late);
        [&a, &b].into_iter().for_each(idle);
    }

    /// A wait that failed says whether a transfer came first, and leaves
    /// nothing to be chosen afterwards.
    #[test]
    fn a_failed_wait_is_decided_once() {
        let c = channel(1);
        let mut s = sender(&c, 1);
        assert_eq!(s.attempt(true), Ok(false));
        assert_eq!(take(&mut receiver(&[&c]), false), Some((0, Some(1))));
        assert!(s.abandon());
        let mut s = sender(&c, 2);
        assert_eq!(s.attempt(true), Ok(false));
        assert!(!s.abandon());
        assert_eq!(take(&mut receiver(&[&c]), false), None);
        let mut r = receiver(&[&c]);
        assert_eq!(take(&mut r, true), None);
        assert_eq!(sender(&c, 3).attempt(false), Ok(true));
        assert_eq!(r.abandon().map(number), Some((0, Some(3))));
        let mut r = receiver(&[&c]);
        assert_eq!(take(&mut r, true), None);
        assert!(r.abandon().is_none());
        assert_eq!(sender(&c, 4).attempt(false), Ok(false));
        idle(&c);
        // The same with the partner on another thread.
        for n in 0..2000 {
            let barrier = std::sync::Barrier::new(2);
            let mut s = sender(&c, n);
            assert_eq!(s.attempt(true), Ok(false));
            let received = std::thread::scope(|scope| {
                let partner = scope.spawn(|| {
                    barrier.wait();
                    take(&mut receiver(&[&c]), false).is_some()
                });
                barrier.wait();
                let sent = s.abandon();
                assert_eq!(partner.join().unwrap(), sent);
                sent
            });
            assert_eq!(taken(&s), received);
            let mut r = receiver(&[&c]);
            assert_eq!(take(&mut r, true), None);
            std::thread::scope(|scope| {
                let partner = scope.spawn(|| {
                    barrier.wait();
                    sender(&c, n).attempt(false).unwrap()
                });
                barrier.wait();
                let received = r.abandon().is_some();
                assert_eq!(partner.join().unwrap(), received);
            });
        }
        idle(&c);
    }

    /// Selects race with senders and with their own cancellation.
    #[test]
    fn threads_conserve_messages() {
        let channels = [channel(1), channel(2)];
        let sum = |jobs: Vec<std::thread::ScopedJoinHandle<i64>>| -> i64 {
            jobs.into_iter().map(|j| j.join().unwrap()).sum()
        };
        let done = AtomicBool::new(false);
        let (sent, received) = std::thread::scope(|s| {
            let done = &done;
            let channels = &channels;
            let receivers = (0..2)
                .map(|_| {
                    s.spawn(move || {
                        let mut total = 0;
                        while !done.load(SeqCst) {
                            let mut r = receiver(&[&channels[0], &channels[1]]);
                            for _ in 0..3 {
                                if let Some((_, n)) = take(&mut r, true) {
                                    total += n.unwrap();
                                    break;
                                }
                                std::thread::yield_now();
                            }
                        }
                        total
                    })
                })
                .collect();
            let senders = (0..2)
                .map(|i| {
                    s.spawn(move || {
                        let mut total = 0;
                        for n in 1..=2000 {
                            let mut s = sender(&channels[i], n);
                            for _ in 0..3 {
                                if s.attempt(n % 2 == 0).unwrap() {
                                    break;
                                }
                                std::thread::yield_now();
                            }
                            // Withdrawing decides whether it was taken.
                            let given = s.item.is_none() && s.offer.is_none();
                            let offer = s.offer.clone();
                            drop(s);
                            if given || offer.is_some_and(|o| o.phase() == Phase::Done) {
                                total += n;
                            }
                        }
                        total
                    })
                })
                .collect();
            let sent = sum(senders);
            done.store(true, SeqCst);
            (sent, sum(receivers))
        });
        let mut left = 0;
        for c in &channels {
            while let Some((_, n)) = take(&mut receiver(&[c]), false) {
                left += n.unwrap();
            }
            idle(c);
        }
        assert_eq!(sent, received + left);
    }
}
