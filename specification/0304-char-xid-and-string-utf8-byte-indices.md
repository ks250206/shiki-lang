# ADR 0304 — Char の Unicode XID 判定と String の UTF-8 バイト位置

- 対象　[#514](https://github.com/ks250206/shiki-lang/issues/514)
- 関連　ADR 0259、0288、0291

## 背景

セルフホスト字句解析器は、Rust 側の識別子表を Shiki の配列として保持し、
文字ごとに UTF-8 の符号長を計算していた。トークンの切り出しにはスカラー値の
番号が必要で、診断には元のソース上のバイト位置が必要になる。

## 決定

- `Char.is_xid_start() -> Bool` と `Char.is_xid_continue() -> Bool` は
  UAX #31 の XID_Start、XID_Continue をそのまま返す。正規化は行わない。
  `_` を先頭に許すのは Shiki の字句規則であり、字句解析器が明示的に加える。
- `String.char_byte_indices() -> Iterator[(Int, Char)]` はスカラー値ごとに、
  0 起点の UTF-8 先頭バイト位置と文字を遅延して返す。空文字列の結果は空。
  末尾位置は既存の `byte_len()` で得る。`char_indices()` は従来どおり
  スカラー値の番号を返す。`StrView` は共通のイテレータ実装で借用を保持できる
  範囲が異なるため今回は対象外とし、必要なら `to_string()` で所有する。
- 字句解析器は一度の走査で文字配列と位置配列を作り、位置配列にのみ末尾を
  追加する。これにより空入力も EOF の範囲を持つ。

## 実装と検証

Rust の参照字句解析器と同じ Cargo.lock の unicode-ident を基準とする。
全スカラー値を順に調べ、二つの判定結果が変わった位置だけを
`(codepoint << 2) | start | (continue << 1)` として記録する。
JS、WasmGC ホスト、単独でコンパイルする Rust は変化点を二分探索する。
shiki-rt はビルド時に変化点を既存の C 文字属性表のビット 5、6 に統合する。
実行環境の Unicode バージョンに依存せず、shiki-rt に外部依存を追加しない。

表を更新するときは次の順に実行する。

```sh
SHIKI_BLESS=1 cargo test --locked -p shiki-syntax --test selfhost_unicode
python3 scripts/embed_rust_runtime.py
cargo test --release --locked -p shiki-cli --test selfhost_lexer --test selfhost_rust_wasi --test selfhost_web
```

selfhost_unicode は全スカラー値から生成した表との一致を検査する。
selfhost_lexer はリポジトリの Shiki ソースと不正入力について、トークン種別、
UTF-8 範囲、リテラル値、診断のコード・範囲・メッセージを比較する。
