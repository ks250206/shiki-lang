# ADR 0144 — 標準モジュールの上限を引き上げ、時刻の書式・URL・YAML を拡張する

採用。対象は `std.time`、`std.url`、YAML の型付き変換、`std.data`、`std.numpy`、`std.collections`。新しい構文、予約語、演算子、トップレベルの名前は追加しない。`std.time` と YAML は従来どおり JavaScript ターゲットでは `SHK-B001` になり、その他の変更は 4 ターゲットで同じ結果になる。

```shiki
import std.time
import std.url

fn main() -> Result[Unit, String] effects { Console } {
  let t = time.parse("2024-07-14T17:31:59.041987Z")?
  println(t.format_with("%Y/%m/%d %H:%M:%S.%3f %Z", "Asia/Tokyo")?)
  let u = url.parse("https://ana@example.com/a/./b/../c")?
  println((u.userinfo, u.path, url.parse("mailto:ana@example.com")?.origin()))
  Ok(())
}
```

```text title="実行結果"
2024/07/15 02:31:59.041 JST
(Some("ana"), "/a/c", "null")
```

## 背景

issue #220 は標準モジュールの機能不足と上限を挙げた。正規表現の `$1` 参照と入力上限、CSV の末尾の空行は [ADR 0134](0134-std-unicode-numeric-and-format-fixes.md) で対応済みである。残りは次のとおり。

- `std.time` に strftime 形式の書式化と解析がない。秒の小数が 3 桁を超えると `Err` になる。9999 年末の日時がライブラリ内部の引数名を含む文で失敗する。
- `std.url` が `user:pass@`、`file:///`、`mailto:` を拒否し、`.` と `..` を取り除かない。
- YAML の `String` フィールドで、引用符のない `no`、`0123`、`1.50` を書いたとおりに読めない。
- DataFrame は 65,536 セル、numpy は 65,536 要素、`union_find` と `bit_set` は 65,536、LRU キャッシュは容量 4,096 かつキーが `String` に限られる。

## 決定

### std.time

- `time.parse` と `time.resolve` は秒の小数を 1〜9 桁受け付け、ミリ秒未満の桁を負の無限大の方向に切り捨てる。書かれた桁がそのまま残るので、1970 年より前の時点でも `.9999` は 999 ミリ秒になる。10 桁以上は従来どおり `Err`。
- 扱える時点を 0000-01-01T00:00:00Z〜9999-12-30T22:00:00.999Z と明記する。上限は日付時刻ライブラリが表せる最後の時点で、どの時点にもオフセット ±25 時間以内で 9999 年以内の現地時刻がある範囲である。暦日として正しいがこの範囲を外れる日時（`9999-12-31T23:59:59Z` など）は `"date and time outside the supported range ..."` の `Err` になる。9999 年末までの拡張は、表示や現地時刻の計算と範囲がずれるため行わない。
- `time.format_with(t, pattern, zone)`（メソッド形式 `t.format_with(pattern, zone)`）と `time.parse_with(text, pattern, zone)` を追加する。指定子は `%Y %y %m %d %e %H %I %M %S %p %P %f %3f %.f %.3f %j %a %A %b %B %F %T %R %z %:z %Z %s %%` に限り、幅の指定とその他の指定子は `Err` にする。フラグは `format_with` の `-` だけを認める（v0.14.3、#1177）。数を表す `%Y %y %m %d %e %H %I %M %S %j` に付けると、桁をそろえる 0 や空白を省く（`%-m/%-d` は `1/1`）。`%-Z`・末尾の `%-`・`parse_with` の `%-m` は `Err`。こうして意味を言語側で固定する。`%Z` は略称が地域間で重複するため表示だけに使える。曜日名と月名は英語。
- `parse_with` は `Local` を返す。書式に `%z`・`%:z`・`%s` があれば文字列が時点を一つに決めるので `Unique` で、`zone` は使わない。なければ `zone` の現地時刻として `time.resolve` と同じく `Gap`・`Unique`・`Fold` に分ける。時刻の指定子がなければ 0 時とする。`%a` が日付の曜日と一致しなければ `Err`。書式は 256 バイト、解析する文字列は 1,024 バイトまで。

### std.url

- `Url` に `pub userinfo: Option[String] = None` を追加する。`https://user:pw@host/` の `user:pw` は `userinfo` に入り、`origin()` には含めない。`format` は元の位置に書き戻す。
- `file:///path` のように空の authority を `file` スキームに限って受け付ける。
- `mailto:`、`urn:`、`tel:` は不透明な URL として、`scheme:` の後ろ全体を `path` に入れる（空白を含むもの、空のもの、`/` で始まるものは `Err`）。不透明な URL と `file:` URL の `origin()` は WHATWG URL と同じく `"null"`。不透明な URL を基準にした相対参照の解決は `Err`。
- 解析したパスから `.` と `..` の区間を取り除く（RFC 3986 の remove_dot_segments）。
- `Url` の構造体リテラルで全フィールドを書いていたコードは、`..` を付けるか `userinfo` を書く必要がある。リポジトリ内にそのようなコードはない。

### YAML

`Yaml.decode` は復号先の型に従って YAML を読む。`String`・`Char` を受ける位置（`Option`、配列、タプル、`Map` の値、構造体のフィールドの中を含む）では、引用符のない値を書いたとおりの文字列にする。`no`、`0123`、`1.50`、`0x10` は `"no"`、`"0123"`、`"1.50"`、`"0x10"` になる。それ以外の位置では従来どおり YAML の真偽値や数値として解決し、型の検査も変わらない。`~` と `null` は `String` では失敗のままで、`Option[String]` では `None`。

### 上限

| 対象 | 従来 | 変更後 |
| --- | --- | --- |
| `std.data` の表・結合・集計、`data.read_csv` | 65,536 セル | 1,048,576 セル |
| `std.numpy` の要素数と各次元 | 65,536 | 1,048,576 |
| `collections.union_find`・`bit_set`・`ring_buffer` | 65,536 | 1,048,576 |
| `collections.lru_cache` の容量 | 4,096 | 4,096（変更しない） |

`std.data` の処理はセル数に対して線形または n log n で、上限を 16 倍にしてもインタープリター・ネイティブ・WASM で時間は比例して伸びるだけだった。表を読む `Csv.columns` は、汎用の 262,144 値の予算ではなく表のセル数の上限で入力を数える。入力 4 MiB の上限は変わらない。

`union_find.union` と `bit_set.insert`・`remove` は、`self` から取り出した配列を書き換えた後で `self` のフィールドを読んでいたため、配列が共有されたままになり更新のたびに複製していた（[ADR 0105](0105-uniqueness-inference.md)）。スカラーのフィールドを先に読むようにして、更新をその場で行う。

LRU キャッシュの容量は意図的に据え置く。値の型 `V` が総称なので、内部の `Map` が単純なデータだと示せず（ADR 0105 の `plain_data`）、`put` のたびに容量分を複製する。上限を上げると操作全体が容量の 2 乗に比例する。キーを `String` に限るのも意図的で、総称のキー型を `Map` のキーに使うには型の制約が必要になり、言語に未導入である。他の型のキーは文字列に変換して使う（その後、[ADR 0164](0164-generic-lru-cache-and-renaming-moves.md) でキーを総称にし、容量の上限をなくした）。

## 影響

- ターゲット間の差: `std.time`（`Calendar`）と YAML は JavaScript で `SHK-B001` のまま。JavaScript では `union_find` の配列が構造体のフィールドを通るたびに共有扱いになり、`union` が配列を複製する。大きな `union_find` は JavaScript で遅い。WASM では大きな値（100 万要素規模の `Deque` など）でランタイムが異常終了する場合がある。いずれも標準ライブラリではなくバックエンドの課題として残す。
- 適合テスト: `tests/conformance/std-url-forms.shiki`（4 ターゲット）、`std-time-patterns.shiki` と `std-yaml-text.shiki`（インタープリター・ネイティブ・WASM）。
