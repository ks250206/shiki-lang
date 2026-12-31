// Channels (host/sync.rs): bounded queues shared by the tasks of a run,
// with the interpreter's limits, messages and deadlock report (ADR 0136).
const SYNC_LIMIT = 65536;
const DEADLOCK = "deadlock: every task is waiting on a channel or lock";
const SYNC_DEEP = "resource ownership is too deep";
class SyncError {
  constructor(message) { this.message = message; }
}
const syncError = message => { throw new SyncError(message); };
// `edges` holds the channels queued in each channel by its id, and `refs`
// a weak reference to each channel with edges (ADR 0175).
const sync = { next: 0, generation: 0, parked: new Set(), edges: new Map(), refs: new Map(), timer: undefined };
class ShikiChannel {
  constructor(capacity) {
    this.handle = "Channel";
    this.id = sync.next++;
    this.capacity = capacity;
    this.items = [];
    this.head = 0;
    this.bytes = 0;
    this.closed = false;
    // Capacity 0: the messages of waiting senders and the waiting receivers,
    // oldest first, and how many messages are on their way to a receiver.
    this.offers = [];
    this.receivers = [];
    this.handoffs = 0;
  }
  get size() { return this.items.length - this.head; }
  take() {
    const item = this.items[this.head];
    this.items[this.head++] = undefined;
    if (this.head > 64 && this.head * 2 > this.items.length) {
      this.items = this.items.slice(this.head);
      this.head = 0;
    }
    return item;
  }
}
// A message as storage.rs charges it: bytes per value and the channels
// it holds with their depth. `shape` tells a Char from a String.
function transferItem(value, shape) {
  let bytes = 0;
  const targets = [], pending = [[value, 8, shape]];
  while (pending.length) {
    const [v, depth, s] = pending.pop();
    const push = (items, inner) => { for (const x of items) pending.push([x, depth + 1, inner]); };
    if (typeof v === "string") bytes += s === "c" ? 8 : utf8Length(v, 0, v.length);
    else if (v === undefined || typeof v !== "object") {
      if (typeof v === "function") syncError("value cannot be transferred");
      bytes += 8;
    } else if (v instanceof ShikiChannel || v instanceof ShikiState || v instanceof ShikiSubscription) {
      targets.push([v.id, depth]);
      bytes += 8;
    } else if (v.handle !== undefined) bytes += 8;
    else if (Array.isArray(v) && !v.soa && v.enumMap === undefined) {
      if (v.length <= SYNC_LIMIT) push(v, s?.i);
      bytes += v.length;
    } else if (/^(?:<prelude>|std::wasmgc_prelude)::Wg(?:Map|Set)$/.test(v.name)) {
      // ADR 0172 charges entries, not the balancing tree. Only map
      // values carry ownership edges, one level below the collection.
      const map = v.name.endsWith("WgMap"), parts = s?.f?.root?.v?.WgNode;
      for (const [, , key, item] of treeNodes(v.fields.root)) {
        bytes += 1 + (typeof key === "string" && parts?.[2] !== "c" ? utf8Length(key, 0, key.length) : 8);
        if (bytes > SYNC_LIMIT) syncError("message exceeds 64 KiB");
        if (map) pending.push([item, depth + 1, parts?.[3]]);
      }
    } else if (v instanceof Map) {
      if (v.size > SYNC_LIMIT) syncError("message exceeds 64 KiB");
      push(v.values(), s?.i);
      bytes += v.size;
      for (const k of v.keys()) bytes += typeof k === "string" && s?.k !== "c" ? utf8Length(k, 0, k.length) : 8;
    } else if (v instanceof Set) {
      bytes += v.size;
      for (const k of v) bytes += typeof k === "string" && s?.i !== "c" ? utf8Length(k, 0, k.length) : 8;
    } else if (v.enumSet !== undefined) bytes += Math.ceil(v.variants.length / 64) * 8 + 8;
    else if (v.enumMap !== undefined) {
      if (v.values.length > SYNC_LIMIT) syncError("message exceeds 64 KiB");
      push(v.values, s?.i);
      bytes += v.values.length * 8 + 8;
    } else if (v.soa === true) {
      if (v.len > SYNC_LIMIT) syncError("message exceeds 64 KiB");
      const keys = Object.keys(v.fields).sort(codeOrderText);
      for (const k of keys) pending.push([v.fields[k], depth + 1, { i: s?.i?.f?.[k] }]);
      bytes += Math.max(keys.length, 1) * 8;
    } else if (v.unit !== undefined || /^@quantity(?:_f32)?:/.test(v.name)) bytes += 8;
    // A tensor: eight bytes per element, as storage.rs charges `Data`.
    else if (v.dtype !== undefined && v.data !== undefined) bytes += v.data.length * 8;
    else if (v.tag !== undefined) {
      const fields = s?.v?.[v.tag === "@tuple" ? "@tuple" : v.tag.split("::").at(-1)];
      if (v.fields.length <= SYNC_LIMIT) v.fields.forEach((x, i) => pending.push([x, depth + 1, fields?.[i]]));
      bytes += v.fields.length;
    } else if (v.name !== undefined && v.fields !== undefined) {
      const keys = Object.keys(v.fields).sort(codeOrderText);
      for (const k of keys) pending.push([v.fields[k], depth + 1, s?.f?.[k]]);
      bytes += keys.length;
    } else syncError("value cannot be transferred");
    if (bytes > SYNC_LIMIT) syncError("message exceeds 64 KiB");
  }
  return { value, bytes, targets };
}
const codeOrderText = (a, b) => a < b ? -1 : a > b ? 1 : 0;
// The graph of channels held by queued messages stays acyclic and at most
// 512 deep, counting the depth of each channel inside its message.
function validateGraph() {
  const degrees = new Map();
  const node = id => {
    let d = degrees.get(id);
    if (d === undefined) degrees.set(id, d = { count: 0, height: 0 });
    return d;
  };
  for (const [source, links] of sync.edges) {
    node(source);
    for (const key of links.keys()) node(key[0]).count++;
  }
  const ready = [];
  for (const [id, d] of degrees) if (d.count === 0) ready.push(id);
  let remaining = degrees.size;
  while (ready.length) {
    const id = ready.pop();
    remaining--;
    const links = sync.edges.get(id);
    if (links === undefined) continue;
    const height = degrees.get(id).height;
    for (const [target, weight] of links.keys()) {
      const d = degrees.get(target);
      d.height = Math.max(d.height, height + weight);
      if (d.height > 512) return SYNC_DEEP;
      if (--d.count === 0) ready.push(target);
    }
  }
  return remaining === 0 ? undefined : "cyclic resource ownership";
}
function edgeKey(links, target, depth) {
  for (const key of links.keys()) if (key[0] === target && key[1] === depth) return key;
  return [target, depth];
}
function detach(channel, item) {
  if (!item.targets.length) return;
  const links = sync.edges.get(channel.id);
  for (const [target, depth] of item.targets) {
    const key = edgeKey(links, target, depth);
    const count = links.get(key) - 1;
    if (count === 0) links.delete(key);
    else links.set(key, count);
  }
  if (!links.size) forgetChannel(channel.id);
}
// The interpreter drops the edges of a channel nobody holds any more
// (storage.rs). Here a collected channel's edges go when the host reports
// it, and a send that would exceed the depth collects first (ADR 0175).
function forgetChannel(id) {
  sync.edges.delete(id);
  sync.refs.delete(id);
}
const syncCollected = typeof FinalizationRegistry === "function" ? new FinalizationRegistry(forgetChannel) : undefined;
// Link the channels of `item` under `channel`: undefined, or the error
// when the graph would become cyclic or too deep.
function attach(channel, item) {
  if (!item.targets.length) return undefined;
  let links = sync.edges.get(channel.id);
  if (links === undefined) {
    sync.edges.set(channel.id, links = new Map());
    if (typeof WeakRef === "function") sync.refs.set(channel.id, new WeakRef(channel));
    if (!channel.watched) {
      channel.watched = true;
      syncCollected?.register(channel, channel.id);
    }
  }
  for (const [target, depth] of item.targets) {
    const key = edgeKey(links, target, depth);
    links.set(key, (links.get(key) ?? 0) + 1);
  }
  const error = validateGraph();
  if (error !== undefined) detach(channel, item);
  return error;
}
// The host's garbage collector, if a program may run it: Node's once
// exposed, Bun's, or a `gc` the host already exposes. Null elsewhere.
let syncCollector;
async function hostCollector() {
  if (syncCollector !== undefined) return syncCollector;
  syncCollector = null;
  try {
    if (typeof globalThis.gc === "function") syncCollector = globalThis.gc;
    else if (typeof globalThis.Bun?.gc === "function") syncCollector = () => globalThis.Bun.gc(true);
    else if (globalThis.process?.versions?.node !== undefined) {
      const v8 = await import("node:v8"), vm = await import("node:vm");
      v8.setFlagsFromString("--expose-gc");
      syncCollector = vm.runInNewContext("gc");
    }
  } catch { syncCollector = null; }
  return syncCollector;
}
// Collect, then forget every channel that is gone. False when the host
// cannot collect on request: the limit is reported as it stands.
async function collectChannels() {
  const gc = await hostCollector();
  if (gc === null || typeof WeakRef !== "function") return false;
  // A new job, so the sender's own references of this job do not count.
  await new Promise(resolve => setTimeout(resolve, 0));
  gc();
  for (const [id, ref] of sync.refs) if (ref.deref() === undefined) forgetChannel(id);
  return true;
}
// Every task is blocked when the waiters on channels outside any
// Task.timeout and the parents waiting for their groups outnumber the
// workers. Reported after 200 ms without a change, as the interpreter does.
function stalled() {
  let blocked = threads.joining;
  for (const waiter of sync.parked) if (!waiter.timed) blocked++;
  return blocked > threads.workers;
}
function reconsider() {
  if (sync.timer !== undefined || !stalled()) return;
  const generation = sync.generation;
  sync.timer = setTimeout(() => {
    sync.timer = undefined;
    if (sync.generation !== generation || !stalled()) return reconsider();
    for (const waiter of [...sync.parked]) if (!waiter.timed) waiter.finish("deadlock");
  }, 200);
}
function restart() {
  clearTimeout(sync.timer);
  sync.timer = undefined;
}
// A channel operation completed or a worker finished: every waiter checks
// its queues again.
function syncProgress() {
  sync.generation++;
  restart();
  for (const waiter of [...sync.parked]) waiter.finish("ready");
}
threads.progress = syncProgress;
threads.reconsider = reconsider;
// Wait for a change. Resolves with "ready", "cancel" (the scope was
// cancelled), "limit" (the host wait limit passed) or "deadlock". `revoke`
// runs at the moment of a cancellation, before the waiting task resumes.
function park(ctx, until, revoke) {
  return new Promise(resolve => {
    let timer;
    const groups = [];
    let timed = false;
    for (let s = ctx.scope; s !== undefined; s = s.parent) {
      if (s.waiters !== undefined) groups.push(s);
      else if (s.end !== undefined) timed = true;
    }
    const waiter = {
      timed,
      finish(reason) {
        if (!sync.parked.delete(waiter)) return;
        clearTimeout(timer);
        for (const s of groups) s.waiters.delete(wake);
        if (reason === "cancel") revoke?.();
        if (reason !== "ready") {
          restart();
          reconsider();
        }
        resolve(reason);
      },
    };
    const wake = () => {
      clearTimeout(timer);
      const now = clock(), limit = ctx.scope === undefined ? Infinity : limitOf(ctx.scope);
      if (now >= limit) return waiter.finish("cancel");
      if (now >= until) return waiter.finish("limit");
      timer = setTimeout(wake, Math.max(1, Math.ceil(Math.min(until, limit) - now)));
    };
    sync.parked.add(waiter);
    for (const s of groups) s.waiters.add(wake);
    wake();
    if (sync.parked.has(waiter)) reconsider();
  });
}
const STOPPED = "timeout or cancellation";
async function parked(ctx, until, revoke) {
  passTurn(ctx);
  const reason = await park(ctx, until, revoke);
  if (reason === "deadlock") syncError(DEADLOCK);
  if (reason !== "ready") syncError(STOPPED);
}
// The wait limit of Task.sleep: `timeout_ms`, at least 10 seconds.
const waitLimit = ctx => clock() + Math.max(10000, Number(ctx.host?.timeout_ms ?? 10000));
class ShikiSubscription {
  constructor(topic) {
    this.handle = "BroadcastReceiver";
    this.topic = topic;
    this.id = topic.id;
    this.cursor = topic.tail;
  }
}

function publish(topic, value, shape) {
  const item = transferItem(share(value), shape);
  const error = attach(topic, item);
  if (error !== undefined) syncError(error);
  while (topic.size === topic.capacity || topic.bytes + item.bytes > SYNC_LIMIT) {
    const old = topic.take();
    topic.bytes -= old.bytes;
    detach(topic, old);
  }
  topic.items.push(item);
  topic.bytes += item.bytes;
}

async function subscriptionOp(ctx, op, shape, args, span, until) {
  const watch = op.startsWith("Watch.");
  if (op.endsWith(".new")) {
    if (!watch && args[0] <= 0n) syncError("broadcast capacity must be positive");
    if (!watch && args[0] > 1024n) syncError("expected a capacity of 1..1024");
    const topic = new ShikiChannel(watch ? 1 : Number(args[0]));
    topic.handle = watch ? "Watch" : "Broadcast";
    topic.tail = 0n;
    topic.subscribers = new Set();
    if (watch) publish(topic, args[0], shape);
    return topic;
  }
  const t = args[0];
  switch (op) {
    case "Watch.get": return share(t.items[t.head].value);
    case "Watch.version": return t.tail;
    case "Watch.is_closed": return t.closed;
    case "Watch.changed":
      while (t.tail <= args[1] && !t.closed) await parked(ctx, until);
      return t.tail > args[1]
        ? variant("Some", [variant("@tuple", [t.tail, share(t.items[t.head].value)], span)], span)
        : variant("None", [], span);
    case "Watch.close":
    case "Broadcast.close":
      t.closed = true;
      syncProgress();
      return undefined;
    case "Watch.send":
    case "Broadcast.send":
      if (t.closed) syncError(watch ? "watch closed" : "broadcast closed");
      if (t.tail === 9223372036854775807n) syncError("sequence exhausted");
      publish(t, args[1], shape);
      t.tail++;
      syncProgress();
      if (watch) return undefined;
      for (const ref of t.subscribers) if (!ref.deref()) t.subscribers.delete(ref);
      return BigInt(t.subscribers.size);
    case "Broadcast.subscribe": {
      const rx = new ShikiSubscription(t);
      t.subscribers.add(new WeakRef(rx));
      return rx;
    }
    case "Broadcast.recv":
    case "Broadcast.try_recv": {
      const b = t.topic, immediate = op === "Broadcast.try_recv";
      while (t.cursor === b.tail && !b.closed) {
        if (immediate) return variant("None", [], span);
        await parked(ctx, until);
      }
      const oldest = b.tail - BigInt(b.size);
      let value, next = t.cursor;
      if (t.cursor < oldest) {
        value = variant("Lagged", [oldest - t.cursor], span);
        next = oldest;
      } else if (t.cursor < b.tail) {
        value = variant("Item", [share(b.items[b.head + Number(t.cursor - oldest)].value)], span);
        next++;
      } else value = variant("Closed", [], span);
      const result = immediate ? variant("Some", [value], span) : value;
      t.cursor = next;
      return result;
    }
  }
}
// A channel of capacity 0 holds no message while it is idle: a receiver takes
// the offer of a waiting sender, or a sender hands its message to one waiting
// receiver. A receiver that ends before it took the message passes it on. Its
// bytes stay charged until then. A cancelled task leaves the channel at once.
// One whose deadline passed before its timer ran is found here instead.
function oldestReceiver(channel) {
  while (channel.receivers.length && cancelled(channel.receivers[0].ctx)) dismiss(channel.receivers[0]);
  return channel.receivers[0];
}
function oldestOffer(channel) {
  while (channel.offers.length && cancelled(channel.offers[0].ctx)) withdraw(channel, channel.offers[0]);
  return channel.offers[0];
}
function withdraw(channel, offer) {
  const at = channel.offers.indexOf(offer);
  if (at < 0) return;
  channel.offers.splice(at, 1);
  detach(channel, offer.item);
}
function handOver(channel, item) {
  const receiver = oldestReceiver(channel);
  if (receiver === undefined) return false;
  dismiss(receiver);
  receiver.given = { channel, item };
  channel.handoffs++;
  return true;
}
// The receiver waits at none of its channels any more.
function dismiss(receiver) {
  for (const channel of receiver.channels) {
    const at = channel.receivers.indexOf(receiver);
    if (at >= 0) channel.receivers.splice(at, 1);
  }
}
function takeGiven(receiver) {
  const { channel, item } = receiver.given;
  receiver.given = undefined;
  channel.handoffs--;
  detach(channel, item);
  channel.bytes -= item.bytes;
  return [receiver.channels.indexOf(channel), item];
}
function endReceiver(receiver) {
  dismiss(receiver);
  if (receiver.given === undefined) return;
  const { channel, item } = receiver.given;
  receiver.given = undefined;
  channel.handoffs--;
  if (!handOver(channel, item)) channel.items.push(item);
  syncProgress();
}
// Wait until a receiver takes `item`, which is linked to the channel.
async function meet(ctx, channel, item, until) {
  const offer = { ctx, item, taken: false, refused: false };
  channel.offers.push(offer);
  // Receivers wait although the messages on their way to others use up the
  // bytes: an offer is not charged, so one of them takes this one.
  if (channel.receivers.length) syncProgress();
  try {
    while (!offer.taken) {
      if (offer.refused) syncError("channel closed");
      await parked(ctx, until, () => withdraw(channel, offer));
    }
  } catch (e) {
    // A transfer that has happened is never reported as a deadlock.
    if (!offer.taken) throw e;
  } finally { withdraw(channel, offer); }
}
async function channelOp(ctx, op, shape, args, span) {
  const until = waitLimit(ctx);
  switch (op) {
    case "Channel.len": return BigInt(args[0].size);
    case "Channel.is_closed": return args[0].closed;
    case "Channel.new": {
      const n = args[0];
      if (!(n >= 0n && n <= 1024n)) syncError("expected a capacity of 0..1024");
      return new ShikiChannel(Number(n));
    }
    case "Channel.close":
      args[0].closed = true;
      for (const offer of args[0].offers.splice(0)) {
        detach(args[0], offer.item);
        offer.refused = true;
      }
      syncProgress();
      return undefined;
    case "Channel.try_send":
    case "Channel.send": {
      const channel = args[0], item = transferItem(share(args[1]), shape);
      let collected = false;
      for (;;) {
        if (channel.closed) syncError("channel closed");
        const fits = channel.bytes + item.bytes <= SYNC_LIMIT, rendezvous = channel.capacity === 0;
        // An older offer that did not fit goes to a receiver first.
        const ready = fits && (rendezvous
          ? oldestOffer(channel) === undefined && oldestReceiver(channel) !== undefined
          : channel.size < channel.capacity);
        if (ready || rendezvous && op === "Channel.send") {
          const error = attach(channel, item);
          if (error !== undefined) {
            // Channels nobody holds any more may still have edges: only
            // depth can come from them, as a cycle always passes through
            // the live sender. Collect once, then check again.
            if (collected || error !== SYNC_DEEP || !(await collectChannels())) syncError(error);
            collected = true;
            continue;
          }
          if (!ready) return meet(ctx, channel, item, until);
          channel.bytes += item.bytes;
          if (!rendezvous || !handOver(channel, item)) channel.items.push(item);
          syncProgress();
          return op === "Channel.try_send" ? true : undefined;
        }
        if (op === "Channel.try_send") return false;
        await parked(ctx, until);
      }
    }
    default: {
      if (!op.startsWith("Channel.")) return subscriptionOp(ctx, op, shape, args, span, until);
      const select = op.startsWith("Channel.select");
      const channels = select ? [...args[0]] : [args[0]];
      if (channels.length < 1 || channels.length > 32) syncError("expected 1..32 channels");
      const n = BigInt(channels.length);
      const first = op === "Channel.select_from" ? Number((args[1] % n + n) % n) : 0;
      // Scan order, so a message left for the receiver names the first index.
      const order = channels.map((_, offset) => (first + offset) % channels.length);
      const receiver = { ctx, channels: order.map(i => channels[i]), given: undefined };
      const answer = (at, value) => {
        syncProgress();
        return select ? variant("@tuple", [BigInt(order[at]), value], span) : value;
      };
      try {
        for (;;) {
          // A cancelled task would lose the message.
          if (cancelled(ctx)) syncError(STOPPED);
          if (receiver.given !== undefined) {
            const [at, item] = takeGiven(receiver);
            return answer(at, variant("Some", [item.value], span));
          }
          for (let at = 0; at < order.length; at++) {
            const channel = receiver.channels[at];
            if (channel.size) {
              const item = channel.take();
              detach(channel, item);
              channel.bytes -= item.bytes;
              return answer(at, variant("Some", [item.value], span));
            }
            const offer = oldestOffer(channel);
            if (offer !== undefined) {
              channel.offers.shift();
              offer.taken = true;
              detach(channel, offer.item);
              return answer(at, variant("Some", [offer.item.value], span));
            }
            // A message that is still on its way may come back.
            if (!channel.closed || channel.handoffs) continue;
            if (op === "Channel.try_recv") syncError("channel closed");
            return answer(at, variant("None", [], span));
          }
          if (op === "Channel.try_recv") return variant("None", [], span);
          for (const channel of receiver.channels)
            if (channel.capacity === 0 && !channel.receivers.includes(receiver)) channel.receivers.push(receiver);
          try { await parked(ctx, until, () => dismiss(receiver)); }
          catch (e) {
            // A deadlock is not reported once a sender chose this receiver.
            if (receiver.given === undefined) throw e;
          }
        }
      } finally { endReceiver(receiver); }
    }
  }
}
// `await Channel.op(...)`: Ok(value) or Err(message).
async function channelTask(op, span, shape, ctx, ...args) {
  check(ctx, span);
  try { return variant("Ok", [await channelOp(ctx, op, shape, args, span)], span); }
  catch (e) {
    if (e instanceof SyncError) return variant("Err", [e.message], span);
    throw e;
  }
}

// Mutex, Semaphore and Atomic (host/sync.rs). A gate hands its permits
// to the waiters in the order they came, as tokio's semaphore does.
class ShikiGate {
  constructor(handle, permits) {
    this.handle = handle;
    this.permits = permits;
    this.capacity = permits;
    this.holders = new Map();
    this.queue = [];
  }
}
// `Mutex.new(initial)`: a gate of one permit and a state, which is a node
// of the ownership graph like a channel.
class ShikiState extends ShikiGate {
  constructor(state) {
    super("Mutex", 1);
    this.id = sync.next++;
    this.state = state;
  }
}
class ShikiAtomic {
  constructor(value) {
    this.handle = "Atomic";
    this.value = value;
  }
}
function gateHold(gate, taskId) {
  gate.holders.set(taskId, (gate.holders.get(taskId) ?? 0) + 1);
}
function gateRelease(gate, taskId) {
  const count = gate.holders.get(taskId) ?? 0;
  if (count <= 1) gate.holders.delete(taskId);
  else gate.holders.set(taskId, count - 1);
}
function gateHeldByChain(gate, task) {
  let held = 0;
  for (let t = task; t !== undefined && t !== null; t = t.parent) {
    held += gate.holders.get(t.id) ?? 0;
  }
  return held;
}
async function acquirePermit(ctx, gate, until) {
  const task = ctx.task ?? (ctx.task = newTask(null));
  if (gate.permits > 0 && !gate.queue.length) {
    gate.permits--;
    gateHold(gate, task.id);
    return task.id;
  }
  if (gate.permits === 0 && gateHeldByChain(gate, task) >= gate.capacity) {
    syncError("semaphore: re-entrant acquire");
  }
  const ticket = { granted: false, owner: task.id };
  gate.queue.push(ticket);
  try {
    while (!ticket.granted) await parked(ctx, until);
  } catch (e) {
    if (ticket.granted) return ticket.owner;
    const at = gate.queue.indexOf(ticket);
    if (at >= 0) gate.queue.splice(at, 1);
    throw e;
  }
  return ticket.owner;
}
// Releasing a permit is progress (ADR 0136).
function releasePermit(gate, owner) {
  gateRelease(gate, owner);
  const next = gate.queue.shift();
  if (next !== undefined) {
    next.granted = true;
    gateHold(gate, next.owner);
  } else gate.permits++;
  syncProgress();
}
// Link `item` under `node`, collecting once when the graph would become
// too deep (ADR 0175).
async function linkItem(node, item) {
  let error = attach(node, item);
  if (error === SYNC_DEEP && await collectChannels()) error = attach(node, item);
  if (error !== undefined) syncError(error);
}
const atomicBits = new Float64Array(1), atomicWord = new BigUint64Array(atomicBits.buffer);
// Atomic values compare by their bits: 0.0 and -0.0 differ.
function sameWord(a, b) {
  if (typeof a !== "number") return a === b;
  atomicBits[0] = a;
  const x = atomicWord[0];
  atomicBits[0] = b;
  return x === atomicWord[0];
}
async function lockOp(ctx, op, shape, args) {
  switch (op) {
    case "Atomic.new": return new ShikiAtomic(args[0]);
    case "Atomic.load": return args[0].value;
    case "Atomic.store":
      args[0].value = args[1];
      return undefined;
    case "Atomic.fetch_add": {
      const prior = args[0].value, next = prior + args[1];
      if (next > 9223372036854775807n || next < -9223372036854775808n) syncError("atomic integer overflow");
      args[0].value = next;
      return prior;
    }
    case "Atomic.compare_exchange":
      if (!sameWord(args[0].value, args[1])) return false;
      args[0].value = args[2];
      return true;
    case "Mutex.new": {
      if (!args.length) return new ShikiGate("Mutex", 1);
      const item = transferItem(share(args[0]), shape), cell = new ShikiState(item);
      await linkItem(cell, item);
      return cell;
    }
    case "Semaphore.new": {
      const n = args[0];
      if (!(n >= 1n && n <= 1024n)) syncError("expected a capacity of 1..1024");
      return new ShikiGate("Semaphore", Number(n));
    }
  }
}
// `await Mutex.new(...)`, `Semaphore.new` and the `Atomic` operations:
// Ok(value) or Err(message).
async function lockTask(op, span, shape, ctx, ...args) {
  check(ctx, span);
  try { return variant("Ok", [await lockOp(ctx, op, shape, args)], span); }
  catch (e) {
    if (e instanceof SyncError) return variant("Err", [e.message], span);
    throw e;
  }
}
// `Mutex.with(lock, task)` and `Semaphore.with(gate, task)`: Ok(value of
// the task run under a permit), or Err when no permit came.
async function guarded(ctx, gate, job, span) {
  check(ctx, span);
  let owner;
  try { owner = await acquirePermit(ctx, gate, waitLimit(ctx)); }
  catch (e) {
    if (e instanceof SyncError) return variant("Err", [e.message], span);
    throw e;
  }
  try { return variant("Ok", [await runJob(ctx, job, span)], span); }
  finally { releasePermit(gate, owner); }
}
// `Mutex.with(m, update)` on `Mutex[T]`: `update(state)` returns the next
// state and the result. A trap or an error keeps the prior state.
async function updateCell(ctx, cell, update, shape, span) {
  check(ctx, span);
  let owner;
  try { owner = await acquirePermit(ctx, cell, waitLimit(ctx)); }
  catch (e) {
    if (e instanceof SyncError) return variant("Err", [e.message], span);
    throw e;
  }
  try {
    const pair = ctx.scope && update.$task
      ? await update.$task(ctx, cell.state.value)
      : invoke(ctx, update, span, cell.state.value);
    const [next, result] = pair.fields;
    const item = transferItem(share(next), shape);
    if (ctx.scope !== undefined && clock() >= limitOf(ctx.scope)) syncError("task cancelled");
    await linkItem(cell, item);
    // Cancellation may arrive while the graph link awaits a collection.
    // Check again before publishing, and roll the new edges back if lost.
    if (ctx.scope !== undefined && clock() >= limitOf(ctx.scope)) {
      detach(cell, item);
      syncError("task cancelled");
    }
    detach(cell, cell.state);
    cell.state = item;
    return variant("Ok", [result], span);
  } catch (e) {
    if (e instanceof SyncError) return variant("Err", [e.message], span);
    throw e;
  } finally { releasePermit(cell, owner); }
}
