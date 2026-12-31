// Shiki ESM runtime. No ambient host imports or dynamic evaluation.
// A module-private escape for std.bench.black_box. Retain only the last
// value and never publish user data on the host global object.
const benchSink = new WeakMap();
function fail(span, code, message) {
  throw Object.assign(new Error(span + ": error[" + code + "]: " + message), { code, span });
}
// ADR 0128: a built module run as a program reports a runtime error as
// `shiki run` does, as `path:line:column: error[CODE]: message`, and sets
// the exit code. Other exceptions propagate unchanged.
class CliExit {
  constructor(code) { this.status = code; }
}
function cliExited(e) {
  if (!(e instanceof CliExit)) return false;
  process.exitCode = e.status;
  return true;
}
function reportFailure(e, sources, shifted = []) {
  if (cliExited(e)) return;
  e = overflow(e);
  if (typeof e?.code !== "string" || !e.code.startsWith("SHK-") || typeof e.span !== "string") throw e;
  let [file, start] = e.span.split(":").map(Number);
  // A moved copy of source text (ADR 0161) reports where the text is.
  const moved = shifted.find(([f, lo, hi]) => f === file && lo <= start && start <= hi);
  if (moved) start = start - moved[1] + moved[3];
  // The direct Stage 2 runner reports the trap here. Match the driver's
  // MAX_BACKTRACE_FRAMES and key order, including the count it elides.
  const mode = globalThis.process?.env?.SHIKI_BACKTRACE;
  const trace = {};
  if (e.frames && ["1", "always", "full"].includes(mode)) {
    const frames = e.frames.filter(([, [f]]) => sources[f]);
    if (frames.length) trace.backtrace = frames.slice(0, 32).map(([name, [f, byte]]) => {
      const [line, column] = locate(sources, f, byte, "").split(":").slice(-2).map(Number);
      return {column, file: sources[f][0], function: name, line};
    });
    if (frames.length > 32) trace.backtraceOmitted = frames.length - 32;
  }
  if (globalThis.process?.env?.SHIKI_DIAGNOSTIC_FORMAT === "json" && sources[file]) {
    const end = start + Number(e.span.split(":")[2]) - Number(e.span.split(":")[1]);
    const position = byte => locate(sources, file, byte, "").split(":").slice(-2).map(Number);
    const [line, column] = position(start);
    const [endLine, endColumn] = position(end);
    const message = e.message.slice((e.span + ": error[" + e.code + "]: ").length);
    writeError(JSON.stringify({...trace, code: e.code, column, endColumn, endLine, line, message,
      schemaVersion: 1, severity: "error", span: {endByte: end, file: sources[file][0], startByte: start},
      suggestedFixes: []}) + "\n");
  } else {
    writeError(locate(sources, file, start, e.span) + e.message.slice(e.span.length) + "\n");
    if (trace.backtrace && (mode === "full" || trace.backtrace.length > 1)) {
      writeError("stack backtrace:\n");
      trace.backtrace.forEach((f, i) => writeError("  " + i + ": " + f.function + " at " + f.file + ":" + f.line + ":" + f.column + "\n"));
      if (trace.backtraceOmitted) writeError("  ... " + trace.backtraceOmitted + " more frame(s) omitted\n");
    }
  }
  if (globalThis.process) globalThis.process.exitCode = 1;
}
// The stack of the thread that runs a program, in MiB: the interpreter's
// 10,000 calls and 100,000 levels of values fit (ADR 0177). The CLI runner
// in javascript.rs uses the same size.
const PROGRAM_STACK_MB = 256;
// A built module run as a program by Node.js runs `main` in a worker with
// that stack. The worker writes to the descriptors it shares with the
// process, synchronously and in order, as `shiki run` does; neither thread
// opens `process.stdout` or `process.stderr` (see RUNNER in
// javascript.rs). Its exit code becomes the process's. Other hosts, and
// threads the program did not start, run `main` on the current thread.
async function asProgram(url, main, mainReadsPolicy = false) {
  const node = globalThis.process?.release?.name === "node" && !globalThis.process.versions?.bun && !globalThis.Deno;
  const threads = node ? await import("node:worker_threads") : undefined;
  if (threads === undefined || !threads.isMainThread) {
    if (threads?.workerData?.shikiProgram) {
      const { writeFileSync } = await import("node:fs");
      writeOutput = text => writeFileSync(1, text);
      writeError = text => writeFileSync(2, text);
    }
    // Validate even a pure entry's supplied policy, once in the executing
    // worker. Host entries call cliHost themselves to obtain their grants.
    let host;
    if (!mainReadsPolicy && globalThis.process?.argv?.[2] === "--policy") {
      try { ({ host } = await cliHost()); }
      catch (e) { return reportFailure(e, $sources, $shifted); }
    }
    return main(host);
  }
  const worker = new threads.Worker(new URL(url), {
    argv: process.argv.slice(2), workerData: { shikiProgram: true }, stdout: true, stderr: true,
    resourceLimits: { stackSizeMb: PROGRAM_STACK_MB },
  });
  await new Promise(resolve => {
    worker.on("error", e => { process.stderr.write(String(e?.stack ?? e) + "\n"); process.exitCode = 1; });
    worker.on("exit", code => { process.exitCode ||= code; resolve(); });
  });
}
// A RangeError from an exhausted engine stack becomes SHK-R005, at `span`
// or else at the innermost active function.
function overflow(e, span = entered) {
  if (!(e instanceof RangeError) || e.code || !/call stack|recursion/i.test(e.message)) return e;
  return Object.assign(new Error(span + ": error[SHK-R005]: call depth limit exceeded"), { code: "SHK-R005", span });
}
// `path:line:column` of a byte offset: the column counts characters.
function locate(sources, file, byte, fallback) {
  const entry = sources[file];
  if (!entry) return fallback;
  const [path, lines, wide, length] = entry;
  const before = (list, at) => {
    let lo = 0, hi = list.length;
    while (lo < hi) { const mid = (lo + hi) >>> 1; if (at(list[mid])) lo = mid + 1; else hi = mid; }
    return lo;
  };
  byte = Math.min(byte, length);
  const i = before(wide, ([at]) => at < byte);
  if (i > 0 && byte <= wide[i - 1][0] + wide[i - 1][1]) byte = wide[i - 1][0];
  const row = before(lines, start => start <= byte) - 1;
  if (row < 0) return fallback;
  let extra = 0;
  for (let k = before(wide, ([at]) => at < lines[row]); k < wide.length && wide[k][0] < byte; k++) extra += wide[k][1];
  return path + ":" + (row + 1) + ":" + (byte - lines[row] - extra + 1);
}
// Active calls and nested values share the interpreter's limits (ADR 0129,
// 0177). A program runs on a stack where both fit (`asProgram`); on a
// smaller one, such as a host that imports a built module, the engine's
// stack can run out first, and `overflow` then reports SHK-R005 at the
// innermost active function (`entered`, restored by `leave`) or, inside
// display and equality, at the expression being evaluated.
const CALL_LIMIT = 10000;
const VALUE_LIMIT = 100000;
let entered = "0:0:0";
function enter(parent, span, internal = false) {
  if (!internal && parent.depth >= CALL_LIMIT) fail(parent.cursorSite ?? span, "SHK-R005", "call depth limit exceeded");
  entered = span;
  if (parent.scope !== undefined) tick(parent, span);
  // Core implements builtins with ordinary frames. A lazy callback still
  // belongs to the authored consumer, including across nested adapters.
  return { parent, depth: parent.depth + (internal ? 0 : 1),
    cursorSite: internal ? parent.cursorSite ?? parent.call : undefined,
    cursorDepth: internal ? parent.cursorDepth : undefined, emit: parent.emit, error: parent.error, workers: parent.workers, host: parent.host, operations: parent.operations, scope: parent.scope, task: parent.task ?? (parent.task = newTask(null)), span };
}
function leave(parent, result) {
  entered = parent.span ?? "0:0:0";
  return result;
}
function decrease(value, previous, span) {
  if (value < 0n || (previous !== undefined && value >= previous))
    fail(span, "SHK-R004", "decreases failed");
  return value;
}
function begin(ctx, fn, value, span) {
  let previous = ctx.parent;
  while (previous && previous.fn !== fn) previous = previous.parent;
  ctx.measure = decrease(value, previous?.measure, span);
  ctx.fn = fn;
}
function debugTrace(label, value, shape) {
  if (globalThis.process?.env?.SHIKI_NO_DBG !== "1")
    writeError(label + (arguments.length > 1 ? display(value, shape) : "") + "\n");
  return value;
}
function echo(ctx, value, newline, span, error = false, shape = undefined) {
  const emit = error ? (ctx.error ?? writeError) : ctx.emit;
  try {
    // A small DAG may render exponentially. Bound rendering itself before
    // constructing the complete string. The sink counts exact UTF-8 bytes.
    if (emit.capture) {
      showValue({ push(...parts) { emit(parts.join(""), ctx, span); } }, value, shape);
      if (newline) emit("\n", ctx, span);
    } else emit(display(value, shape) + (newline ? "\n" : ""), ctx, span);
  }
  catch (e) {
    e = overflow(e, span);
    if (e.code?.startsWith?.("SHK-")) throw e;
    fail(span, "SHK-R006", e.message);
  }
}
function withConsole(ctx, span, body, handler) {
  let output = "", bytes = 0;
  const emit = handler
    ? (text, from, site) => invoke({ ...from, emit: ctx.emit, error: ctx.error }, handler, site, text)
    : (text, from, site) => {
        bytes += textSize(text);
        if (bytes > 65536) fail(site, "SHK-R006", "Console.capture exceeds 64 KiB");
        output += text;
      };
  emit.capture = !handler;
  const result = invoke({ ...ctx, emit, error: emit }, body, span);
  return handler ? result : variant("@tuple", [result, output], span);
}
async function withConsoleAsync(ctx, span, job, handler) {
  let output = "", bytes = 0;
  const emit = handler
    ? (text, from, site) => invoke({ ...from, emit: ctx.emit, error: ctx.error }, handler, site, text)
    : (text, from, site) => {
        bytes += textSize(text);
        if (bytes > 65536) fail(site, "SHK-R006", "Console.capture exceeds 64 KiB");
        output += text;
      };
  emit.capture = !handler;
  const result = await runJob({ ...ctx, emit, error: emit }, job, span);
  return handler ? result : variant("@tuple", [result, output], span);
}
// User effects (ADR 0060, 0154). `ctx.operations` maps each operation to
// its innermost handler and the handlers outside it; a handler runs without
// its own entry, so the same operation inside it forwards outward.
function handleOperation(ctx, op, span, body, handler) {
  const outer = ctx.operations?.get(op);
  const operations = new Map(ctx.operations ?? []);
  operations.set(op, { handler, outer });
  return invoke({ ...ctx, operations }, body, span);
}
async function handleOperationAsync(ctx, op, span, job, handler) {
  const outer = ctx.operations?.get(op);
  const operations = new Map(ctx.operations ?? []);
  operations.set(op, { handler, outer });
  return await runJob({ ...ctx, operations }, job, span);
}
function perform(ctx, op, span, args) {
  const frame = ctx.operations?.get(op);
  if (!frame) fail(span, "SHK-E001", "unhandled operation " + op);
  const operations = new Map(ctx.operations);
  if (frame.outer) operations.set(op, frame.outer);
  else operations.delete(op);
  return invoke({ ...ctx, operations }, frame.handler, span, ...args);
}
function operation(op, span) {
  return (ctx, ...args) => perform(ctx, op, span, args);
}
let writeError = text => {
  if (typeof process !== "undefined" && process.stderr?.write) process.stderr.write(text);
  else console.error(text.replace(/\n$/, ""));
};
let writeOutput = text => {
  if (typeof process !== "undefined" && process.stdout?.write) process.stdout.write(text);
  else console.log(text.replace(/\n$/, ""));
};
let nextTask = 1;
function newTask(parent) {
  return { id: nextTask++, parent, iterations: 0, $handlers: parent?.$handlers };
}
function root(host) { return { host, depth: 0, workers: 1, emit: writeOutput, task: newTask(null) }; }
// Cancellation (ADR 0172). A task inside `Task.timeout`, `Task.select` or
// `Task.join` runs in a scope: `{ parent, end, waiters }` for a deadline
// or a group that stops at `end`, `{ parent, grace: true }` for a `defer`
// cleanup, which gives the scopes outside it 250 ms more, as the
// interpreter does. Code outside every scope never reads the clock.
const GRACE = 250;
const clock = () => performance.now();
function limitOf(scope) {
  let limit = Infinity, grace = 0;
  for (let s = scope; s !== undefined; s = s.parent) {
    if (s.grace) grace = GRACE;
    else if (s.end !== undefined && s.end + grace < limit) limit = s.end + grace;
  }
  return limit;
}
function cancelled(ctx) {
  return ctx.scope !== undefined && clock() >= limitOf(ctx.scope);
}
function check(ctx, span) {
  if (cancelled(ctx)) fail(span, "SHK-R009", "task cancelled");
}
// Function entries and loop iterations in a scope. They read the clock
// once in 64 ticks; a task resumed after an await checks at once.
let ticks = 0;
function tick(ctx, span) {
  if ((++ticks & 63) === 0) check(ctx, span);
}
// Only async loop iterations can pause. Function entries and other tasks
// must never consume the iteration that yields to the event loop.
function loopTick(ctx, span) {
  tick(ctx, span);
  return (++ctx.task.iterations & 255) === 0;
}
const later = globalThis.setImmediate ?? (resume => setTimeout(resume, 0));
// The branches of `Task.select` start in argument order (ADR 0462): each one
// once the branch before it has ended, begun its first wait or run for long.
// A branch that ends without a wait wins over all later ones.
const TURN = 256;
function passTurn(ctx, steps = TURN) {
  for (let task = ctx.task; task; task = task.parent)
    if (task.turn !== undefined && (task.turn.steps += steps) >= TURN) {
      task.turn.pass();
      task.turn = undefined;
    }
}
async function pause(ctx, span) {
  passTurn(ctx, 1);
  await new Promise(resume => later(resume));
  check(ctx, span);
}
// The value of an awaited task, unless its scope was cancelled meanwhile.
function resumed(ctx, value, span) {
  check(ctx, span);
  return value;
}
// `await promised(call(a, b), a = b = undefined)`: the later arguments
// clear the caller's temporaries before it waits (ADR 0175).
function promised(promise) {
  return promise;
}
function cleaning(ctx) {
  return ctx.scope === undefined ? ctx : { ...ctx, scope: { parent: ctx.scope, grace: true } };
}
// Resolves with true when the scope of `ctx` is cancelled, else with
// false at `until`. `dispose` stops waiting early: it releases the timer
// and the group registrations, and the promise then never settles.
function watch(ctx, until) {
  const groups = [];
  let timer, wake, finished = false;
  const dispose = () => {
    finished = true;
    clearTimeout(timer);
    for (const s of groups) s.waiters.delete(wake);
  };
  const promise = new Promise(resolve => {
    wake = () => {
      if (finished) return;
      clearTimeout(timer);
      const now = clock(), limit = ctx.scope === undefined ? Infinity : limitOf(ctx.scope);
      if (now >= limit || now >= until) {
        dispose();
        resolve(now >= limit);
      } else {
        // With no finite deadline only a group's `stop` wakes the wait.
        const next = Math.min(until, limit);
        if (next !== Infinity) timer = setTimeout(wake, Math.max(1, Math.ceil(next - now)));
      }
    };
    for (let s = ctx.scope; s !== undefined; s = s.parent)
      if (s.waiters !== undefined) { s.waiters.add(wake); groups.push(s); }
    wake();
  });
  return { promise, dispose };
}
function wait(ctx, until) {
  if (until > clock()) passTurn(ctx);
  return watch(ctx, until).promise;
}
// Runs a host operation that `start(signal)` begins; a cancelled scope
// aborts it and ends it early with the interpreter's error (ADR 0172).
async function interruptible(ctx, start) {
  if (ctx.scope === undefined) return await start(undefined);
  const controller = new AbortController();
  const cancel = watch(ctx, Infinity);
  let running = true;
  // An operation that is refused at once is no wait.
  later(() => { if (running) passTurn(ctx); });
  try {
    return await Promise.race([
      start(controller.signal),
      cancel.promise.then(() => {
        controller.abort();
        throw new Error("timeout or cancellation");
      }),
    ]);
  } finally {
    running = false;
    cancel.dispose();
  }
}
function stop(scope) {
  if (scope.end !== undefined) return;
  scope.end = clock();
  for (const wake of [...scope.waiters]) wake();
}
// Logical threads for the deadlock report of channels (sync.mjs): the
// interpreter runs the first task of a group on its parent, which then
// waits for the others, each on a worker.
const threads = { workers: 0, joining: 0, progress() {}, reconsider() {} };
// A prepared task: a function with its evaluated arguments, or a group,
// `Task.timeout` or `Task.all` (Core job adapters).
async function runJob(ctx, [fn, args], span) {
  check(ctx, span);
  return resumed(ctx, await fn(ctx, ...args), span);
}
// Each virtual deadline tracks elapsed sleep on its own clock. Stop at the
// first deadline so a longer parent survives a shorter child's expiry.
function advanceClock(ctx, ms) {
  const frame = ctx.operations.get("Task.sleep");
  const active = [];
  for (let s = ctx.scope; s; s = s.parent) {
    if (s.grace) break;
    if (s.frame === frame && s.end === undefined) {
      active.push(s);
      if (s.remaining < ms) ms = s.remaining;
    }
  }
  for (const s of active) if ((s.remaining -= ms) === 0n) stop(s);
}
// `Task.timeout(ms, task)`: Ok(value) or Err("timeout") when the task did
// not finish in time. Only the deadline of this scope becomes an Err.
async function timeout(ctx, ms, job, span) {
  if (ms < 0n) return variant("Err", ["negative timeout"], span);
  if (ms > 9223372036854775807n / 1000000n) return variant("Err", ["invalid timeout"], span);
  const frame = ctx.operations?.get("Task.sleep");
  const scope = frame
    ? { parent: ctx.scope, frame, remaining: ms, waiters: new Set() }
    : { parent: ctx.scope, end: clock() + Number(ms) };
  if (frame && ms === 0n) stop(scope);
  let value, error;
  try { value = await runJob({ ...ctx, scope }, job, span); }
  catch (e) {
    if (e?.code !== "SHK-R009") throw e;
    error = e;
  }
  check(ctx, span);
  if (scope.end !== undefined && clock() >= scope.end) return variant("Err", ["timeout"], span);
  if (error !== undefined) throw error;
  return variant("Ok", [value], span);
}
// Jobs receive snapshots of all arguments. Buffer their Console output so
// that completion order cannot reorder observable writes. A failure stops
// the other tasks of a join; the first task to finish stops the others of
// a select, whose value is `(index, value)`.
async function join(ctx, jobs, span, select = false) {
  const workers = jobs.length * ctx.workers;
  if (workers > 32) fail(span, "SHK-R005", "join worker limit exceeded");
  const scope = { parent: ctx.scope, end: undefined, waiters: new Set() };
  let first = -1;
  // Output streams in argument order (ADR 0166): the first unfinished task
  // writes through, later ones buffer per write until every task before them settles.
  const buffers = jobs.map(() => []), done = jobs.map(() => false);
  let head = 0, written;
  const pass = text => {
    if (written === undefined && text) {
      try { echo(ctx, text, false, span); } catch (e) { written = e; }
    }
  };
  let pending = jobs.length, waiting = false;
  threads.workers += jobs.length - 1;
  const settle = (i, failed) => {
    if (first < 0) first = i;
    if (select || failed) stop(scope);
    done[i] = true;
    while (head < jobs.length && done[head]) {
      head++;
      if (head < jobs.length) {
        for (const chunk of buffers[head]) pass(chunk);
        buffers[head].length = 0;
      }
    }
    // The parent waits once its own task is done; a finished worker is
    // progress.
    pending--;
    if (i === 0 && pending > 0) {
      waiting = true;
      threads.joining++;
      threads.reconsider();
    }
    if (i > 0) {
      threads.workers--;
      if (pending === 0 && waiting) threads.joining--;
      threads.progress();
    }
  };
  const tasks = [];
  const captureErr = ctx.error === ctx.emit;
  const parentTask = ctx.task ?? (ctx.task = newTask(null));
  for (let i = 0; i < jobs.length; i++) {
    const emit = text => { if (i === head) pass(text); else buffers[i].push(text); };
    const childTask = newTask(parentTask);
    const last = !select || i + 1 === jobs.length;
    const passed = last ? undefined : new Promise(pass => { childTask.turn = { steps: 0, pass }; });
    const childCtx = captureErr
      ? { ...ctx, workers, emit, error: emit, scope, task: childTask }
      : { ...ctx, workers, emit, scope, task: childTask };
    tasks.push(runJob(childCtx, jobs[i], span).then(
      value => { settle(i, false); return value; },
      error => { settle(i, true); throw error; }));
    if (!last) {
      await Promise.race([passed, tasks[i].catch(() => {})]);
      childTask.turn = undefined;
      if (first >= 0) {
        for (let j = i + 1; j < jobs.length; j++) {
          done[j] = true;
          pending--;
          threads.workers--;
          if (pending === 0 && waiting) {
            threads.joining--;
            waiting = false;
          }
          threads.progress();
          tasks.push(Promise.resolve(undefined));
        }
        break;
      }
    }
  }
  const settled = await Promise.allSettled(tasks);
  if (written !== undefined) throw written;
  let failure;
  settled.forEach((task, i) => {
    if (task.status !== "rejected") return;
    // A losing task stopped by the winner is no failure.
    if (select && i !== first && task.reason?.code === "SHK-R009") return;
    // A sibling observing cancellation must never hide the cause.
    if (failure === undefined || failure?.code === "SHK-R009") failure = task.reason;
  });
  if (failure !== undefined) throw failure;
  check(ctx, span);
  if (select) return variant("@tuple", [BigInt(first), settled[first].value], span);
  return array(settled.map(task => task.value), span);
}
// `Task.zip`: a join whose results form a tuple (ADR 0166).
async function zip(ctx, jobs, span) {
  return variant("@tuple", [...await join(ctx, jobs, span)], span);
}
// `Task.all` (ADR 0170): groups of at most `limit` jobs, one after another.
// `worker` makes the `[function, arguments]` job of an item just before
// its group starts. Results keep the order of the items.
async function taskAll(ctx, items, limit, worker, span) {
  const width = Number(limit);
  if (!(width >= 1 && width <= 32)) fail(span, "SHK-R005", "Task.all limit must be 1..32");
  const values = [];
  for (let start = 0; start < items.length; start += width) {
    check(ctx, span);
    const jobs = [];
    for (const item of items.slice(start, start + width)) jobs.push(worker(item));
    values.push(...await join(ctx, jobs, span));
  }
  return array(values, span);
}

// A worker expression constructs a job in its parent's context. Evaluate
// the entire batch left-to-right before starting any of its tasks.
async function coreWorkers(ctx, items, limit, worker, span) {
  const width = Number(limit);
  if (!(width >= 1 && width <= 32)) fail(span, "SHK-R005", "Task.all limit must be 1..32");
  const values = [];
  for (let start = 0; start < items.length; start += width) {
    check(ctx, span);
    const jobs = [];
    for (const item of items.slice(start, start + width)) jobs.push(await worker(ctx, item));
    values.push(...await join(ctx, jobs, span));
  }
  return array(values, span);
}

function* coreYield(value, close) {
  let resumed = false;
  try { yield value; resumed = true; }
  finally { if (!resumed) throw close; }
}

function corePull(cursor, span) {
  const next = cursor.next();
  return next.done ? variant("None", [], span)
    : variant("Some", [variant("@tuple", [next.value, cursor], span)], span);
}

// Exported Core iterators carry the prelude's persistent run/state pair.
// A JS traversal has its own task and closes all suspended frames in LIFO order.
function* coreTraversal(it, ctx, span) {
  const key = coreIter(ctx, "iter.open", span);
  let { run, state } = it.fields;
  try {
    for (;;) {
      coreIter(ctx, "iter.enter", span, key);
      const step = run(ctx, 0n, state);
      coreIter(ctx, "iter.leave", span, key);
      if (step.tag.endsWith("::WgSame")) state = step.fields[1];
      else if (step.tag.endsWith("::WgNew")) ({run, state} = step.fields[1].fields);
      else return;
      yield step.fields[0];
    }
  } finally {
    let id, error;
    while ((id = coreIter(ctx, "iter.last", span, key))) {
      try { coreIter(ctx, "iter.drop", span, id); }
      catch (e) { error ??= e; }
    }
    if (error) throw error;
  }
}

// Preserve the synchronous ABI for ordinary callers and provide a
// cooperative entry when a scoped mutex update runs under a deadline.
function coreClosure(fn, env, span) {
  const f = aggregate((ctx, ...args) => fn(ctx, env, ...args), env, span);
  if (fn.$task) f.$task = (ctx, ...args) => fn.$task(ctx, env, ...args);
  return f;
}

// The source array already includes the iterator's one value layer.
// Empty iterators and ranges have no array, but still count as one value.
function coreSource(fn, env, span) {
  const run = aggregate((ctx, ...args) => fn(ctx, env, ...args), env, span, 0);
  run[depth] ||= 1;
  return run;
}
// A chain, zip or flat_map opens a child only when pulled. The rest of
// the stages on that input reuse its cursor (ADR 0177).
function coreBranch(fn, env, span) {
  return aggregate((ctx, what, state) =>
    fn(what === 0n ? childCursor(ctx, ctx.call ?? span) : ctx, env, what, state), env, span);
}

// A Core traversal owns the suspended generators it pulled (ADR 0367).
// Handles cross Int registers, including scalar-promoted loop parameters.
// The frame itself stays in the pull closure until resume or early drop.
function coreIter(ctx, op, span, id, pull) {
  const cursors = ctx.task.cursors ??= { next: 1n, nodes: new Map() };
  const { nodes } = cursors;
  const node = nodes.get(id);
  switch (op) {
    case "iter.open": {
      const key = cursors.next++;
      nodes.set(key, { stack: [] });
      return key;
    }
    case "iter.enter":
      node.outer = cursors.current;
      cursors.current = node;
      return;
    case "iter.leave":
    case "iter.last":
      if (cursors.current === node) {
        cursors.current = node.outer;
        node.outer = undefined;
      }
      if (op === "iter.leave") return;
      while (node.stack.length) {
        const key = node.stack.pop();
        if (nodes.get(key)?.pull) return key;
        nodes.delete(key);
      }
      nodes.delete(id);
      return 0n;
    case "iter.begin": {
      if (!cursors.current) return 0n;
      const key = cursors.next++;
      cursors.current.stack.push(key);
      nodes.set(key, {});
      return key;
    }
    case "iter.suspend":
      if (id) node.pull = pull;
      return;
    case "iter.resume":
      if (!id) return 0n;
      if (!node?.pull) return 1n;
      node.pull = undefined;
      if (node.closing) { nodes.delete(id); return -1n; }
      return 0n;
    case "iter.drop":
      node.closing = true;
      try { node.pull({ ...ctx, call: span }); }
      finally { nodes.delete(id); }
      return;
  }
}

// Task.run drives one frame for main or an indirect async call. Unlike a
// group it neither charges a worker nor buffers output.
async function coreRun(ctx, span) {
  const task = ctx.task;
  const [job] = task.jobs;
  task.jobs = [];
  task.results = [await runJob({ ...ctx, task: newTask(task) }, job, span)];
  return 0n;
}
async function coreHandle(ctx, op, span, job, handler) {
  const task = newTask(ctx.task);
  task.$handlers = { op, active: true, handler, next: task.$handlers ?? null };
  return runJob({ ...ctx, task }, job, span);
}

// Core coroutines return a frame, never a Promise. A blocking operation
// returns -2 once and consumes its answer on the retry edge (ADR 0351).
// Keep that answer on the task, shared by nested awaits, private to a job.
async function corePoll(ctx, poll, frame, mode, span) {
  // A task boundary is a call site for the Core trap backtrace.
  ctx = { ...ctx, call: span };
  const task = ctx.task;
  for (;;) {
    frame = await poll(ctx, frame, mode);
    if (frame.tag === "Done") return frame.fields[0];
    try {
      task.answer = await task.pending;
      check(ctx, span);
    } catch (e) {
      // Resume in cancellation mode to unwind the suspended frame.
      await poll(cleaning(ctx), frame, -1n);
      throw e;
    } finally {
      task.pending = undefined;
    }
    mode = 0n;
  }
}
function coreExport(poll, span) {
  return (ctx, ...args) => corePoll(ctx, poll.$task ?? poll, variant("Start", args, span), 0n, span);
}
async function coreGroup(ctx, span, kind, limit) {
  const task = ctx.task, jobs = task.jobs ?? [];
  task.jobs = [];
  if (kind === 1n) {
    const [index, value] = (await join(ctx, jobs, span, true)).fields;
    task.results = [];
    task.results[Number(index)] = value;
    return index;
  }
  if (kind === 2n) {
    // A deadline creates a scope but does not create a task in timeout().
    const result = await timeout({ ...ctx, task: newTask(task) }, limit, jobs[0], span);
    if (result.tag === "Err") { task.error = result.fields[0]; return -1n; }
    task.results = result.fields;
    return 0n;
  }
  if (task.each) {
    const [poll, frame, count, width] = task.each;
    task.each = undefined;
    task.results = await taskAll(ctx, Array.from({ length: Number(count) }, (_, i) => BigInt(i)),
      width, i => [corePoll, [poll, frame, i, span]], span);
  } else {
    const values = jobs.length ? await join(ctx, jobs, span) : [];
    if (kind === 3n || task.batch) {
      const batch = task.batch ??= [];
      for (const value of values) batch.push(value);
      if (kind !== 3n) { task.results = array(batch, span); task.batch = undefined; }
    } else task.results = values;
  }
  return 0n;
}
function coreTask(ctx, span, op, a, b, count, limit) {
  const task = ctx.task;
  switch (op) {
    case "Task.spawn": (task.jobs ??= []).push([corePoll, [a, b, 0n, span]]); return;
    case "Task.each": task.each = [a, b, count, limit]; return;
    case "Task.take": return task.results[Number(b)];
    case "Task.results": return task.results;
    case "Task.error": return task.error;
  }
  if (task.answer !== undefined) {
    const status = task.answer;
    task.answer = undefined;
    return status;
  }
  if (a === 3n) {
    if (b < 1n || b > 32n) fail(span, "SHK-R005", "Task.all limit must be 1..32");
    if ((task.jobs?.length ?? 0) < Number(b)) return 0n;
  }
  task.pending = coreGroup(ctx, span, a, b);
  return -2n;
}

const depth = Symbol("depth");
function aggregate(value, parts, span, levels = 1) {
  let max = 0;
  for (const part of parts) max = Math.max(max, part?.[depth] ?? 0);
  if (max + levels > VALUE_LIMIT) fail(span, "SHK-R005", "value depth limit exceeded");
  value[depth] = max + levels;
  return value;
}
// Search alternates between a haystack and a needle, often both short.
// Cache the ASCII test as well as the encoding. Never expose cached bytes
// to a mutable dense buffer.
const UTF8_ENC = new TextEncoder();
const UTF8_DEC = new TextDecoder("utf-8", { ignoreBOM: true });
const UTF8_FATAL = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const utf8Texts = [];
function utf8Info(s) {
  const hit = recall(utf8Texts, s);
  if (hit) return hit.value;
  return remember(utf8Texts, s, { ascii: !/[^\x00-\x7f]/u.test(s), bytes: null });
}
function utf8Bytes(s) {
  const info = utf8Info(s);
  return info.bytes ??= UTF8_ENC.encode(s);
}
function strByte(s, index) {
  const i = Number(index), info = utf8Info(s);
  const byte = info.ascii
    ? (Number.isInteger(i) && i >= 0 && i < s.length ? s.charCodeAt(i) : undefined)
    : (info.bytes ??= UTF8_ENC.encode(s))[i];
  // The original BigInt conversion traps on an out-of-bounds byte.
  return byte === undefined ? BigInt(byte) : byte;
}
// Bound the result before allocating it. Empty patterns split on Unicode
// scalar boundaries in Shiki, and replacement dollars are always literal.
function shortReplace(s, from, to) {
  if (from.length && 3 * (s.length + Math.floor(s.length / from.length) * to.length) <= mappedLimit)
    return s.replaceAll(from, () => to);
}
function roundAway(x) {
  const integral = Math.trunc(x);
  return Math.abs(x - integral) >= 0.5 ? integral + Math.sign(x) : integral;
}
function floatMin(x, y) { return Number.isNaN(x) || y < x ? y : x; }
function floatMax(x, y) { return Number.isNaN(x) || y > x ? y : x; }
// Synchronous scalar operations for the numeric Core prelude.
function numericOp(ctx, name, args, span) {
  const [a, b] = args;
  const op = name.split(".")[1];
  switch (name) {
    case "value.eq": return equal(a, b);
    case "value.cmp": return BigInt(compare(a, b, ctx, span));
    case "value.key": return BigInt(Math.sign(keyCompare(a, b)));
    case "value.text": return display(a);
    case "value.nests": return (a?.[depth] ?? 0) < VALUE_LIMIT;
    case "trap.text": {
      const m = /^(SHK-R[0-9]{3}) (.*)$/s.exec(a);
      return fail(span, m?.[1] ?? "SHK-R001", m?.[2] ?? a);
    }
    case "str.byte": return BigInt(strByte(a, b));
    case "str.bytes": return UTF8_FATAL
      .decode(utf8Bytes(a).subarray(Number(b), Number(args[2])));
    case "str.from_bytes": return UTF8_FATAL
      .decode(Uint8Array.from(a, Number));
    case "str.upper": return mapCase(a, "to_upper", span);
    case "str.lower": return mapCase(a, "to_lower", span);
    case "char.code": return BigInt(a.codePointAt(0));
    case "char.from": return String.fromCodePoint(Number(a));
    case "char.is_whitespace": return /\p{White_Space}/u.test(a);
    case "int.popcnt": return BigInt(BigInt.asUintN(64, a).toString(2).replaceAll("0", "").length);
    case "int.wrapping_add": return BigInt.asIntN(64, a + b);
    case "int.wrapping_sub": return BigInt.asIntN(64, a - b);
    case "int.wrapping_mul": return BigInt.asIntN(64, a * b);
    case "int.ushr": return BigInt.asIntN(64, BigInt.asUintN(64, a) >> b);
    case "int.umulhi": return BigInt.asIntN(64, (BigInt.asUintN(64, a) * BigInt.asUintN(64, b)) >> 64n);
    case "int.udiv": return BigInt.asIntN(64, BigInt.asUintN(64, a) / BigInt.asUintN(64, b));
    case "int.urem": return BigInt.asIntN(64, BigInt.asUintN(64, a) % BigInt.asUintN(64, b));
    case "int.to_f64": return Number(a);
    case "int.unsigned_text": return BigInt.asUintN(64, a).toString();
    case "f64.parses": return method(ctx, a, "to_f64", [], 0, span).tag === "Some";
    // string_to_f64 has already checked the decimal syntax and range.
    case "f64.parse": return Number(a);
    case "f64.from_bits": return floatFromBits(a);
    case "f64.bits": return BigInt.asIntN(64, floatBits(a));
    case "f64.text": return numberText(a);
    case "f64.fixed": return Number.isFinite(a) ? fixed(a, b) : numberText(a);
    case "f64.exp_fixed": return Number.isFinite(a) ? scientificText(a, Number(b), "e") : numberText(a);
    case "f64.exp_text":
      return Number.isFinite(a)
        ? (Object.is(a, -0) ? "-0e0" : a.toExponential().replace("e+", "e"))
        : numberText(a);
    case "f64.to_f32": return Math.fround(a);
    case "f64.to_f16": return rounded("F16", a);
    case "f64.to_bf16": return rounded("BF16", a);
    // The Core prelude checks the range and wraps the truncated Int in Some.
    case "f64.to_int": return BigInt(Math.trunc(a));
    case "f64.neg": return negate(a, 0, span);
    case "f64.add": case "f64.sub": case "f64.mul": case "f64.div": case "f64.rem":
      return binary(a, {add:"+", sub:"-", mul:"*", div:"/", rem:"%"}[op], b, 0, span);
    default:
      if (name.startsWith("char.")) return charMethod(a, op, args.slice(1), span);
      return method(ctx, a, op, args.slice(1), 0, span);
  }
}
const numericLanes = Symbol("numeric lanes");
// Keep the Array protocol for general consumers. Indexed Core operations
// share this storage with the proxy, including after growth or widening.
const laneStorage = new WeakMap();
function laneRead({ lanes, width }, i) {
  // @with makeComplex
  if (width !== 1) return makeComplex(lanes[2 * i], lanes[2 * i + 1], undefined);
  return lanes[i];
}
function laneWrite(data, i, v) {
  const { width, target } = data;
  let lanes = data.lanes;
  const at = i * width;
  // Keep the exact payload if a previously narrow array acquires its
  // first wider scalar.
  if (width === 1 && lanes instanceof Float32Array && !fitsBinary32(v))
    lanes = data.lanes = new Float64Array(lanes);
  if (at + width > lanes.length) {
    const grown = new lanes.constructor(Math.max(8, lanes.length * 2, at + width));
    grown.set(lanes);
    lanes = data.lanes = grown;
  }
  if (width === 1) lanes[at] = v;
  else { lanes[at] = v.re; lanes[at + 1] = v.im; }
  if (i >= target.length) target.length = i + 1;
}
function laneArray(lanes, width, size) {
  const target = new Array(size);
  target[depth] = 1;
  const data = { target, lanes, width };
  const index = k => typeof k === "string" && String(k >>> 0) === k && k !== "4294967295";
  const proxy = new Proxy(target, {
    has(a, k) { return index(k) ? +k < a.length : k in a; },
    get(a, k) {
      if (k === numericLanes) return data;
      if (k === "slice") return (start = 0, end = a.length) => {
        const bound = x => x < 0 ? Math.max(0, a.length + x) : Math.min(x, a.length);
        const lo = bound(start), hi = Math.max(lo, bound(end));
        return laneArray(data.lanes.slice(width * lo, width * hi), width, hi - lo);
      };
      if (!index(k)) return a[k];
      if (+k >= a.length) return undefined;
      return laneRead(data, +k);
    },
    set(a, k, v) {
      if (!index(k)) a[k] = v;
      else laneWrite(data, +k, v);
      return true;
    }
  });
  laneStorage.set(proxy, data);
  return proxy;
}
function fitsBinary32(x) { return typeof x === "number" && Object.is(x, Math.fround(x)); }
function f32Array(xs) { return laneArray(Float32Array.from(xs), 1, xs.length); }
function array(values, span) {
  // Tensor.data(), views and linear algebra cross into a mutable array.
  if (values instanceof Float64Array) return laneArray(values.slice(), 1, values.length);
  if (values[numericLanes]) return values;
  if (typeof values[0] === "number" && values.every(x => typeof x === "number")) {
    return values.every(fitsBinary32) ? f32Array(values) : laneArray(Float64Array.from(values), 1, values.length);
  }
  // @with makeComplex
  if (values[0]?.complex && values[0].unit === undefined &&
      values.every(x => x?.complex && x.unit === undefined)) {
    const lanes = new Float64Array(2 * values.length);
    for (let i = 0; i < values.length; ++i) {
      lanes[2 * i] = values[i].re;
      lanes[2 * i + 1] = values[i].im;
    }
    return laneArray(lanes, 2, values.length);
  }
  return aggregate(values, values, span);
}
// `[x, ..a, ..b]` (ADR 0359): add up the lengths, then allocate the result
// once. The parts are never an array of arrays, so the result is as deep as
// its deepest part.
const MAX_ARRAY = 4294967295;
function flattenArrays(parts, span, owned = false) {
  let total = 0, only, width = 1, narrow = true, numeric = true;
  for (const part of parts) {
    if (!part.length) continue;
    total += part.length;
    const lanes = part[numericLanes];
    if (lanes) {
      if (only === undefined) width = lanes.width;
      numeric &&= lanes.width === width;
      narrow &&= lanes.lanes instanceof Float32Array;
    } else numeric = false;
    only = part;
  }
  if (total > MAX_ARRAY) fail(span, "SHK-R005", "array length limit exceeded");
  // A plain prefix already knows its depth. Copy it even for an empty
  // suffix if shared, since Core may update the result in place. Never
  // append to the buffer we're iterating for self-concat.
  if (parts.length === 2 && parts[0].length && plainArray(parts[0]) && !parts[0][numericLanes]) {
    const a = owned && parts[0] !== parts[1] ? parts[0] : coreBuffer(parts[0]);
    for (const item of parts[1]) corePush(a, item, span, true);
    return a;
  }
  let at = 0;
  if (total && numeric) {
    const out = new (narrow ? Float32Array : Float64Array)(total * width);
    for (const part of parts) {
      if (!part.length) continue;
      out.set(part[numericLanes].lanes.subarray(0, part.length * width), at);
      at += part.length * width;
    }
    return laneArray(out, width, total);
  }
  const out = new Array(total);
  for (const part of parts) {
    for (let i = 0; i < part.length; i++) out[at++] = part[i];
  }
  return array(out, span);
}
// `Map.from(pairs)` and `Set.from(items)`: the later of two equal keys wins
// (ADR 0208).
function mapFromPairs(pairs, span) {
  const result = new Map();
  for (const item of pairs) result.set(keyOf(item.fields[0]), item.fields[1]);
  return aggregate(result, result.values(), span);
}
function setFromItems(items, span) { return aggregate(new Set(items.map(keyOf)), [], span); }
// The uses of array consts, each built on first evaluation (ADR 0168).
const constantArrays = [];
// `values.reachable(links, roots)`: the values reachable from the roots, in
// their original order, with the checks and messages of graph.rs.
function reachable(values, links, roots, span) {
  const err = message => variant("Err", [message], span);
  if (values.length !== links.length) return err("expected one adjacency list per value");
  if (values.length > 65536) return err("graph node limit exceeded");
  const index = id => id >= 0n && id < BigInt(values.length) ? Number(id) : undefined;
  const edges = [];
  let remaining = 262144;
  for (const row of links) {
    remaining -= row.length;
    if (remaining < 0) return err("graph edge limit exceeded");
    const targets = [];
    for (const id of row) {
      const i = index(id);
      if (i === undefined) return err("graph index out of range");
      targets.push(i);
    }
    edges.push(targets);
  }
  if (roots.length > 65536) return err("graph root limit exceeded");
  const live = new Array(values.length).fill(false), work = [];
  for (const id of roots) {
    const i = index(id);
    if (i === undefined) return err("graph index out of range");
    if (!live[i]) { live[i] = true; work.push(i); }
  }
  while (work.length) {
    for (const i of edges[work.pop()]) if (!live[i]) { live[i] = true; work.push(i); }
  }
  return variant("Ok", [array(values.filter((_, i) => live[i]), span)], span);
}
// Raise the depth of `value` after storing `part` in it (see aggregate).
function deepen(value, part, span) {
  const d = part?.[depth] ?? 0;
  if (d >= VALUE_LIMIT) fail(span, "SHK-R005", "value depth limit exceeded");
  if (d + 1 > value[depth]) value[depth] = d + 1;
  return value;
}

// In-place updates of `let mut` locals. A container is marked owned only
// when an update below copied it into the variable that holds it, so no other
// variable, field or snapshot can see it. Every other read of a `let mut`
// local goes through share(), which drops the mark: the next update copies
// again, as the interpreter does when the reference count exceeds one.
const OWNED = Symbol("owned");
// A record, tuple or variant built from a marked part is marked too: its
// marked parts are reachable only through it (ADR 0171). Sharing it
// shares those parts.
function share(v) {
  if (v !== null && typeof v === "object" && v[OWNED]) {
    v[OWNED] = false;
    const parts = v.fields;
    if (Array.isArray(parts)) for (const part of parts) share(part);
    else if (parts !== undefined && v.name !== undefined) for (const key in parts) share(parts[key]);
  }
  return v;
}
function claim(v, parts) {
  for (const part of parts) if (part !== null && typeof part === "object" && part[OWNED]) { v[OWNED] = true; break; }
  return v;
}
// A `fold` or `Cell.update` callback that only updates its first parameter
// in tail position or returns it (ADR 0158). The runtime is the sole holder
// of the container it passes, so an owned one stays owned across calls; the
// lowering marks only closure literals written as that argument.
const CONSUMES = Symbol("consumes");
function consuming(f) { f[CONSUMES] = true; return f; }
function plainArray(v) { return Array.isArray(v) && !v.soa && v.enumMap === undefined && !v.queue; }
function own(v, copy, span) {
  if (v[OWNED]) return v;
  const fresh = aggregate(copy(v), [], span);
  fresh[depth] = v[depth] ?? fresh[depth];
  fresh[OWNED] = true;
  return fresh;
}
function ownedMethod(ctx, v, op, args, span) {
  const [a, b] = args;
  if (v.soa && op === "push") return soaPush(v, a, span, true);
  if (plainArray(v) && (op === "push" || op === "concat" || op === "extend")) {
    v = own(v, x => x.slice(), span);
    if (op === "push" && !v.length && typeof a === "number") {
      v = laneArray(new Float32Array(4), 1, 0);
      v[OWNED] = true;
    }
    if (op === "push" && !v.length && a?.complex && a.unit === undefined) {
      v = laneArray(new Float64Array(8), 2, 0);
      v[OWNED] = true;
    }
    if (op === "push") { v.push(a); return deepen(v, a, span); }
    for (const item of a === v ? a.slice() : a) { v.push(item); deepen(v, item, span); }
    return v;
  }
  if (plainArray(v) && (op === "insert" && args.length === 2 || op === "remove_at" || op === "swap" || op === "set"))
    return arrayUpdate(own(v, x => x.slice(), span), op, args, span);
  if (v instanceof Map && (op === "insert" && args.length === 2 || op === "remove")) {
    v = own(v, x => new Map(x), span);
    const key = keyOf(a);
    if (op === "remove") { forgetKey(v, key); v.delete(key); }
    else { rememberKey(v, key); v.set(key, b); deepen(v, b, span); }
    return v;
  }
  // `m = m.update(k, f)` and `m = m.upsert(k, v, f)` (ADR 0127): the
  // callback sees the old value before the map changes.
  if (v instanceof Map && (op === "update" && args.length === 2 || op === "upsert" && args.length === 3)) {
    const key = keyOf(a), f = op === "update" ? b : args[2];
    if (!v.has(key) && op === "update") return v;
    const value = v.has(key) ? invoke(ctx, f, span, v.get(key)) : b;
    v = own(v, x => new Map(x), span);
    rememberKey(v, key);
    v.set(key, value);
    return deepen(v, value, span);
  }
  if (v instanceof Set && (op === "insert" || op === "remove")) {
    v = own(v, x => new Set(x), span);
    const key = keyOf(a);
    if (op === "remove") { forgetKey(v, key); v.delete(key); }
    else { rememberKey(v, key); v.add(key); deepen(v, key, span); }
    return v;
  }
  return method(ctx, v, op, args, 0, span);
}
// `let (x, rest) = xs.pop().unwrap()` followed by `xs = rest` (ADR 0127):
// the lowering proves that nothing else reads `rest` or the old `xs`, so an
// owned array gives up its last element in place.
function popOwned(v, span) {
  if (v.soa) return v.len ? variant("Some", [variant("@tuple", soaPop(v, span, true), span)], span)
    : variant("None", [], span);
  if (!plainArray(v)) return method(hookRoot, v, "pop", [], 0, span);
  if (!v.length) return variant("None", [], span);
  v = own(v, x => x.slice(), span);
  const last = v.pop();
  return variant("Some", [variant("@tuple", [last, v], span)], span);
}
// The sorted keys of a Map or Set, cached on it (ADR 0127). Only in-place
// updates of an owned collection change one; they keep the cache in order.
const SORTED = Symbol("sorted");
function sortedKeys(v) {
  let cache = v[SORTED];
  if (cache === undefined) {
    cache = v[SORTED] = { keys: [...v.keys()].sort(keyCompare), start: 0 };
  } else if (cache.start > 32 && cache.start * 2 > cache.keys.length) {
    cache.keys = cache.keys.slice(cache.start);
    cache.start = 0;
  }
  return cache;
}
// The position of `key` in the cache, or where it belongs.
function keySlot(cache, key) {
  let lo = cache.start, hi = cache.keys.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (keyCompare(cache.keys[mid], key) < 0) lo = mid + 1; else hi = mid;
  }
  return lo;
}
function rememberKey(v, key) {
  const cache = v[SORTED];
  if (cache === undefined || v.has(key)) return;
  const keys = cache.keys;
  if (keys.length === cache.start || keyCompare(keys[keys.length - 1], key) < 0) keys.push(key);
  else keys.splice(keySlot(cache, key), 0, key);
}
function forgetKey(v, key) {
  const cache = v[SORTED];
  if (cache === undefined || !v.has(key)) return;
  const keys = cache.keys;
  if (keys[cache.start] === key) cache.start++;
  else if (keys[keys.length - 1] === key) keys.pop();
  else {
    const at = keySlot(cache, key);
    if (keys[at] === key) keys.splice(at, 1); else v[SORTED] = undefined;
  }
}
function replaceOwned(values, index, value, span) {
  if (values.soa) return soaSetRow(values, index, value, span, true);
  if (!plainArray(values)) return replace(values, index, value, span);
  at(values, index, span);
  values = own(values, x => x.slice(), span);
  values[slot(values, index)] = value;
  return deepen(values, value, span);
}
function assignPlaceOwned(value, path, item, span) {
  if (path.length === 0) return item;
  if (value.soa && path.length === 1 && typeof path[0] !== "string")
    return soaSetRow(value, path[0][0], item, path[0][1], true);
  if (value.soa) return assignPlace(value, path, item, span);
  if (typeof path[0] === "string") {
    const [step, rest] = [path[0], path.slice(1)];
    if (value.tag !== undefined) {
      const idx = Number(step);
      const inner = assignPlaceOwned(value.fields[idx], rest, item, span);
      if (value[OWNED]) {
        value.fields[idx] = inner;
        return deepen(value, inner, span);
      }
      const fields = value.fields.slice();
      fields[idx] = inner;
      const fresh = variant(value.tag, fields, span, value.names, value.ordinal);
      fresh[OWNED] = true;
      return fresh;
    }
    const inner = assignPlaceOwned(value.fields[step], rest, item, span);
    if (value[OWNED]) {
      value.fields[step] = inner;
      return deepen(value, inner, span);
    }
    const fresh = record(value.name, { ...value.fields, [step]: inner }, span);
    fresh[OWNED] = true;
    return fresh;
  }
  if (!plainArray(value)) return assignPlace(value, path, item, span);
  const [[index, site], rest] = [path[0], path.slice(1)];
  const inner = assignPlace(at(value, index, site), rest, item, span);
  value = own(value, x => x.slice(), span);
  value[slot(value, index)] = inner;
  return deepen(value, inner, span);
}
function ownedPlaceMethod(ctx, value, path, op, args, span) {
  if (path.length === 0) return ownedMethod(ctx, value, op, args, span);
  if (value.soa) return assignPlace(value, path, method(ctx, readPlace(value, path), op, args, 0, span), span);
  const [step, rest] = [path[0], path.slice(1)];
  if (value.tag !== undefined) {
    const idx = Number(step);
    const updated = ownedPlaceMethod(ctx, value.fields[idx], rest, op, args, span);
    if (value[OWNED]) {
      value.fields[idx] = updated;
      return deepen(value, updated, span);
    }
    const fields = value.fields.slice();
    fields[idx] = updated;
    const fresh = variant(value.tag, fields, span, value.names, value.ordinal);
    fresh[OWNED] = true;
    return fresh;
  }
  const updated = ownedPlaceMethod(ctx, value.fields[step], rest, op, args, span);
  if (value[OWNED]) {
    value.fields[step] = updated;
    return deepen(value, updated, span);
  }
  const fresh = record(value.name, { ...value.fields, [step]: updated }, span);
  fresh[OWNED] = true;
  return fresh;
}
function record(name, fields, span) {
  if (name === "<prelude>::WgIter" || name === "std::wasmgc_prelude::WgIter")
    return claim({ name, fields, [depth]: fields.run[depth] }, [fields.run, fields.state]);
  if (name === "<prelude>::WgEnumMap")
    return claim({ name, fields, [depth]: fields.items[depth] }, [fields.keys, fields.items]);
  const parts = Object.values(fields);
  return claim(aggregate({ name, fields }, parts, span), parts);
}
function fieldOrder(value) {
  return value.names.map((_, i) => i).sort((a, b) => compare(value.names[a], value.names[b]));
}
function variant(tag, fields, span, names, ordinal) {
  // Tree shape and the prelude's fallible return wrapper are private.
  // Only the enclosing Map, Set or heap adds a layer to its payloads.
  if (/^(?:<prelude>|std::wasmgc_prelude)::Wg(?:Node|Empty|Ok)$/.test(tag))
    return claim(aggregate({ tag, fields, ordinal }, fields, span, 0), fields);
  // Braun branches cache payload depth. Only the deque adds a level.
  if (tag === "<prelude>::WgBranch" || tag === "std::wasmgc_prelude::WgBranch" ||
      tag === "<prelude>::WgTip" || tag === "std::wasmgc_prelude::WgTip") {
    const d = Math.max(fields[0]?.[depth] ?? 0, fields[2]?.[depth] ?? 0, fields[3]?.[depth] ?? 0);
    return claim({ tag, fields, [depth]: d }, fields);
  }
  return claim(aggregate(names ? { tag, fields, names } : { tag, fields, ordinal }, fields, span, names ? 2 : 1), fields);
}
// Range and slice patterns (ADR 0118). A Char compares by code point.
function within(value, lo, hi, inclusive) {
  const key = (x) => (typeof x === "string" ? x.codePointAt(0) : x);
  const k = key(value);
  return k >= key(lo) && (inclusive ? k <= key(hi) : k < key(hi));
}
function middle(values, before, after, span) {
  return array(values.slice(before, values.length - after), span);
}
function enumSet(name, variants, bits, span) { return aggregate({ enumSet: name, variants, bits }, [], span); }
function enumSetAll(name, variants, span) {
  return enumSet(name, variants, variants.length ? (1n << BigInt(variants.length)) - 1n : 0n, span);
}
function enumSetSingle(name, variants, item, span) {
  return enumSet(name, variants, 1n << BigInt(variants.indexOf(item.tag)), span);
}
function enumSetFromArray(name, variants, items, span) {
  let bits = 0n;
  for (const item of items) bits |= 1n << BigInt(variants.indexOf(item.tag));
  return enumSet(name, variants, bits, span);
}
function enumSetItems(s, span) {
  const out = [];
  for (let i = 0; i < s.variants.length; i++) {
    if ((s.bits >> BigInt(i)) & 1n) out.push(variant(s.variants[i], [], span));
  }
  return out;
}
function enumSetLen(bits) {
  let n = 0n;
  for (let b = bits; b !== 0n; b &= b - 1n) n++;
  return n;
}
function enumMap(name, variants, values, span) {
  return aggregate({ enumMap: name, variants, values }, values, span);
}
function enumMapFilled(name, variants, value, span) {
  return enumMap(name, variants, Array(variants.length).fill(value), span);
}
function enumMapFromFn(ctx, name, variants, fn, span) {
  const values = variants.map(tag => invoke(ctx, fn, span, variant(tag, [], span)));
  return enumMap(name, variants, values, span);
}
// The array position of an Int index (a BigInt, or a number in emitted
// arithmetic, ADR 0126), or -1 when it is out of bounds.
function slot(values, index) {
  const i = typeof index === "number" ? index : index >= 0n && index < 4294967296n ? Number(index) : -1;
  return Number.isInteger(i) && i >= 0 && i < values.length ? i : -1;
}
function checkedSlot(values, index, span) {
  const i = slot(values, index);
  if (i < 0) fail(span, "SHK-R007", "index " + index + " out of bounds for length " + values.length);
  return i;
}
function at(values, index, span) {
  const data = laneStorage.get(values);
  if (data) return laneRead(data, checkedSlot(data.target, index, span));
  if (values.enumMap !== undefined) return values.values[values.variants.indexOf(index.tag)];
  if (values.soa) return soaRow(values, soaBounds(values, index, span), span);
  return values[checkedSlot(values, index, span)];
}
function replace(values, index, value, span) {
  // @with enumMap
  if (values.enumMap !== undefined) {
    const idx = values.variants.indexOf(index.tag);
    const copy = values.values.slice();
    copy[idx] = value;
    return enumMap(values.enumMap, values.variants, copy, span);
  }
  // @with soaValue
  if (values.soa) return soaSetRow(values, index, value, span);
  at(values, index, span);
  const copy = values.slice();
  copy[slot(values, index)] = value;
  return array(copy, span);
}
// The emitter tracks ownership per growth web, independently of the
// legacy OWNED flag. A shared read costs nothing until the next write.
function coreBuffer(a) {
  const copy = a.slice();
  copy[depth] = a[depth];
  return copy;
}
// Count child depths only when replacing a deepest child by a shallower
// one. Each private buffer is scanned at most once, and its exact maximum
// remains available to aggregate() and value.nests after every write.
const depthCounts = new WeakMap();
function countDepths(a) {
  const counts = new Map();
  for (const item of a) {
    const d = item?.[depth] ?? 0;
    counts.set(d, (counts.get(d) ?? 0) + 1);
  }
  depthCounts.set(a, counts);
  return counts;
}
// The same persistent AVL nodes as the Core prelude. Only Int keys take
// this path. All other key orders, including floats, use the Core body.
function intTreePut(t, key, value, span) {
  const height = t => t.fields[0] ?? 0n, size = t => t.fields[1] ?? 0n;
  const node = (k, v, l, r) => variant("<prelude>::WgNode",
    [(height(l) > height(r) ? height(l) : height(r)) + 1n, size(l) + size(r) + 1n, k, v, l, r], span);
  function put(t) {
    if (!t.fields.length) return node(key, value, t, t);
    let [, , k, v, l, r] = t.fields;
    if (key === k) return node(k, value, l, r);
    if (key < k) l = put(l);
    else r = put(r);
    if (height(l) > height(r) + 1n) {
      const [, , x, y, a, b] = l.fields;
      if (height(a) >= height(b)) return node(x, y, a, node(k, v, b, r));
      const [, , m, n, c, d] = b.fields;
      return node(m, n, node(x, y, a, c), node(k, v, d, r));
    }
    if (height(r) > height(l) + 1n) {
      const [, , x, y, a, b] = r.fields;
      if (height(b) >= height(a)) return node(x, y, node(k, v, l, a), b);
      const [, , m, n, c, d] = a.fields;
      return node(m, n, node(k, v, l, c), node(x, y, d, b));
    }
    return node(k, v, l, r);
  }
  return put(t);
}
function intTreeGet(t, key, span) {
  while (t.fields.length) {
    const [, , k, v, l, r] = t.fields;
    if (key === k) return variant("Some", [v], span);
    t = key < k ? l : r;
  }
  return variant("None", [], span);
}

function coreAxpy(a, k, b, span) {
  const n = a.length;
  if (n !== b.length)
    return variant("<prelude>::WgFail", ["SHK-R007 array lengths differ: " + n + " and " + b.length], span);
  const x = laneStorage.get(a)?.lanes ?? a, y = laneStorage.get(b)?.lanes ?? b;
  const out = new Float64Array(n);
  for (let i = 0; i < n; i++) out[i] = x[i] + k * y[i];
  return variant("<prelude>::WgOk", [laneArray(out, 1, n)], span);
}

const hexDigits = "0123456789abcdef";
const hexPairs = [], hexValues = new Int8Array(128).fill(-1);
for (let i = 0; i < 256; i++) hexPairs.push(hexDigits[i >> 4] + hexDigits[i & 15]);
for (let i = 0; i < 16; i++) {
  hexValues[hexDigits.charCodeAt(i)] = i;
  hexValues[hexDigits[i].toUpperCase().charCodeAt(0)] = i;
}
function coreHex(input, span) {
  const error = message => variant("Err", [message], span);
  const limit = 16 << 20;
  if (typeof input === "string") {
    if (input.length > 2 * limit || input.length > 2 * limit / 3 && textSize(input) > 2 * limit)
      return error("byte limit exceeded");
    if (input.length % 2) return error("invalid hex");
    const out = new Array(input.length / 2);
    for (let i = 0; i < out.length; ++i) {
      const a = hexValues[input.charCodeAt(i * 2)], b = hexValues[input.charCodeAt(i * 2 + 1)];
      if (!(a >= 0 && b >= 0)) return error("invalid hex");
      out[i] = BigInt(a * 16 + b);
    }
    return variant("Ok", [array(out, span)], span);
  }
  if (input.length > limit) return error("byte limit exceeded");
  let text = "";
  for (let i = 0; i < input.length; i++) {
    const x = Number(input[i]);
    if (x < 0 || x > 255) return error("byte outside 0..255");
    text += hexPairs[x];
  }
  return variant("Ok", [text], span);
}

function corePush(a, value, span, owned) {
  // The first element selects ordinary storage or typed numeric lanes.
  if (!a.length || !plainArray(a)) return array([...a, value], span);
  if (!owned) a = coreBuffer(a);
  deepen(a, value, span);
  const counts = depthCounts.get(a);
  if (counts) {
    const d = value?.[depth] ?? 0;
    counts.set(d, (counts.get(d) ?? 0) + 1);
  }
  a.push(value);
  return a;
}
function coreUpdate(a, index, value, span, owned) {
  const data = laneStorage.get(a);
  // A tracked scalar needs ordinary storage, even if the initial matrix
  // contained only zeros. A typed array write would discard its derivative.
  if (data?.width === 1 && typeof value !== "number") return replace(Array.from(a), index, value, span);
  if (!data && !plainArray(a)) return replace(a, index, value, span);
  const i = checkedSlot(data ? data.target : a, index, span);
  if (!owned) a = coreBuffer(a);
  if (data) {
    laneWrite(owned ? data : laneStorage.get(a), i, value);
    return a;
  }
  const previous = a[i]?.[depth] ?? 0;
  const next = value?.[depth] ?? 0;
  if (previous !== next) {
    deepen(a, value, span);
    let counts = depthCounts.get(a);
    if (!counts && previous + 1 === a[depth] && next < previous) counts = countDepths(a);
    if (counts) {
      counts.set(next, (counts.get(next) ?? 0) + 1);
      counts.set(previous, counts.get(previous) - 1);
      while (!counts.get(a[depth] - 1)) a[depth]--;
    }
  }
  a[i] = value;
  return a;
}
// Core without the Stage 2 optimizer has no growth webs. A write tags its
// result with the activation that owns it. The tag is an empty object, unique
// to the activation: a returned array keeps it, and must not keep the
// registers. disown() drops the tag before the array gets a second holder.
// Without a frame, a write copies and leaves no owner.
const FRAME = Symbol("frame");
function inFrame(a, frame) {
  if (Array.isArray(a)) a[FRAME] = frame;
  return a;
}
function framePush(a, value, span, frame) {
  return inFrame(corePush(a, value, span, frame !== undefined && a[FRAME] === frame), frame);
}
function frameUpdate(a, index, value, span, frame) {
  return inFrame(coreUpdate(a, index, value, span, frame !== undefined && a[FRAME] === frame), frame);
}
function disown(a) { if (a[FRAME] !== undefined) a[FRAME] = undefined; }
// Ordered keys (ADR 0091): sortable() turns a tuple into an array of its
// fields and std.order.Reverse into a Descending wrapper.
class Descending { constructor(key) { this.key = key; } }
// A path is a list of field names and [index, site] pairs.
function readPlace(value, path) {
  for (const step of path)
    value = typeof step === "string" ? (value.soa ? soaColumn(value, step) : value.fields[step]) : at(value, step[0], step[1]);
  return value;
}
// Copy every container on the path: aliases and snapshots never change.
function assignPlace(value, path, item, span) {
  if (path.length === 0) return item;
  if (value.soa) return soaAssign(value, path, item, span);
  const [step, rest] = [path[0], path.slice(1)];
  if (typeof step === "string") {
    if (value.tag !== undefined) {
      // `t.0 = v` on a tuple (#216).
      const fields = value.fields.slice();
      fields[Number(step)] = assignPlace(fields[Number(step)], rest, item, span);
      return variant(value.tag, fields, span, value.names, value.ordinal);
    }
    return record(value.name, { ...value.fields, [step]: assignPlace(value.fields[step], rest, item, span) }, span);
  }
  if (value.enumMap !== undefined) {
    const idx = value.variants.indexOf(step[0].tag);
    const inner = assignPlace(value.values[idx], rest, item, span);
    const copy = value.values.slice();
    copy[idx] = inner;
    return enumMap(value.enumMap, value.variants, copy, span);
  }
  const inner = assignPlace(at(value, step[0], step[1]), rest, item, span);
  const copy = value.slice();
  copy[slot(value, step[0])] = inner;
  return array(copy, span);
}
function updateRecord(base, fields, span) { return record(base.name, { ...base.fields, ...fields }, span); }
// An immutable Array[Int] view. Array methods use HasProperty as well
// as Get. Keep the target empty so even a large view allocates no slots.
// The normal update path slices the view into a fresh writable array.
function byteArrayView(bytes) {
  const index = key => typeof key === "string" && /^(0|[1-9][0-9]*)$/.test(key) && Number(key) < bytes.length;
  return new Proxy([], {
    get(target, key, receiver) {
      if (key === "length") return bytes.length;
      if (key === depth) return 1;
      if (index(key)) return BigInt(bytes[key]);
      return Reflect.get(target, key, receiver);
    },
    has(target, key) { return index(key) || Reflect.has(target, key); },
  });
}
// ADR 0342. A builder owns the suffix after the last published prefix.
// A saved prefix can be extended independently of its descendants.
function denseBytes(op, [a, b, c], span) {
  switch (op) {
    case "value.eq": return equal(a, b);
    case "value.cmp": {
      if (a?.fields?.raw instanceof Uint8Array) {
        const x = a.fields.raw, y = b.fields.raw;
        for (let i = 0; i < Math.min(x.length, y.length); i++)
          if (x[i] !== y[i]) return x[i] < y[i] ? -1n : 1n;
        return BigInt(Math.sign(x.length - y.length));
      }
      // Ordered tuple operators use a partial order. Preserve an
      // unordered result through norm() until the comparison with zero.
      const order = a?.tag === "@tuple" ? partialCompare(a, b) : compare(a, b);
      return Number.isNaN(order) ? NaN : BigInt(Math.sign(order));
    }
    case "value.key": return BigInt(Math.sign(keyCompare(a, b)));
    case "value.text": return display(a);
    case "value.nests": return (a?.[depth] ?? 0) < VALUE_LIMIT;
    case "trap.text": {
      const m = /^(SHK-R[0-9]{3}) (.*)$/s.exec(a);
      return fail(span, m?.[1] ?? "SHK-R001", m?.[2] ?? a);
    }
    // A leading U+FEFF is part of the text, not a byte order mark.
    case "str.bytes": return utf8Info(a).ascii ? a.slice(Number(b), Number(c))
      : UTF8_DEC.decode(utf8Bytes(a).subarray(Number(b), Number(c)));
    case "str.byte": return BigInt(strByte(a, b));
    case "str.from_bytes": return UTF8_DEC.decode(Uint8Array.from(a, Number));
    case "char.code": return BigInt(a.codePointAt(0));
    case "char.from": return String.fromCodePoint(Number(a));
    case "int.bit_and": return a & b;
    case "int.bit_or": return a | b;
    case "int.bit_xor": return a ^ b;
    case "int.shl": return BigInt.asIntN(64, a << b);
    case "int.shr": return a >> b;
    case "dense.filled": return new Uint8Array(Number(a)).fill(Number(b));
    case "dense.new": return { data: new Uint8Array(Number(a)), end: 0 };
    case "dense.len": return BigInt(a.length);
    case "dense.at": return BigInt((a.data ?? a)[Number(b)]);
    case "dense.slice": return (a.data ?? a).subarray(Number(b), Number(c));
    case "dense.push":
    case "dense.extend": {
      const n = Number(b), push = op === "dense.push";
      const end = n + (push ? 1 : c.length);
      if (n !== a.end || end > a.data.length) {
        const data = new Uint8Array(Math.max(16, n * 2, end));
        data.set(a.data.subarray(0, n));
        a = { data, end: n };
      }
      if (push) a.data[n] = Number(c);
      else a.data.set(c, n);
      a.end = end;
      return a;
    }
    case "dense.utf8": return UTF8_ENC.encode(a);
    case "dense.valid_utf8": {
      try {
        UTF8_FATAL.decode(a);
        return true;
      } catch {
        return false;
      }
    }
    case "dense.text": return UTF8_FATAL.decode(a);
    case "dense.array": return byteArrayView(a);
    case "dense.pack": return Uint8Array.from(a, Number);
    case "dense.exchange": return (isScience(a) ? $science.run ??= $science() : exchangePacket)(a);
    case "dense.formats": return ($formats.run ??= $formats())(a);
    default: throw new Error("unsupported byte operation " + op);
  }
}

function compare(a, b, ctx = hookRoot, span = "0:0:0") {
  // @with ~exact::
  if (a?.name !== undefined && isBigintRecord(a)) return bigintOrder(a, b);
  // Standard Ord (ADR 0104): a source `cmp` orders nominal values.
  if (nominal(a)) return Number(callHook(ctx, a, "@cmp", [b], span));
  if (a?.tag !== undefined && b?.tag !== undefined) {
    if (isReverse(a.tag)) return compare(b.fields[0], a.fields[0], ctx, span);
    const rank = tag => tag === "Some" || tag === "Err" ? 1 : 0;
    return (a.tag === "@tuple" ? 0 : rank(a.tag) - rank(b.tag)) || compare(a.fields, b.fields, ctx, span);
  }
  if (Array.isArray(a)) {
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      const c = compare(a[i], b[i], ctx, span);
      if (c) return c;
    }
    return a.length - b.length;
  }
  if (a instanceof Descending) return compare(b.key, a.key, ctx, span);
  // Callers use only the sign of the result.
  if (typeof a === "string") return textOrder(a, b);
  if (typeof a === "number") return floatOrder(a, b);
  return a < b ? -1 : a > b ? 1 : 0;
}
// Orders of compare(sortable(x), sortable(y)) for arrays of one scalar
// type, with the same signs and without allocating keys: Ints as BigInts,
// strings by code point, F64 by its total order (-0 before +0, every NaN
// last and equal to the others).
function intOrder(x, y) { return x < y ? -1 : x > y ? 1 : 0; }
function floatOrder(x, y) {
  if (x < y) return -1;
  if (x > y) return 1;
  if (x === y) return x !== 0 || Object.is(x, y) ? 0 : Object.is(x, -0) ? -1 : 1;
  const nx = x !== x, ny = y !== y;
  return nx === ny ? 0 : nx ? 1 : -1;
}
// UTF-16 order is code point order except where a surrogate meets a unit
// of U+E000..U+FFFF; move the surrogates above those units.
function textOrder(x, y) {
  const n = Math.min(x.length, y.length);
  for (let i = 0; i < n; i++) {
    let a = x.charCodeAt(i), b = y.charCodeAt(i);
    if (a === b) continue;
    if (a >= 0xd800 && b >= 0xd800) {
      a = a >= 0xe000 ? a - 0x800 : a + 0x2000;
      b = b >= 0xe000 ? b - 0x800 : b + 0x2000;
    }
    return a < b ? -1 : 1;
  }
  return x.length < y.length ? -1 : x.length > y.length ? 1 : 0;
}
// `v.sorted()` or `v.sorted_desc()`: a stably sorted copy, with the fast
// orders above when every element is a plain Int, F64 or String (Char).
function sortedCopy(ctx, v, span, desc = false) {
  const copy = v.slice(), kind = typeof copy[0];
  if (kind === "bigint" || kind === "number" || kind === "string") {
    let i = 1;
    while (i < copy.length && typeof copy[i] === kind) i++;
    if (i === copy.length) {
      const order = kind === "bigint" ? intOrder : kind === "number" ? floatOrder : textOrder;
      return copy.sort(desc ? (x, y) => order(y, x) : order);
    }
  }
  const order = (x, y) => compare(sortable(x), sortable(y), ctx, span);
  return copy.sort(desc ? (x, y) => order(y, x) : order);
}
function equal(a, b) {
  if (a instanceof Uint8Array) return a.length === b.length && a.every((x, i) => x === b[i]);
  if (typeof a !== "object") return a === b;
  // @with makeComplex
  if (a.complex) return Boolean(b.complex) && a.unit === b.unit && a.re === b.re && a.im === b.im;
  // @with construct quantityValue makeComplex "quantity"
  if (a.unit !== undefined) return a.unit === b.unit && a.value === b.value;
  // @with enumSet
  if (a.enumSet !== undefined) return b.enumSet === a.enumSet && a.bits === b.bits;
  // @with enumMap
  if (a.enumMap !== undefined) return b.enumMap === a.enumMap && equal(a.values, b.values);
  // @with emptyQueue
  if (a.queue === "Deque") return b.queue === "Deque" && equal(queueItems(a), queueItems(b));
  // @with soaValue
  if (a.soa) return soaEqual(a, b);
  // @with tensor
  if (a.dtype) return a.dtype === b.dtype && equal(a.shape, b.shape) &&
    a.data.length === b.data.length && a.data.every((x, i) => x === b.data[i]);
  if (a instanceof Map || a instanceof Set) {
    if (a.size !== b.size) return false;
    for (const key of a.keys()) {
      if (!b.has(key) || (a instanceof Map && !equal(a.get(key), b.get(key)))) return false;
    }
    return true;
  }
  if (Array.isArray(a)) return a.length === b.length && a.every((x, i) => equal(x, b[i]));
  if (a instanceof ShikiSlice) return sliceEqual(a, b);
  // WgBraun has one shape per length, so ordinary recursive equality
  // below compares exactly the deque items. Map and Set can differ in shape.
  // @with ~::Wg
  if (a.fields?.root && a.name === b.name && ["Map", "Set", "EnumSet"].includes(CORE_COLLECTIONS.get(a.name))) {
    const x = Array.from(treeNodes(a.fields.root)), y = Array.from(treeNodes(b.fields.root));
    return x.length === y.length && x.every((n, i) => equal(n[2], y[i][2]) && equal(n[3], y[i][3]));
  }
  return a.tag === b.tag && a.name === b.name &&
    Object.keys(a.fields).every(k => equal(a.fields[k], b.fields[k]));
}
// ADR 0083: equal lengths and a one-to-one pairing of equal elements. A
// NaN (or a value containing one) is not equal to itself and pairs with
// nothing. Scalars are counted (+0 and -0 share a key); other values are
// paired with an unused equal partner.
function permutationOf(a, b) {
  if (a.length !== b.length) return false;
  const counts = new Map(), left = [], right = [];
  for (const x of a) {
    if (typeof x === "object") { left.push(x); continue; }
    if (Number.isNaN(x)) return false;
    const key = Object.is(x, -0) ? 0 : x;
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  for (const y of b) {
    if (typeof y === "object") { right.push(y); continue; }
    const key = Object.is(y, -0) ? 0 : y, n = counts.get(key);
    if (!n) return false;
    counts.set(key, n - 1);
  }
  for (const x of left) {
    const i = right.findIndex(y => equal(x, y));
    if (i < 0) return false;
    right.splice(i, 1);
  }
  return right.length === 0;
}
// Standard traits (ADR 0104). Source impls register their hook methods
// (`@cmp`, `@add#F64`) and static methods; builtinHook answers the rest,
// as hooks.rs does for the native targets.
const HOOKS = new Map();
function registerHooks(entries) { for (const [key, fn] of entries) HOOKS.set(key, fn); }
const hookRoot = { depth: 0, workers: 1, emit: text => writeOutput(text), task: newTask(null) };
function shortName(name) { return name.split("::").at(-1); }
// A variant that several enums of its module declare is tagged `Enum@Tag`
// and shows only its tag (shiki_syntax::variant_name, #183).
function variantName(tag) { const local = shortName(tag), i = local.indexOf("@"); return i > 0 ? local.slice(i + 1) : local; }
function nominal(v) {
  if (v === null || typeof v !== "object" || Array.isArray(v)) return false;
  if (v.tag !== undefined) return !["@tuple", "Some", "None", "Ok", "Err"].includes(v.tag) && !isReverse(v.tag);
  return v.name !== undefined && v.fields !== undefined && !exactKind(v);
}
let hookDepth = 0;
// The dispatch key of a value for source-trait methods (ADR 0174):
// structs and enums by name, built-in values by representation.
function traitKey(v) {
  switch (typeof v) {
    case "bigint": case "number": case "string": case "boolean": case "undefined": return typeof v;
  }
  if (Array.isArray(v)) return "array";
  if (v instanceof Map) return "map";
  if (v instanceof Set) return "set";
  if (v.tag === "@tuple") return "tuple:" + v.fields.length;
  return v.tag !== undefined ? "variant:" + v.tag : "record:" + v.name;
}
function callHook(ctx, v, op, args, span, shape) {
  const owner = v?.tag !== undefined ? "variant:" + v.tag : v?.name !== undefined && v?.fields ? "record:" + v.name : null;
  const fn = owner && HOOKS.get(owner + "|" + op);
  if (!fn) return builtinHook(ctx, v, op, args, span, shape);
  hookDepth++;
  try { return share(fn(ctx, v, ...args)); }
  catch (e) {
    if (hookDepth === 1 && e instanceof RangeError && !e.code && /stack|recursion/i.test(e.message))
      fail(span, "SHK-R005", "call depth limit exceeded");
    throw e;
  } finally { hookDepth--; }
}
function builtinHook(ctx, v, op, args, span, shape) {
  const [a, b] = args;
  switch (op.split("#")[0]) {
    case "@cmp": return BigInt(Math.sign(nominal(v) ? structural(v, a) : compare(sortable(v), sortable(a), ctx, span)));
    case "@lt": return compare(sortable(v), sortable(a), ctx, span) < 0;
    case "@le": return compare(sortable(v), sortable(a), ctx, span) <= 0;
    case "@gt": return compare(sortable(v), sortable(a), ctx, span) > 0;
    case "@ge": return compare(sortable(v), sortable(a), ctx, span) >= 0;
    case "@eq": return equal(v, a);
    case "@ne": return !equal(v, a);
    case "@hash": return hashValue(v);
    case "@to_string": return display(v, shape);
    case "@min": return compare(sortable(a), sortable(v), ctx, span) < 0 ? a : v;
    case "@max": return compare(sortable(a), sortable(v), ctx, span) < 0 ? v : a;
    case "@clamp":
      if (compare(sortable(a), sortable(b), ctx, span) > 0) fail(span, "SHK-R003", "clamp bounds out of order");
      return compare(sortable(v), sortable(a), ctx, span) < 0 ? a : compare(sortable(v), sortable(b), ctx, span) > 0 ? b : v;
    case "@source": return variant("None", [], span);
    case "@add": case "@sub": case "@mul": case "@div": case "@rem": {
      const symbol = { "@add": "+", "@sub": "-", "@mul": "*", "@div": "/", "@rem": "%" }[op.split("#")[0]];
      return binary(v, symbol, a, typeof v === "bigint" ? -64 : 0, span);
    }
    case "@neg": return negate(v, typeof v === "bigint" ? -64 : 0, span);
  }
  fail(span, "SHK-R003", "missing trait method " + op);
}
// ADR 0440. Legacy and Core use different qualified names for the same
// canonical decimal field. Equal-length magnitudes compare digit by digit.
function isBigintRecord(value) {
  // A local std.exact module can declare a different record with the same name.
  return (value?.name === "std.exact::BigInt" || exactKind(value) === "BigInt")
    && typeof value.fields?.canonical === "string" && Object.keys(value.fields).length === 1
    && /^-?(?:0|[1-9][0-9]*)$/.test(value.fields.canonical);
}
function bigintOrder(a, b) {
  const x = a.fields.canonical, y = b.fields.canonical;
  const negative = x.startsWith("-");
  if (negative !== y.startsWith("-")) return negative ? -1 : 1;
  const magnitude = intOrder(x.length, y.length) || intOrder(x, y);
  return negative ? -magnitude : magnitude;
}
// The canonical order of Map and Set keys of nominal types (hooks.rs).
function structural(a, b) {
  if (Array.isArray(a)) {
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      const c = structural(a[i], b[i]);
      if (c) return c;
    }
    return a.length - b.length;
  }
  if (a !== null && typeof a === "object" && a.tag !== undefined) {
    const tag = compare(variantName(a.tag), variantName(b.tag));
    if (tag || !a.names) return tag || structural(a.fields, b.fields);
    for (const i of fieldOrder(a)) {
      const d = structural(a.fields[i], b.fields[i]);
      if (d) return d;
    }
    return 0;
  }
  if (a !== null && typeof a === "object" && a.fields !== undefined) {
    // @with ~exact::
    if (isBigintRecord(a) && isBigintRecord(b)) return bigintOrder(a, b);
    const keys = Object.keys(a.fields).sort(compare), others = Object.keys(b.fields).sort(compare);
    const c = compare(shortName(a.name), shortName(b.name));
    if (c) return c;
    for (let i = 0; i < Math.min(keys.length, others.length); i++) {
      const d = compare(keys[i], others[i]) || structural(a.fields[keys[i]], b.fields[others[i]]);
      if (d) return d;
    }
    return keys.length - others.length;
  }
  if (a === undefined) return 0;
  return compare(a, b);
}
function keyCompare(a, b) { return nominal(a) || a?.tag === "@tuple" ? structural(a, b) : compare(a, b); }
function canonical(v) {
  if (typeof v === "bigint") return "i" + v + ";";
  if (typeof v === "boolean") return v ? "t;" : "f;";
  if (typeof v === "string") return "s" + Array.from(v).length + ":" + v;
  if (v === undefined) return "u;";
  if (Array.isArray(v)) return "[" + v.map(canonical).join("") + "]";
  if (v.tag !== undefined) return "v" + shortName(v.tag) + "(" + v.fields.map(canonical).join("") + ")";
  if (v.fields !== undefined)
    return "r" + shortName(v.name) + "{" + Object.keys(v.fields).sort(compare).map(k => k + "=" + canonical(v.fields[k])).join("") + "}";
  return "?";
}
// Hash.hash: 64-bit FNV-1a of the canonical text, as a signed Int.
function hashValue(v) {
  let h = 0xcbf29ce484222325n;
  for (const byte of UTF8_ENC.encode(canonical(v))) h = ((h ^ BigInt(byte)) * 0x100000001b3n) & 0xffffffffffffffffn;
  return BigInt.asIntN(64, h);
}
// Map and Set compare keys by identity: intern each nominal key by its
// canonical text so that equal keys are the same object.
const interned = new Map();
const internedCleanup = typeof FinalizationRegistry === "function"
  ? new FinalizationRegistry(text => { if (!interned.get(text)?.deref()) interned.delete(text); }) : undefined;
// The structural key of a value, built in one array like `display`.
function internKey(v) {
  const out = [];
  keyText(out, v);
  return out.join("");
}
function keyText(out, v) {
  if (typeof v === "bigint") out.push("i" + v + ";");
  else if (typeof v === "boolean") out.push(v ? "t;" : "f;");
  else if (typeof v === "string") out.push("s" + Array.from(v).length + ":" + v);
  else if (v === undefined) out.push("u;");
  else if (Array.isArray(v)) {
    out.push("[");
    for (const x of v) keyText(out, x);
    out.push("]");
  } else if (v.tag !== undefined) {
    out.push("v" + v.tag + "(");
    for (const x of v.fields) keyText(out, x);
    out.push(")");
  } else if (v.fields !== undefined) {
    out.push("r" + v.name + "{");
    for (const k of Object.keys(v.fields).sort(compare)) {
      out.push(k + "=");
      keyText(out, v.fields[k]);
    }
    out.push("}");
  } else out.push("?");
}
function keyOf(v) {
  // Nominal values and tuples (ADR 0115) are interned by their structure.
  if (!nominal(v) && v?.tag !== "@tuple") return v;
  const text = internKey(v), known = interned.get(text)?.deref();
  if (known) return known;
  interned.set(text, typeof WeakRef === "function" ? new WeakRef(v) : { deref: () => v });
  internedCleanup?.register(v, text);
  return v;
}
const FIXED_BITS = { I8: -8, I16: -16, I32: -32, I128: -128, U8: 8, U16: 16, U32: 32, U64: 64, U128: 128 };
function parseDescriptor(desc) {
  const open = desc.indexOf("[");
  if (open < 0) return [desc, []];
  const inner = desc.slice(open + 1, -1), params = [];
  let level = 0, start = 0;
  for (let i = 0; i < inner.length; i++) {
    if (inner[i] === "[") level++;
    else if (inner[i] === "]") level--;
    else if (inner[i] === "," && level === 0) { params.push(inner.slice(start, i)); start = i + 1; }
  }
  params.push(inner.slice(start));
  return [desc.slice(0, open), params];
}
function callStatic(ctx, span, head, params, member, args) {
  const witnesses = params.filter(p => !/^[-0-9]/u.test(p));
  // A tuple's implementations are keyed by its length (ADR 0174).
  const owner = head === "@tuple" ? head + params.length : head;
  const fn = HOOKS.get("static:" + owner + "." + member);
  if (!fn) fail(span, "SHK-R003", head + "." + member.replace(/^@/u, "") + " is not supported on the JavaScript target");
  // Callers store the result (`T.default()`, a serde default, a tuple's
  // fields): it keeps no ownership mark, as for hooks.
  return share(fn(ctx, ...args, ...witnesses));
}
const OPERATOR_HOOKS = new Map([["@add", "+"], ["@sub", "-"], ["@mul", "*"], ["@div", "/"], ["@rem", "%"], ["@neg", "-"]]);
// T.default(), T.parse(s) and the built-in From/TryFrom conversions.
function staticCall(ctx, span, desc, member, ...args) {
  // An operator through a bound inside a generic function (ADR 0163): a
  // fixed-width integer is a BigInt without its width, so the witness gives
  // the width's overflow rule; every other value dispatches as a hook.
  const symbol = OPERATOR_HOOKS.get(member);
  if (symbol !== undefined) {
    const bits = FIXED_BITS[desc];
    if (bits === undefined) return callHook(ctx, args[0], member, args.slice(1), span);
    return args.length === 1 ? negate(args[0], bits, span) : binary(args[0], symbol, args[1], bits, span);
  }
  const [head, params] = parseDescriptor(desc);
  const ok = x => variant("Ok", [x], span), err = m => variant("Err", [m], span);
  switch (member) {
    case "@default":
      switch (head) {
        case "Int": return 0n;
        case "F64": case "F32": case "F16": case "BF16": return 0;
        case "Bool": return false;
        case "Char": return "\0";
        case "String": return "";
        case "Unit": return undefined;
        case "Array": return array([], span);
        case "Option": return variant("None", [], span);
        case "Map": return aggregate(new Map(), [], span);
        case "Set": return aggregate(new Set(), [], span);
        case "@tuple": return variant("@tuple", params.map(p => staticCall(ctx, span, p, "@default")), span);
      }
      if (head in FIXED_BITS) return 0n;
      return callStatic(ctx, span, head, params, member, args);
    case "@parse": {
      const s = args[0];
      let parsed;
      if (head === "Int" || head in FIXED_BITS) parsed = convertInteger(s, head === "Int" ? -64 : FIXED_BITS[head], span);
      else if (["F64", "F32", "F16", "BF16"].includes(head)) {
        parsed = method(ctx, s, "to_f64", [], 0, span);
        if (parsed.tag === "Some" && head !== "F64") parsed = variant("Some", [rounded(head, parsed.fields[0])], span);
      } else if (head === "Bool") parsed = s === "true" || s === "false" ? variant("Some", [s === "true"], span) : undefined;
      else if (head === "Char") parsed = Array.from(s).length === 1 ? variant("Some", [s], span) : undefined;
      else if (head === "String") parsed = variant("Some", [s], span);
      else return callStatic(ctx, span, head, params, member, args);
      return parsed?.tag === "Some" ? ok(parsed.fields[0]) : err("cannot parse '" + s + "' as " + head);
    }
    case "@from": return head === "F64" ? Number(args[0]) : args[0];
    case "@try_from": {
      const n = args[0], bits = head === "Int" ? -64 : FIXED_BITS[head];
      return wrap(n, bits) === n ? ok(n) : err(n + " is out of range for " + head);
    }
  }
  if (member.startsWith("@from#")) {
    const src = member.slice(6);
    if (desc === src) return args[0];
    if (src === "Char" && head === "String") return args[0];
    if ((src in FIXED_BITS && (head === "Int" || head === "F64" || head in FIXED_BITS)) ||
        (src === "Int" && head === "I128") ||
        (["F16", "BF16", "F32"].includes(src) && (head === "F64" || head === "F32"))) {
      return head === "F64" ? Number(args[0]) : args[0];
    }
    return callStatic(ctx, span, head, params, member, args);
  }
  if (member.startsWith("@try_from#")) {
    const src = member.slice(10);
    if (desc !== src && ((src === "Int" && head in FIXED_BITS) || (src in FIXED_BITS && (head === "Int" || head in FIXED_BITS)))) {
      const n = args[0], bits = head === "Int" ? -64 : FIXED_BITS[head];
      return wrap(n, bits) === n ? ok(n) : err(n + " is out of range for " + head);
    }
    return callStatic(ctx, span, head, params, desc === src ? "@try_from" : member, args);
  }
  // An associated function or associated constant of a source trait (#215).
  if (!member.startsWith("@") || member.startsWith("@const#")) return callStatic(ctx, span, head, params, member, args);
  fail(span, "SHK-R003", "missing static method " + member);
}
// Cell[T] (ADR 0148): a shared mutable cell. Stored values are shared, so an
// in-place update of an owned collection never reaches the cell's payload.
// Only the result of a consuming `update` callback stays owned (ADR 0158):
// the cell is then its sole holder, and `get` and `replace` share it.
class ShikiCell { constructor(value) { this.value = share(value); this.full = true; } }
function cellOp(ctx, span, op, cell, arg) {
  if (op === "new") return new ShikiCell(cell);
  // Core lowers replace/update to take followed by a refilling set.
  // Only a proved consuming push can publish an owned result. The first
  // push after construction, get or ordinary set always copies.
  if (op === "setOwned") { arg[OWNED] = true; cell.value = arg; cell.full = true; return; }
  if (op === "set") { cell.value = share(arg); cell.full = true; return; }
  if (!cell.full) fail(span, "SHK-R003", "the Cell lost its value when an earlier update callback failed");
  const old = cell.value;
  switch (op) {
    case "get": return share(old);
    case "replace": cell.value = share(arg); return share(old);
  }
  cell.full = false;
  cell.value = undefined;
  if (op === "takeOwned") return old;
  if (op === "take") return share(old);
  const next = invoke(ctx, arg, span, arg[CONSUMES] ? old : share(old));
  cell.value = arg[CONSUMES] ? next : share(next);
  cell.full = true;
  return undefined;
}
// A lazy Iterator over a value implementing the standard Iterator trait.
// collect() into Result[Array[T], E] or Option[Array[T]] (#215).
function iterateValue(state, span) {
  return aggregate({ *iterate(ctx) {
    for (let s = state; ;) {
      const step = callHook(ctx, s, "@next", [], span);
      if (step.tag !== "Some") return;
      yield step.fields[0].fields[0];
      s = step.fields[0].fields[1];
    }
  }}, [state], span);
}
// The Unicode scalars of the string last measured or indexed (null for
// ASCII, whose code units are its scalars), so `s.get(i)` over
// `0..<s.len()` is linear rather than quadratic.
let scalarText, scalarItems = null;
function scalars(s) {
  if (s !== scalarText) {
    scalarText = s;
    scalarItems = /^[\0-\x7f]*$/u.test(s) ? null : Array.from(s);
  }
  return scalarItems;
}
// The shortest decimal that reads back as x > 0. When two decimals of that
// length are equally close, ECMAScript picks the even last digit and Rust's
// Display, which the other backends use, the larger one.
function shortest(x) {
  const text = String(x);
  if (!Number.isFinite(x) || x === 0) return text;
  const [m, e] = x.toExponential().split("e");
  const digits = m.replace(".", "");
  const last = Number(digits.at(-1));
  if (last === 9) return text;
  const up = digits.slice(0, -1) + (last + 1);
  const candidate = up[0] + (up.length > 1 ? "." + up.slice(1) : "") + "e" + e;
  if (Number(candidate) !== x) return text;
  // x = mant * 2^exp exactly; the tie is x = (2 * digits + 1) * 10^k / 2.
  const bits = floatBits(x);
  const biased = Number((bits >> 52n) & 0x7ffn);
  const fraction = bits & 0xfffffffffffffn;
  const mant = biased ? fraction | (1n << 52n) : fraction;
  const exp = (biased || 1) - 1075;
  const k = Number(e) - (digits.length - 1);
  let left = 2n * mant, right = 2n * BigInt(digits) + 1n;
  if (exp >= 0) left <<= BigInt(exp); else right <<= BigInt(-exp);
  if (k >= 0) right *= 10n ** BigInt(k); else left *= 10n ** BigInt(-k);
  return left === right ? candidate : text;
}
function numberText(value) {
  if (Object.is(value, -0)) return "-0";
  if (value === Infinity) return "inf";
  if (value === -Infinity) return "-inf";
  const [mantissa, exponent] = shortest(Math.abs(value)).split("e");
  if (!exponent) return String(value);
  const digits = mantissa.replace(".", "");
  const point = 1 + Number(exponent);
  return (value < 0 ? "-" : "") + (point <= 0 ? "0." + "0".repeat(-point) + digits :
    point >= digits.length ? digits.padEnd(point, "0") : digits.slice(0, point) + "." + digits.slice(point));
}
// Operands of a failed assertion, cut as the native backends cut them.
function preview(value, shape) {
  const chars = Array.from(display(value, shape));
  return chars.length > 80 ? chars.slice(0, 80).join("") + "..." : chars.join("");
}
function assertion(op, left, right, shape) {
  return "assertion failed: left " + op + " right; left: " + preview(left, shape) + ", right: " + preview(right, shape);
}
// Static display shapes (ADR 0121), built once per program site.
const displayShapes = [];
function shapeOf(id, build) {
  return displayShapes[id] ??= build();
}
// A string or char inside a structure prints as a quoted literal with the
// escapes of value::write_quoted (ADR 0121). Both are JavaScript strings:
// the static shape marks the chars with "c", and a string is the default.
function quoted(text, quote) {
  let out = quote;
  for (const c of text) {
    const n = c.codePointAt(0);
    if (c === "\\") out += "\\\\";
    else if (c === "\n") out += "\\n";
    else if (c === "\r") out += "\\r";
    else if (c === "\t") out += "\\t";
    else if (n === 0) out += "\\0";
    else if (c === quote) out += "\\" + c;
    else if (n < 0x20 || (n >= 0x7f && n <= 0x9f)) out += "\\u{" + n.toString(16) + "}";
    else out += c;
  }
  return out + quote;
}
function nested(value, shape) {
  return typeof value === "string" ? quoted(value, shape === "c" ? "'" : '"') : display(value, shape);
}
// Display appends its pieces to one array: values may nest 100,000 deep
// (ADR 0177), and joining each level's text again would take quadratic time.
function display(value, shape) {
  const out = [];
  showValue(out, value, shape);
  return out.join("");
}
const dynValue = Symbol("dyn");
// Core programs keep collections in the types of ir/prelude.shiki. A tree
// node holds its height, size, key, value and two subtrees.
const CORE_COLLECTIONS = new Map(["<prelude>", "std::wasmgc_prelude"].flatMap(m =>
  ["Map", "Set", "Deque", "EnumSet", "Heap", "KeyHeap"].map(kind => [m + "::Wg" + kind, kind])));
function* treeNodes(tree) {
  const parents = [];
  while (parents.length || tree.fields.length) {
    while (tree.fields.length) { parents.push(tree); tree = tree.fields[4]; }
    tree = parents.pop();
    yield tree.fields;
    tree = tree.fields[5];
  }
}
function showCoreCollection(out, kind, { root, items, direction }, shape) {
  if (kind === "Heap" || kind === "KeyHeap") {
    const item = shape?.f?.root?.v?.WgNode?.[3];
    out.push("BinaryHeap[");
    // A keyed tree is already in priority order. The Int fast path
    // stores a binary heap in an array, which must remain unmodified.
    if (direction) {
      const ordered = [...items].sort((a, b) => a === b ? 0 : (a < b) === (direction > 0n) ? -1 : 1);
      showItems(out, ordered, x => showNested(out, x, item));
    } else showItems(out, treeNodes(root), node => showNested(out, node[3], item));
    return out.push("]");
  }
  out.push(kind);
  if (kind === "Deque") {
    const items = [];
    function fill(node, i, step) {
      if (!node.fields.length) return;
      const [value, , left, right] = node.fields;
      items[i] = value;
      fill(left, i + step, 2 * step);
      fill(right, i + 2 * step, 2 * step);
    }
    fill(root, 0, 1);
    const item = shape?.f?.root?.v?.WgBranch?.[0];
    out.push("[");
    showItems(out, items, x => showNested(out, x, item));
    return out.push("]");
  }
  const parts = shape?.f?.root?.v?.WgNode;
  out.push("{");
  showItems(out, treeNodes(root), ([, , key, value]) => {
    showNested(out, key, parts?.[2]);
    if (kind === "Map") {
      out.push(": ");
      showNested(out, value, parts?.[3]);
    }
  });
  return out.push("}");
}
function showNested(out, value, shape) {
  if (value?.[dynValue]) value = value.value;
  if (typeof value === "string") out.push(quoted(value, shape === "c" ? "'" : '"'));
  else showValue(out, value, shape);
}
// `each(item, i)` appends one item; items are separated by ", ".
function showItems(out, items, each) {
  let i = 0;
  for (const item of items) {
    if (i) out.push(", ");
    each(item, i++);
  }
}
function coreCoordinates(xs, span) {
  const unit = xs[0]?.name.split(":")[1] ?? "";
  return variant("@tuple", [unit, array(xs.map(x => x.fields.value), span)], span);
}
function showQuantity(out, value) {
  const coreQuantityF32 = value.name?.startsWith("@quantity_f32:");
  const coreQuantity = coreQuantityF32 || value.name?.startsWith("@quantity:");
  let x = coreQuantity ? value.fields.value : value.value;
  if (coreQuantityF32) x = dtypeShortest("F32", x);
  const unit = coreQuantityF32 ? (value.name.slice(14) || "One") : coreQuantity ? (value.name.slice(10) || "One") : value.unit;
  const exponential = x !== 0 && Number.isFinite(x) && (Math.abs(x) < 1e-6 || Math.abs(x) >= 1e9);
  // A ratio of like quantities (unit One) is a plain number.
  return out.push((exponential ? x.toExponential().replace("e+", "e") : numberText(x)) + (unit === "One" ? "" : " " + unit));
}
// Core represents wide values with signed limbs biased for ordered comparisons.
function coreInteger(value) {
  const bias = 1n << 63n;
  const { biased, high, low } = value.fields;
  if (biased !== undefined) return biased + bias;
  return ((high + (value.name.endsWith("U128") ? bias : 0n)) << 64n) + low + bias;
}
function showValue(out, value, shape) {
  if (value instanceof Uint8Array) { out.push("[", value.join(", "), "]"); return; }
  if (value?.[dynValue]) value = value.value;
  if (value === undefined) return out.push("()");
  if (typeof value === "function") return out.push("<function>");
  if (value instanceof ShikiCell) return out.push("<Cell>");
  if (value.handle !== undefined) return out.push("<" + value.handle + ">");
  // @with "F32" "F16" "BF16"
  if (typeof value === "number" && typeof shape === "string" && shape !== "c") return out.push(numberText(dtypeShortest(shape, value)));
  if (typeof value === "number") return out.push(numberText(value));
  if (typeof value !== "object") return out.push(String(value));
  // A Slice shows as the array it reads (ADR 0252).
  if (Array.isArray(value) || value instanceof ShikiSlice) {
    out.push("[");
    showItems(out, value, x => showNested(out, x, shape?.i));
    return out.push("]");
  }
  // @with enumSet
  if (value.enumSet !== undefined) {
    out.push("EnumSet{");
    showItems(out, enumSetItems(value, ""), x => showValue(out, x));
    return out.push("}");
  }
  // @with ~::WgEnumMap
  if (value.name === "<prelude>::WgEnumMap") {
    out.push("EnumMap{");
    showItems(out, value.fields.keys, (k, i) => {
      out.push(variantName(k.tag) + ": ");
      showNested(out, value.fields.items[i], shape?.f?.items?.i);
    });
    return out.push("}");
  }
  // @with enumMap
  if (value.enumMap !== undefined) {
    out.push("EnumMap{");
    showItems(out, value.variants, (t, i) => {
      out.push(variantName(t) + ": ");
      showNested(out, value.values[i], shape?.i);
    });
    return out.push("}");
  }
  // @with emptyQueue
  if (value.queue) {
    out.push(value.queue);
    return showValue(out, queueItems(value), shape);
  }
  // @with soaValue
  if (value.soa) {
    out.push("Soa");
    return showValue(out, soaRows(value), shape);
  }
  if (value instanceof Map || value instanceof Set) {
    const map = value instanceof Map;
    out.push(map ? "Map{" : "Set{");
    showItems(out, iterable(value), k => {
      showNested(out, k, map ? shape?.k : shape?.i);
      if (map) {
        out.push(": ");
        showNested(out, value.get(k), shape?.i);
      }
    });
    return out.push("}");
  }
  // @with makeComplex
  if (value.complex) {
    return out.push("Complex(" + numberText(value.re) + ", " + numberText(value.im) + ")" + (value.unit !== undefined ? " " + value.unit : ""));
  }
  // @with ~@ComplexQuantity
  if (value.name === "@ComplexQuantity") {
    const p0 = value.fields["0"], p1 = value.fields["1"];
    if (p0?.name?.startsWith("@quantity:") && p1?.name?.startsWith("@quantity:")) {
      const unit = p0.name.slice(10);
      return out.push("Complex(" + numberText(p0.fields.value) + ", " + numberText(p1.fields.value) + ")" + (unit ? " " + unit : ""));
    }
  }
  // A Core quantity retains its single-field record and canonical SI/domain name.
  // @with ~@quantity construct quantityValue makeComplex "quantity"
  if (value.unit !== undefined || /^@quantity(?:_f32)?:/.test(value.name)) return showQuantity(out, value);
  // @with tensor
  if (value.dtype) return out.push(displayTensor(value));
  if (value.tag) {
    // Flat variants carry names. Legacy programs use a private E@V record (ADR 0120).
    const key = value.tag === "@tuple" ? "" : value.tag.split("::").at(-1), name = variantName(key);
    const fields = shape?.v?.[key || "@tuple"];
    if (value.names) {
      if (!value.names.length) return out.push(name + " {}");
      out.push(name + " { ");
      const order = fieldOrder(value);
      showItems(out, order, i => {
        out.push(value.names[i] + ": ");
        showNested(out, value.fields[i], fields?.[i]);
      });
      return out.push(" }");
    }
    // Only E@V is a hidden named payload. A leading @ marks a Core type.
    if (value.fields.length === 1 && value.fields[0]?.name?.split("::").at(-1).indexOf("@") > 0)
      return showValue(out, value.fields[0], fields?.[0]);
    out.push(name);
    if (!value.fields.length) return;
    out.push("(");
    showItems(out, value.fields, (x, j) => showNested(out, x, fields?.[j]));
    return out.push(")");
  }
  // An iterator of the Core prelude shows no state (#656).
  // @with ~::WgIter "coreIterator"
  if (value.name === "<prelude>::WgIter" || value.name === "std::wasmgc_prelude::WgIter") return out.push("<iterator>");
  // Its Map and Set are balanced trees: height, size, key, value, left, right.
  // @with ~::WgMap ~::WgSet
  if (/^(?:<prelude>|std::wasmgc_prelude)::Wg(?:Map|Set)$/.test(value.name)) {
    const tree = value.name.split("::Wg");
    const map = tree[1] === "Map", part = shape?.f?.root?.v?.WgNode;
    let first = true;
    const walk = node => {
      if (node.fields.length !== 6) return;
      const [, , key, item, left, right] = node.fields;
      walk(left);
      if (!first) out.push(", ");
      first = false;
      showNested(out, key, part?.[2]);
      if (map) {
        out.push(": ");
        showNested(out, item, part?.[3]);
      }
      walk(right);
    };
    out.push(tree[1] + "{");
    walk(value.fields.root);
    return out.push("}");
  }
  if (value.name) {
    // @with ~::Wg
    if (["<prelude>::WgU64", "<prelude>::WgI128", "<prelude>::WgU128"].includes(value.name))
      return out.push(coreInteger(value).toString());
    // @with ~::Wg
    if (CORE_COLLECTIONS.has(value.name)) return showCoreCollection(out, CORE_COLLECTIONS.get(value.name), value.fields, shape);
    // Exact numbers print as numbers: 12345, 3/4, 12.34.
    // @with ~exact::
    if (exactKind(value)) return out.push(value.fields.canonical);
    const name = value.name.split("::").at(-1).split("@").at(-1), keys = Object.keys(value.fields);
    // The getter of a shape builds its parts anew: read it once.
    const parts = shape?.f;
    // A newtype shows as its constructor call: `Id(3)` (ADR 0124).
    if (keys.length === 1 && keys[0] === "@inner") {
      out.push(name + "(");
      showNested(out, value.fields["@inner"], parts?.["@inner"]);
      return out.push(")");
    }
    if (!keys.length) return out.push(name + " {}");
    // A tuple struct shows as its constructor call: `P(1, 2)` (#216).
    if ("0" in value.fields) {
      out.push(name + "(");
      showItems(out, keys, (_, i) => showNested(out, value.fields[i], parts?.[i]));
      return out.push(")");
    }
    out.push(name + " { ");
    showItems(out, keys.sort(compare), k => {
      out.push(k + ": ");
      showNested(out, value.fields[k], parts?.[k]);
    });
    return out.push(" }");
  }
  out.push("<iterator>");
}

// The sign of bits denotes signedness. Checked shifts discard shifted-out
// bits but reject counts outside the declared width, just as checked_shl.
// IEEE 754 totalOrder over the bit patterns: -NaN < -Inf < -0 < +0 < +Inf < +NaN.
const totalBits = new DataView(new ArrayBuffer(8));
function totalKey(x) {
  totalBits.setFloat64(0, x);
  const k = totalBits.getBigInt64(0);
  return k < 0n ? k ^ 0x7fffffffffffffffn : k;
}
function totalCmp(x, y) {
  const a = totalKey(x), b = totalKey(y);
  return a < b ? -1n : a > b ? 1n : 0n;
}

function wrap(value, bits) {
  return bits < 0 ? BigInt.asIntN(-bits, value) : BigInt.asUintN(bits, value);
}
// Width-aware bit methods (shiki_syntax::bit_method). `bits` is negative
// for a signed type. Rotation counts are modular, so every count is valid.
function bitMethod(v, op, a, b, bits, span) {
  const width = BigInt(bits < 0 ? -bits : bits);
  const pattern = BigInt.asUintN(Number(width), v);
  let ones = 0n;
  for (let x = pattern; x; x >>= 1n) ones += x & 1n;
  switch (op) {
    case "count_ones": return ones;
    case "count_zeros": return width - ones;
    case "leading_zeros": return width - BigInt(pattern.toString(2).length) + (pattern ? 0n : 1n);
    case "trailing_zeros": {
      if (!pattern) return width;
      let zeros = 0n;
      for (let x = pattern; !(x & 1n); x >>= 1n) zeros++;
      return zeros;
    }
    case "rotate_left": case "rotate_right": {
      let k = ((a % width) + width) % width;
      if (op === "rotate_right") k = (width - k) % width;
      return wrap((pattern << k) | (pattern >> (width - k)), bits);
    }
    case "swap_bytes": {
      let out = 0n;
      for (let i = 0n; i < width; i += 8n) out = (out << 8n) | ((pattern >> i) & 0xffn);
      return wrap(out, bits);
    }
    case "bit": case "with_bit": {
      if (a < 0n || a >= width) fail(span, "SHK-R001", "bit index out of range");
      if (op === "bit") return ((pattern >> a) & 1n) === 1n;
      return wrap(b ? pattern | (1n << a) : pattern & ~(1n << a), bits);
    }
  }
}
function convertInteger(value, bits, span) {
  if (typeof value === "string") {
    const digits = bits < 0 ? /^[+-]?[0-9]+$/u : /^\+?[0-9]+$/u;
    if (!digits.test(value) || value.replace(/^[+-]?0*/u, "").length > 39)
      return variant("None", [], span);
    value = BigInt(value);
  }
  return wrap(value, bits) === value ? variant("Some", [value], span) : variant("None", [], span);
}
function integer(a, op, b, bits) {
  let value;
  switch (op) {
    case "+": value = a + b; break;
    case "-": value = a - b; break;
    case "*": value = a * b; break;
    case "**":
      // Bound BigInt work before allocation, even for Int.MAX exponents.
      if (a === 1n || b === 0n) return 1n;
      if (a === 0n) return 0n;
      if (a === -1n) return b % 2n === 0n ? 1n : -1n;
      if (b >= 64n) return null;
      value = a ** b;
      break;
    case "/": case "%":
      if (b === 0n || (b === -1n && wrap(-a, bits) !== -a)) return null;
      value = op === "/" ? a / b : a % b;
      break;
    case "<<": case ">>":
      if (b < 0n || b >= BigInt(Math.abs(bits))) return null;
      return wrap(op === "<<" ? a << b : a >> b, bits);
    case "&": return a & b;
    case "|": return a | b;
    case "^": return a ^ b;
    default: throw new Error("invalid integer operation");
  }
  return wrap(value, bits) === value ? value : null;
}
// ADR 0126: emitted Int arithmetic keeps a value in a JavaScript number while
// it is a safe integer and in a BigInt beyond that. Every other Int value
// (stored, passed, returned) is a BigInt. A number result is exact, never
// -0, and takes the BigInt path, with its overflow checks, when it would
// leave the safe range.
const SAFE_INT = Number.MAX_SAFE_INTEGER;
function norm(x) {
  if (typeof x !== "bigint") return x;
  // Rounding is monotonic and 2^53 - 1 is exact, so the rounded value is
  // safe exactly when x is.
  const n = Number(x);
  return n >= -SAFE_INT && n <= SAFE_INT ? n : x;
}
function big(x) { return typeof x === "number" ? BigInt(x) : x; }
// Core uses BigInt for every product. Guard sums *before* performing a
// Number addition, and check the full signed result before any later use.
function coreInt(x, span, wide = false) {
  if (BigInt.asIntN(64, x) !== x) fail(span, "SHK-R001", "integer overflow");
  return wide ? x : norm(x);
}
function coreAdd(a, b, span, wide = false) {
  if (typeof a === "number" && typeof b === "number" &&
      (b >= 0 ? a <= SAFE_INT - b : a >= -SAFE_INT - b)) return a + b;
  return coreInt(big(a) + big(b), span, wide);
}
function coreRem(a, b, span) {
  // A positive safe divisor bounds the exact BigInt remainder. Leave zero
  // and MIN % -1 to the same checked fallback as the other JS paths.
  if (typeof a === "bigint" && typeof b === "number" && b > 0)
    return Number(a % BigInt(b));
  return irem(a, b, span);
}
function islow(a, op, b, span) { return norm(checkedInt(big(a), op, big(b), -64, span)); }
function iadd(a, b, span) {
  if (typeof a === "number" && typeof b === "number") {
    const r = a + b;
    if (r >= -SAFE_INT && r <= SAFE_INT) return r;
  }
  return islow(a, "+", b, span);
}
function isub(a, b, span) {
  if (typeof a === "number" && typeof b === "number") {
    const r = a - b;
    if (r >= -SAFE_INT && r <= SAFE_INT) return r;
  }
  return islow(a, "-", b, span);
}
function imul(a, b, span) {
  if (typeof a === "number" && typeof b === "number") {
    const r = a * b;
    if (r >= -SAFE_INT && r <= SAFE_INT) return r + 0;
  }
  return islow(a, "*", b, span);
}
function idiv(a, b, span) {
  if (typeof a === "number" && typeof b === "number" && b !== 0) return (a - a % b) / b + 0;
  return islow(a, "/", b, span);
}
function irem(a, b, span) {
  if (typeof a === "number" && typeof b === "number" && b !== 0) return a % b + 0;
  return islow(a, "%", b, span);
}
function ineg(a, span) {
  if (typeof a === "number") return 0 - a;
  return norm(negate(a, -64, span));
}
function iremEuclid(a, b, span) {
  if (typeof a === "number" && typeof b === "number" && b !== 0) {
    const r = a % b;
    return r < 0 ? r + Math.abs(b) : r + 0;
  }
  return norm(integerMethod(big(a), "rem_euclid", big(b), -64, span));
}
function idivEuclid(a, b, span) {
  if (typeof a === "number" && typeof b === "number" && b !== 0) {
    // `a - t` is an exact multiple of b no larger than a, so the quotient
    // is exact; subtracting a negative remainder first could round.
    const t = a % b;
    const q = (a - t) / b;
    return (t < 0 ? (b > 0 ? q - 1 : q + 1) : q) + 0;
  }
  return norm(integerMethod(big(a), "div_euclid", big(b), -64, span));
}
function iabs(a, span) {
  if (typeof a === "number") return Math.abs(a);
  return norm(integerMethod(a, "abs", undefined, -64, span));
}
function imin(a, b) { return b < a ? b : a; }
function imax(a, b) { return b > a ? b : a; }
// The successor of a range counter; the loop ends before an out-of-range
// value is observed, so this never traps.
function inext(a) { return typeof a === "number" && a < SAFE_INT ? a + 1 : norm(big(a) + 1n); }
// The integers start, start + step, ... below end. Ranges stay arithmetic
// under skip, take and step_by, so these cost O(1) however many elements they
// pass over, as Stage::Skip and Stage::StepBy do in cursor.rs.
function stride(start, end, step) {
  const limit = end > start ? (end - start + step - 1n) / step : 0n;
  return {
    [depth]: 1, limit, stride: true, start, end, step,
    [Symbol.iterator]() { return new StrideCursor(start, end, step); },
    *backward() { for (let k = limit; k > 0n;) yield start + --k * step; }
  };
}
// The forward iterator of a stride: a plain object, cheaper to resume than
// a generator, with the same values.
class StrideCursor {
  constructor(next, end, step) { this.at = next; this.end = end; this.step = step; }
  [Symbol.iterator]() { return this; }
  next() {
    const i = this.at;
    if (i < this.end) { this.at = i + this.step; return { value: i, done: false }; }
    return { value: undefined, done: true };
  }
}
function strideItems(v) {
  const items = [];
  for (let i = v.start; i < v.end; i += v.step) items.push(i);
  return items;
}
// The kind of a std.exact record (ADR 0173), whose operators are exact.
// The self-hosted emitter qualifies the module as std.exact, Rust as std::exact.
function exactKind(value) {
  return typeof value?.name === "string" ? /^(?:#\d+::)?std(?:\.|::)exact::(BigInt|Rational|Decimal|BigFloat)$/u.exec(value.name)?.[1] : undefined;
}
function negate(value, bits, span) {
  if (Array.isArray(value)) return array(value.map(x => negate(x, bits, span)), span);
  // @with ~exact::
  if (exactKind(value)) {
    // A sign flip on the canonical text; zero of any scale stays unsigned.
    const text = value.fields.canonical;
    const flipped = text.startsWith("-") ? text.slice(1) : /^[0.]*$/u.test(text.split("/")[0]) ? text : "-" + text;
    if (flipped.length > 1048576) fail(span, "SHK-R001", "exact number exceeds 1048576 bytes");
    return record(value.name, { ...value.fields, canonical: flipped }, span);
  }
  // @with makeComplex
  if (value?.complex) return makeComplex(-value.re, -value.im, value.unit);
  // @with tensor construct quantityValue makeComplex "quantity"
  if (value?.dtype || value?.unit !== undefined) return scientificBinary(value, "*", -1);
  if (bits && wrap(-value, bits) !== -value) fail(span, "SHK-R001", "integer overflow");
  return -value;
}
function partialCompare(a, b) {
  if (a?.tag === "@tuple") {
    for (let i = 0; i < a.fields.length; i++) {
      const c = partialCompare(a.fields[i], b.fields[i]);
      if (c !== 0) return c;
    }
    return 0;
  }
  if (a?.name?.startsWith("@quantity")) return partialCompare(a.fields.value, b.fields.value);
  if (a?.unit !== undefined) return partialCompare(a.value, b.value);
  if (Number.isNaN(a) || Number.isNaN(b)) return NaN;
  return compare(a, b);
}
// Canonicalize arithmetic NaN to positive quiet NaN (0x7ff8_0000_0000_0000)
// so runtime F64 operations match the interpreter and native targets (#295).
function canonF64(x) {
  return x === x ? x : NaN;
}

function same(a, b, span) {
  if (typeof a === "number" && typeof b === "number") return a === b;
  try { return equal(a, b); }
  catch (e) { throw overflow(e, span); }
}
function checkedInt(a, op, b, bits, span) {
  if ((op === "/" || op === "%") && b === 0n) fail(span, "SHK-R002", "division by zero");
  if (op === "**" && b < 0n) fail(span, "SHK-R007", "negative integer exponent");
  const result = integer(a, op, b, bits);
  if (result === null) fail(span, "SHK-R001", "integer overflow");
  return result;
}
function binary(a, op, b, bits, span, unit, dtype) {
  // IEEE comparisons are partial. The total order for sorting distinguishes
  // the two zeros and orders NaNs, neither of which applies here.
  if (typeof a === "number" && typeof b === "number") {
    switch (op) {
      case "<": return a < b;
      case "<=": return a <= b;
      case ">": return a > b;
      case ">=": return a >= b;
    }
  }
  if (op === "==" || op === "!=") return same(a, b, span) === (op === "==");
  if (Array.isArray(a) || Array.isArray(b)) return elementwise(a, op, b, bits, span, unit, dtype);
  // @with ~exact::
  if (exactKind(a) !== undefined && exactKind(a) !== "BigFloat") return exactBinary(exactKind(a), a, op, b, span);
  // Tuples compare lexicographically, quantities by value (ADR 0115). An
  // unordered pair (NaN) makes every comparison false, as in Rust.
  if (["<", ">", "<=", ">="].includes(op) && (a?.tag === "@tuple" || a?.unit !== undefined)) {
    // Only a top-level Quantity equates signed zeros. Tuple fields use
    // the same ordering as the underlying scalar, including its zero sign.
    const c = a?.unit !== undefined && a.value === b.value ? 0 : partialCompare(a, b);
    if (Number.isNaN(c)) return false;
    return op === "<" ? c < 0 : op === ">" ? c > 0 : op === "<=" ? c <= 0 : c >= 0;
  }
  // @with tensor construct quantityValue makeComplex "quantity"
  if (a?.complex || b?.complex || a?.dtype || b?.dtype || a?.unit !== undefined || b?.unit !== undefined) return scientificBinary(a, op, b, unit);
  if (op === "..<" || op === "..=") {
    // `'a'..='e'` yields each scalar value between the bounds (#216).
    if (typeof a === "string") {
      const chars = [], end = b.codePointAt(0) + (op === "..=" ? 1 : 0);
      for (let c = a.codePointAt(0); c < end; c++) if (c < 0xd800 || c > 0xdfff) chars.push(String.fromCodePoint(c));
      return { [depth]: 1, *iterate() { yield* chars; }, *backward() { for (let i = chars.length; i > 0;) yield chars[--i]; } };
    }
    return stride(a, op === "..=" ? b + 1n : b, 1n);
  }
  if (["<", ">", "<=", ">="].includes(op)) {
    if (Number.isNaN(a) || Number.isNaN(b)) return false;
    const c = compare(a, b);
    return op === "<" ? c < 0 : op === ">" ? c > 0 : op === "<=" ? c <= 0 : c >= 0;
  }
  if (bits) return checkedInt(a, op, b, bits, span);
  switch (op) {
    case "+": return typeof a === "number" ? canonF64(a + b) : a + b;
    case "-": return canonF64(a - b);
    case "*": return canonF64(a * b);
    // The shared pow, as in .pow() and on every other target (ADR 0135).
    case "**": return fmPow(a, b);
    case "/": return canonF64(a / b);
    case "%": return canonF64(a % b);
    default: throw new Error("invalid operation");
  }
}

// ADR 0107: `+ - * /` and `< <= > >=` element by element, broadcasting a
// scalar operand, with the scalar rules for each pair (integer overflow,
// units, narrow-float rounding). Lengths that differ are SHK-R007.
function elementwise(a, op, b, bits, span, unit, dtype) {
  const each = (x, y) => Array.isArray(x) || Array.isArray(y)
    ? elementwise(x, op, y, bits, span, unit, dtype)
    : narrowed(dtype, op, binary(x, op, y, bits, span, unit));
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) fail(span, "SHK-R007", "array lengths differ: " + a.length + " and " + b.length);
    return array(a.map((x, i) => each(x, b[i])), span);
  }
  return array(Array.isArray(a) ? a.map(x => each(x, b)) : b.map(y => each(a, y)), span);
}
function narrowed(dtype, op, x) {
  return dtype && dtype !== "F64" && "+-*/".includes(op) ? rounded(dtype, x) : x;
}
// Methods of Vector[T, N] and Matrix[T, M, N] (ADR 0107): arrays and arrays
// of rows. Sums run from the first term, left to right, as on every target.
function sizedMethod(v, op, [a], bits, span, unit, dtype) {
  const mul = (x, y) => narrowed(dtype, "*", binary(x, "*", y, bits, span, unit));
  const add = (x, y) => narrowed(dtype, "+", binary(x, "+", y, bits, span, unit));
  const dot = (x, y) => {
    if (x.length !== y.length) fail(span, "SHK-R007", "array lengths differ: " + x.length + " and " + y.length);
    let sum;
    for (let i = 0; i < x.length; i++) {
      const term = mul(x[i], y[i]);
      sum = i === 0 ? term : add(sum, term);
    }
    return sum ?? 0;
  };
  switch (op) {
    case "to_array": return v;
    case "rows": return BigInt(v.length);
    case "cols": return BigInt(v.length ? v[0].length : 0);
    case "sum": return v.reduce((s, x) => add(s, x));
    case "dot": return dot(v, a);
    case "norm": {
      const squares = dot(v, v);
      return squares?.unit !== undefined ? { unit, value: Math.sqrt(squares.value) } : Math.sqrt(squares);
    }
    case "transpose":
      return array((v[0] ?? []).map((_, j) => array(v.map(row => row[j]), span)), span);
    case "mul_vec": return array(v.map(row => dot(row, a)), span);
    case "matmul": {
      const columns = (a[0] ?? []).map((_, j) => a.map(row => row[j]));
      return array(v.map(row => array(columns.map(c => dot(row, c)), span)), span);
    }
    default: throw new Error("invalid operation");
  }
}

// Use the binary64 significand for ties-to-even decimal rounding. The
// built-in toFixed rounds halfway cases differently and can print exponents.
function floatBits(value) {
  totalBits.setFloat64(0, value);
  return totalBits.getBigUint64(0);
}
function roundedConversion(v, mode, span) {
  if (!["RNE", "RNA", "RTP", "RTN", "RTZ"].includes(mode))
    fail(span, "SHK-R004", "expected an IEEE 754 rounding direction");
  if (typeof v === "bigint") {
    const magnitude = v < 0n ? -v : v;
    const nearest = Number(magnitude), n = BigInt(nearest);
    if (n === magnitude || mode === "RNE") return Number(v);
    const other = floatFromBits(floatBits(nearest) + (n < magnitude ? 1n : -1n));
    const move = mode === "RNA" ? n < magnitude && n + BigInt(other) === 2n * magnitude
      : (mode === (v < 0n ? "RTN" : "RTP")) === (n < magnitude);
    const result = move ? other : nearest;
    return v < 0n ? -result : result;
  }
  if (!Number.isFinite(v) || v < -(2 ** 63) || v >= 2 ** 63)
    fail(span, "SHK-R001", "rounded value outside the Int range");
  const t = Math.trunc(v), fraction = Math.abs(v - t);
  if (mode === "RTZ") return BigInt(t);
  if (mode === "RTP") return BigInt(Math.ceil(v));
  if (mode === "RTN") return BigInt(Math.floor(v));
  const increment = fraction > 0.5 || (fraction === 0.5 && (mode === "RNA" || t % 2 !== 0));
  return BigInt(increment ? t + Math.sign(v) : t);
}
function fixed(value, places) {
  const bits = floatBits(value);
  const exponent = (bits >> 52n) & 2047n;
  const significand = bits & ((1n << 52n) - 1n);
  const scaled = (exponent ? significand + (1n << 52n) : significand) * (10n ** places);
  const shift = (exponent || 1n) - 1075n;
  let rounded = scaled << shift;
  if (shift < 0n) {
    const remainder = scaled - (rounded << -shift);
    const halfway = 1n << (-shift - 1n);
    if (remainder > halfway || (remainder === halfway && rounded % 2n)) rounded++;
  }
  const n = Number(places);
  const digits = String(rounded).padStart(n + 1, "0");
  return (bits >> 63n ? "-" : "") + (n ? digits.slice(0, -n) + "." + digits.slice(-n) : digits);
}
function isReverse(tag) {
  return tag === "std::order::Reverse" || (typeof tag === "string" && /^#\d+::std::order::Reverse$/.test(tag));
}
function sortable(value) {
  if (value?.tag === "@tuple") return value.fields.map(sortable);
  // Arrays and options of ordered keys sort lexicographically (ADR 0115).
  if (plainArray(value)) return value.map(sortable);
  if (value?.tag === "Some") return { tag: "Some", fields: [sortable(value.fields[0])] };
  if (isReverse(value?.tag) && value.fields?.length === 1) return new Descending(sortable(value.fields[0]));
  if (typeof value !== "number") return value;
  if (Number.isNaN(value)) return 1n << 64n;
  const bits = floatBits(value);
  return bits >> 63n ? ~bits : bits;
}
function relativePath(s) {
  return !/[\\:\0]/u.test(s) && s.split("/").every(part => part !== "" && part !== "." && part !== "..");
}
// Lazy callbacks execute in the consuming task and stack frame. A stored
// pipeline can outlive the call that constructed it and be traversed again.
function iterable(value, ctx = hookRoot, span = "0:0:0") {
  // @with enumSet
  if (value.enumSet !== undefined) return enumSetItems(value, "");
  // @with enumMap
  if (value.enumMap !== undefined) return value.variants.map(tag => variant(tag, [], ""));
  // @with emptyQueue
  if (value.queue === "BinaryHeap") return priorityOrder(value, ctx, span);
  // @with emptyQueue
  if (value.queue === "Deque") return queueItems(value, ctx, span);
  // @with soaValue
  if (value.soa) return soaRows(value);
  // @with ~::WgIter "coreIterator"
  if (value.name === "<prelude>::WgIter" || value.name === "std::wasmgc_prelude::WgIter") return coreTraversal(value, ctx, span);
  if (value.iterate) return value.iterate(ctx);
  if (value instanceof Set || value instanceof Map) {
    const cache = sortedKeys(value);
    return cache.keys.slice(cache.start);
  }
  return value;
}
// Match Cursor::poll: only opening a child input adds a level. Stages
// such as map and step_by share the same cursor, as does a direct reverse.
function childCursor(ctx, span) {
  const cursorDepth = (ctx.cursorDepth ?? 0) + 1;
  if (cursorDepth >= 512) fail(ctx.cursorSite ?? span, "SHK-R005", "iterator depth limit exceeded");
  return { ...ctx, cursorDepth };
}
function invoke(ctx, fn, span, ...args) {
  // Closures report the call site. Named functions check at their definition.
  if (ctx.depth >= CALL_LIMIT && fn[depth]) fail(span, "SHK-R005", "call depth limit exceeded");
  // What a callback returns may be stored anywhere: it keeps no marks,
  // except the accumulator of a consuming callback (ADR 0158, 0171).
  const result = fn(ctx, ...args);
  return fn[CONSUMES] ? result : share(result);
}
function reduceNumbers(ctx, values, op, bits, dtype, span) {
  const sum = op === "sum";
  let result = bits ? (sum ? 0n : 1n) : (sum ? 0 : 1);
  for (const item of iterable(values, { ...ctx, cursorSite: span })) {
    result = binary(result, sum ? "+" : "*", item, bits, span);
    if (!bits) result = rounded(dtype, result);
  }
  return result;
}

// Match the reference merge order, including which call traps first.
// ADR 0091: the k best elements by the ranks of operations.rs (better key
// first, then the earlier element). A max-heap of ranks keeps the worst kept
// element at its root, so each element costs O(log k).
function bestOf(ctx, v, op, k, selector, span) {
  if (k < 0n) fail(span, "SHK-R007", "invalid " + op + " count");
  const sign = op.startsWith("top") ? -1 : 1, heap = [];
  const rank = (x, y) => sign * compare(x.key, y.key, ctx, span) || x.serial - y.serial;
  const swap = (i, j) => { [heap[i], heap[j]] = [heap[j], heap[i]]; };
  let serial = 0;
  if (k > 0n) for (const item of iterable(v, ctx)) {
    const entry = {key: sortable(selector ? invoke(ctx, selector, span, item) : item), serial: serial++, item};
    if (BigInt(heap.length) < k) {
      heap.push(entry);
      for (let i = heap.length - 1; i > 0 && rank(heap[(i - 1) >> 1], heap[i]) < 0; i = (i - 1) >> 1)
        swap(i, (i - 1) >> 1);
    } else if (rank(entry, heap[0]) < 0) {
      heap[0] = entry;
      for (let i = 0; ;) {
        let worst = i;
        for (const child of [2 * i + 1, 2 * i + 2])
          if (child < heap.length && rank(heap[worst], heap[child]) < 0) worst = child;
        if (worst === i) break;
        swap(i, worst);
        i = worst;
      }
    }
  }
  return array(heap.sort(rank).map(entry => entry.item), span);
}
function stableSort(ctx, values, cmp, span) {
  let input = values.slice(), output = [];
  for (let width = 1; width < values.length; width *= 2) {
    for (let start = 0; start < values.length; start += width * 2) {
      const mid = Math.min(start + width, values.length);
      const end = Math.min(start + width * 2, values.length);
      let left = start, right = mid;
      while (left < mid || right < end) {
        if (right === end || (left < mid && invoke(ctx, cmp, span, input[left], input[right]) <= 0n))
          output.push(input[left++]);
        else output.push(input[right++]);
      }
    }
    [input, output] = [output, input];
    output.length = 0;
  }
  return array(input, span);
}

function zipIterator(left, right, span) {
  return aggregate({ *iterate(ctx) {
    if (right.limit === 0n) return;
    const nested = childCursor(ctx, span);
    const a = iterable(left, nested)[Symbol.iterator]();
    let b, failure;
    try {
      for (let i = 0n; right.limit === undefined || i < right.limit; i++) {
        const x = a.next();
        if (x.done) return;
        b ??= iterable(right, nested)[Symbol.iterator]();
        const y = b.next();
        if (y.done) return;
        yield variant("@tuple", [x.value, y.value], span);
      }
    } catch (e) {
      failure = e;
    } finally {
      // Close the right branch first. A later cleanup must not mask a trap.
      try { b?.return?.(); } catch (e) { failure ??= e; }
      try { a.return?.(); } catch (e) { failure ??= e; }
      if (failure) throw failure;
    }
  }}, [left, right], span);
}

// Bulk Array[F64] kernels and Array[Bool].select (ADR 0090), mirroring
// shiki-interpreter/src/bulk.rs operation for operation.
const BULK = new Set(["add", "sub", "mul", "div", "scale", "add_scaled", "shift", "shift2d", "roll2d", "stencil2d", "select"]);
function bulkSame(n, m, span) {
  if (n !== m) fail(span, "SHK-R007", "array lengths differ: " + n + " and " + m);
  return n;
}
function bulkRows(nx, len, span) {
  if (nx <= 0n || BigInt(len) % nx !== 0n) fail(span, "SHK-R007", "invalid grid width " + nx + " for " + len + " elements");
  return len / Number(nx);
}
// An offset of at least the length behaves like the length itself.
function bulkOffset(d, n) { return d > BigInt(n) ? n : d < -BigInt(n) ? -n : Number(d); }
function bulk(v, op, args, span) {
  const [a, b, c, d] = args;
  const n = v.length, out = new Array(n);
  switch (op) {
    case "add": case "sub": case "mul": case "div": {
      bulkSame(n, a.length, span);
      for (let i = 0; i < n; i++) {
        const x = v[i], y = a[i];
        out[i] = op === "add" ? x + y : op === "sub" ? x - y : op === "mul" ? x * y : x / y;
      }
      break;
    }
    case "scale": for (let i = 0; i < n; i++) out[i] = v[i] * a; break;
    case "add_scaled": {
      bulkSame(n, b.length, span);
      for (let i = 0; i < n; i++) out[i] = v[i] + a * b[i];
      break;
    }
    case "select": {
      bulkSame(a.length, b.length, span);
      bulkSame(n, a.length, span);
      for (let i = 0; i < n; i++) out[i] = v[i] ? a[i] : b[i];
      break;
    }
    case "shift": {
      const k = bulkOffset(a, n);
      for (let i = 0; i < n; i++) out[i] = i + k >= 0 && i + k < n ? v[i + k] : b;
      break;
    }
    case "shift2d": {
      const ny = bulkRows(a, n, span), w = n / Math.max(ny, 1), dx = bulkOffset(b, w), dy = bulkOffset(c, ny);
      for (let y = 0; y < ny; y++) for (let x = 0; x < w; x++) {
        const r = y + dy, q = x + dx;
        out[y * w + x] = r >= 0 && r < ny && q >= 0 && q < w ? v[r * w + q] : d;
      }
      break;
    }
    case "roll2d": {
      const ny = bulkRows(a, n, span);
      if (n === 0) break;
      const w = n / ny;
      const sx = Number(((b % BigInt(w)) + BigInt(w)) % BigInt(w)), sy = Number(((c % BigInt(ny)) + BigInt(ny)) % BigInt(ny));
      for (let y = 0; y < ny; y++) for (let x = 0; x < w; x++) out[y * w + x] = v[((y + sy) % ny) * w + (x + sx) % w];
      break;
    }
    case "stencil2d": {
      const ny = bulkRows(a, n, span);
      if (b.length !== 9) fail(span, "SHK-R007", "expected 9 stencil weights, got " + b.length);
      const w = n / Math.max(ny, 1), terms = [];
      for (let k = 0; k < 9; k++) if (b[k] !== 0) terms.push([Math.floor(k / 3) - 1, (k % 3) - 1, b[k]]);
      for (let y = 0; y < ny; y++) for (let x = 0; x < w; x++) {
        if (x === 0 || y === 0 || x + 1 === w || y + 1 === ny) { out[y * w + x] = c; continue; }
        let sum;
        for (const [dy, dx, weight] of terms) {
          const term = weight * v[(y + dy) * w + x + dx];
          sum = sum === undefined ? term : sum + term;
        }
        out[y * w + x] = sum === undefined ? 0 : sum;
      }
      break;
    }
  }
  return array(out, span);
}
// The consuming Array updates of ADR 0115 on `values`, which the caller
// owns: a fresh copy, or a local that owns its storage (ownedMethod).
function arrayUpdate(values, op, [a, b], span) {
  const length = values.length;
  const index = (i, limit) => {
    if (i < 0n || i >= BigInt(limit)) fail(span, "SHK-R007", "index " + i + " out of bounds for length " + length);
    return Number(i);
  };
  switch (op) {
    case "insert":
      values.splice(index(a, length + 1), 0, b);
      return deepen(values, b, span);
    case "remove_at": values.splice(index(a, length), 1); return values;
    case "set": values[index(a, length)] = b; return deepen(values, b, span);
    case "swap": {
      const i = index(a, length), j = index(b, length);
      [values[i], values[j]] = [values[j], values[i]];
      return values;
    }
    default: {
      // Modular like Int.rotate_left: a negative count turns the other way.
      if (!length) return values;
      const n = BigInt(length);
      let k = Number(((a % n) + n) % n);
      if (op === "rotate_right") k = (length - k) % length;
      // One by one: spreading a long segment into push overflows the
      // engine's argument limit.
      for (const x of values.splice(0, k)) values.push(x);
      return values;
    }
  }
}
function arrayMethod(ctx, v, op, args, span, some, none) {
  const [a] = args;
  switch (op) {
    case "pop": return v.length ? some(variant("@tuple", [v[v.length - 1], array(v.slice(0, -1), span)], span)) : none();
    case "insert": case "remove_at": case "swap": case "rotate_left": case "rotate_right": case "set":
      return arrayUpdate(array(v.slice(), span), op, args, span);
    case "fill": return array(v.map(() => a), span);
    case "split_at":
      if (a < 0n || a > BigInt(v.length)) fail(span, "SHK-R007", "index " + a + " out of bounds for length " + v.length);
      return variant("@tuple", [array(v.slice(0, Number(a)), span), array(v.slice(Number(a)), span)], span);
    case "is_sorted":
      for (let i = 1; i < v.length; i++)
        if (compare(sortable(v[i - 1]), sortable(v[i]), ctx, span) > 0) return false;
      return true;
    case "flatten": return array(v.flat(), span);
    // ADR 0327.
    case "par_map": return array(v.map(x => invoke(ctx, a, span, x)), span);
    case "par_reduce": {
      const combine = (x, y) => invoke(ctx, args[1], span, x, y);
      let level = [];
      for (let start = 0; start < v.length; start += 256) {
        let acc = v[start];
        for (let i = start + 1; i < Math.min(start + 256, v.length); ++i)
          acc = combine(acc, v[i]);
        level.push(acc);
      }
      while (level.length > 1) {
        const next = [];
        for (let i = 0; i < level.length; i += 2)
          next.push(i + 1 < level.length ? combine(level[i], level[i + 1]) : level[i]);
        level = next;
      }
      return level.length ? combine(a, level[0]) : a;
    }
    case "par_filter":
    // ADR 0143.
    case "retain": return array(v.filter(x => invoke(ctx, a, span, x)), span);
    case "starts_with": case "ends_with": {
      if (a.length > v.length) return false;
      const at = op === "starts_with" ? 0 : v.length - a.length;
      return a.every((x, i) => equal(v[at + i], x));
    }
    case "last_index_of": {
      for (let i = v.length - 1; i >= 0; i--) if (equal(v[i], a)) return some(BigInt(i));
      return none();
    }
    case "chunks_exact": {
      if (a <= 0n) fail(span, "SHK-R007", "invalid chunks_exact count");
      const size = a > BigInt(v.length) ? v.length + 1 : Number(a), result = [];
      for (let i = 0; i + size <= v.length; i += size) result.push(array(v.slice(i, i + size), span));
      return array(result, span);
    }
    case "dedup_by_key": case "unique_by_key": {
      const keys = v.map(x => invoke(ctx, a, span, x));
      const kept = op === "dedup_by_key"
        ? v.filter((x, i) => !i || !equal(keys[i - 1], keys[i]))
        : uniqueIndices(keys).map(i => v[i]);
      return array(kept, span);
    }
    case "join": return v.map(x => typeof x === "string" ? x : display(x)).join(a);
  }
}
// The index of the first occurrence of each distinct value under ==, as
// operations.rs unique_indices: NaN never repeats and -0 equals 0.
function uniqueIndices(values) {
  const seen = new Set(), result = [];
  values.forEach((x, i) => {
    if (typeof x === "object") {
      if (!result.some(j => equal(values[j], x))) result.push(i);
    } else if (Number.isNaN(x) || !seen.has(x)) {
      seen.add(x);
      result.push(i);
    }
  });
  return result;
}
// Set algebra (ADR 0115) on interned keys; to_array follows key order.
function setMethod(v, op, a, span) {
  const copy = keys => aggregate(new Set(keys), [], span);
  switch (op) {
    case "union": return copy([...v, ...a]);
    case "intersection": return copy([...v].filter(k => a.has(k)));
    case "difference": return copy([...v].filter(k => !a.has(k)));
    case "symmetric_difference": return copy([...[...v].filter(k => !a.has(k)), ...[...a].filter(k => !v.has(k))]);
    case "is_subset": return [...v].every(k => a.has(k));
    case "is_superset": return [...a].every(k => v.has(k));
    case "is_disjoint": return [...v].every(k => !a.has(k));
    case "to_array": return array(iterable(v), span);
  }
}
// Map helpers (ADR 0115). Callbacks run in key order, as in operations.rs.
function mapMethod(ctx, v, op, [a, b, c], span) {
  const result = entries => aggregate(entries, entries.values(), span);
  switch (op) {
    case "get_or": { const key = keyOf(a); return v.has(key) ? v.get(key) : b; }
    case "__key": case "__value": return a;
    case "__entry": {
      const key = keyOf(a);
      if (!v.has(key)) fail(span, "SHK-R007", "key " + display(a) + " not found in Map");
      return v.get(key);
    }
    // The value that the following `update` replaces, and whose depth does
    // not count.
    case "__seed": {
      const key = keyOf(a);
      if (v.has(key)) return v;
      const copy = new Map(v);
      copy.set(key, b);
      copy[depth] = v[depth];
      return copy;
    }
    case "update": case "upsert": {
      const key = keyOf(a), f = op === "update" ? b : c;
      if (!v.has(key) && op === "update") return v;
      const copy = new Map(v);
      copy.set(key, v.has(key) ? invoke(ctx, f, span, v.get(key)) : b);
      return result(copy);
    }
    case "merge": {
      const copy = new Map(v);
      for (const [key, value] of a) copy.set(key, value);
      return result(copy);
    }
    case "filter": case "map_values": {
      const out = new Map();
      for (const key of iterable(v)) {
        const value = v.get(key);
        if (op === "map_values") out.set(key, invoke(ctx, a, span, value));
        else if (invoke(ctx, a, span, key, value)) out.set(key, value);
      }
      return result(out);
    }
  }
}
// Integer helpers of every width (ADR 0115). `bits` is negative for a
// signed type; overflow traps unless the method is checked.
function integerMethod(v, op, a, bits, span, some, none) {
  const limits = () => {
    const upper = (1n << BigInt(bits < 0 ? -bits - 1 : bits)) - 1n;
    return [bits < 0 ? -upper - 1n : 0n, upper];
  };
  const saturate = x => { const [lower, upper] = limits(); return x > upper ? upper : x < lower ? lower : x; };
  const fits = x => wrap(x, bits) === x;
  const power = () => {
    if (a < 0n) return null;
    if (v === 0n || v === 1n || a === 0n) return a === 0n ? 1n : v;
    if (v === -1n) return a % 2n === 0n ? 1n : -1n;
    if (a > 130n) return null;
    const y = v ** a;
    return fits(y) ? y : null;
  };
  switch (op) {
    case "wrapping_sub": return wrap(v - a, bits);
    case "wrapping_mul": return wrap(v * a, bits);
    case "wrapping_neg": return wrap(-v, bits);
    case "saturating_sub": return saturate(v - a);
    case "saturating_mul": return saturate(v * a);
    case "signum": return v > 0n ? 1n : v < 0n ? -1n : 0n;
    case "rem_euclid": case "div_euclid": {
      if (a === 0n) fail(span, "SHK-R002", "division by zero");
      let r = v % a;
      if (r < 0n) r += a < 0n ? -a : a;
      const q = (v - r) / a;
      if (!fits(q)) fail(span, "SHK-R001", "integer overflow");
      return op === "rem_euclid" ? r : q;
    }
    // ADR 0137: None instead of a trap for invalid arguments or overflow.
    case "isqrt": {
      if (v < 0n) return none();
      let x = BigInt(Math.floor(Math.sqrt(Number(v))));
      while (x * x > v) x -= 1n;
      while ((x + 1n) * (x + 1n) <= v) x += 1n;
      return some(x);
    }
    case "ilog2": case "ilog10": {
      if (v <= 0n) return none();
      return some(BigInt(op === "ilog2" ? v.toString(2).length - 1 : v.toString(10).length - 1));
    }
    case "abs_diff": { const d = v > a ? v - a : a - v; return fits(d) ? some(d) : none(); }
    case "then": return v === 0n ? a : v;
    case "gcd": case "lcm": {
      let x = v < 0n ? -v : v, y = a < 0n ? -a : a;
      while (y !== 0n) [x, y] = [y, x % y];
      const r = op === "gcd" ? x : x === 0n ? 0n : (v < 0n ? -v : v) / x * (a < 0n ? -a : a);
      return fits(r) ? some(r) : none();
    }
    case "is_power_of_two": return v > 0n && (v & (v - 1n)) === 0n;
    case "checked_neg": return fits(-v) ? some(-v) : none();
    case "checked_abs": { const x = v < 0n ? -v : v; return fits(x) ? some(x) : none(); }
    case "abs": { const x = v < 0n ? -v : v; if (!fits(x)) fail(span, "SHK-R001", "integer overflow"); return x; }
    case "checked_pow": { const y = power(); return y === null ? none() : some(y); }
    case "pow": {
      if (a < 0n) fail(span, "SHK-R007", "negative integer exponent");
      const y = power();
      if (y === null) fail(span, "SHK-R001", "integer overflow");
      return y;
    }
    case "to_string_radix":
      if (a < 2n || a > 36n) fail(span, "SHK-R007", "invalid radix: expected 2..=36");
      return v.toString(Number(a));
  }
}
const INTEGER_METHODS = new Set(["wrapping_sub", "wrapping_mul", "wrapping_neg", "saturating_sub", "saturating_mul",
  "signum", "rem_euclid", "div_euclid", "checked_neg", "checked_abs", "checked_pow", "to_string_radix", "isqrt", "ilog2", "ilog10", "abs_diff", "gcd", "lcm", "is_power_of_two", "then"]);
// The length of an array, Map, Set or String.
function lengthOf(v) {
  if (typeof v !== "string") return BigInt(v.length ?? v.size);
  return BigInt((scalars(v) ?? v).length);
}
function method(ctx, v, op, args, bits, span) {
  if (Array.isArray(v) && BULK.has(op)) return bulk(v, op, args, span);
  if (v?.iterate) ctx = { ...ctx, cursorSite: span };
  const [a, b] = args;
  const some = x => variant("Some", [x], span);
  const none = () => variant("None", [], span);
  // @with emptyQueue
  if (v?.queue && op !== "iter") return queueMethod(ctx, v, op, a, span, some, none);
  // @with enumSet
  if (v?.enumSet !== undefined) {
    switch (op) {
      case "len": return enumSetLen(v.bits);
      case "is_empty": return v.bits === 0n;
      case "contains": return ((v.bits >> BigInt(v.variants.indexOf(a.tag))) & 1n) !== 0n;
      case "insert": return enumSet(v.enumSet, v.variants, v.bits | (1n << BigInt(v.variants.indexOf(a.tag))), span);
      case "remove": return enumSet(v.enumSet, v.variants, v.bits & ~(1n << BigInt(v.variants.indexOf(a.tag))), span);
      case "union": return enumSet(v.enumSet, v.variants, v.bits | a.bits, span);
      case "intersection": return enumSet(v.enumSet, v.variants, v.bits & a.bits, span);
      case "difference": return enumSet(v.enumSet, v.variants, v.bits & ~a.bits, span);
      case "symmetric_difference": return enumSet(v.enumSet, v.variants, v.bits ^ a.bits, span);
      case "is_subset": return (v.bits & ~a.bits) === 0n;
      case "is_superset": return (a.bits & ~v.bits) === 0n;
      case "to_array": return array(enumSetItems(v, span), span);
      case "iter": {
        const items = enumSetItems(v, span);
        return { [depth]: 1, limit: BigInt(items.length), *iterate() { yield* items; }, *backward() { for (let i = items.length; i > 0;) yield items[--i]; } };
      }
    }
  }
  // @with enumMap
  if (v?.enumMap !== undefined) {
    switch (op) {
      case "len": return BigInt(v.values.length);
      case "is_empty": return v.values.length === 0;
      case "get": return v.values[v.variants.indexOf(a.tag)];
      case "set": case "with": return replace(v, a, b, span);
      case "keys": return {
        [depth]: 1, limit: BigInt(v.variants.length),
        *iterate() { for (const t of v.variants) yield variant(t, [], span); },
        *backward() { for (let i = v.variants.length; i > 0;) yield variant(v.variants[--i], [], span); }
      };
      case "values": return {
        [depth]: v[depth], limit: BigInt(v.values.length),
        *iterate() { yield* v.values; },
        *backward() { for (let i = v.values.length; i > 0;) yield v.values[--i]; }
      };
      case "entries": case "iter": return {
        [depth]: v[depth] + 1, limit: BigInt(v.values.length),
        *iterate() { for (let i = 0; i < v.variants.length; i++) yield variant("@tuple", [variant(v.variants[i], [], span), v.values[i]], span); },
        *backward() { for (let i = v.variants.length - 1; i >= 0; i--) yield variant("@tuple", [variant(v.variants[i], [], span), v.values[i]], span); }
      };
    }
  }
  // @with emptyQueue
  if (v?.queue === "Deque") v = array(queueItems(v), span);
  // @with soaValue
  if (v?.soa) {
    if (op !== "iter") return soaMethod(v, op, a, span, some, none);
    v = array(soaRows(v, span), span);
  }
  if (ARRAY_METHODS.has(op) && plainArray(v)) return arrayMethod(ctx, v, op, args, span, some, none);
  if (SET_METHODS.has(op) && v instanceof Set) return setMethod(v, op, a, span);
  if (MAP_METHODS.has(op) && v instanceof Map) return mapMethod(ctx, v, op, args, span);
  if (typeof v === "bigint" && (INTEGER_METHODS.has(op) || (bits !== -64 && (op === "abs" || op === "pow"))))
    return integerMethod(v, op, a, bits, span, some, none);
  if (op === "iter" && v instanceof Map) op = "entries";
  if ((v instanceof Set || v instanceof Map) && ["min", "max", "min_key", "max_key"].includes(op)) {
    if (!v.size) return none();
    const cache = sortedKeys(v);
    const key = cache.keys[op.startsWith("min") ? cache.start : cache.keys.length - 1];
    return some(v instanceof Map && !op.endsWith("_key") ? variant("@tuple", [key, v.get(key)], span) : key);
  }
  const success = v?.tag === "Ok" || v?.tag === "Some";
  // Variant callbacks are evaluated at most once. Iterator map/filter below
  // remain lazy and can be traversed repeatedly.
  if ((success || v?.tag === "Err" || v?.tag === "None") && VARIANT_METHODS.has(op))
    return variantMethod(ctx, v, op, args, bits, span, success, some, none);
  if (typeof v === "bigint" || typeof v === "number") {
    if (op === "min") return floatMin(v, a);
    if (op === "max") return floatMax(v, a);
  }
  if (typeof v === "string") {
    // ADR 0143. Patterns of trim_*_matches are character sets.
    switch (op) {
      case "trim_start_matches": case "trim_end_matches": {
        const chars = Array.from(v), drop = new Set(Array.from(a));
        let start = 0, end = chars.length;
        if (op === "trim_start_matches") while (start < end && drop.has(chars[start])) start++;
        else while (end > start && drop.has(chars[end - 1])) end--;
        return chars.slice(start, end).join("");
      }
      case "count": {
        if (a === "") return BigInt(Array.from(v).length + 1);
        let n = 0n;
        for (let i = v.indexOf(a); i >= 0; i = v.indexOf(a, i + a.length)) n++;
        return n;
      }
      case "rsplit": return array((a === "" ? ["", ...v, ""] : v.split(a)).reverse(), span);
      case "char_byte_indices": return {
        [depth]: 1,
        *iterate() {
          let offset = 0n;
          for (const c of v) {
            yield variant("@tuple", [offset, c], span);
            const n = c.codePointAt(0);
            offset += n < 128 ? 1n : n < 2048 ? 2n : n < 65536 ? 3n : 4n;
          }
        },
      };
      case "char_indices": return method(ctx, method(ctx, v, "chars", [], bits, span), "enumerate", [], bits, span);
    }
  }
  if (op === "find" && typeof v === "string") {
    const pos = v.indexOf(a);
    return pos < 0 ? none() : some(BigInt(Array.from(v.slice(0, pos)).length));
  }
  if (op.startsWith("checked_")) {
    const symbol = { checked_add: "+", checked_sub: "-", checked_mul: "*", checked_div: "/", checked_rem: "%" }[op];
    const result = integer(v, symbol, a, bits);
    return result === null ? none() : some(result);
  }
  switch (op) {
    case "count_ones": case "count_zeros": case "leading_zeros": case "trailing_zeros":
    case "rotate_left": case "rotate_right": case "swap_bytes": case "bit": case "with_bit":
      return bitMethod(v, op, a, b, bits, span);
    case "wrapping_add": return wrap(v + a, bits);
    case "saturating_add": {
      const upper = (1n << BigInt(bits < 0 ? -bits - 1 : bits)) - 1n;
      const lower = bits < 0 ? -upper - 1n : 0n;
      return v + a > upper ? upper : v + a < lower ? lower : v + a;
    }
    case "to_int":
      if (typeof v === "number")
        return v >= -(2 ** 63) && v < 2 ** 63 ? some(BigInt(Math.trunc(v))) : none();
      return convertInteger(v, -64, span);
    case "to_f64_round": case "to_int_round": return roundedConversion(v, a, span);
    case "to_f64":
      if (typeof v !== "string") return Number(v); // explicit Shiki conversion
      return /^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$/u.test(v) && Number.isFinite(Number(v))
        ? some(Number(v)) : none();
    case "coordinates":
      return variant("@tuple", [v[0]?.unit ?? "", array(v.map(x => x.value ?? x), span)], span);
    case "stop_gradient": return v;
    case "to_string": return display(v);
    case "is_finite": return Number.isFinite(v);
    case "is_nan": return Number.isNaN(v);
    case "is_infinite": return v === Infinity || v === -Infinity;
    case "cbrt": return fmCbrt(v);
    // F64 additions (ADR 0137), on the shared fdlibm port.
    case "fract": return v - Math.trunc(v);
    case "recip": return 1 / v;
    case "to_degrees": return v * (180 / Math.PI);
    case "to_radians": return v * (Math.PI / 180);
    case "exp2": return fmPow(2, v);
    case "ln_1p": return fmLog1p(v);
    case "exp_m1": return fmExpm1(v);
    case "asinh": return fmAsinh(v);
    case "acosh": return fmAcosh(v);
    case "atanh": return fmAtanh(v);
    case "log": return fmLog(v) / fmLog(a);
    case "copysign": return (Object.is(a, -0) || a < 0 || (Number.isNaN(a) && floatBits(a) >> 63n)) ? -Math.abs(v) : Math.abs(v);
    case "mul_add": return fmaF64(v, a, b);
    case "is_sign_negative": return v < 0 || Object.is(v, -0) || (Number.isNaN(v) && (floatBits(v) >> 63n) === 1n);
    case "is_sign_positive": return !(v < 0 || Object.is(v, -0) || (Number.isNaN(v) && (floatBits(v) >> 63n) === 1n));
    case "to_bits": return floatBits(v);
    case "to_char": return charFromInt(v, span);
    case "to_fixed": return Number.isFinite(v) && a >= 0n && a <= 18n ? some(fixed(v, a)) : none();
    case "abs": return typeof v === "bigint" ? (v < 0n ? negate(v, -64, span) : v) : Math.abs(v);
    case "floor": case "ceil": case "trunc": return Math[op](v);
    // Shared transcendental implementation (ADR 0135), not the engine's Math.
    case "tan": return fmTan(v);
    case "asin": return fmAsin(v);
    case "acos": return fmAcos(v);
    case "atan": return fmAtan(v);
    case "sinh": return fmSinh(v);
    case "cosh": return fmCosh(v);
    case "log10": return fmLog10(v);
    case "log2": return fmLog2(v);
    case "atan2": return fmAtan2(v, a);
    case "hypot": return fmHypot(v, a);
    case "total_cmp": return totalCmp(v, a);
    case "cmp": return BigInt(floatOrder(v, a));
    case "round": return roundAway(v);
    case "signum": return Number.isNaN(v) ? NaN : (v < 0 || Object.is(v, -0) ? -1 : 1);
    case "pow": case "powi": return scalarPower(v, a, span);
    case "clamp":
      if (!(a <= b)) fail(span, "SHK-R007", "invalid clamp bounds");
      return v < a ? a : v > b ? b : v;
    case "format": {
      if (typeof v === "number" && !Number.isFinite(v)) return none();
      const text = formatField(v, a);
      return text === null ? none() : some(text);
    }
    case "chars": return {
      [depth]: 1,
      *iterate() { yield* v; },
      *backward() {
        // Shiki text consists of Unicode scalars. Yield each surrogate pair
        // together without buffering the input or visiting a skipped prefix.
        for (let end = v.length; end > 0;) {
          const last = v.charCodeAt(end - 1);
          const start = end - (last >= 0xdc00 && last <= 0xdfff ? 2 : 1);
          yield v.slice(start, end);
          end = start;
        }
      }
    };
    case "to_lower":
    case "to_upper": return mapCase(v, op, span);
    case "replace": case "pad_start": case "pad_end": case "repeat": return sizedString(v, op, a, b, span);
    case "split_whitespace": return array(v.match(/\P{White_Space}+/gu) ?? [], span);
    case "substring": {
      const chars = Array.from(v);
      return a < 0n || b < a || b > BigInt(chars.length) ? none() : some(chars.slice(Number(a), Number(b)).join(""));
    }
    case "sqrt": return Math.sqrt(v);
    case "sin": return fmSin(v);
    case "cos": return fmCos(v);
    case "exp": return fmExp(v);
    case "tanh": return fmTanh(v);
    case "ln": return fmLog(v);
    case "is_none": case "is_err": return !success;
    case "is_some": case "is_ok": return success;
    case "unwrap_or": return success ? v.fields[0] : a;
    case "ok_or": return success ? variant("Ok", v.fields, span) : variant("Err", [a], span);
    case "map_err": return success ? v : variant("Err", [invoke(ctx, a, span, v.fields[0])], span);
    case "len": return lengthOf(v);
    case "is_empty": return (v.length ?? v.size) === 0;
    case "get": {
      if (v instanceof Map) return v.has(keyOf(a)) ? some(v.get(keyOf(a))) : none();
      const items = typeof v === "string" ? scalars(v) ?? v : v;
      return a < 0n || a >= BigInt(items.length) ? none() : some(items[a]);
    }
    case "contains_key": return v.has(keyOf(a));
    case "contains_value": for (const x of v.values()) if (equal(x, a)) return true; return false;
    case "contains": return Array.isArray(v) ? v.some(x => equal(x, a)) : v instanceof Set ? v.has(keyOf(a)) : v.includes(a);
    case "index_of": {
      const i = v.findIndex(x => equal(x, a));
      return i < 0 ? none() : some(BigInt(i));
    }
    case "is_permutation_of": return permutationOf(v, a);
    case "starts_with": return v.startsWith(a);
    case "ends_with": return v.endsWith(a);
    case "byte_len": return BigInt(textSize(v));
    case "trim": return v.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
    case "trim_start": return v.replace(/^\p{White_Space}+/u, "");
    case "trim_end": return v.replace(/\p{White_Space}+$/u, "");
    case "trim_matches": return trimMatches(v, a);
    case "strip_prefix": return v.startsWith(a) ? some(v.slice(a.length)) : none();
    case "strip_suffix": return v.endsWith(a) ? some(v.slice(0, v.length - a.length)) : none();
    case "split_once": case "rsplit_once": {
      const i = op === "split_once" ? v.indexOf(a) : v.lastIndexOf(a);
      return i < 0 ? none() : some(variant("@tuple", [v.slice(0, i), v.slice(i + a.length)], span));
    }
    case "rfind": {
      if (typeof v === "string") {
        const i = v.lastIndexOf(a);
        return i < 0 ? none() : some(BigInt(Array.from(v.slice(0, i)).length));
      }
      const cur = { ...ctx, cursorSite: span };
      const rev = v.backward ? v.backward(cur) : [...iterable(v, childCursor(cur, span))].reverse();
      for (const x of rev) if (invoke(ctx, a, span, x)) return some(x);
      return none();
    }
    case "rposition": {
      const cur = { ...ctx, cursorSite: span };
      if (v.stride) {
        let fromBack = 0n;
        for (const x of v.backward()) {
          if (invoke(ctx, a, span, x)) {
            const front = v.limit - 1n - fromBack;
            if (front > 9223372036854775807n) fail(span, "SHK-R001", "iterator count overflow");
            return some(front);
          }
          fromBack++;
        }
        return none();
      }
      const items = [...iterable(v, cur)];
      for (let i = items.length - 1; i >= 0; i--) {
        if (invoke(ctx, a, span, items[i])) return some(BigInt(i));
      }
      return none();
    }
    case "splitn": return array(splitText(v, b, countLimit(a, op, span)), span);
    case "replacen": return replaceText(v, op, a, b, countLimit(args[2], op, span), span);
    case "is_ascii": return /^[\0-\x7f]*$/u.test(v);
    case "eq_ignore_case": return v.toLowerCase() === a.toLowerCase();
    case "lines": {
      const parts = v.split(/\r?\n/u);
      if (parts.at(-1) === "") parts.pop();
      return array(parts, span);
    }
    case "join_path": return relativePath(v) && relativePath(a) ? some(v + "/" + a) : none();
    case "file_name": return relativePath(v) ? some(v.split("/").at(-1)) : none();
    case "parent": return relativePath(v) && v.includes("/") ? some(v.slice(0, v.lastIndexOf("/"))) : none();
    case "split": return array(a === "" ? ["", ...v, ""] : v.split(a), span);
    case "insert": case "remove": {
      const copy = v instanceof Map ? new Map(v) : new Set(v);
      if (op === "remove") copy.delete(keyOf(a));
      else if (copy instanceof Map) copy.set(keyOf(a), b);
      else copy.add(keyOf(a));
      return aggregate(copy, copy.values(), span);
    }
    case "join": return v.join(a);
    case "sort_by": return stableSort(ctx, v, a, span);
    case "sort_by_key": {
      const pairs = v.map(x => [sortable(invoke(ctx, a, span, x)), x]);
      return array(pairs.sort((x, y) => compare(x[0], y[0], ctx, span)).map(pair => pair[1]), span);
    }
    case "binary_search": case "binary_search_by_key": {
      // Leftmost match or insertion point, probing the same midpoints as
      // operations.rs.
      const target = sortable(a);
      let lo = 0, hi = v.length, hit = false;
      while (lo < hi) {
        const mid = lo + Math.floor((hi - lo) / 2);
        const c = compare(sortable(b ? invoke(ctx, b, span, v[mid]) : v[mid]), target, ctx, span);
        if (c < 0) lo = mid + 1;
        else { hi = mid; hit = c === 0; }
      }
      return variant(hit ? "Ok" : "Err", [BigInt(lo)], span);
    }
    case "partition": {
      const yes = [], no = [];
      for (const x of iterable(v, ctx)) (invoke(ctx, a, span, x) ? yes : no).push(x);
      return variant("@tuple", [array(yes, span), array(no, span)], span);
    }
    case "group_by_key": {
      const runs = [];
      for (const x of iterable(v, ctx)) {
        const key = invoke(ctx, a, span, x), last = runs.at(-1);
        if (last && equal(last[0], key)) last[1].push(x);
        else runs.push([key, [x]]);
      }
      return array(runs.map(([key, items]) => variant("@tuple", [key, array(items, span)], span)), span);
    }
    case "group_by": {
      const groups = new Map();
      for (const x of iterable(v, ctx)) {
        const key = keyOf(invoke(ctx, a, span, x)), group = groups.get(key);
        if (group) group.push(x);
        else groups.set(key, [x]);
      }
      for (const [key, items] of groups) groups.set(key, array(items, span));
      return aggregate(groups, groups.values(), span);
    }
    case "top_k": case "bottom_k": case "top_k_by_key": case "bottom_k_by_key":
      return bestOf(ctx, v, op, a, b, span);
    case "reachable": return reachable(v, a, b, span);
    case "dedup": return array(v.filter((x, i) => !i || !equal(v[i - 1], x)), span);
    case "unique": {
      const seen = new Set(), result = [];
      for (const x of v) {
        if (typeof x === "object") {
          if (!result.some(y => equal(y, x))) result.push(x);
        } else if (Number.isNaN(x) || !seen.has(x)) {
          seen.add(x);
          result.push(x);
        }
      }
      return array(result, span);
    }
    case "concat": case "extend": return array([...v, ...a], span);
    case "reverse": return typeof v === "string" ? Array.from(v).reverse().join("") : array(v.slice().reverse(), span);
    case "windows": case "chunks": {
      if (a <= 0n) fail(span, "SHK-R007", "invalid " + op + " count");
      const size = Number(a), result = [], windows = op === "windows";
      if (windows && (v.length + 1 - size) * size > 1048576)
        fail(span, "SHK-R005", "window output exceeds element limit");
      for (let i = 0; windows ? i + size <= v.length : i < v.length; i += windows ? 1 : size)
        result.push(array(v.slice(i, i + size), span));
      return array(result, span);
    }
    case "sorted": return array(sortedCopy(ctx, v, span), span);
    case "sorted_desc": return array(sortedCopy(ctx, v, span, true), span);
    case "push": return array([...v, a], span);
    case "slice": return a < 0n || a > b || b > BigInt(v.length) ? none() :
      some(array(v.slice(Number(a), Number(b)), span));
    case "zip": return Array.isArray(v)
      ? array(v.slice(0, a.length).map((x, i) => variant("@tuple", [x, a[i]], span)), span)
      : zipIterator(v, a, span);
    case "min": case "max": case "min_by_key": case "max_by_key": {
      let found = false, answer, best;
      const minimum = op.startsWith("min");
      for (const x of iterable(v, ctx)) {
        const key = sortable(a ? invoke(ctx, a, span, x) : x);
        if (!found || (minimum ? compare(key, best, ctx, span) < 0 : compare(key, best, ctx, span) > 0)) {
          found = true;
          best = key;
          answer = x;
        }
      }
      return found ? some(answer) : none();
    }
    case "nth": {
      if (a < 0n) fail(span, "SHK-R007", "invalid nth count");
      let i = 0n;
      for (const item of iterable(v, ctx)) if (i++ === a) return some(item);
      return none();
    }
    case "next": {
      if (v.snapshotArray) {
        const xs = v.snapshotArray, i = v.snapshotIndex;
        if (i === xs.length) return variant("@tuple", [none(), v], span);
        const tail = {
          [depth]: v[depth], limit: BigInt(xs.length - i - 1),
          snapshotArray: xs, snapshotIndex: i + 1,
          *iterate() { for (let j = i + 1; j < xs.length; j++) yield xs[j]; },
          *backward() { for (let j = xs.length; j > i + 1;) yield xs[--j]; }
        };
        return variant("@tuple", [some(xs[i]), tail], span);
      }
      const head = method(ctx, v, "first", [], bits, span);
      if (head.tag === "None") return variant("@tuple", [head, v], span);
      const source = v.snapshotSource ?? v, offset = (v.snapshotOffset ?? 0n) + 1n;
      const tail = method(ctx, source, "skip", [offset], bits, span);
      tail.snapshotSource = source;
      tail.snapshotOffset = offset;
      return variant("@tuple", [head, tail], span);
    }
    case "first": case "last": case "reduce": {
      let result, found = false;
      for (const x of iterable(v, ctx)) {
        result = op === "reduce" && found ? invoke(ctx, a, span, result, x) : x;
        found = true;
        if (op === "first") break;
      }
      // Only the selected value is wrapped. Earlier elements may be deeper.
      return found ? some(result) : none();
    }
    case "entries": case "iter": case "keys": case "values": return {
      snapshotArray: op === "iter" && Array.isArray(v) ? v : undefined, snapshotIndex: 0,
      [depth]: v[depth], limit: op === "entries" ? undefined : BigInt(v.length ?? v.size),
      backward: Array.isArray(v) ? function*() {
        for (let i = v.length; i > 0;) yield v[--i];
      } : undefined,
      *iterate(ctx) {
        // Rust implements entries as a zip of ordered keys and values.
        if (op === "entries" && v.size) childCursor(ctx, span);
        for (const item of iterable(v, ctx, span))
          yield op === "entries" ? variant("@tuple", [item, v.get(item)], span) :
            op === "values" ? v.get(item) : item;
      }
    };
    case "flatten": return aggregate({ *iterate(ctx) {
      const nested = childCursor(ctx, span);
      for (const x of iterable(v, nested)) {
        if (x?.tag === "Some" || x?.tag === "Ok") yield x.fields[0];
        else if (x?.tag === "None" || x?.tag === "Err") continue;
        else yield* iterable(x, nested);
      }
    }}, [v], span);
    case "intersperse": {
      const pipe = aggregate({ *iterate(ctx) {
        const nested = childCursor(ctx, span);
        let started = false;
        for (const x of iterable(v, nested)) {
          if (started) yield a;
          else started = true;
          yield x;
        }
      }}, [v, a], span);
      if (v.limit !== undefined) pipe.limit = v.limit === 0n ? 0n : v.limit * 2n - 1n;
      return pipe;
    }
    // An empty pass ends the cycle, so an empty input stays empty.
    case "cycle": return aggregate({ *iterate(ctx) {
      const nested = childCursor(ctx, span);
      for (let produced = true; produced;) {
        produced = false;
        for (const x of iterable(v, nested)) { produced = true; yield x; }
      }
    }}, [v], span);
    case "scan": return aggregate({ limit: v.limit, *iterate(ctx) {
      let acc = a;
      const site = ctx.cursorSite ?? span;
      for (const x of iterable(v, ctx)) { acc = invoke(ctx, b, site, acc, x); yield acc; }
    }}, [v, a, b], span);
    case "unzip": {
      const left = [], right = [];
      for (const x of iterable(v, ctx)) { left.push(x.fields[0]); right.push(x.fields[1]); }
      return variant("@tuple", [array(left, span), array(right, span)], span);
    }
    case "collect_string": {
      let text = "";
      for (const x of iterable(v, ctx)) text += x;
      return text;
    }
    case "for_each":
      for (const x of iterable(v, ctx)) invoke(ctx, a, span, x);
      return undefined;
    // Ties keep the earlier element, as min_by_key and max_by_key do.
    case "min_by": case "max_by": {
      let found = false, best;
      for (const x of iterable(v, ctx)) {
        if (!found) { found = true; best = x; continue; }
        const c = invoke(ctx, a, span, x, best);
        if (op === "min_by" ? c < 0n : c > 0n) best = x;
      }
      return found ? some(best) : none();
    }
    case "rev": return aggregate({ limit: v.limit, *iterate(ctx) {
      if (v.backward) yield* v.backward(ctx);
      else yield* [...iterable(v, childCursor(ctx, span))].reverse();
    }}, [v], span);
    case "chain": return aggregate({ *iterate(ctx) {
      const nested = childCursor(ctx, span);
      yield* iterable(v, nested);
      yield* iterable(a, nested);
    }}, [v, a], span);
    case "flat_map": return aggregate({ *iterate(ctx) {
      const nested = childCursor(ctx, span), site = ctx.cursorSite ?? span;
      for (const x of iterable(v, nested)) yield* iterable(invoke(ctx, a, site, x), nested);
    }}, [v, a], span);
    case "step_by": {
      if (v.stride) {
        // Each stage still counts toward the value depth (aggregate).
        const level = aggregate({}, [v], span)[depth];
        if (a <= 0n) fail(span, "SHK-R007", "invalid step_by count");
        return Object.assign(stride(v.start, v.end, v.step * a), { [depth]: level });
      }
      const pipeline = aggregate({ *iterate(ctx) {
        let remaining = 0n;
        for (const x of iterable(v, ctx)) {
          if (!remaining) { yield x; remaining = a; }
          remaining--;
        }
      }}, [v, a], span);
      if (a <= 0n) fail(span, "SHK-R007", "invalid step_by count");
      if (v.limit !== undefined) pipeline.limit = (v.limit + a - 1n) / a;
      return pipeline;
    }
    case "map": case "filter": case "take": case "skip": case "enumerate": case "filter_map": case "take_while": case "skip_while": case "map_while": {
      if (v.stride && (op === "take" || op === "skip")) {
        const level = aggregate({}, [v], span)[depth];
        if (a < 0n) fail(span, "SHK-R007", "invalid " + op + " count");
        const at = v.start + a * v.step, cut = at < v.end ? at : v.end;
        const range = op === "take" ? stride(v.start, cut, v.step) : stride(cut, v.end, v.step);
        return Object.assign(range, { [depth]: level });
      }
      // Array.take/skip are eager copies bounded by the receiver's length.
      if (Array.isArray(v)) {
        if (a < 0n) fail(span, "SHK-R007", "invalid " + op + " count");
        const n = a < BigInt(v.length) ? Number(a) : v.length;
        return array(op === "take" ? v.slice(0, n) : v.slice(n), span);
      }
      const pipeline = aggregate({ *iterate(ctx, reverse = false) {
        // A callback reports the consumer's call site, as Cursor::poll
        // applies it at the span of the traversal.
        let index = 0n, skipping = true;
        const site = ctx.cursorSite ?? span;
        if (op === "take" && a === 0n) return;
        for (const x of reverse ? v.backward(ctx) : iterable(v, ctx)) {
          if (op === "map") yield invoke(ctx, a, site, x);
          else if (op === "filter") { if (invoke(ctx, a, site, x)) yield x; }
          else if (op === "filter_map") {
            const item = invoke(ctx, a, site, x);
            if (item.tag === "Some") yield item.fields[0];
          } else if (op === "take_while") { if (!invoke(ctx, a, site, x)) return; yield x; }
          else if (op === "map_while") {
            const item = invoke(ctx, a, site, x);
            if (item.tag !== "Some") return;
            yield item.fields[0];
          }
          else if (op === "skip_while") {
            if (skipping && invoke(ctx, a, site, x)) continue;
            skipping = false;
            yield x;
          } else if (op === "skip") { if (++index > a) yield x; }
          else if (op === "enumerate") yield variant("@tuple", [index++, x], span);
          else { yield x; if (++index >= a) return; }
        }
      }}, [v, a], span);
      if (v.backward && ["map", "filter", "filter_map"].includes(op))
        pipeline.backward = ctx => pipeline.iterate(ctx, true);
      pipeline.limit = op === "take" && (v.limit === undefined || a < v.limit) ? a : v.limit;
      if (op === "skip" && v.limit !== undefined) pipeline.limit = a < v.limit ? v.limit - a : 0n;
      if ((op === "take" || op === "skip") && a < 0n) fail(span, "SHK-R007", "invalid " + op + " count");
      return pipeline;
    }
    case "any": case "all":
      for (const x of iterable(v, ctx)) if (invoke(ctx, a, span, x) === (op === "any")) return op === "any";
      return op === "all";
    case "find_map":
      for (const x of iterable(v, ctx)) {
        const item = invoke(ctx, a, span, x);
        if (item.tag === "Some") return item;
      }
      return none();
    case "find": case "position": case "count": {
      if (op === "count" && v.stride) {
        if (v.limit > 9223372036854775807n) fail(span, "SHK-R001", "iterator count overflow");
        return v.limit;
      }
      let index = 0n;
      for (const x of iterable(v, ctx)) {
        if (op !== "count" && invoke(ctx, a, span, x)) return some(op === "position" ? index : x);
        if (op !== "find" && ++index > 9223372036854775807n) fail(span, "SHK-R001", "iterator count overflow");
      }
      return op === "count" ? index : none();
    }
    case "range": case "range_inclusive": {
      const values = [], cache = sortedKeys(v);
      for (let i = keySlot(cache, a); i < cache.keys.length; i++) {
        const key = cache.keys[i], upper = keyCompare(key, b);
        if (upper > 0 || (upper === 0 && op === "range")) break;
        values.push(v instanceof Map ? variant("@tuple", [key, v.get(key)], span) : key);
      }
      return method(ctx, array(values, span), "iter", [], 0, span);
    }
    case "to_sorted_set": return aggregate(new Set(Array.from(iterable(v, ctx), keyOf)), [], span);
    case "counts": {
      const result = new Map();
      for (const item of iterable(v, ctx)) {
        const key = keyOf(item);
        result.set(key, (result.get(key) ?? 0n) + 1n);
      }
      return aggregate(result, [], span);
    }
    case "to_map": case "to_sorted_map": {
      const result = new Map();
      for (const item of iterable(v, ctx)) result.set(keyOf(item.fields[0]), item.fields[1]);
      return aggregate(result, result.values(), span);
    }
    case "to_deque": case "to_min_heap": case "to_max_heap":
    case "to_min_heap_by_key": case "to_max_heap_by_key": {
      let result = emptyQueue(op, a, span);
      for (const item of iterable(v, ctx)) result = queuePush(ctx, result, item, false, span);
      return result;
    }
    case "collect": return array(v.stride ? strideItems(v) : [...iterable(v, ctx)], span);
    // collect() into Result/Option (#215): stops at the first Err or None.
    case "@sequence": {
      const payloads = [];
      for (const item of iterable(v, ctx)) {
        if (item.tag !== "Ok" && item.tag !== "Some") return item;
        payloads.push(item.fields[0]);
      }
      return variant(a, [array(payloads, span)], span);
    }
    case "try_for_each":
      for (const x of iterable(v, { ...ctx, cursorSite: span })) {
        const res = invoke(ctx, a, span, x);
        if (res.tag === "Err") return res;
      }
      return variant("Ok", [undefined], span);
    case "fold": case "try_fold": {
      let acc = a;
      for (const x of iterable(v, ctx)) {
        acc = invoke(ctx, b, span, acc, x);
        if (op === "try_fold") {
          if (acc.tag === "Err") return acc;
          acc = acc.fields[0];
        }
      }
      return op === "try_fold" ? variant("Ok", [acc], span) : share(acc);
    }
    default: throw new Error("invalid method");
  }
}
// Names that `method` passes on to the functions for their types.
const ARRAY_METHODS = new Set(["pop", "insert", "remove_at", "swap", "rotate_left", "rotate_right", "fill", "split_at", "is_sorted", "flatten",
  "set", "retain", "par_map", "par_filter", "par_reduce", "starts_with", "ends_with", "last_index_of", "chunks_exact", "dedup_by_key", "unique_by_key", "join"]);
const SET_METHODS = new Set(["union", "intersection", "difference", "symmetric_difference", "is_subset", "is_superset", "is_disjoint", "to_array"]);
const MAP_METHODS = new Set(["get_or", "__key", "__value", "__entry", "__seed", "update", "upsert", "merge", "filter", "map_values"]);
const VARIANT_METHODS = new Set(["map", "and_then", "filter", "or_else", "or", "iter", "unwrap_or_else", "ok", "err", "unwrap", "expect",
  "map_or", "map_or_else", "and", "transpose", "is_some_and", "is_ok_and", "is_err_and", "ok_or_else", "unwrap_err", "expect_err", "xor",
  "zip", "flatten"]);
// The methods of an Option or a Result, where `success` is Some or Ok.
function variantMethod(ctx, v, op, args, bits, span, success, some, none) {
  const [a] = args;
  switch (op) {
    case "map": return success ? variant(v.tag, [invoke(ctx, a, span, v.fields[0])], span) : v;
    case "and_then": return success ? invoke(ctx, a, span, v.fields[0]) : v;
    case "filter": return success && !invoke(ctx, a, span, v.fields[0]) ? none() : v;
    case "or_else": return success ? v : invoke(ctx, a, span, ...v.fields);
    // ADR 0143.
    case "or": return success ? v : a;
    case "iter": return method(ctx, array(success ? [v.fields[0]] : [], span), "iter", [], bits, span);
    case "unwrap_or_else": return success ? v.fields[0] : invoke(ctx, a, span, ...v.fields);
    case "ok": case "err": return (op === "ok") === success ? some(v.fields[0]) : none();
    case "unwrap": case "expect":
      if (!success) fail(span, "SHK-R003", op === "expect" ? a : "called unwrap on " + preview(v));
      return v.fields[0];
    // Option and Result combinators (ADR 0137, #446).
    case "map_or": return success ? invoke(ctx, args[1], span, v.fields[0]) : a;
    case "map_or_else": return success ? invoke(ctx, args[1], span, v.fields[0]) : invoke(ctx, a, span, ...v.fields);
    case "and": return success ? a : v;
    case "transpose":
      if (v.tag === "None") return variant("Ok", [none()], span);
      if (v.tag === "Some") {
        const inner = v.fields[0];
        return inner.tag === "Ok" ? variant("Ok", [some(inner.fields[0])], span) : inner;
      }
      if (v.tag === "Err") return some(v);
      return v.fields[0].tag === "Some" ? some(variant("Ok", [v.fields[0].fields[0]], span)) : none();
    case "is_some_and": case "is_ok_and": return success && Boolean(invoke(ctx, a, span, v.fields[0]));
    case "is_err_and": return !success && Boolean(invoke(ctx, a, span, v.fields[0]));
    case "ok_or_else": return success ? variant("Ok", v.fields, span) : variant("Err", [invoke(ctx, a, span)], span);
    case "unwrap_err": case "expect_err":
      if (success) fail(span, "SHK-R003", op === "expect_err" ? a : "called unwrap_err on " + preview(v));
      return v.fields[0];
    case "xor": {
      const other = a?.tag === "Some";
      return success && !other ? v : !success && other ? a : none();
    }
    case "zip": return success && a?.tag === "Some" ? some(variant("@tuple", [v.fields[0], a.fields[0]], span)) : none();
    case "flatten": return success ? v.fields[0] : v;
  }
}

// The sole import mechanism is a typed callback passed to a public function.
// Data and callbacks are copied/wrapped in both directions. Internal tagged
// values, array buffers and the call context never escape to JavaScript.
const bindingTypes = new Map();
const bindingPath = new WeakSet();
function fromNamed(path, value) {
  const schema = bindingTypes.get(path);
  if (!value || typeof value !== "object" || Array.isArray(value) || bindingPath.has(value))
    throw new TypeError("invalid Shiki " + path);
  bindingPath.add(value);
  try {
    if (schema.fields) {
      const fields = Object.create(null), args = [];
      for (const [key, field, type] of schema.fields) {
        if (!Object.hasOwn(value, key)) throw new TypeError("missing " + path + "." + key);
        fields[field] = fromJS(type, value[key]);
        args.push(fields[field]);
      }
      if (!schema.ctor) return record(path, fields, "argument");
      const result = schema.ctor(root(), ...args);
      if (result.tag !== "Ok") throw new TypeError(path + " constructor rejected input");
      return result.fields[0];
    }
    const tag = Object.hasOwn(value, "tag") && value.tag;
    const entry = schema.cases.find(([name]) => name === tag);
    if (!entry || Object.hasOwn(value, "value") !== (entry[2].length !== 0 || entry[3] !== undefined))
      throw new TypeError("invalid case of " + path);
    // `names` are the fields of a record-style variant (ADR 0120).
    const [, linked, types, names] = entry;
    const args = names ? namedPayload(path + "@" + tag, value.value, names) : types.length === 0 ? [] : types.length === 1 ? [value.value] : value.value;
    if (!Array.isArray(args) || args.length !== types.length)
      throw new TypeError("invalid payload of " + tag);
    return variant(linked, types.map((t, i) => fromJS(t, args[i])), "argument", names);
  } finally {
    bindingPath.delete(value);
  }
}
function namedPayload(path, value, names) {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new TypeError("invalid Shiki " + path);
  return names.map(name => {
    if (!Object.hasOwn(value, name)) throw new TypeError("missing " + path + "." + name);
    return value[name];
  });
}
function toNamed(path, value) {
  const schema = bindingTypes.get(path);
  if (schema.fields)
    return Object.fromEntries(schema.fields.map(([key, field, t]) => [key, toJS(t, value.fields[field])]));
  const [tag, , types, names] = schema.cases.find(([, linked]) => linked === value.tag);
  const args = types.map((t, i) => toJS(t, value.fields[i]));
  if (names) return { tag, value: Object.fromEntries(names.map((name, i) => [name, args[i]])) };
  if (!types.length) return { tag };
  return { tag, value: types.length === 1 ? args[0] : args };
}
// What JavaScript holds of a std.js.Opaque (ADR 0483): a frozen object with
// nothing in it but a name for debuggers. Only these tables lead to the
// value, so it can be neither read nor forged. An Opaque keeps its handle.
const opaqueValues = new WeakMap(), opaqueHandles = new WeakMap();
function fromOpaque(type, handle) {
  const held = opaqueValues.get(handle);
  if (held?.type === type) return held.value;
  const actual = held ? "an opaque Shiki " + held.type : handle === null ? "null"
    : typeof handle === "object" ? "an object that this module did not make" : typeof handle;
  throw new TypeError("expected an opaque Shiki " + type + ", got " + actual);
}
function toOpaque(type, value) {
  let handle = opaqueHandles.get(value);
  if (handle === undefined) {
    handle = Object.freeze(Object.defineProperty({}, Symbol.toStringTag, { value: "Opaque<" + type + ">" }));
    // JavaScript may pass it any number of times: no update is in place.
    opaqueValues.set(handle, { type, value: share(value) });
    opaqueHandles.set(value, handle);
  }
  return handle;
}
// The Core prelude uses a persistent tree with cached height and size.
// Build it in order from the canonical, duplicate-free set of keys.
function coreCollection(kind, items, prefix = "std::wasmgc_prelude::Wg") {
  const keys = sortedKeys(items);
  function tree(lo, hi) {
    if (lo === hi) return variant(prefix + "Empty", [], "argument");
    const mid = (lo + hi) >>> 1, key = keys.keys[mid];
    const left = tree(lo, mid), right = tree(mid + 1, hi);
    const a = left.fields[0] ?? 0n, b = right.fields[0] ?? 0n;
    return variant(prefix + "Node", [(a > b ? a : b) + 1n, BigInt(hi - lo), key,
      kind === "Map" ? items.get(key) : true, left, right], "argument");
  }
  return record(prefix + kind, {root:tree(keys.start, keys.keys.length)}, "argument");
}
function fromJS(type, value) {
  if (typeof type === "number") {
    if (typeof value === "number") {
      if (!Number.isSafeInteger(value)) throw new RangeError("expected a safe integer or bigint");
      value = BigInt(value);
    }
    if (typeof value !== "bigint") throw new TypeError("expected bigint or safe integer");
    if (wrap(value, type) !== value) throw new RangeError("integer outside Shiki width");
    return value;
  }
  const kind = Array.isArray(type) ? type[0] : type;
  switch (kind) {
    case "wide": {
      const x = fromJS(type[1], value), bias = 1n << 63n;
      if (type[1] === 64) return record("<prelude>::WgU64", {biased:x-bias}, "argument");
      const signed = type[1] < 0;
      return record(signed ? "<prelude>::WgI128" : "<prelude>::WgU128",
        {high:(x >> 64n) - (signed ? 0n : bias), low:BigInt.asUintN(64, x) - bias}, "argument");
    }
    case "Unit": if (value === undefined) return; break;
    case "Bool": if (typeof value === "boolean") return value; break;
    case "F64": case "F32": case "F16": case "BF16":
      if (typeof value === "number") return rounded(kind, value);
      break;
    case "Char": case "String":
      if (typeof value === "string" && !/[\uD800-\uDFFF]/u.test(value) &&
          (kind === "String" || Array.from(value).length === 1)) return value;
      break;
    case "coreQuantity":
      if (value?.unit === type[1]) return record("@quantity:" + type[1], {value:fromJS("F64", value.value)}, "argument");
      break;
    case "complex":
      if (value && typeof value === "object" && (type[1] === null || value.unit === type[1])) {
        if (type[1] === null) return makeComplex(fromJS("F64", value.re), fromJS("F64", value.im), undefined);
        const component = x => record("@quantity:" + type[1], {value:fromJS("F64", x)}, "argument");
        return record("@ComplexQuantity",
          {0:component(value.re), 1:component(value.im)}, "argument");
      }
      break;
    case "tensor": {
      const shape = value?.shape, data = value?.data;
      if (value?.dtype === type[1] && Array.isArray(shape) && equal(type[2], shape) &&
          Array.isArray(data) && data.length === elementCount(type[2]))
        return construct(type, Array.from({length: data.length}, (_, i) => fromJS("F64", data[i])), false, "argument");
      break;
    }
    case "named": return fromNamed(type[1], value);
    case "opaque": return fromOpaque(type[1], value);
    case "coreMap": case "map": {
      const pairs = Array.from(Map.prototype.entries.call(value), ([k, v]) =>
        ({ fields: [fromJS(type[1], k), fromJS(type[2], v)] }));
      return coreCollection("Map", mapFromPairs(pairs, "argument"), kind === "coreMap" ? "<prelude>::Wg" : undefined);
    }
    case "coreSet": case "set":
      return coreCollection("Set", setFromItems(Array.from(Set.prototype.values.call(value), k => fromJS(type[1], k)), "argument"), kind === "coreSet" ? "<prelude>::Wg" : undefined);
    case "coreIterator": {
      if (!Array.isArray(value)) break;
      const prefix = type[2] ?? "<prelude>::";
      const items = fromJS(["array", type[1]], value);
      const at = n => variant(prefix + "WgAt", [n], "argument");
      const end = BigInt(items.length);
      const run = (ctx, what, state) => {
        const n = state.fields[0];
        if (what !== 0n)
          return variant(prefix + "WgView", [view(state, end - n)], "argument");
        return n === end ? variant(prefix + "WgDone", [], "argument")
          : variant(prefix + "WgSame", [items[Number(n)], at(n + 1n)], "argument");
      };
      const view = (state, bound) => record(prefix + "WgIter", {run, state, bound, back:0n}, "argument");
      return view(at(0n), end);
    }
    case "iterator":
      if (Array.isArray(value)) return method(undefined, fromJS(["array", type[1]], value), "iter", [], 0, "argument");
      break;
    case "array":
      if (Array.isArray(value))
        return array(Array.from({length: value.length}, (_, i) => fromJS(type[1], value[i])), "argument");
      break;
    case "tuple":
      if (Array.isArray(value) && value.length === type[1].length)
        return variant("@tuple", type[1].map((t,i) => fromJS(t, value[i])), "argument");
      break;
    case "option":
      if (value == null || value.tag === "None") return variant("None", [], "argument");
      if (value.tag === "Some" && Object.hasOwn(value, "value"))
        return variant("Some", [fromJS(type[1], value.value)], "argument");
      break;
    case "result":
      if (value?.tag === "Ok" && Object.hasOwn(value, "value"))
        return variant("Ok", [fromJS(type[1], value.value)], "argument");
      if (value?.tag === "Err" && Object.hasOwn(value, "error"))
        return variant("Err", [fromJS(type[2], value.error)], "argument");
      break;
    case "function":
      if (typeof value === "function")
        return (_, ...args) => fromJS(type[2], value(...type[1].map((t,i) => toJS(t, args[i]))));
  }
  throw new TypeError("invalid Shiki " + kind);
}
function toJS(type, value) {
  if (!Array.isArray(type)) return value;
  switch (type[0]) {
    case "coreQuantity": return {unit:type[1], value:value.fields.value};
    case "wide": return coreInteger(value);
    case "complex":
      return type[1] === null
        ? { re: value.re, im: value.im }
        : { unit: type[1], re: value.fields[0].fields.value, im: value.fields[1].fields.value };
    case "tensor": return { dtype: value.dtype, shape: value.shape.slice(), data: Array.from(value.data) };
    case "coreIterator": case "iterator": return { *[Symbol.iterator]() {
      for (const item of iterable(value, root())) yield toJS(type[1], item);
    }};
    case "named": return toNamed(type[1], value);
    case "opaque": return toOpaque(type[1], value);
    case "coreMap": case "map": return new Map(Array.from(treeNodes(value.fields.root),
      ([, , k, v]) => [toJS(type[1], k), toJS(type[2], v)]));
    case "coreSet": case "set": return new Set(Array.from(treeNodes(value.fields.root), node => toJS(type[1], node[2])));
    case "array": return value.map(x => toJS(type[1], x));
    case "tuple": return type[1].map((t,i) => toJS(t, value.fields[i]));
    case "option": case "result":
      if (value.tag === "None") return {tag: "None"};
      if (value.tag === "Err") return {tag: "Err", error: toJS(type[2], value.fields[0])};
      return {tag: value.tag, value: toJS(type[1], value.fields[0])};
    case "function": return expose(value, type.slice(1), false);
  }
}
// Core exports only need validated per-call options. The filesystem
// adapter in host.mjs also opens and closes the granted directories.
let withHost = (options, run) => run(root(validateHost(options).host));
function expose(fn, [params, result], asynchronous, host = false, typed = false) {
  function call(args, ctx = root()) {
    if (args.length !== params.length) throw new TypeError("expected " + params.length + " arguments");
    return fn(ctx, ...params.map((t, i) => fromJS(t, args[i])));
  }
  if (asynchronous) return async (...args) => {
    const options = host && args.length === params.length + 1 ? args.pop() : undefined;
    if (typed) {
      if (!Array.isArray(options?.args) || ["stdout", "stderr", "exit"].some(k => typeof options[k] !== "function"))
        fail("0:0:0", "SHK-B001", "typed CLI requires args, stdout, stderr and exit");
      const ctx = { ...root(), emit: options.stdout, error: options.stderr,
        host: { args: fromJS(["array", "String"], options.args), command: false } };
      try { return toJS(result, await call(await Promise.all(args), ctx)); }
      catch (e) { if (e instanceof CliExit) return options.exit(e.status); throw e; }
    }
    const values = await Promise.all(args);
    if (options === undefined) return toJS(result, await call(values));
    return withHost(options, async ctx => toJS(result, await call(values, ctx)));
  };
  return (...args) => toJS(result, call(args));
}
