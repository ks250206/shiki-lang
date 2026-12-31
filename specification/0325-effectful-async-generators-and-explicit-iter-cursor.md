# ADR 0325 — Effectful and async generators and explicit iterator cursors

Decision for #330, building on ADRs 0082 and 0310.

## Choosing a cursor

| Producer result | Advance | Exhaustion | Ownership |
| --- | --- | --- | --- |
| `Iterator[T]` | `let (item, rest) = it.next()` | `(None, empty)` | reusable snapshot |
| `Stream[T]` | `s.next()` | `None` | single pass |
| `AsyncStream[T]` | `await s.next()` | `None` | single pass |

The item has type `Option[T]`. Only an iterator returns a remainder. An
iterator may be read twice from the same position. Its existing purity and
reusable-argument checks still apply. A step requests at most one output
from the pipeline and closes that traversal, including its active defers.
A filter may read several inputs to produce that output. Array and range
tails share storage or advance a bound. Other tails record a skip count
on a pure recipe. Reading a later snapshot can recompute its prefix, so
bulk traversal remains preferable for sequential scans of long generators.

```shiki
generator fn samples() -> Iterator[Int] {
  yield 10
  yield 20
}
fn main() {
  let it = samples()
  let (a, rest) = it.next()
  assert it.next().0 == a
  assert rest.next().0 == Some(20)
}
```

## Effectful construction and resumption

```shiki
effect Sample() -> Int

generator fn samples() -> Stream[Int] effects { Sample, Console } {
  defer { println("finished") }
  yield Sample()
  yield Sample()
}

fn read() effects { Sample, Console } {
  let s = samples()
  println(s.next())
  s.close()
}

fn main() effects { Console } {
  Sample.handle(read, fn() { 42 })
}
```

Calling a producer checks its declared effects immediately. Its body
starts on demand. Resume and cleanup functions retain the same effect
row, so calls use the handler active at the operation. A factory returning
a producer directly must also declare the effects needed by the call.
A stream cursor belongs to its lexical scope. It cannot be copied, sent,
captured by a closure or passed through an untyped effect boundary.
The internal I/O handle category `Stream` used by `Io.close` is unchanged.
This seed exposes `Reader` and `Writer` as source bounds. A literal
`T: Stream` bound already reports SHK-N001 on this revision.

```shiki
async generator fn events(ch: Channel[Int]) -> AsyncStream[Int] effects { Async } {
  let value = (await Channel.recv(ch)).unwrap().unwrap()
  yield value
}

async fn main() effects { Async, Console } {
  let ch = (await Channel.new[Int](1)).unwrap()
  let _ = await Channel.send(ch, 7)
  let s = events(ch)
  println(await s.next())
  await s.close()
}
```

Use `s.collect()` or `await s.collect()` for the remaining elements.
Collection, explicit close and synchronous `for x in s` consume the cursor.
After natural exhaustion further steps return `None`. Only defers reached
during execution are active. Cleanup runs in reverse registration order
on exhaustion, close, scope exit or failure. A consuming loop has its own
cleanup scope for `break`, return, propagation with `?` and traps. Closing
an unstarted stream leaves its body untouched.

## Host lowering and current limits

Stage 2 recognizes the canonical `async generator fn` modifier sequence
and hands generator packages to the host. The CLI lowers local producers
in the entry source into checked Shiki functions and frames before loading
the package. Each yield saves the next program counter and mutable state.
Affine struct and enum parameters move alongside the frame. The step
function for an async producer is an ordinary async function. JS thus
awaits the operation that can suspend. Cleanup itself is synchronous.

This initial lowering supports straight-line yields and a terminal
`while` or `loop` with direct yields. Mutable state takes any initializer,
which runs on demand as a part of the first step that reaches it (#1131). Its
type comes from the annotation, or from an initializer whose syntax shows it,
such as a parameter, a literal or a call of a function of the same module.
Otherwise it is the item type, so annotate state of another type. A `mut`
parameter is state that starts from its argument.
Values local to one step can be computed with arbitrary checked expressions,
including `await`. General nested suspension, imported stream definitions,
arbitrary stream parameters and storage in aggregates are outside this
lowering. Bind constructors to a local or iterate a synchronous producer
directly. The consumed-use check is conservative across branches. Generated
code can affect reported source positions. Standalone Core and Wasm GC
do not yet support the full generator and cleanup operations. Individual
host operations also depend on backend support, such as buffer I/O on JS.
