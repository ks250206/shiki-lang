---
title: Files and streams
description: Granting a directory, reading and writing files in parts, random access with read_at, seek and write_at, and Reader / Writer.
---

`Fs` and `Io` work in the interpreter and in native builds, with the same results and error messages. The [target table](../../reference/targets/) lists the operations of the other targets.

## Grant a directory

A program reaches files only through a policy. `files.root` is a directory relative to the policy file, and `files.allow` lists what the program may do there.

```json title="access.json"
{"files":{"root":"work","allow":["read","create","modify"]}}
```

| Permission | Operations |
| --- | --- |
| `read` | Read, list and inspect files; `Fs.open_reader` |
| `create` | `Fs.write_text`, `Fs.create_writer` and `Fs.create_dir`, which never replace an existing file |
| `modify` | `Fs.append_text`, `Fs.append_writer`, `fs.write_at`, `Fs.rename`, `Fs.remove` and `Fs.replace_text` |

Run the program with `shiki run app.shiki --policy access.json`, or a native executable with `./app --policy access.json --`. `file_limit` sets the largest file that the program may write or read as a whole. It is 4 MiB unless the policy says otherwise.

Every operation is an async task that returns a `Result`. Failures name their cause, such as `Err("file not found: app.log")` or `Err("permission denied: Fs.write_at")`.

## Read and write in order

`Fs.open_reader(path)` returns a `FileReader`, and `Fs.create_writer(path)` and `Fs.append_writer(path)` return a `FileWriter`. Both buffer 64 KiB.

```shiki title="copy.shiki"
import std.io

async fn number_lines(from: String, to: String) -> Result[Int, String] effects { Async, FileSystem } {
  let input = await Fs.open_reader(from)?
  defer { let _ = await Io.close(input) }
  let out = await Fs.create_writer(to)?
  defer { let _ = await Io.close(out) }
  let mut n = 0
  while true {
    match await io.read_line(input)? {
      Some(line) => {
        n += 1
        await io.write_line(out, n.to_string() + ": " + line)?
      },
      None => break,
    }
  }
  await Io.close(out)?
  Ok(n)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await number_lines("app.log", "numbered.log"))
}
```

`Io.read(r, n)` returns up to `n` bytes as `Option[Array[Int]]`, `Io.read_until(r, byte, limit)` reads through a delimiter and `Io.read_line(r)` reads one UTF-8 line without its ending. The end is `None`. A failed read closes the reader.

## Read and write at a position

`read_at`, `seek` and `position` in `std.io` read a `FileReader` from any position. `write_at` in `std.fs` changes part of an existing file. This program returns the last lines of a log without reading all of it, then changes its first byte and reads the start back.

```shiki title="tail.shiki"
import std.fs
import std.io

async fn tail(path: String, bytes: Int) -> Result[Array[String], String] effects { Async, FileSystem } {
  let r = await Fs.open_reader(path)?
  defer { let _ = await Io.close(r) }
  let size = await io.seek(r, io.SeekFrom.End(0))?
  if size > bytes {
    // Skip the rest of a line that starts earlier. Starting one byte
    // before the range keeps a line that begins exactly there.
    let _ = await io.seek(r, io.SeekFrom.End(0 - bytes - 1))?
    let _ = await Io.read_until(r, 10, bytes + 1)?
  } else {
    let _ = await io.seek(r, io.SeekFrom.Start(0))?
  }
  await io.read_lines(r, bytes)
}

async fn mark(path: String) -> Result[Array[Int], String] effects { Async, FileSystem } {
  await fs.write_at(path, 0, [35])?
  let r = await Fs.open_reader(path)?
  defer { let _ = await Io.close(r) }
  await io.read_at(r, 0, 4)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await tail("app.log", 4096))
  println(await mark("app.log"))
}
```

| Operation | Success value | Behavior |
| --- | --- | --- |
| `io.read_at(r, offset, n)` | `Array[Int]` | Reads up to `n` bytes from `offset`. Fewer than `n` mean that the file ends there |
| `io.seek(r, to)` | `Int` | Moves the reader and returns the new position. `to` is `io.SeekFrom.Start(n)`, `Current(n)` or `End(n)` |
| `io.position(r)` | `Int` | The offset of the next byte to read |
| `fs.write_at(path, offset, data)` | `Unit` | Replaces the bytes of an existing file from `offset` on |

- `read_at` neither uses nor changes the position of `Io.read` and the other reads. Tasks can share one `FileReader` and read separate ranges at the same time with `Task.all`.
- `seek` drops the bytes that were read ahead, so the next read returns the current contents of the file. `position` does not count bytes read ahead. After `Io.read_line` it is the start of the next line.
- A position counts bytes, so it can be inside a line or a UTF-8 character. `Io.read_line` from the middle of a character fails with `invalid UTF-8 line` and closes the reader. The example skips to the next line with `Io.read_until`, which reads bytes.
- Once a read has returned `None`, later reads do too until a `seek`. To read what was appended since, call `io.seek(r, io.SeekFrom.Current(0))` first.
- A position is valid from 0 to the size of the file. Anything else, including an overflow, is `Err("position is before the start of the file")` or `Err("position is past the end of the file")`. After a failure the reader is still open at the same position.
- `n` in `read_at` ranges from 1 to the smaller of `file_limit` and 16 MiB. The size of the file is not limited, so the end of a much larger file can be read.
- `write_at` needs the `modify` permission. `create` alone is not enough, and even with it `write_at` never creates a file. It never truncates one either, and it rejects a position that would leave a gap after the end. One call writes at most the smaller of `file_limit` and 16 MiB. If the file grows, its new size must be within `file_limit`.
- `write_at` follows no symbolic link, neither as the file nor as a directory on the way. A path through a linked directory is `Err("permission denied: …")`, even if the link stays inside the root.
- `write_at` changes the file in place, so a failure can leave part of the data written. Use `Fs.replace_bytes` to replace a whole file atomically.
- A handle without a position, such as `TcpStream` or `Stdin`, is a type error (`SHK-T001`).

The interpreter and native builds, including `--pipeline core`, give the same results. On Windows, `write_at` works in the interpreter and in builds that bundle it (`--pipeline legacy`, or `auto` as its fallback). Native Core for Windows only reads files, so `--pipeline core` and object files report `SHK-B001`, as for every other write. WebAssembly, JavaScript and browser builds report `SHK-B001`. [ADR 0381](https://github.com/ks250206/shiki-lang/blob/main/specification/0381-file-random-access.md) explains the design.

## Accept any source of input

Files, standard streams, TCP connections and in-memory buffers share the `Io` operations. A function with a `Reader` or `Writer` bound accepts any of them.

| Handle | Created by | Reads | Writes | Has a position | Effect |
| --- | --- | :---: | :---: | :---: | --- |
| `FileReader` | `Fs.open_reader(path)` | ✅ | | ✅ | `FileSystem` |
| `FileWriter` | `Fs.create_writer(path)`, `Fs.append_writer(path)` | | ✅ | | `FileSystem` |
| `TcpStream` | `Tcp.connect(address)` | ✅ | ✅ | | `Network` |
| `Stdin` | `Io.stdin()` | ✅ | | | `Console` |
| `Stdout`, `Stderr` | `Io.stdout()`, `Io.stderr()` | | ✅ | | `Console` |
| `ByteBuffer` | `Io.buffer()`, `io.from_text(text)` | ✅ | ✅ | | none |

```shiki title="longest.shiki"
import std.io

async fn longest[R: Reader](input: R) -> Result[String, String] effects { Async } {
  let mut best = ""
  while true {
    match await io.read_line(input)? {
      Some(line) => {
        if line.len() > best.len() { best = line }
      },
      None => break,
    }
  }
  Ok(best)
}

async fn demo() -> Result[String, String] effects { Async } {
  let sample = await io.from_text("short\r\nthe longest line\nmid")?
  await longest(sample)
}

async fn main() effects { Async, Console } {
  println(await demo())
}
```

```text title="Output"
Ok("the longest line")
```

Copies of a handle share one position, and closing one closes all of them.
