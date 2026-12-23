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

The generated code calls `Wit.call` or `Wit.call_unit`. Each call checks the grant, the WIT definition, the Shiki types and the signature of the implementation. In the WIT, it compares the world name and the parameter and result types of the called function. It returns `Err` if the grant is missing, if any of these differ from the generated code, or if the guest fails. Changing the types of other functions does not affect the call, as long as the whole file stays within the supported subset. The older `Wit.apply`, which takes one integer, still works in the interpreter with its own grant.

## Call from a native program

Native programs make the same calls. Build the program, then pass the policy when you run it:

```sh
shiki build main.shiki --target native -o main
./main --policy policy.json
```

The program reads the policy, the `.wit` file and the WebAssembly file at run time, and none of them become part of the executable. The grants, limits, results and `Err` messages are the same as with `shiki run`. A program that never calls a WIT function contains no code for it.

If the policy uses [Wasmtime](#run-wasm-gc-components), distribute `shiki-component-helper` with the program. Without a `helper` path, the program looks for it in its own directory, not beside `shiki`.

## Supported types

Two features read or write WIT, and they support different types.

- **Importing**: `shiki wit-bindings` and the `Wit.call` and `Wit.call_unit` operations used by its output. They call WIT functions from the standard interpreter and from native programs.
- **Generating**: `shiki build --target wit` and `--target component`. They produce WIT and a component from public Shiki functions.

### Importing

| WIT | Shiki |
| --- | --- |
| `s64`, `f64`, `f32`, `bool`, `char`, `string` | `Int`, `F64`, `F32`, `Bool`, `Char`, `String` |
| `list<T>` | `Array[T]` |
| `option<T>`, including `option<option<T>>` | `Option[T]`, including `Option[Option[T]]` |
| `tuple<A, B, …>` with 2 to 12 elements | `(A, B, …)` |
| `result<T, E>` | `Result[T, E]`, with `Unit` for an omitted side |
| Non-empty `record` | `pub struct` |
| Non-empty `variant` | `pub enum`; a case with data has one argument |
| Non-empty `enum` | `pub enum` without arguments |
| `type alias = T` | The type behind the alias |

A `variant` case with several values carries one tuple, as it does in WIT. For example, `pair(tuple<s64, f32>)` becomes `Pair((Int, F32))`. If a function returns `result<s64, string>`, the generated function returns `Result[Result[Int, String], String]`. The outer `Err` reports a missing grant or a failed call. The inner `Err` is the error the guest returned.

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
| `pub enum`, even without arguments | `variant` |
| `pub newtype` | `record` with a `value` field |

The [target reference](../../reference/targets/) lists the requirements for exported functions. `wit-bindings` can reject WIT that Shiki generated, because it supports fewer types. For example, you can export a function that takes `U8`, but you cannot call it through `Wit.call`.

### Not supported

| Item | Importing | Generating |
| --- | --- | --- |
| Fixed-width integers `u8` to `u64` and `s8` to `s32` | No | Yes |
| `flags` | No | Never emitted; `EnumSet` cannot be exported |
| `resource`, `own<T>`, `borrow<T>` | No | Never emitted |
| Runtime `import` | No | Never emitted |
| Exporting an `interface` | From a core module, or from a component with [Wasmtime](#run-wasm-gc-components) | Never emitted; functions belong directly to the world |
| `async` functions, `stream`, `future`, `error-context` | No | Never emitted |
| Implementing an existing WIT file | N/A | No; WIT always comes from the Shiki code |

If a definition is not supported, `wit-bindings` prints a message such as `unsupported WIT type U8` or `WIT imports are not supported`, with the file, line and column. It exits with status 1 and writes no file. The build targets stop with `SHK-B001`.

### Implementations you can call

This section describes the default engine, Wasmi. `module` names a core module (WAT or Wasm) with the ABI that the `.wit` file describes, or a component. A component must export the functions of one core module directly, under the same names, and use the UTF-8 Canonical ABI. Shiki also checks the WIT types stored in a component. For a core module, the `.wit` file is the only source of type information, so keep the two together and allow only pairs you trust.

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
| `fuel` | Fuel for each call, 10 million by default and at most 100 billion. A loop of a million steps already needs more than the default. |

`helper` and `fuel` are only valid with `"wasmtime"`. The generated module, its effects and the result types are the same for both engines. If the program is missing, the call returns an `Err` with the path.

Before a call, Shiki compares the function and all its types in the component with the `.wit` file. Interface names must match exactly, including the version: a grant for `acme:store/kv@1.0.0#get` does not call `@1.2.0`. A component that imports a function or a resource is rejected. Imports that only name types are allowed.

Within a running program, each `helper` path has one helper process, and entries with the same path share it. It serves their calls one after another. It starts with the first call and keeps each component compiled, but every call gets a new instance. The policy's `timeout_ms` (10 seconds by default) covers everything from reading the files to the result, including the wait for an earlier call and compilation. If the helper does not stop within 250 ms after the timeout or a cancellation, Shiki ends it and starts a new one for the next call.

### Limits

These limits apply to Wasmi. The table below lists the differences with Wasmtime.

Each call creates a new guest instance. Start functions and host imports are not allowed. A definition can be up to 64 KiB, including all files of its directory, with 256 exported functions and 64 parameters per function. Counting the innermost type, types can nest up to 20 levels in a parameter and 21 in a result. Expanding the parameter and result types of all exported functions in a file can produce up to 2,048 nodes. Each use of a type counts again, including the types inside it. Types that no exported function uses do not count. A module can be up to 4 MiB and guest memory up to 32 MiB. Variable-length data is limited to 64 KiB for input and 64 KiB for output. Each call has a budget of 10 million fuel.

| | Wasmtime |
| --- | --- |
| Component | 1 MiB |
| Linear memory, and the Wasm GC heap | 32 MiB for each memory and for the heap, 64 MiB together |
| Instances, memories and tables of a component | 32, 8 and 8 |
| Data | 64 KiB for all arguments and for the result. Numbers and other fixed-size values count too. |
| Memory of the helper process | 512 MiB. On macOS it covers the memory for checking and compiling, but not the guest memory and Wasm GC heap in the row above or the compiled code. |
| Time | `timeout_ms` of the policy |
