# ADR 0178 — JavaScript で `Toml`・`Yaml` の型付き変換、`std.time`、`Fs.replace_*` を動かす

採用。対象は JavaScript の出力（`crates/shiki-cli/src/backend/javascript`）。言語の意味、構文、予約語、演算子、prelude の名前、ほかのターゲットは変えない。Issue #221 の残りのうち、データ形式・日時・ファイルの置き換えに対応する。

```shiki
import std.time

struct Job { name: String, at: String, tags: Array[String] }

fn main() -> Result[Unit, String] effects { Console } {
  let job: Job = Toml.decode("name = \"backup\"\nat = \"2024-11-03T05:30:00Z\"\ntags = [\"daily\"]\n")?
  let t = time.parse(job.at)?
  println(t.format_with("%a %F %H:%M %Z", "America/New_York")?)
  println(Yaml.encode(job)?)
  println(time.resolve("2024-11-03T01:30:00", "America/New_York")? == time.Gap)
  Ok(())
}
```

```text title="実行結果（インタプリタと JavaScript で同じ）"
Sun 2024-11-03 01:30 EDT
at: "2024-11-03T05:30:00Z"
name: backup
tags:
- daily

false
```

## 背景

[ADR 0172](0172-javascript-tasks-codecs-and-channels.md) で `Json` と `Csv` は JavaScript でもインタプリタと同じ結果になったが、`Toml`・`Yaml`、`std.time` の組み込み（`Calendar.*`・`Clock.*`）、`Fs.replace_text`・`Fs.replace_bytes` は `SHK-B001` のままだった。インタプリタはこれらを Rust のクレート（`toml`、YAML の読み取り器、`jiff` と同梱の IANA 時間帯データ）で実装しており、エラーの文言や境界の扱いはそれらに由来する。JavaScript の `Intl` や既存の npm パッケージでは、文言・上限・時間帯データの版を一致させられない。

## 決定

- **`Toml`・`Yaml`**: `formats.mjs` と `yamlread.mjs` に、インタプリタの `standard/formats.rs` と、それが使う TOML・YAML の読み取り器の手順を移植する。型の形（shape）は ADR 0172 の `codec.mjs` と共有する。[ADR 0144](0144-std-module-limits-time-url-yaml.md) の拡張（`String` で受ける YAML の素の値など）と、入力 4 MiB・出力 4 MiB・TOML の入れ子 80 段・YAML の深さ 48 段とアンカーの予算、エラーの位置と抜粋の表示もインタプリタと同じにする。
- **`std.time`**: `calendar.mjs` に `Calendar.*` を移植する。RFC 3339 の解析、`strftime`・`strptime` 形式の書式（`%.f`・`%3f`・`%:z` などを含む）、時間帯の変換、夏時間の隙間（`Gap`）と重なり（`Fold`）、年 0〜9999 の範囲とエラーの文言はインタプリタと同じ。時間帯データはインタプリタと同じ版の `jiff-tzdb` から TZif を埋め込み（`tzdata.rs`）、時間帯を使う関数（`strftime`・`strptime`・`format`・`resolve`・`parts`）を呼ぶプログラムにだけ付ける（約 280 KB。[ADR 0479](0479-javascript-reachable-runtime-and-opaque-handles.md) で約 30 KB に圧縮）。最後の遷移より後は TZif の POSIX TZ 規則で計算する。`Clock.now_millis` と `Clock.monotonic_nanos` はホストの時計を使う。
- **`Fs.replace_text`・`Fs.replace_bytes`**: ポリシーの `modify`（`files.allow` または従来の `modify_root`）で許可する。同じディレクトリの一時ファイル `.<名前>.<pid>-<連番>.shiki-tmp` に書いて `fsync` し、名前を変えて置き換える。失敗したときは自分が作った一時ファイルだけを消す。既存のファイルの許可属性を引き継ぎ、ファイル以外は `expected a regular file`、存在しないファイルを作るのは `files` で `create` と `modify` の両方を許可したときだけ（インタプリタの `host/files.rs` と同じ）。テキストは `file_limit`、バイト列は `file_limit` と 512 KiB の小さい方が上限。

## 実装

各実行時ファイルは、生成コードがその組み込みを呼ぶときだけ出力に加える（`lower.rs` の表）。すべての `.mjs` は一つのモジュールに連結されるため、トップレベルの名前には `toml`・`yaml`・`calendar`・`tz` などの接頭辞を付ける。

## 互換性

これまで `SHK-B001` だったプログラムが JavaScript でビルドできるようになる。ほかのターゲットとすでにビルドできていたプログラムの出力は変わらない。時間帯を使うプログラムの JavaScript 出力は約 280 KB 大きくなる（ADR 0479 の圧縮後は約 30 KB）。`shiki compat` の結果は変わらない。

## 試験

適合試験 `std-toml-codecs`・`std-yaml-codecs`・`std-yaml-text`・`std-time-patterns`・`std-time-zones` を、インタプリタ・ネイティブ・WASM（`backends.rs`）と JavaScript（`javascript.rs`）で照合する。`javascript.rs` の `replace_matches_the_interpreter` は 3 種類のポリシーで、`Fs.replace_*` の結果、残ったファイルの一覧と許可属性をインタプリタと比べる。開発時には、乱数で作った TOML・YAML の文書（各数千件）、全 IANA 時間帯と数百の時刻、`strptime` の書式と入力の組み合わせ（数十万行）でも出力の一致を確かめた。
