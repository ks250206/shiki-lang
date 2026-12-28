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

The interpreter and native builds, including Windows Native Core, support `Fs.write_at`. On Windows, Native Core can list directories and read metadata on local NTFS and ReFS volumes. Writing, replacing, renaming and removing entries and creating temporary files and directories require local NTFS. The `Process` and `Signal` effects still report `SHK-B001` on Windows Native Core. WebAssembly, JavaScript and browser builds report `SHK-B001` for `Fs.write_at`. [ADR 0381](https://github.com/ks250206/shiki-lang/blob/main/specification/0381-file-random-access.md) explains the design.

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

<!-- shiki-guide files: Stream lines from any Reader including in-memory buffers -->

The following function finds the longest line in any `Reader`. The example uses an in-memory buffer.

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

## Compress and decompress while streaming

`std.compress` wraps a `Reader` or `Writer` in one that decompresses or compresses. The result has the type of the handle inside, so every `Io` operation and `std.io` function works on it and needs the same effect. Memory use does not depend on the size of the data.

```shiki title="compressed.shiki"
import std.compress
import std.io

async fn export(path: String, rows: Int) -> Result[Unit, String] effects { Async, FileSystem } {
  let file = await Fs.create_writer(path)?
  defer { let _ = await Io.close(file) }
  let w = await compress.gzip_writer(file)?
  for i in 0..<rows { await io.write_line(w, i.to_string())? }
  await compress.finish(w)
}

async fn total(path: String) -> Result[Int, String] effects { Async, FileSystem } {
  let file = await Fs.open_reader(path)?
  defer { let _ = await Io.close(file) }
  let r = await compress.gzip_reader(file, 64 * 1024 * 1024)?
  let mut sum = 0
  while let Some(line) = await io.read_line(r)? { sum += line.to_int().ok_or("not a number")? }
  Ok(sum)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await export("rows.gz", 1000))
  println(await total("rows.gz"))
}
```

| Function | Behavior |
| --- | --- |
| `gzip_reader(r, max_total_bytes)`, `zstd_reader`, `zlib_reader`, `deflate_reader` | Reads the decompressed data. The limit is required and may exceed the 16 MiB of `gzip_decompress_limit` |
| `gzip_writer(w)`, `zstd_writer`, `zlib_writer`, `deflate_writer` | Compresses what is written |
| `finish(w)` | Writes the end of the compressed data and flushes the inner writer, which stays open |

- **Call `finish` when all data is written.** A writer that was dropped, cancelled or closed before it leaves an incomplete stream, which every reader rejects. `Io.close` reports `Err("compressed stream closed before finish")`.
- **Only a read that returns `None` proves that the data is complete.** Truncated or corrupt input returns the valid bytes before it, then `Err("invalid compressed data")`. Do not commit a result before the end.
- Data beyond the limit is `Err("decompressed data exceeds limit")` after the bytes up to it.
- Input that yields nothing for 1 MiB, such as endless empty gzip members, is `Err("too much compressed data without content")`.
- Concatenated gzip members are one stream. gzip and zstd reject other bytes after the end, while zlib and deflate ignore them, as the buffered functions do.
- gzip and zstd look for more data after the end. On a socket that stays open, stop after the last expected line and close the reader.
- `Io.flush` makes the written bytes readable on the other side, except with zstd, whose decoder holds back up to 128 KiB until the end.
- `Io.close` on the wrapper leaves the handle inside open. Close that one too.

## Read and write archives of any size

`std.archive` reads and writes tar and zip one entry at a time. This program unpacks a `.tar.gz`.

```shiki title="unpack.shiki"
import std.archive
import std.fs
import std.io
import std.path

async fn unpack(source: String, dir: String) -> Result[Int, String] effects { Async, FileSystem } {
  let file = await Fs.open_reader(source)?
  defer { let _ = await Io.close(file) }
  let limits = archive.StreamLimits { max_entries: 100, max_entry_bytes: 64 * 1024 * 1024, max_total_bytes: 256 * 1024 * 1024 }
  let t = await archive.tar_gz_reader(file, limits)?
  let mut n = 0
  while let Some(e) = await archive.tar_next(t)? {
    let target = path.join(dir, e.name)
    await fs.create_dir_all(path.parent(target).unwrap_or(dir))?
    let out = await Fs.create_writer(target)?
    await io.copy(e.reader, out, e.size.max(1))?
    await Io.close(out)?
    n += 1
  }
  Ok(n)
}

async fn main() effects { Async, FileSystem, Console } {
  println(await unpack("backup.tar.gz", "restored"))
}
```

| Task | Functions |
| --- | --- |
| Read tar | `tar_reader(r, limits)` or `tar_gz_reader(r, limits)`, then `tar_next(t)` until `None` |
| Write tar | `tar_writer(w)` or `tar_gz_writer(w)`, then `tar_create(t, archive.tar_header(name, size))` or `tar_add(t, entry)`, then `tar_finish(t)` |
| Read zip | `zip_reader(file, limits)`, then `zip_open(z, e)` for the entries of `z.entries`, in any order |
| Write zip | `zip_writer(w)`, then `zip_create(z, archive.zip_header(name))` or `zip_add(z, entry)`, then `zip_finish(z)` |

- All three limits are required. An archive that exceeds one, or names a path with `..`, a leading `/`, `\`, `:` or a NUL, is an error before any data of the entry.
- An entry reader or writer is valid until the next entry. `tar_next` skips data that was not read.
- A tar writer takes exactly the declared size. A zip writer needs no size.
- An archive without its end, for example from a writer that was never finished, is an error.
- `zip_reader` needs a `FileReader`, because the list of entries is at the end of the file. It does not change the position of the reader.
- ZIP64, encryption, links and other special files are not supported.
- `zip_reader` is stricter than `from_zip`: entries that share bytes, a wrong data descriptor and bytes after the end of the compressed data are errors.
- An archive can contain one name twice. The readers return both entries in order. In the program above, `Fs.create_writer` refuses the second one.

The streaming functions work on fewer targets than the buffered ones:

| Target | Streaming | Buffered |
| --- | --- | --- |
| Interpreter | yes | yes |
| Native Core (`--target native --pipeline core`) on Linux and macOS | yes | yes |
| Native Core on Windows | yes, with local NTFS for file output | yes |
| Native builds that bundle the interpreter (`--pipeline legacy`, or `auto` as its fallback) | in programs that use files | yes |
| `wasm`, `wasip2` | `SHK-B001` | yes |
| `js` | `SHK-B001` | tar without compression |
| `wasm-gc`, `component`, `browser` | `SHK-B001` | no |

[ADR 0382](https://github.com/ks250206/shiki-lang/blob/main/specification/0382-streaming-compress-and-archive.md) explains the design.
