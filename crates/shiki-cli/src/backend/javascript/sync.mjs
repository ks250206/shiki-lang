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
    } else if (v instanceof ShikiChannel) {
      targets.push([v.id, depth]);
      bytes += 8;
    } else if (Array.isArray(v) && !v.soa && v.enumMap === undefined) {
      if (v.length <= SYNC_LIMIT) push(v, s?.i);
      bytes += v.length;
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
    } else if (v.unit !== undefined) bytes += 8;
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
async function collector() {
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
  const gc = await collector();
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
// cancelled), "limit" (the host wait limit passed) or "deadlock".
function park(ctx, until) {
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
async function parked(ctx, until) {
  const reason = await park(ctx, until);
  if (reason === "deadlock") syncError(DEADLOCK);
  if (reason !== "ready") syncError("timeout or cancellation");
}
async function channelOp(ctx, op, shape, args, span) {
  // The wait limit of Task.sleep: `timeout_ms`, at least 10 seconds.
  const until = clock() + Math.max(10000, Number(ctx.host?.timeout_ms ?? 10000));
  switch (op) {
    case "Channel.new": {
      const n = args[0];
      if (!(n >= 1n && n <= 1024n)) syncError("expected a capacity of 1..1024");
      return new ShikiChannel(Number(n));
    }
    case "Channel.close":
      args[0].closed = true;
      syncProgress();
      return undefined;
    case "Channel.send": {
      const channel = args[0], item = transferItem(share(args[1]), shape);
      let collected = false;
      for (;;) {
        if (channel.closed) syncError("channel closed");
        if (channel.size < channel.capacity && channel.bytes + item.bytes <= SYNC_LIMIT) {
          const error = attach(channel, item);
          if (error !== undefined) {
            // Channels nobody holds any more may still have edges: only
            // depth can come from them, as a cycle always passes through
            // the live sender. Collect once, then check again.
            if (collected || error !== SYNC_DEEP || !(await collectChannels())) syncError(error);
            collected = true;
            continue;
          }
          channel.bytes += item.bytes;
          channel.items.push(item);
          syncProgress();
          return undefined;
        }
        await parked(ctx, until);
      }
    }
    default: {
      const select = op === "Channel.select";
      const channels = select ? [...args[0]] : [args[0]];
      if (channels.length < 1 || channels.length > 32) syncError("expected 1..32 channels");
      for (;;) {
        for (let i = 0; i < channels.length; i++) {
          const channel = channels[i];
          let value;
          if (channel.size) {
            const item = channel.take();
            detach(channel, item);
            channel.bytes -= item.bytes;
            value = variant("Some", [item.value], span);
          } else if (channel.closed) value = variant("None", [], span);
          else continue;
          syncProgress();
          return select ? variant("@tuple", [BigInt(i), value], span) : value;
        }
        await parked(ctx, until);
      }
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
