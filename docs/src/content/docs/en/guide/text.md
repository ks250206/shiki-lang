---
title: Unicode identifiers and UTF-8 offsets
description: Choose between scalar indices and byte offsets when scanning Shiki strings.
---

## Scan a string

Use `String.char_byte_indices() -> Iterator[(Int, Char)]` to read each Unicode
scalar with the zero-based offset of its first UTF-8 byte.

```shiki
fn main() effects { Console } {
  let s = "a式🍎"
  for (offset, c) in s.char_byte_indices() {
    println(offset)
    println(c)
  }
  println(s.byte_len())
}
```

The offsets are 0, 1 and 4. The end of the string is byte 8. The iterator is
lazy and yields no items for an empty string. Use `char_indices()` for scalar
indices 0, 1 and 2, which work with `get(i)`. Use `chars()` for the scalars
alone. For a `StrView`, `view.to_string().char_byte_indices()` gives offsets
relative to the start of the view.

## Check identifier characters

`Char.is_xid_start() -> Bool` and `Char.is_xid_continue() -> Bool` test the
Unicode UAX #31 properties XID_Start and XID_Continue without normalizing
the input. A letter such as `λ` passes both tests. ASCII digits, underscore
and the combining acute accent U+0301 pass only the second test.

Shiki also permits a leading underscore. To apply that rule, use
`c == '_' || c.is_xid_start()` for the first character and
`c.is_xid_continue()` for the rest.
