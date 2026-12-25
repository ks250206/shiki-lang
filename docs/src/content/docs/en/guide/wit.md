---
title: Generate typed calls from WIT
description: Generate a Shiki module from a WebAssembly interface definition, then pass strings and records to the functions your policy allows.
---

To call a WebAssembly function from Shiki, prepare three files: a `.wit` file that defines the functions, a WebAssembly file that implements them, and a policy that allows the calls. Use the generated Shiki module with an ordinary `import`.

## Pass strings and records

In the repository, `examples/wit/labels.wit` exports one function that builds a label from a string and a count, and another that returns the text to display.

```text title="examples/wit/labels.wit"
package samples:labels;

world service {
  record label {
    text: string,
    count: s64,
  }

  export make-label: func(text: string, count: s64) -> label;
  export caption: func(item: label) -> string;
}
```

Run these commands from the repository root. The first prints the generated module to standard output. The second imports `labels.shiki`, which has the same contents, and prints `測定` and `42`.

```sh
shiki wit-bindings examples/wit/labels.wit
shiki run examples/wit/main.shiki --policy examples/wit/policy.json
```

In your own project, `shiki wit-bindings labels.wit -o labels.shiki` creates a new file. The command fails if the output file already exists. See [below](#interfaces-packages-and-several-worlds) for directories and files with several worlds. The WIT name `make-label` becomes `make_label` in Shiki, and `record label` becomes `Label` with public fields.

```text title="examples/wit/main.shiki"
import labels

async fn main() -> Result[Unit, String] effects { Async, Unsafe, Console } {
  let item = await labels.make_label("測定", 42)?
  println(await labels.caption(item)?)
  println(item.count)
  Ok(())
}
```

Generated functions require `Async` and `Unsafe` and return `Result[T, String]`. A wrong argument type or count is a Shiki type error. A function without a result returns `Result[Unit, String]`.

## Allow specific functions

```json title="examples/wit/policy.json"
{
  "wit_modules": {
    "samples:labels/service": {
      "interface": "labels.wit",
      "module": "labels.wat",
      "exports": ["make-label", "caption"]
    }
  }
}
```

Each key in `wit_modules` joins the package and world names. A versioned package adds a suffix such as `@1.0.0`. The first line of the generated module shows the exact name. Paths are relative to the policy file. List the WIT function names in `exports`. A function of an interface needs its full name, such as `acme:store/kv@1.2.0#get`. A bare name grants only a function that the world exports directly.

The generated code calls `Wit.call` or `Wit.call_unit`. Each call checks the grant, the WIT definition, the Shiki types and the signature of the implementation. In the WIT, it compares the world name and the parameter and result types of the called function. It returns `Err` if the grant is missing, if any of these differ from the generated code, or if the guest fails. Changing the types of other functions does not affect the call, as long as the whole file stays within the supported subset and the [Shiki names of the types](#importing) stay the same. The older `Wit.apply`, which takes one integer, still works in the interpreter with its own grant.

## Call from a native program

Native programs make the same calls. Build the program, then pass the policy when you run it:

```sh
shiki build main.shiki --target native -o main
./main --policy policy.json
```

The program reads the policy, the `.wit` file and the WebAssembly file at run time, and none of them become part of the executable. The grants, limits, results and `Err` messages are the same as with `shiki run`. A program that never calls a WIT function contains no code for it.

Native programs support fewer types. They cannot pass or receive an `EnumSet` or a fixed-width integer such as `U8` or `U64`. A program that does so, also inside a record or a list, does not build and stops with `SHK-B001`. The functions in the generated module that the program does not use do not matter.

If the policy uses [Wasmtime](#run-wasm-gc-components), distribute `shiki-component-helper` with the program. Without a `helper` path, the program looks for it in its own directory, not beside `shiki`.

## Build a component for an existing WIT

If the WIT comes first, add `--wit` to `--target component`. A normal build derives the WIT from the Shiki code. With `--wit`, the WIT file decides which functions and types the component exports.

```text title="shop.wit"
package acme:shop@1.0.0;

interface cart {
  record line { name: string, count: u32 }

  total: func(lines: list<line>) -> result<u32, string>;
}

world service {
  export cart;
  export next-age: func(age: u8) -> u8;
}
```

Functions that the world exports directly are `pub fn` declarations in the entry file. The functions of an interface belong in a module with the name of the interface, which the entry file imports. If a world exports only one interface and no functions of its own, the entry file can implement that interface itself, without a separate module.

```shiki title="cart.shiki"
module cart

pub struct Line { pub name: String, pub count: U32 }

pub fn total(lines: Array[Line]) -> Result[U32, String] {
  if lines.is_empty() {
    return Err("the cart is empty")
  }
  let mut n = 0u32
  for line in lines { n += line.count }
  Ok(n)
}
```

```text title="app.shiki"
import cart

// Adds a Shiki rule to the WIT type u8.
pub newtype Age = U8 where self < 150u8

pub fn next_age(age: Age) -> U8 { age.value() + 1u8 }
```

```sh
shiki build app.shiki --target component --wit shop.wit -o app.component.wasm
```

The component exports `next-age` and `acme:shop/cart@1.0.0`. An interface that only has types can remain as an import without functions. The host must support Wasm GC and Exception Handling.

`--wit` accepts a `.wit` file or a directory. Dependencies and `--world` work [as they do for `wit-bindings`](#interfaces-packages-and-several-worlds).

```sh
shiki build app.shiki --target component --wit wit --world acme:app/service@1.0.0
```

### How Shiki matches the WIT

- **Names**: Functions, parameters and fields are compared in `snake_case`, types and cases in `PascalCase`. A name that is a Shiki keyword gets the prefix `wit_`. A parameter named `_` matches any name.
- **Order**: Functions and record fields can be declared in any order. Parameters, the cases of an `enum` or `variant` and the labels of `flags` must have the same order as in the WIT.
- **Modules**: A module has the prefix shown in the table below. To export `kv` in the versions 1.2.0 and 2.0.0, write the modules `kv_v1_2_0` and `kv_v2_0_0`. Only the last part of the path counts, so `import impls.kv` also works. Importing a module named `kv` is then an error, because the name could mean either version.
- **Types**: Integer widths and signs, fields and cases must agree. The fields of an exported struct also need `pub`. A `newtype` matches its base type.
- **Flags**: WIT `flags` is `EnumSet[E]`. `E` has the name of the `flags` and one case for each label.
- **Refinements**: If an argument violates the `where` clause of a `newtype` or the `invariant` of a struct, the call traps before the function body runs. It does not return a WIT `Err`.
- **Effects**: Functions can declare `Unsafe`, which [calls to imported functions](#calling-imported-functions) need, and `State`. Other effects such as `Async`, `Clock` or `FileSystem` are possible only if [the world imports WASI](#using-clocks-files-and-http-through-wasi). `Console` is never possible.
- **Extra functions**: A `pub fn` that the WIT does not contain is an error. Remove `pub` from helper functions. The entry file can have other `pub fn` declarations if it implements no part of the world, that is, if modules implement every exported function.

If anything does not match, Shiki reports every problem with its position, writes no file and exits with status 1. It also refuses to write over a WIT file that it read. For example, this is the error if `Age` is based on `U16`:

```text
app.shiki:6:8: error[SHK-B001]: Shiki function 'next_age', WIT export next-age, parameter 'age', value of Age: Shiki type U16 does not match WIT type u8
```

Cached builds depend on every WIT file, including those in `deps/`. After you edit one of them, the next build checks the code again.

A world must export at least one function. A world cannot export a function named `memory` directly, because the component uses that name. A function of an interface can have it.

### Calling imported functions

With `--wit`, each imported interface is a Shiki module. You `import` it and call its functions, and the host supplies them when the component runs.

```wit title="report.wit"
package acme:report@1.0.0;

interface rates {
  type percent = u32;
  discount: func(price: u32) -> percent;
}

world report {
  import rates;
  import now: func() -> s64;
  export price: func(base: u32) -> u32;
}
```

```text title="app.shiki"
import wit.acme.report.rates
import wit.world as host

pub fn price(base: U32) -> U32 effects { Unsafe } {
  if host.now() < 0 { return base }
  base - base * rates.discount(base) / 100u32
}
```

| WIT import | Shiki module |
| --- | --- |
| `import rates;` in the package `acme:report` | `wit.acme.report.rates` |
| `import now: func() -> s64;` in the world itself | `wit.world` |
| `import tools: interface { … }` | `wit.world.tools` |
| `acme:clock/now` in the versions 1.0.0 and 2.0.0 | `wit.acme.clock.now_v1_0_0` and `wit.acme.clock.now_v2_0_0` |

- **Effects**: Every call needs the effect `Unsafe`, because Shiki cannot check what the host does.
- **Types**: Parameters and results can have every type in the table under [Importing](#importing), at any depth. The number of parameters has no limit of its own. Any other type in an imported function is an error, even if the program does not call the function.
- **Refinements**: To add a rule to a named type such as `percent`, declare it in the file `wit_types.shiki` next to the entry file, for example `pub newtype Percent = U32 where self <= 100u32`. `rates.discount` then returns `Percent`. If the host returns 101, the call traps. A `record` can become a struct with an `invariant` in the same way. The rules also apply to values inside lists and other types. If such a struct has a field of the type `percent`, that field must be `Percent`. With a plain `U32`, the build stops with an error, because the rule would be lost. If you use `wit_types.shiki`, no dependency can have the alias `wit_types` or a module with this name that the program uses: the build stops with an error.
- **Failures**: A call has no `Result` of its own, but a WIT `result` is an ordinary `Result`. If the host function fails, returns invalid data such as broken UTF-8 or an unknown case, or calls the same component instance again, the component traps and cannot be used afterwards.
- **Unused imports**: The component only imports the functions that the program can call.
- **WASI**: `wasi:*` interfaces cannot be called this way. They supply [the standard operations of Shiki](#using-clocks-files-and-http-through-wasi). The signatures of other imported and exported interfaces cannot use their types either.

The module of an interface also contains its types:

```wit title="shelf.wit"
package acme:shelf@1.0.0;

interface catalog {
  enum category { book, food }
  record item { name: string, price: u32, category: category }
  find: func(names: list<string>) -> result<list<item>, string>;
}

world shelf {
  import catalog;
  export book-price: func(name: string) -> u32;
}
```

```text title="app.shiki"
import wit.acme.shelf.catalog

pub fn book_price(name: String) -> U32 effects { Unsafe } {
  let mut total = 0u32
  if let Ok(items) = catalog.find([name]) {
    for item in items {
      if item.category == catalog.Category.Book { total += item.price }
    }
  }
  total
}
```

Name the cases of an `enum` or `variant`, and create structs, through the module of the interface that declares the type. If `catalog` took `category` from `types` with `use types.{category};`, the case would be `types.Category.Book`, with `import wit.acme.shelf.types`. `catalog.Category` would still work as the type of a parameter or variable. For a type from `wit_types.shiki`, use `wit_types`. An exported function that shares such a type with an import must use the generated type, not one of its own.

The modules exist only during the build, so `shiki check` and the editor cannot find them yet. Files of your own below `wit/` cannot replace them.

### Resources

With `--wit`, a component can import and export WIT resources. The examples below use this file:

```wit title="count.wit"
package acme:count@1.0.0;

interface meter {
  resource counter {
    constructor(start: s64);
    add: func(n: s64) -> s64;
    join: static func(first: counter, second: borrow<counter>) -> counter;
  }
}

world library { export meter; }
world app { import meter; export run: func() -> s64; }
```

A resource `counter` has two Shiki types. `Counter` owns the resource and can only be moved. `CounterRef` borrows it for one call. `b.handle` lends `b`.

| WIT | Shiki |
| --- | --- |
| `counter`, `own<counter>` | `Counter` |
| `borrow<counter>` | `local b: CounterRef` |
| Constructor | `counter_new` |
| `join: static func(…)` | `counter_join` |
| Method `add` | Method of `CounterRef` |
| End of the resource | `counter_drop` |

#### Use an imported resource

```text title="app.shiki"
import wit.acme.count.meter

pub fn run() -> Int effects { Unsafe } {
  let a = meter.counter_new(1)
  let b = meter.counter_new(10)
  let sum = meter.counter_join(a, b.handle)
  sum.handle.add(100)
}
```

Shiki drops every owner that is still alive when its scope ends. This also happens on `return`, `?`, `break`, `continue`, when another value is assigned, and for results that nothing uses. Owners and `defer` blocks run in reverse order. To drop an owner earlier, call `meter.counter_drop(b)`. If a component traps, nothing is dropped inside it, and the host cleans up with the instance.

- **Effects**: An implicit drop calls the host, so it needs `Unsafe` as well. If the function does not declare it, the build stops with `SHK-E001`, which names the variable and the position of the drop.
- **Borrows**: A `CounterRef` can only be an argument or the receiver of a call. Storing, returning or capturing it is the error `SHK-T016`. The call that borrows `b.handle` cannot also move, drop or assign `b` (`SHK-T013`).
- **Places**: `own` can be a parameter, a result, or directly inside `option`, `result` and `tuple`. Inside a `list`, `record` or `variant` it is an error, and a `borrow` can only be a parameter.

`shiki check` and the editor do not run these checks, because the modules exist only during the build.

#### Export a resource

```shiki title="library.shiki"
pub struct CounterRef { count: Cell[Int] }
pub affine struct Counter { pub handle: CounterRef }

pub fn counter_new(start: Int) -> Counter effects { State } {
  Counter { handle: CounterRef { count: Cell.new(start) } }
}

impl CounterRef {
  pub fn add(local self: Self, n: Int) -> Int effects { State } {
    self.count.set(self.count.get() + n)
    self.count.get()
  }
}

pub fn counter_join(first: Counter, local second: CounterRef) -> Counter effects { State } {
  first.handle.add(second.count.get())
  first
}
```

`CounterRef` holds the state, and its fields can be private. `Counter` has exactly one field, `pub handle: CounterRef`. Constructors, methods and static functions can also use the effect `State`.

To run code when a resource ends, add `pub fn counter_drop(counter: Counter) -> Unit`. Shiki calls it once for each resource, whether the host or Shiki code drops it. It can read `counter.handle`. A Shiki function that drops a `Counter` needs the effects of `counter_drop`. While it runs, the host cannot call the component again.

These commands join the two components. The last one prints `111`.

```sh
shiki build library.shiki --target component --wit count.wit --world library -o library.component.wasm
shiki build app.shiki --target component --wit count.wit --world app -o app.component.wasm
wac plug --plug library.component.wasm app.component.wasm -o composed.wasm
wasmtime run -W gc=y,function-references=y,exceptions=y --invoke 'run()' composed.wasm
```

### Using clocks, files and HTTP through WASI

If the world imports `wasi:*` interfaces of WASI 0.2, exported functions can use the standard operations that these interfaces supply. `wit/deps/` needs the WIT packages of WASI.

```text title="stamp.wit"
package acme:stamp@1.0.0;

world stamp {
  import wasi:clocks/wall-clock@0.2.6;
  import wasi:filesystem/preopens@0.2.6;
  export stamp: func(path: string) -> result<tuple<s64, string>, string>;
}
```

```shiki title="app.shiki"
pub async fn stamp(path: String) -> Result[(Int, String), String] effects { Async, Clock, FileSystem } {
  let now = (await Clock.now_millis())?
  let text = (await Fs.read_text(path))?
  Ok((now, text))
}
```

```json title="policy.json"
{ "clock": true, "read_root": "notes" }
```

```sh
shiki build app.shiki --target component --wit wit --policy policy.json -o stamp.wasm
wasmtime run -W gc=y,function-references=y,exceptions=y --dir notes::shiki-read --invoke 'stamp("today.txt")' stamp.wasm
```

| WASI interface in the world | Operations | Policy |
| --- | --- | --- |
| `wasi:clocks/wall-clock` | `Clock.now_millis` | `clock` |
| `wasi:clocks/monotonic-clock` | `Clock.monotonic_nanos` | `clock` |
| `wasi:random/random` | `Random.bytes`, `Uuid.v4` | `random` |
| `wasi:filesystem/preopens` | `Fs.*` except temporary files, and `Io.*` for files | `read_root`, `create_root`, `modify_root` or `files`, and `file_limit` |
| `wasi:http/outgoing-handler` | `Http.get`, `Http.post`, `Http.request` | `http`, and `network` for numeric addresses |

- **Grants**: Without `--policy`, every operation returns `Err("permission denied: …")`, clocks and random values included. The build embeds the grants, so a changed policy needs a new build. Paths in the policy are never embedded, and the directories do not have to exist during the build. Fields that a library cannot use, such as `environment`, are errors. A world without `wasi:*` rejects `--policy`.
- **Directories**: The host supplies the directories under the names `shiki-read`, `shiki-create` and `shiki-modify`. The operation is denied if its directory is missing. With `files`, give the same directory for every permission. `Fs.replace_text` and `Fs.replace_bytes` only create a missing file if `files` allows `create` and the host supplies `shiki-create` too.
- **`async`**: The function is still a normal synchronous `func` in the WIT. Each `await` finishes before the next expression runs, so it can only apply to an operation of the table or to an `async fn` that uses one. `Task.*`, `Channel`, `Mutex`, `Semaphore`, async closures and async generators are errors. So is `async` in a function that calls no such operation. A buffer from `Io.buffer` stays in memory, so it does not count as one.
- **Open files**: Files that are still open when the exported function returns are written and closed.
- **Imports**: The component imports only the interfaces that the program uses, in the version of the world. An operation whose interface is missing in the world is an error that names the interface.
### Composing with a Rust component

A component can get its imports from another component instead of the host. The other one can be written in any language, and it does not need Wasm GC, because only Canonical ABI values cross between them. CI composes Shiki with Rust in both directions with `wac` 0.12.1 and runs the results in Wasmtime 51. In these commands, `sensors.wasm` is a Rust component that exports the interface that `report.wasm` imports:

```sh
shiki build app.shiki --target component --wit wit --world reporter -o report.wasm
wac plug --plug sensors.wasm report.wasm -o composed.wasm
wasmtime run -W gc=y,function-references=y,exceptions=y --invoke 'summarize(all)' composed.wasm
```

For the other direction, pass the Shiki component to `--plug`. The host of the composed component needs Wasm GC, function references and Exception Handling, even if a Rust component is on the outside.

If both interfaces use the same record, declare it in a third interface that only contains types. If the exported interface takes it from the imported one with `use`, `wac` can stop with `instance not valid to be used as export`. This happens when the record contains another named type, in components of any language.

The complete example is in [`tests/wac`](https://github.com/ks250206/shiki-lang/tree/main/tests/wac). As a reference, it also runs the composed components in Node.js 24 after `jco transpile --bindgen-enable-wasm-exnref`. Without this option, `jco` 1.44 refuses them.

## Supported types

Two features read or write WIT, and they support different types.

- **Importing**: `shiki wit-bindings` and the `Wit.call` and `Wit.call_unit` operations used by its output. They call WIT functions from the standard interpreter and from [native programs](#call-from-a-native-program).
- **Generating**: `shiki build --target wit` and `--target component`. They produce WIT and a component from public Shiki functions. With `--wit`, the component follows an existing WIT.

### Importing

| WIT | Shiki |
| --- | --- |
| `s64`, `f64`, `f32`, `bool`, `char`, `string` | `Int`, `F64`, `F32`, `Bool`, `Char`, `String` |
| `u8`, `u16`, `u32`, `u64` | `U8`, `U16`, `U32`, `U64` |
| `s8`, `s16`, `s32` | `I8`, `I16`, `I32` |
| `list<T>` | `Array[T]` |
| `option<T>`, including `option<option<T>>` | `Option[T]`, including `Option[Option[T]]` |
| `tuple<A, B, …>` with 2 to 12 elements | `(A, B, …)` |
| `result<T, E>` | `Result[T, E]`, with `Unit` for an omitted side |
| Non-empty `record` | `pub struct` |
| Non-empty `variant` | `pub enum`; a case with data has one argument |
| Non-empty `enum` | `pub enum` without arguments |
| `flags` with 1 to 32 labels | `EnumSet[E]`, where `E` is a generated `pub enum` with one case for each label |
| `type alias = T` | The type behind the alias |

A `variant` case with several values carries one tuple, as it does in WIT. For example, `pair(tuple<s64, f32>)` becomes `Pair((Int, F32))`. If a function returns `result<s64, string>`, the generated function returns `Result[Result[Int, String], String]`. The outer `Err` reports a missing grant or a failed call. The inner `Err` is the error the guest returned.

There is no implicit conversion between integer types. If you write `Wit.call` yourself and pass an `Int` for a `u8`, the call returns an outer `Err` with `WIT type mismatch`, even if the value would fit. Pass a typed literal such as `5u8`. To convert an `Int`, use `n.to_u8()`. It returns `Option[U8]`, which is `None` if the value is out of range, so take the value out first, for example with `if let Some(b) = n.to_u8() { … }`. If a guest returns a flat value with bits above the declared width, those bits are dropped, as the Canonical ABI requires. For a `u8`, `0x100` becomes `0`.

If a guest returns `flags` with bits that have no label, those bits are ignored. If it returns a case number that an `enum` or `variant` does not have, the call returns an outer `Err` with `invalid WIT variant`.

A WIT type can have the name of a Shiki number type. For example, `record i32` becomes `I32`. If the exported functions also use `s32`, `I32` stands for that integer, and the record becomes `WitI32`. If another type already has that name, the prefix is repeated. In the same way, `record enum-set` becomes `WitEnumSet` if the functions use `flags`. No other names change: `record %f32` is always `F32`. Then `f32` has no separate name in the generated module, so give the record another name in the WIT file if you need both.

Only finite `f32` and `f64` values can cross the boundary. NaN and infinities produce an outer `Err`.

### Interfaces, packages and several worlds

`wit-bindings` and the `interface` entry of a policy accept a `.wit` file or a directory. In a directory, its own `.wit` files form one package. Dependencies belong in `deps/<name>.wit` or `deps/<name>/*.wit`. Nothing is downloaded, and versions must match exactly.

```sh
shiki wit-bindings wit --world acme:app/service@1.0.0 -o service.shiki
```

`--world` takes the name of a world in the package, or its full name with the version. You can leave it out if the package has only one world. Otherwise the error lists the candidates. `Wit.call` selects the world from the key in `wit_modules`, which must be the full name with the version.

The generated names of exported interfaces depend only on the set of exports, not on their order.

| WIT export | Function `get` becomes |
| --- | --- |
| Function of the world | `get` |
| `acme:store/kv@1.2.0`, or an inline `kv: interface { … }` | `kv_get` |
| `acme:store/kv` in the versions 1.2.0 and 2.0.0 | `kv_v1_2_0_get` and `kv_v2_0_0_get` |
| `acme:store/kv` and `other:cache/kv` | `store_kv_get` and `cache_kv_get` |

A type keeps its own name after `use`, even if `use` or `type` renames it. If two types of a world would share a Shiki name, those from an interface get the same prefix, such as `KvV1_2_0Entry`. They stay different types even if their fields agree.

An imported interface can supply types, but no functions. As with exported interfaces, the implementation must then be a core module, or a component that runs in [Wasmtime](#run-wasm-gc-components).

### Generating

| Shiki | WIT |
| --- | --- |
| `Int`, `I64` | `s64` |
| `U8`, `U16`, `U32`, `U64` | `u8`, `u16`, `u32`, `u64` |
| `I8`, `I16`, `I32` | `s8`, `s16`, `s32` |
| `I128`, `U128` | `tuple<u64, u64>`, low word first |
| `F64` | `f64` |
| `F32`, `F16`, `BF16` | `f32` |
| `Bool`, `Char`, `String` | `bool`, `char`, `string` |
| `Array[T]`, `Set[T]` | `list<T>` |
| `Map[K, V]` | `list<tuple<K, V>>` |
| Tuples, `Option[T]`, `Result[T, E]` | `tuple`, `option<T>`, `result<T, E>` without the `Unit` side |
| `pub struct` | `record` |
| `pub enum`, even without arguments | `variant`; with `--wit`, `enum` also matches |
| `EnumSet[E]` with 1 to 32 cases | `flags` with the name of `E` |
| `pub newtype` | `record` with a `value` field |

The labels of `flags` have the declaration order of `E`, so the first case is bit 0. Without `--wit`, `E` can cross only inside `EnumSet[E]`. If a function also takes or returns a plain `E`, the build stops, because both types would need the same WIT name.

In a library from `--target browser`, `EnumSet[E]` is an object such as `{ Read: true, Write: false }`. It uses the names of the Shiki cases. Arguments can leave out labels that are false, or be a bitmask such as `3`. Results always contain every label.

The [target reference](../../reference/targets/) lists the requirements for exported functions. `wit-bindings` accepts every type in this table, but the output of `--target component` usually needs [another host](#implementations-you-can-call).

### Not supported

| Item | Importing | Generating |
| --- | --- | --- |
| `flags` with more than 32 labels | No | No |
| `resource`, `own<T>`, `borrow<T>` | With [a session](#keep-resources-between-calls) | Only with [`--wit`](#resources) |
| Runtime `import` | No | Only with `--wit` |
| Exporting an `interface` | From a core module, or from a component with [Wasmtime](#run-wasm-gc-components) | Only with `--wit` |
| `async` functions, `stream`, `future`, `error-context` | No | Never emitted |
| Implementing an existing WIT file | N/A | [With `--wit`](#build-a-component-for-an-existing-wit), for exported functions |

If a definition is not supported, `wit-bindings` prints a message such as `unsupported WIT resource inside a list, record or variant in Wit.call` or `WIT imports are not supported`, with the file, line and column. It exits with status 1 and writes no file. The build targets stop with `SHK-B001`.

### Implementations you can call

This section describes the default engine, Wasmi. `module` names a core module (WAT or Wasm) with the ABI that the `.wit` file describes, or a component. A component must export the functions of one core module directly, under the same names, and use the UTF-8 Canonical ABI. Shiki also checks the WIT types stored in a component. An `enum` and a `variant` without data are different types there. For a core module, the `.wit` file is the only source of type information, so keep the two together and allow only pairs you trust.

:::caution[Most `--target component` output does not run in Wasmi]
By default, `Wit.call` runs guests in Wasmi, which supports neither the Wasm GC nor the Exception Handling proposal. `--target component` normally produces a component that uses both. Even a library with only `pub fn add(a: Int, b: Int) -> Int` returns an `Err` that contains `exceptions proposal not enabled` or ``rec group usage requires `gc` proposal to be enabled``. To call these components, [select Wasmtime](#run-wasm-gc-components) in the policy.
:::

The exception is a library that only concatenates strings. If every exported function meets these conditions, the component uses neither Wasm GC nor exceptions, and `Wit.call` can run it:

- All parameters and the result are `String`, and each function has at most 8 parameters.
- The body contains only parameters, string literals of up to 256 bytes and their concatenation. It has no branches or other operations.

One function that does not meet them makes the whole library use Wasm GC. This example meets them:

```shiki title="greeting.shiki"
pub fn greet(name: String) -> String { "Hello, " + name }
```

```text title="main.shiki"
import greeting_api

async fn main() -> Result[Unit, String] effects { Async, Unsafe, Console } {
  println(await greeting_api.greet("Shiki")?)
  Ok(())
}
```

```json title="greeting.json"
{
  "wit_modules": {
    "shiki:library/library": {
      "interface": "greeting.wit",
      "module": "greeting.component.wasm",
      "exports": ["greet"]
    }
  }
}
```

Put the three files in one directory and run these commands. The last one prints `Hello, Shiki`.

```sh
shiki build greeting.shiki --target wit -o greeting.wit
shiki build greeting.shiki --target component -o greeting.component.wasm
shiki wit-bindings greeting.wit -o greeting_api.shiki
shiki run main.shiki --policy greeting.json
```

### Run Wasm GC components

A separate program, `shiki-component-helper`, runs components in Wasmtime. It accepts what Wasmi does not: Wasm GC, exceptions, exported interfaces, and several core modules composed into one component. Wasmi remains the default, and `shiki` itself does not contain Wasmtime.

Build the program from the repository. It needs Rust.

```sh
cargo build --release --locked --manifest-path crates/shiki-component-helper/Cargo.toml
```

Copy `shiki-component-helper` (`shiki-component-helper.exe` on Windows) from `crates/shiki-component-helper/target/release` into the directory of the `shiki` executable, or of your [native program](#call-from-a-native-program). Then add `"engine": "wasmtime"` to each entry that needs it:

```json title="policy.json"
{
  "wit_modules": {
    "shiki:library/library": {
      "interface": "library.wit",
      "module": "library.component.wasm",
      "exports": ["add"],
      "engine": "wasmtime"
    }
  }
}
```

| Key | Meaning |
| --- | --- |
| `engine` | `"wasmi"` (default) or `"wasmtime"`. Neither replaces the other after a failure. |
| `helper` | Absolute path of the program, if it is not beside `shiki` or the native program. Shiki does not search `PATH`. The path must not contain `..`. A symbolic link is followed. |
| `max_sessions`, `max_resources` | Limits for [sessions](#keep-resources-between-calls), 0 by default |

`helper`, `max_sessions` and `max_resources` are only valid with `"wasmtime"`. The [limits of a module](#limits) are valid with both engines. The generated module, its effects and the result types are the same for both engines. If the program is missing, the call returns an `Err` with the path.

Before a call, Shiki compares the function and all its types in the component with the `.wit` file. Interface names must match exactly, including the version: a grant for `acme:store/kv@1.0.0#get` does not call `@1.2.0`. A component that imports a function or a resource is rejected. Imports that only name types are allowed.

Within a running program, each `helper` path has one helper process, and entries with the same path share it for their calls outside sessions. It serves these calls one after another. It starts with the first call and keeps each component compiled, but every call gets a new instance. The policy's `timeout_ms` (10 seconds by default) covers everything from reading the files to the result, including the wait for an earlier call and compilation. If the helper does not stop within 250 ms after the timeout or a cancellation, Shiki ends it and starts a new one for the next call.

### Keep resources between calls

`Wit.call` normally creates a new instance for every call, and a resource ends with its instance. If a world exports a resource, the generated functions therefore take a session, which keeps one instance alive. This works with Wasmtime only. The example calls `library.component.wasm` from [Resources](#resources):

```text title="main.shiki"
import meter

async fn main() -> Result[Unit, String] effects { Async, Unsafe, Console } {
  let sum = await meter.with_session(async fn(s) effects { Async, Unsafe } {
    let a = await meter.meter_counter_new(s, 1)?
    let b = await meter.meter_counter_new(s, 10)?
    await meter.meter_counter_add(s, a.handle, 100)?
    let c = await meter.meter_counter_join(s, a, b.handle)?
    await meter.meter_counter_add(s, c.handle, 0)
  })?
  println(sum)
  Ok(())
}
```

```json title="policy.json"
{
  "wit_modules": {
    "acme:count/library@1.0.0": {
      "interface": "count.wit",
      "module": "library.component.wasm",
      "exports": [
        "acme:count/meter@1.0.0#[constructor]counter",
        "acme:count/meter@1.0.0#[method]counter.add",
        "acme:count/meter@1.0.0#[static]counter.join"
      ],
      "engine": "wasmtime",
      "max_sessions": 1,
      "max_resources": 100
    }
  }
}
```

```sh
shiki wit-bindings count.wit --world library -o meter.shiki
shiki run main.shiki --policy policy.json
```

The program prints `111`. `with_session` closes the session when its function ends, even with an `Err`. You can also call `session_open` and `session_close` yourself.

A session from `session_open` closes when the variable that owns it goes out of scope, also through `return`, `?` or `break`. If you return the session or pass it to another function, ownership moves and the session stays open. Leaving the scope does not wait for the destructors and reports no error. Call `session_close` to wait for them and to get the result.

- **Limits**: `max_sessions` (at most 32) is the number of sessions that can be open for this entry, and `max_resources` (at most 65,535) is the number of resources in each session. Both are 0 by default, so sessions are denied until the policy allows them. Each session has a helper process of its own.
- **End of a resource**: Unlike in a component, an owner that goes out of scope in the calling program is not dropped at once. Call `meter_counter_drop`, or let the session do it. Closing a session, a cancellation between calls and the end of the program drop what is left, newest first. Dropping needs no entry in `exports`.
- **Errors**: Resources that were dropped or moved, belong to another session or have another type return an `Err` before the guest runs, and the session stays open. If the guest traps, runs out of fuel or time, or is cancelled, the session closes, and later calls return `WIT session is closed`. No destructor runs after a trap.
- **One call at a time**: A second call in the same session returns an `Err` while the first one runs. Different sessions are independent.
- **Limits per call**: `fuel`, `transfer_limit` and `timeout_ms` apply to each call, and `fuel` and `timeout_ms` also to closing as a whole. `memory_limit` applies to the session, because its memory stays.

### Limits

An entry in `wit_modules` can raise or lower four limits. They apply to each call of this module, also in a session, and to no other entry:

| Key | Limits | Default | Maximum |
| --- | --- | --- | --- |
| `memory_limit` | Bytes of guest memory. With Wasmtime also of the Wasm GC heap. | 33,554,432 (32 MiB) | 268,435,456 (256 MiB) |
| `fuel` | Work of the guest in one call. A loop of a million steps can need more than the default. | 10,000,000 | 100,000,000,000 |
| `transfer_limit` | Bytes of all arguments, and separately of the result | 65,536 (64 KiB) | 8,388,608 (8 MiB) |
| `module_limit` | Bytes of the `.wasm` file | 4,194,304 (4 MiB), with Wasmtime 1,048,576 (1 MiB) | 16,777,216 (16 MiB) |

Each value is a whole number from 1 to the maximum. With any other value, a program that calls a WIT function does not start. An omitted key or `null` means the default.

A `list<f64>` needs 8 bytes for each number, so 10,000 atoms with three coordinates need 240,000 bytes in each direction. This entry leaves room for four times as many:

```json title="policy.json"
{
  "wit_modules": {
    "acme:md/forces": {
      "interface": "forces.wit",
      "module": "forces.wasm",
      "exports": ["scale"],
      "memory_limit": 67108864,
      "fuel": 1000000000,
      "transfer_limit": 1048576
    }
  }
}
```

The guest needs memory for the arguments, the result and its own work, so raise `memory_limit` together with `transfer_limit`. `timeout_ms` still ends a call that has fuel left, and it includes compiling a large module.

The error of a call names the limit that it reached, with the same text in the interpreter and in native programs:

| Limit | Error |
| --- | --- |
| `fuel` | `WIT guest used up its fuel of 10000000` |
| `memory_limit` | `WIT guest exceeded its memory limit of 33554432 bytes (refused growth to 33619968 bytes): …` |
| `transfer_limit`, arguments | `WIT input exceeds its transfer limit of 65536 bytes` |
| `transfer_limit`, result | `WIT output exceeds its transfer limit of 65536 bytes` |
| `module_limit` | `WIT module exceeds its module limit of 4194304 bytes` |

The text after the memory limit is the reason that the guest stopped, and it depends on the engine. A guest that handles the refused growth itself does not fail.

The remaining limits are fixed. Those in the next paragraph apply to Wasmi, and the table below lists the differences with Wasmtime.

Each call creates a new guest instance. Start functions and host imports are not allowed. A definition can be up to 64 KiB, including all files of its directory, with 256 exported functions and 64 parameters per function. Counting the innermost type, types can nest up to 20 levels in a parameter and 21 in a result. Expanding the parameter and result types of all exported functions in a file can produce up to 2,048 nodes. Each use of a type counts again, including the types inside it. Types that no exported function uses do not count. `transfer_limit` counts only variable-length data, which is the text and the contents of lists.

| | Wasmtime |
| --- | --- |
| Linear memory, and the Wasm GC heap | `memory_limit` for each memory and for the heap. Together they can have up to 32 MiB more, but not more than twice `memory_limit`. |
| Instances, memories and tables of a component | 32, 8 and 8 |
| Data | `transfer_limit` also counts numbers and other fixed-size values, and 8 bytes for each string and list |
| Memory of the helper process | 512 MiB. On macOS it covers the memory for checking and compiling, but not the guest memory and Wasm GC heap in the row above or the compiled code. |
| Time | `timeout_ms` of the policy |
