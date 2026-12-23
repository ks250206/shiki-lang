# 0269 — Unified Early Exits, Cleanup and Postconditions in Core IR

- **Status:** Accepted
- **Date:** 2026-12-19
- **Tracks:** [#468](https://github.com/ks250206/shiki-lang/issues/468), [#455](https://github.com/ks250206/shiki-lang/issues/455) (Phase 1c)
- **Builds on:** [ADR 0255](0255-errdefer-and-use-expressions.md), [ADR 0258](0258-two-stage-typed-ir.md), [ADR 0260](0260-checked-to-hir-and-core-basic-lowering.md), [ADR 0261](0261-core-ir-verifier-and-deterministic-dump.md), [ADR 0263](0263-executing-verified-core-ir-on-phase0-vm.md), [ADR 0264](0264-selfhost-core-ir-dump-and-verifier.md), [ADR 0266](0266-adt-and-guarded-match-decision-trees.md)

## Context

The evaluator runs a block's cleanups dynamically (`Vm::deferring_region`). Each block has one LIFO stack shared by `defer` and `errdefer`. `errdefer` runs when the block's result is an `Err(...)`: either the value falling out of the block or the value of a `return`. It also runs when a trap occurs. It never runs on `break` or `continue`. Every registered cleanup runs. A trap already in flight wins; otherwise a cleanup's trap replaces the result, so the `errdefer`s registered below it run too. `requires` runs before the body. `ensures` runs after the body's cleanups and sees only the parameters and `result`. Both fail with `SHK-R004`.

After ADR 0266, Core rejected every one of these constructs, as well as loops, `let mut` and printing. As a result, no program whose observable behaviour depends on cleanup order could run on Core. A second backend would also have to re-derive the order from scratch. Phase 1c needs one lowering that makes every exit explicit, so later backends only follow edges.

## Decision

1. **Exits are expanded at lowering time** (`ir/cleanup.rs`).
   - The builder keeps one frame of registered cleanups per open block, in registration order. Each cleanup has a unique id and an `err` flag.
   - Every way out of a region (falling out of a block, `return`, `?`, `break`, `continue`) calls `unwind(depth, mode)`. This emits the bodies of the frames being left, innermost frame first and each frame in reverse order, directly on the exit path.
   - `mode` decides the `errdefer`s:
     - `Never` for `break`, `continue` and `?` on `None`.
     - `Always` for `?` on `Err`.
     - `When(flag)` for a fallthrough or `return v` whose type has an `Err` variant. The flag is one `IsVariant` test of `v`, and each `errdefer` becomes a branch on it.
   - The body of each cleanup is lowered again at every exit that runs it. This duplicates code, but it adds no runtime state and means a cleanup always reads the values current at that exit.
   - A cleanup body cannot leave by `return`, `?`, or `break`/`continue` to a loop outside it. The checker accepts these exits, but lowering rejects them as unsupported (`exit from cleanup`). The evaluator's behaviour for them is not part of this ADR.

2. **Traps unwind through explicit handlers.**
   - `BasicBlock.unwind: Option<BlockId>` names a block's cleanup handler. A trap from any instruction, exit or callee in the block enters the handler with no arguments, and the trap becomes pending.
   - The handler runs the flattened active cleanups, innermost first, all of them including `errdefer`s. It ends in the new `Exit::Resume`, which re-raises the pending trap.
   - A trap raised inside a handler is dropped, and the handler continues with the enclosing handler. This keeps the first trap, its span and its backtrace.
   - A block that contains nothing fallible is never given a handler. `protect` splits a block where the set of active cleanups changes, so every block has exactly one handler.
   - Handlers are shared by key, made of the active cleanup ids and the SSA values of the `let mut` locals they read. A handler may read only values that are available at the entry of the block it protects.
   - `Exit::Trap` is now executable: contracts use it, and it enters the block's handler like any other trap.

3. **Loops, `let mut` and `?`.**
   - `while`, `loop` and `for i in a..<b` / `a..=b` over Int lower to a header block. Its parameters are the counter and the mutable locals assigned anywhere in the loop, found by a pre-scan.
   - `continue` goes to the header (or, in a `for`, to the step). `break` goes to the exit block, which carries the break value for `loop`.
   - An inclusive range tests `counter == last` before stepping, so `..=Int.max` ends without overflowing.
   - `let mut` scalars are SSA values: an assignment rebinds the local, and joins (branches, `&&`/`||`, `match` arms, loop headers) pass the mutable locals in scope as block parameters.
   - `x op= v` reads `x` first and reports the operator at the name, as the evaluator does.
   - `?` on `Option`/`Result` switches on the operand. The early edge rebuilds `None`/`Err(e)` in the function's result type and leaves through the cleanups. A conversion through `From` is unsupported (`` `?` conversion ``).

4. **Contracts.**
   - `requires` clauses lower before the body, so a failing one runs no cleanup.
   - Every normal exit (tail value, `return`, `?`) jumps to one return block, after its cleanups. That block takes `result` as a parameter, evaluates the `ensures` clauses in order, and returns.
   - The `ensures` clauses see only the parameters and `result`, not the body's mutated locals.
   - A false clause is a branch to `Exit::Trap { SHK-R004 }` with the message `precondition failed` or `postcondition failed`, located at the clause.
   - Ghost clauses and `decreases` are not lowered. A function with `decreases` stays unsupported.

5. **Console is the observable effect.**
   - `print`, `println` and `eprintln` of one Int, Bool or Unit value lower to `Op::Perform` on the effect operations `Console.print`, `Console.println` and `Console.eprintln`. These operations are declared on first use.
   - A function declaring `effects { Console }` may be called. Any other effect set is unsupported.
   - The Phase 0 VM runs Perform, Trap and Resume as host operations, and a write error is `SHK-R006`. `CoreMain::run_with` lets tests capture the output.

6. **Verifier, dump and self-hosted mirror.**
   - `successors()` includes the handler, so dominance accounts for trap edges.
   - The verifier adds three violation kinds:
     - `HandlerParams`: a handler block declares parameters.
     - `ResumeOutsideHandler`: a block ends in `resume` and is reachable from the entry along ordinary edges, or no handler reaches it.
     - `ReturnInHandler`: a block reachable from a handler returns.
     - `UnwindCycle`: unwinding could loop. The handler graph has an edge `h -> h'` when a block reached from handler `h` along ordinary edges names `h'` as its handler. A block is rejected when its handler leads back, in that graph, to a handler whose region contains the block (this includes a block that is its own handler), or when one of its ordinary edges re-enters a handler whose region contains it.
   - A handler target follows the same `EdgeToEntry` and `UnknownBlock` rules as any other edge.
   - Dominance is computed on a split graph with two nodes per block: `entry(b)`, where the parameters of `b` are defined, and `body(b)`, past its instructions. `entry(b)` leads to `body(b)` and, when `b` has a handler `h`, to `entry(h)`; `body(b)` leads to `entry(s)` for each ordinary successor `s`. A parameter of `d` is available in another block `u` when `entry(d)` dominates `entry(u)`, and an instruction result of `d` when `body(d)` dominates `entry(u)`. So a handler, and every block reached through it, cannot use a value that an instruction of a protected block defines, even when another path to the use passes the definition.
   - The dump prints `  bN @span unwind bH` and `    resume @span`. The `shiki-core v1` header is unchanged.
   - `compiler/{ir,dump,verify}.shiki` mirror this, together with the ADR 0266 operations. The shared corpus `compiler/ir_corpus.shiki` covers both (`lowered_cleanup_loops_try_and_contracts`, `misused_cleanup_handlers`, `handler_reads_a_protected_definition`).

## Consequences

- `--pipeline auto` now runs effect-free and Console-only programs with loops, `let mut`, `defer`/`errdefer`, `?` and contracts on Core. Printing a String still falls back to the evaluator.
- A backend that implements `unwind` plus `resume` reproduces every cleanup order without its own cleanup stack. Native code can map handlers to landing pads.
- Code size grows with the number of exits times the size of the cleanups they run. Cleanups are usually small; a shared out-of-line cleanup block with a continuation parameter is a possible later optimization and needs no change to the semantics.
- Still unsupported: labelled loop control, `while let`, loop invariants and `decreases`, `for` over anything but an Int range, assignments in a `match` guard, non-scalar mutable locals, and the other effects.

## Verification

```sh
cargo test -p shiki-interpreter --test ir_cleanup --test ir_vm --test ir_lower --test ir_match
cargo test -p shiki-cli --test selfhost_ir
./target/debug/shiki test compiler
# Reproduce by hand (prints 10 11 2 1 -1 10 11 12 1 5 on both pipelines):
target/debug/shiki run --pipeline core cleanup.shiki
target/debug/shiki run --pipeline legacy cleanup.shiki
target/debug/shiki build cleanup.shiki --target core-ir
```

`tests/ir_cleanup.rs` runs each program on the evaluator and on Core and compares stdout, the trap's code, span, message and backtrace. It verifies every program and checks that its dump is deterministic. The cases cover:

- `Err` tails, `return` and `?` with nested blocks;
- overflow traps unwinding nested blocks and frames, including a trap inside a loop body;
- a cleanup trap while another trap is in flight (the first one wins);
- a trapping cleanup replacing an `Ok` result;
- `break`/`continue` through nested loops with per-iteration `defer`s;
- `let mut` across joins;
- `0..=Int.max`;
- failing `requires`, and `ensures` on every exit, seeing only parameters and `result`;
- the handler dump, the verifier rejecting misused handlers and handler reads of protected definitions;
- exits from cleanup bodies, which remain unsupported.

## Addendum: Wasm engine stacks (2026-12-23, [#641](https://github.com/ks250206/shiki-lang/issues/641))

### Problem

An engine stack overflow is not a Shiki trap. Wasmtime reports `call stack exhausted` and V8 throws `RangeError`. Neither runs a cleanup, and neither has a location. The `wasm-gc`, `wasm` and `wasip2` emitters only compared the logical depth with 10,000. The WASI emitter also lowered that limit for large functions with a static estimate for an 8 MiB stack.

- On default stacks the engine came first for 22 of 26 measured shapes of unbounded recursion on Wasmtime 53 (512 KiB), and for 26 of 26 on Node.js 24 (984 KiB main thread).
- The per-function limit could not add up frames of different functions.
- On WASI it stopped small recursive functions with several blocks before 10,000 calls, unlike the interpreter.

### Decision

1. **Byte budget.** A module keeps the remaining stack bytes in a mutable `i32` global. A function traps with `SHK-R005` when the logical depth is 10,000 or when the budget is smaller than its frame. Otherwise it subtracts its frame, and every return adds it back.
2. **Unwinding.** A function with a handler saves the budget in a local. The handler restores it together with the logical depth, so a cleanup has the depth and the bytes of its own frame. The first trap still wins, and a trap in a cleanup does not replace its text.
   - **Cleanup allowance.** The frame that trapped has almost no bytes left. A handler therefore lowers the floor of the budget from 0 to -32 KiB for the rest of the entry. Only a trap reaches a handler and a trap always ends the entry, so normal code never uses these bytes. The floor limits the depth, so a cleanup that returns gives its bytes back to the next one. A runaway recursion in a cleanup stops at the new floor.
   - The 10,000 logical calls have no allowance. A cleanup of the deepest frame cannot call another function, as in the interpreter.
3. **Frame estimate.** With `p` parameters, `s` other locals that live across blocks, `t` block-local ones and `b` blocks:
   - Cranelift: `64 + 24p + 32s + 10(t + b)`. It splits a local that lives across blocks into up to four slots.
   - V8: `128 + 20(p + s + t) + 8p`. This also bounds the frames of its optimizing tier.
   - A component can run on both and takes the larger value.
   - The caller reserves the stack arguments of its widest call. An operation with `w > 4` operands adds `8(w - 4)` on Cranelift and `16(w - 4)` on V8, which also spills the operands.
   - The engine allocates a frame before the function can check it. A function above 16 KiB therefore becomes a guard, which checks the budget and then calls the body. A smaller frame fits the reserve of point 4.
   - A recursive printer or comparison takes 256 bytes per level. `value.eq` and `value.cmp` can trap for this reason. They have the behavior `resource`, so a `defer` protects them.
4. **The host states its stack.** A module cannot read the engine limit. It starts with 512 KiB, the Wasmtime default, minus the 32 KiB for cleanups and 32 KiB for leaf helpers and one uncharged frame.
   - WASI reads `SHIKI_WASM_STACK=<bytes>` from the environment. This is a trusted setting of the host. It must not exceed the stack of the engine, and the guest cannot check it. A number above the real stack lets the engine overflow first.
   - The guest accepts only a complete decimal number from 131,072 (128 KiB) to 268,435,456 (256 MiB, the stack of `shiki run`). It ignores an empty value, a sign, a space, a unit, any other trailing text and a number out of range, and keeps the default.
   - `wasm-gc` exports the global as `__shiki_stack`. `host.mjs` sets it from the option `stackSize`, or measures up to 4 MiB of free stack. It keeps 128 KiB for host calls and 32 KiB for cleanups. `stackSize` is trusted in the same way.
   - `shiki run` and `shiki bench` give all three targets 256 MiB and state it. Both run `wasm-gc` in a worker.
   - `__shiki_stack` holds the budget of a new entry. `main` and `_start` copy it, and reset the depth, the floor and the pending trap. A host can thus call an instance again after a trap. WASI `_start` first restores the default budget and clears the format and grant flags, then reads the environment. An entry keeps nothing from the environment of an earlier one. Component exports reset the same state, although a runtime does not enter a component again after a trap.
5. **Self tail calls.** A direct self call whose result is returned unchanged becomes a loop in functions without handlers, also through the joins of nested `if` and `match`. Each iteration records its call site and counts as a logical call, so ADR 0281's limit and location hold with one engine frame. `tail_jump` from the countdown pass counts its iterations too. `wasm-gc` records the site of each one, so the backtrace has the repeated frames of ADR 0281. WASI prints no backtrace.
6. **Recursive values.** The printers and comparisons of a type that contains itself charge the same budget. They report the expression that entered them, also through a container such as `Array[List]`. A trap discards the text of a value that was printed in part.
7. **Locations.** A lifted function reports its caller at the limit. A WASI module records that site before an indirect call. A closure that the optimizer turned into a plain function still counts as lifted. The self-hosted `item_target` now skips the environment parameter, so the wrapper of a function item is not an extra logical call.
8. **`panic`, `todo` and `unreachable`** lower in the self-hosted compiler as `trap.text` followed by `SHK-R012`, as in the Rust lowering. `wasip2` rejected them before.

### Consequences

- Without a stated stack, a small function reaches about 2,200 calls on Wasmtime (8,100 before the engine error) and 3,000 on Node.js (7,300 before). No diagnostic is possible after the engine error.
- `-W max-wasm-stack` alone does not raise the depth. The environment variable must accompany it.
- The guard is a byte budget, an empirical estimate of the frames and a trusted stack size. It is measured, not proved. It does not make an engine stack error impossible. A new engine version or another engine can need new measurements.
- A Preview 1 module that falls back to the runner (ADR 0314) embeds the interpreter and does not follow this budget.
- The WASI value depth limit stays at 10,000 (ADR 0153).
- Raw `emit-wasmgc` output and the Rust emitter stay byte-identical (ADR 0298).

### Verification

`crates/shiki-cli/tests/selfhost_wasm_stack.rs` compares status, stdout, stderr and JSON with the interpreter on the three targets, for Stage 0 and Stage 2. It also runs unbounded recursion with small, large and mixed frames on the default, 8 MiB and 256 MiB stacks.

The same file covers traps in cleanups, deep values inside containers, the values of `SHIKI_WASM_STACK`, large frames, the backtraces of tail loops, repeated entries and entries with different environments.

One difference from the interpreter remains. The interpreter does not count a method call through `dyn` as a logical call. In a cycle of a function and a `dyn` method it traps after nearly 10,000 rounds and names the function. Native, JavaScript and the three Wasm targets count both calls. They trap after about 5,000 rounds and name the method. A program between these depths succeeds only in the interpreter. The backtraces of both have the same locations.

The native runner of Stage 2 prints only the location of a trap on `wasm-gc` and `js`, although the trap report has all frames. This is older than this change. The backtrace test therefore compares the trap reports of the modules from Stage 0 and Stage 2.
