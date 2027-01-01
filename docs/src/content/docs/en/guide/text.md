---
title: Text & Numbers
description: Split Unicode strings, parse decimal integers, and use Option to handle invalid input and overflow.
---

Suppose each line lists amounts separated by commas. Return `Some(sum)` only if every field contains a valid integer and each running total fits in an `Int`. An empty field should fail the calculation too.

[Try the sum in the Playground](../../playground/?example=text)

```shiki title="text.shiki"
fn total(line: String) -> Option[Int] {
  let mut sum = 0
  for part in line.split(",") {
    let amount = part.trim().to_int()?
    sum = sum.checked_add(amount)?
  }
  Some(sum)
}

fn main() effects { Console } {
  println(total("12, 20, 10"))
  println(total("12, ?, 10"))
  println(total("9223372036854775807, 1"))
}
```

```text title="Output"
Some(42)
None
None
```

1. `split(",")` produces an `Array[String]`. It preserves empty fields between consecutive commas and after a trailing comma.
2. `trim()` removes surrounding whitespace. `to_int()` reads a decimal integer with an optional leading `+` or `-`. Empty fields, digit separators and out-of-range values give `None`.
3. `checked_add` returns the sum as an `Option[Int]`. At either [`?`](../errors/), a `None` immediately returns `None` from `total`.

## String interpolation

Put an expression inside `{...}` in an `f"..."` string. Shiki evaluates the fields once each, from left to right. Write `{{` and `}}` for literal braces. Ordinary and raw strings keep braces as written.

```text title="interpolation.shiki"
fn main() effects { Console } {
  let name = "Ada"
  let items = [2, 5]
  let price = 3.5
  println(f"{{{name}}} count={items.len()} sum={items[0] + items[1]}")
  println(f"id={7:04} hex={255:x} price={price:.2f}")
}
```

```text
{Ada} count=2 sum=7
id=0007 hex=ff price=3.50
```

Fields require `Display`. Add `@derive(Display)` to a struct to show its value. Use `:.2f` for two decimal places on an `F64`, `:x`, `:X`, `:o` or `:b` for integer bases, and `:>8` or `:<8` to align a value in eight columns. A width without `<` or `>` aligns to the right. Write a width before a precision, as in `:8.2`; `:08.2` pads with zeros after the sign. `:,` separates the integer digits into groups of three, and combines with a width and a precision, as in `:>12,.2`. You can nest expressions, as in `f"outer={f"inner={name}"}"`.

## Multiline and raw strings

<!-- shiki-guide text: Multiline and raw strings -->

Enclose multiline text in `"""`. Shiki drops the newline immediately after the opening delimiter, omits the line containing only the closing delimiter and removes common indentation. Raw strings such as `r"..."` preserve backslashes. Add hashes around the quotes, as in `r#"..."#`, to include double quotes in the string.

```shiki
fn main() effects { Console } {
  let usage = """
    Usage: tool [options]
      -h  Show help
    """
  println(usage)
  println(r"C:\shiki\bin")
  println(r#"{"name": "shiki"}"#)
}
```

```text title="Output"
Usage: tool [options]
  -h  Show help
C:\shiki\bin
{"name": "shiki"}
```

If the closing delimiter is indented less than the text, each line keeps the extra indentation. Multiline raw strings (`r"""..."""`) follow the same indentation rules. Use `format` to insert values.

## Count characters and bytes

```shiki
fn main() effects { Console } {
  let name = "式🍎"
  println(name.len())
  println(name.byte_len())
  println(name.get(1))
  println(name.get(2))
}
```

```text title="Output"
2
7
Some('🍎')
None
```

| Method | Result |
| --- | --- |
| `len()` / `byte_len()` | Number of Unicode scalar values / number of UTF-8 bytes |
| `get(i)` | An `Option[Char]` at zero-based index `i`. Negative or out-of-range indices give `None` |
| `is_empty()` | `true` for an empty string |
| `starts_with(s)` / `ends_with(s)` / `contains(s)` | Whether the prefix, suffix or any substring matches `s` |

The strings `"é"` and `"e\u{301}"` may look alike, but the first contains one scalar and the second contains two. Shiki does not normalize strings automatically. To compare them by appearance, see [Match different spellings](#match-different-spellings).

After the first count, `len()` uses a cached value and takes constant time. For ASCII strings, `get(i)` also takes constant time. For other strings, it counts from the nearest of the last position, the start and the end. A sequential loop such as `for i in 0..<s.len() { s.get(i) }` takes linear time overall. A jump costs time proportional to the distance scanned.

`substring(i, j)` and `s[i..<j]` use the same starting points. On ASCII strings their cost is proportional to the length extracted. Assigning a string to another variable or passing it to a function shares the contents. See [ADR 0227](https://github.com/ks250206/shiki-lang/blob/main/specification/0227-shared-text-and-slices.md).

On Native Core, the first position lookup in a non-ASCII string longer than 256 bytes of UTF-8 counts the string once and builds an index. After that, `s[i..<j]` and `get(i)` cost almost the same at every position, whatever the length of the string. Keeping a small part of a large string does not keep the large string in memory. See [ADR 0354](https://github.com/ks250206/shiki-lang/blob/main/specification/0354-linear-string-positions-and-accumulation.md).

### Build a string in a loop

Appending takes time proportional to the final length in every form: `s += x`, `s = s + a + b` and `s = f"{s}{x}"` do the same work. A value you stored in another variable before the append does not change.

Prepending with `s = x + s` copies the whole string at every step, so its total time grows with the square of the length. Collect the parts in an array, then reverse and join them.

```shiki title="binary.shiki"
fn binary(n: Int) -> String {
  let mut digits: Array[String] = []
  let mut rest = n
  while rest > 0 {
    digits = digits.push((rest % 2).to_string())
    rest = rest / 2
  }
  digits.reverse().join("")
}

fn main() effects { Console } { println(binary(10)) }
```

```text title="Output"
1010
```

Methods that build a long string from a count, such as `repeat` and `pad_start`, limit the count to 1,048,576 and the result to 1 MiB of UTF-8 and stop with `SHK-R007` beyond it. `replace`, `replacen`, `to_upper` and `to_lower` make up to 16 MiB (1 MiB on Wasm), counted even when nothing matches. Their error names the operation, the size of the result and the limit:

```text
SHK-R007: String.replace output is 17825792 bytes, over the limit of 16777216 bytes (16 MiB)
```

`+`, `f"..."` and `join` have no such limit.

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

## Match different spellings

The Japanese character `が` can be one scalar, or `か` followed by a combining mark. Both look the same, but `==` says they differ. File names from macOS and text extracted from PDFs often contain the second form. Convert both sides with `nfc` from `std.text` before you compare them.

```shiki title="normalize.shiki"
import std.text

fn main() -> Result[Unit, String] effects { Console } {
  let typed = "が"
  let file_name = "か\u{3099}"
  println(typed == file_name)
  println((typed.len(), file_name.len()))
  println(text.nfc(file_name)? == typed)
  println(text.is_nfc(file_name))
  Ok(())
}
```

```text title="Output"
false
(1, 2)
true
false
```

To ignore the difference between fullwidth and halfwidth characters, or between `①` and `1`, build a search key with `nfkc`.

```shiki title="search-key.shiki"
import std.text

fn key(s: String) -> Result[String, String] {
  Ok(text.nfkc(s)?.to_lower())
}

fn main() -> Result[Unit, String] effects { Console } {
  println(key("ＡＢＣ１２３")? == key("abc123")?)
  println(text.nfkc("ｶﾞｽ ㈱ ① ㎏ x²")?)
  println(text.nfc("ｶﾞｽ ㈱ ① ㎏ x²")?)
  Ok(())
}
```

```text title="Output"
true
ガス (株) 1 kg x2
ｶﾞｽ ㈱ ① ㎏ x²
```

Use `nfkc` and `nfkd` for matching, not for storage. They turn `x²` into `x2`, and nothing can turn it back. **Keep the original string** and store the key separately. To store text in one consistent form, use `nfc`.

| Function | Use |
| --- | --- |
| `text.nfc(s)` / `text.nfd(s)` | Convert equivalent spellings to the composed / decomposed form |
| `text.nfkc(s)` / `text.nfkd(s)` | Also remove differences such as width and circled digits, for a matching or search key |
| `text.is_nfc(s)` / `is_nfd` / `is_nfkc` / `is_nfkd` | Whether the string is already in that form, for a string of any length |

- A conversion returns `Result[String, String]`. It gives `Err` when the input or the result exceeds 1 MiB of UTF-8.
- Shiki normalizes only when you call these functions. `==`, `Map` keys and `len()` are unchanged. To match `Map` keys, apply the same conversion when you insert and when you look up.
- Normalization keeps upper and lower case. Combine it with `to_lower()`, as `key` does above.
- The interpreter, native and WASI targets use Unicode 18.0.0. Both `--target js` and `--target wasm-gc` use `String.prototype.normalize` and the Unicode tables of the Node.js or browser runtime. Characters added in later versions can give different results. In Node.js, `process.versions.unicode` gives the version.
- A program that normalizes does not build as a `--target browser` library. The compiler reports `SHK-B001`. See [ADR 0385](https://github.com/ks250206/shiki-lang/blob/main/specification/0385-unicode-normalization.md).

## Trim, split and search

```shiki
fn main() effects { Console } {
  let line = "  key = 式🍎 = 値  "
  println(line.trim_start().strip_prefix("key"))
  println(line.trim().split_once(" = "))
  println(line.trim().rsplit_once(" = "))
  println(line.find("🍎"))
  println("a,b,c,d".splitn(2, ","))
  println("--==x==--".trim_matches("-="))
  println("aaaa".replacen("a", "b", 2))
  println("式🍎c".reverse())
  println("Shiki".eq_ignore_case("SHIKI"))
}
```

```text title="Output"
Some(" = 式🍎 = 値  ")
Some(("key", "式🍎 = 値"))
Some(("key = 式🍎", "値"))
Some(9)
["a", "b,c,d"]
x
bbaa
c🍎式
true
```

| Method | Behavior |
| --- | --- |
| `trim()` / `trim_start()` / `trim_end()` | Remove Unicode `White_Space` from both ends, the start or the end |
| `trim_matches(chars)` | Remove characters from either end while they belong to the set `chars`. Order within the set is irrelevant |
| `trim_start_matches(chars)` / `trim_end_matches(chars)` | Apply the same character set at just the start or end |
| `strip_prefix(s)` / `strip_suffix(s)` | Return the remainder in `Some` on a match, otherwise `None` |
| `split_once(sep)` / `rsplit_once(sep)` | Split at the first or last occurrence and return `Option[(String, String)]` |
| `rsplit(sep)` | Return the elements of `split(sep)` in reverse order |
| `find(s)` / `rfind(s)` | Find the first or last match using the scalar indices expected by `get(i)` |
| `splitn(n, sep)` | Produce at most `n` parts, keeping the remainder in the last part. Zero gives an empty array. A negative limit raises a runtime error |
| `replacen(from, to, n)` | Replace up to `n` matches from the start. A negative limit raises a runtime error |
| `reverse()` | Reverse the scalar values. Combining marks can separate from their base characters |
| `is_ascii()` | Return `true` if all characters are ASCII |
| `eq_ignore_case(s)` | Compare the two `to_lower()` results. For `"ß"` and `"SS"` this gives `false` |
| `count(s)` | Count non-overlapping matches. `"aaaa".count("aa")` gives 2. The empty string matches at every boundary, including both ends, giving `len() + 1` |
| `char_indices()` | Yield scalar indices and characters, like `chars().enumerate()` |
| `char_byte_indices()` | Yield the UTF-8 offset of each character's first byte and the character |

An empty separator matches at every scalar boundary. For example, `"abc".split_once("")` gives `Some(("", "abc"))` and `"式🍎".replacen("", "-", 2)` gives `-式-🍎`.

## Classify and convert characters

```shiki
fn main() effects { Console } {
  for c in ['A', 'ß', '7', '½', '式'] {
    println(format("{} {} {} {} {}", c, c.to_int(), c.is_alphabetic(), c.is_numeric(), c.is_whitespace()))
  }
  println('\u{3000}'.is_whitespace())
  println('f'.to_digit(16))
  println('٣'.to_digit(10))
  println('ß'.to_upper())
  println(Char.from_int(127822))
  println(Char.from_int(55296))
}
```

```text title="Output"
A 65 true false false
ß 223 true false false
7 55 false true false
½ 189 false true false
式 24335 true false false
true
Some(15)
None
SS
Some('🍎')
None
```

| Method | Meaning |
| --- | --- |
| `is_alphabetic()` / `is_numeric()` / `is_alphanumeric()` | Unicode `Alphabetic`, general category `N` (`Nd`, `Nl`, `No`), or either |
| `is_whitespace()` / `is_uppercase()` / `is_lowercase()` | Unicode `White_Space`, `Uppercase` or `Lowercase` |
| `is_ascii()` | Whether the scalar is in the ASCII range |
| `is_ascii_alphabetic()`, `is_ascii_alphanumeric()`, `is_ascii_digit()`, `is_ascii_hexdigit()`, `is_ascii_uppercase()`, `is_ascii_lowercase()` | Test letters, letters or digits, decimal digits, hexadecimal digits, uppercase or lowercase within ASCII |
| `is_ascii_whitespace()` | Space, `\t`, `\n`, `\u{0C}` or `\r` |
| `is_ascii_control()` | `\u{0}` through `\u{1F}` or `\u{7F}` |
| `is_ascii_graphic()` / `is_ascii_punctuation()` | Characters from `!` through `~` / the non-alphanumeric subset of that range |
| `is_digit(radix)` / `to_digit(radix)` | Test or read a digit using `0`–`9` and `a`–`z` in either case. A radix outside 2–36 raises a runtime error |
| `to_upper()` / `to_lower()` | Return a `String`. For example, `'ß'.to_upper()` gives `"SS"` |
| `to_int()` | The Unicode scalar value |
| `Char.from_int(n)` | Return an `Option[Char]`. Negative numbers, surrogates (`0xD800`–`0xDFFF`) and values above `0x10FFFF` give `None` |

`to_digit` accepts only ASCII digits and letters. The Arabic-Indic digit `'٣'` passes `is_numeric()`, but its `to_digit(10)` result is `None`.

## Check identifier characters

`Char.is_xid_start() -> Bool` and `Char.is_xid_continue() -> Bool` test the
Unicode UAX #31 properties XID_Start and XID_Continue without normalizing
the input. A letter such as `λ` passes both tests. ASCII digits, underscore
and the combining acute accent U+0301 pass only the second test.

Shiki also permits a leading underscore. To apply that rule, use
`c == '_' || c.is_xid_start()` for the first character and
`c.is_xid_continue()` for the rest.

## Build a string

`+` joins two strings into a new string. For a variable declared with `let mut`, `line += part` means `line = line + part`. Use `collect_string()` to combine an iterator of characters or strings.

```shiki
fn main() effects { Console } {
  let mut line = "id"
  for n in 1..=3 {
    line += "," + n.to_string()
  }
  println(line)
  println("hello".chars().filter(fn(c: Char) { c != 'l' }).collect_string())
  println(["a", "b", "c"].iter().collect_string())
}
```

```text title="Output"
id,1,2,3
heo
abc
```

To append one character at a time, write `s = s.push_char(c)`. It gives the same value as `s + c.to_string()`. If you know roughly how large the result will be, start from `String.with_capacity(n)`. `n` counts UTF-8 bytes, and a value outside 0 through 16,777,216 raises a runtime error (`SHK-R007`). Capacity is only a speed hint: the value equals `""`, and you can append more than `n` bytes.

```shiki stage2
fn main() effects { Console } {
  let mut word = String.with_capacity(8)
  for c in "a式🍎".chars() { word = word.push_char(c) }
  println((word, word.byte_len()))
}
```

```text title="Output"
("a式🍎", 8)
```

Use `join(",")` on an array to insert a separator. For conversions between integers and strings in base `r`, use `to_string_radix(r)` and `Int.parse_radix(s, r)`. See [Values and types](../values/).

### Write a number in exponent notation

With `import std.math`, `x.to_exponential(3)` writes an `F64` with three digits after the point: `1234.5678` gives `Some("1.235e3")`. As for `to_fixed`, the result is `None` for a NaN or an infinity, and unless the count is in 0 to 18. Negative zero keeps its sign, as in `-0.000e0`.

### Decode HTML character references

`html.unescape` of `std.html` decodes `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;` and numeric references such as `&#65;` and `&#x1F600;`. The numbers 0, surrogates and numbers beyond U+10FFFF become U+FFFD, as HTML requires. Other names, such as `&nbsp;`, and references without `;` stay as written.

## Choose a fallback value

```shiki
fn main() effects { Console } {
  let xs: Array[Int] = []
  let response: Result[Int, String] = Err("Missing input")
  println(xs.first().unwrap_or(0))
  println(response.is_err())
  println(8.checked_div(0).is_none())
}
```

```text title="Output"
0
true
true
```

- On an empty array, `first()` and `last()` return `None`. Arrays, maps and sets all support `is_empty()`.
- Inspect an `Option` with `is_some()` or `is_none()`, and a `Result` with `is_ok()` or `is_err()`. The argument to `unwrap_or(x)` is evaluated even on success. Use `match` to compute a fallback only on failure.
- For `Int`, the methods `checked_add`, `checked_sub`, `checked_mul`, `checked_div` and `checked_rem` return `None` on signed 64-bit overflow. Division and remainder also return `None` for a zero divisor or for `Int.MIN` divided by `-1`. The ordinary operators raise a runtime error in these cases.

For substring extraction, rounding, scientific notation and standard error output, see [Number and string formatting (Japanese)](../../../guide/basics-formatting/).
