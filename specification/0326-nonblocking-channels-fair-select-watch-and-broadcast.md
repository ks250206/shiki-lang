# ADR 0326 — Nonblocking channels, fair select, Watch and Broadcast

Phase 8.2, issue #445. Extends ADRs 0136, 0172, 0175, 0181 and 0289.

## Calling convention

All calls below are async tasks with `effects { Async }`. Each returns
`Result[R, String]`, where the table or text gives the success type R.
A nonblocking task makes one attempt when polled. It never parks for space,
a message or a generation change. An inspection is a snapshot, so producers
must use `try_send` itself to test and claim capacity atomically.

| Operation | R | Meaning |
| --- | --- | --- |
| `Channel.try_send(ch, value)` | `Bool` | true on transfer, false when open but full by count or bytes |
| `Channel.try_recv(ch)` | `Option[T]` | Some(item) on transfer, None when open and empty |
| `Channel.len(ch)` | `Int` | queued items, including items awaiting drain after close |
| `Channel.is_closed(ch)` | `Bool` | whether close has taken effect |
| `Channel.select_from(channels, start)` | `(Int, Option[T])` | original index and the same receive result as select |

A channel of capacity 0 is a rendezvous (ADR 0181). There `try_send` is true
only when a receiver already waits. `try_recv` returns Some only when a sender
already waits, or when a receiver was cancelled after a sender had handed it a
message: that message stays for the next receive, and `len` counts it.
Otherwise `len` is 0. `try_send` is also false while an older send waits, even
if a receiver has not taken that message yet.
Select treats a channel with a waiting sender as ready in the same scan
order. `Broadcast.new` and `Semaphore.new` do not accept 0.

Both tries report `Err("channel closed")` on a closed channel once the
operation cannot succeed. A closed channel still yields buffered items.
Blocking recv and select keep their existing drained result of `Ok(None)`
or `Ok((index, None))`. A send takes ownership of its argument on all
outcomes, including full and closed. A caller that must retain a unique
value should use blocking send. Payloads require Send. Message size,
aggregate byte limits, ownership cycles and depth use existing channel rules.

The input length must be in 1..32, with the existing error
`expected 1..32 channels`. Each attempt starts at the Euclidean remainder
of start by the length, including for negative inputs, then wraps once.
The threaded and JS schedulers subscribe to shared progress before retrying.
The cooperative scheduler repeats the scan on each poll. A channel with a
buffer reserves no message for a parked task. At capacity 0 a sender hands its
message to one parked task, and a cancellation passes it on. The finite scheduler checks the queued program
counter before a claim. Cancellation drops or revokes the wait, leaving the
item in the queue until a live task takes it. Among continuously ready
inputs, advancing start to the last returned index plus one visits every
index within one rotation. Existing `Channel.select` retains its bias.

## Watch

`Watch.new(initial)` creates a `Watch[T]` at generation zero. `get` returns T,
`version` returns Int and `is_closed` returns Bool. `send(w, value)` replaces
the slot, increments the generation even for an equal value, wakes all
waiters and returns Unit. After `close(w)` (Unit), sends fail with
`watch closed`. The slot remains readable.

Each subscriber owns an Int cursor. `Watch.changed(w, seen)` returns
`Option[(Int, T)]`. If the generation exceeds seen, the result contains
the current generation and value from one atomic snapshot. Otherwise it
waits, or returns None on close. Use the returned generation for the next
call. Passing -1 includes the initial state. Multiple updates coalesce
without charging old values against the next slot. No subscriber record
is needed. A cancelled wait never advances a cursor.

## Broadcast

`Broadcast.new[T](capacity)` creates a `Broadcast[T]` with capacity 1..1024.
A nonpositive capacity fails with `broadcast capacity must be positive`.
`subscribe(b)` creates a `BroadcastReceiver[T]` at the current tail.
Copies of one receiver share one cursor. Separate subscriptions fan out.
`send(b, value)` advances the tail, wakes waiting subscribers and returns
the live receiver count (Int). Sending with no subscribers succeeds with
zero. The count is a snapshot and may include unreachable receivers until
their handles are reclaimed, especially on garbage-collected targets.
`close(b)` returns Unit and wakes all waiters. Further sends fail with
`broadcast closed`.

The ring evicts the oldest entries until the new item fits both capacity
and the 64 KiB budget. An oversized individual item fails without changing
the tail. A producer never waits for a slow subscriber.

```shiki
enum BroadcastRecv[T] { Item(T), Lagged(Int), Closed }
```

`Broadcast.recv(rx)` returns `BroadcastRecv[T]`. If the cursor is k items
behind the oldest retained sequence, it advances to that sequence and
reports Lagged(k) once. The next receive yields that oldest Item unless
more overwrites have intervened. Receivers drain retained items after
close and then return Closed repeatedly. `Broadcast.try_recv(rx)` returns
`Option[BroadcastRecv[T]]` with None only when open and caught up. Both
operations commit the cursor only on delivery.

Watch and Broadcast require the structural Send and Sync bounds and
copyable payloads. Affine values cannot be read twice. Sequences use u64
internally and reject further increments at the largest representable
Shiki Int. Resource references inside retained messages and receiver
handles participate in the same ownership graph as channels and mutexes.

## Compilation and limits

The host attaches typed declarations after linking, using reserved field
names for opaque handles. The frozen parser recognizes Channel. The host
maps Watch and Broadcast call tokens into qualified Sys names without
moving source offsets. Generic calls normally require Copy in the seed.
For affine programs the host first discovers concrete channel argument
types, then checks the original ownership declarations with specialized
channel signatures. Only the final checked program can execute.
The embedded compiler can request this host check before execution (ADR
0310). The standard module exposes the channel methods by the same names,
constructors as `sync.watch` and `sync.broadcast`, and remaining methods
with `watch_` or `broadcast_` prefixes.

Native and WASI use the cooperative runtime outside the finite Core subset.
WasmGC retains ADR 0289's finite task tree, closed payload types, literal
capacities and direct local bindings. Select there requires an array literal
of known handles. Unbounded loops and dynamic task graphs require a full
scheduler.
