---
title: Generate typed calls from WIT
description: Generate a Shiki module from a WebAssembly interface definition, then pass strings and records to the functions your policy allows.
---

To call a WebAssembly function from the standard interpreter, prepare three files: a `.wit` file that defines the functions, a WebAssembly file that implements them, and a policy that allows the calls. Use the generated Shiki module with an ordinary `import`.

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

In your own project, `shiki wit-bindings labels.wit -o labels.shiki` creates a new file. The command fails if the output file already exists. The WIT name `make-label` becomes `make_label` in Shiki, and `record label` becomes `Label` with public fields.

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

Each key in `wit_modules` joins the package and world names. A versioned package adds a suffix such as `@1.0.0`. The first line of the generated module shows the exact name. Paths are relative to the policy file. List the WIT function names in `exports`.

The generated code calls `Wit.call` or `Wit.call_unit`. Each call checks the grant, the WIT definition, the Shiki types and the signature of the implementation. In the WIT, it compares the world name and the parameter and result types of the called function. It returns `Err` if the grant is missing, if any of these differ from the generated code, or if the guest fails. Changing the types of other functions does not affect the call, as long as the whole file stays within the supported subset. The older `Wit.apply`, which takes one integer, still works with its own grant.

## Supported types

Two features read or write WIT, and they support different types.

- **Importing**: `shiki wit-bindings` and the `Wit.call` and `Wit.call_unit` operations used by its output. They call WIT functions from the standard interpreter.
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
| Exporting an `interface` | No | Never emitted; functions belong directly to the world |
| `use` of types from an `interface` | No; define types inside the world | Never emitted |
| `async` functions, `stream`, `future`, `error-context` | No | Never emitted |
| Several worlds in a file, or packages with several files | No | Never emitted |
| Implementing an existing WIT file | N/A | No; WIT always comes from the Shiki code |

If a definition is not supported, `wit-bindings` prints a message such as `unsupported WIT type U8`, `WIT imports are not supported` or `expected direct WIT function exports`. It exits with status 1 and writes no file. The build targets stop with `SHK-B001`.

### Implementations you can call

`module` names a core module (WAT or Wasm) with the ABI that the `.wit` file describes, or a component. A component must export the functions of one core module directly, under the same names, and use the UTF-8 Canonical ABI. Shiki also checks the WIT types stored in a component. For a core module, the `.wit` file is the only source of type information, so keep the two together and allow only pairs you trust.

:::caution[Most `--target component` output does not run through `Wit.call`]
`Wit.call` runs guests in Wasmi, which supports neither the Wasm GC nor the Exception Handling proposal. `--target component` normally produces a component that uses both. Even a library with only `pub fn add(a: Int, b: Int) -> Int` returns an `Err` that contains `exceptions proposal not enabled` or ``rec group usage requires `gc` proposal to be enabled``. Run these components in a host that supports both, such as Wasmtime 51 or later.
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

### Limits

Each call creates a new guest instance. Start functions and host imports are not allowed. A definition can be up to 64 KiB, with 256 exported functions and 64 parameters per function. Counting the innermost type, types can nest up to 20 levels in a parameter and 21 in a result. Expanding the parameter and result types of all exported functions in a file can produce up to 2,048 nodes. Each use of a type counts again, including the types inside it. Types that no exported function uses do not count. A module can be up to 4 MiB and guest memory up to 32 MiB. Variable-length data is limited to 64 KiB for input and 64 KiB for output. Each call has a budget of 10 million fuel.
