# ADR 0277 — Native の複合値、失敗時の後始末、既定切替の判断

採用。#455 Phase 2a、#475。ADR 0272–0275 を拡張する。

## 判断

JIT は `shiki run/test --target jit`、開発用 Object は
`shiki build --target native --pipeline core` で明示的に選ぶ。
既定の run はインタプリタ、native の auto と release は Rust/LLVM のままとする。
WASI の経路も維持する。対応外の明示指定では実行前に SHK-B001 を返す。
`--pipeline core` の native ビルドで Cranelift が受け付けないプログラムは、
ADR 0270 の Core IR から Rust への経路へ渡し、そこでも対応外なら SHK-B001 とする。
`.o` / `.obj` の出力は Cranelift だけが書く。

Phase 1c の検査付き整数演算、スカラー比較、構造体・列挙型、ガード付き match、
クロージャ、dyn、配列・文字列・ビュー、Console、契約、比較を含む assert、
ループ、? と defer / errdefer を確認した。F64、テンソル、async、OS 効果、
ホスト依存の標準モジュール、属性付きテストなどはこの範囲を外れる。
小さなプログラムの開発ビルドは速くなったが、JIT の起動は負荷にも左右される。
対象範囲が限定され、代表的な実アプリでの優位性も未確認のため既定にはしない。

## 共有実装と境界

- 検証済み Core に対し native_abi が支配ブロックからの入力と handler で必要な
  所有者を伝播する。switch の暗黙の射影数と明示引数を分けて検査する。
  verify_paths は分岐と失敗を有限に列挙する。射影は根の保持、間接呼び出しは
  引数を受け取る境界として近似する。実際の解放数は実行試験で測る。
- JITModule と PIC ObjectModule は同じ CLIF 生成器を通る。ADR 0273 の
  スカラー経路を維持し、複合値などを使うモジュールでは emit/slots.rs が
  関数、直接・間接呼び出し、分岐、後退辺の poll と異常辺を生成する。
  値操作は values.c を JIT ホストに静的リンクし、Object では dev_runtime.c と
  同一翻訳単位に埋め込む。CLI の開発ビルドには C ドライバだけを使える。
- 内部呼び出しは ADR 0272 の直接呼び出しの例外を使い、両端で
  `status(ctx, parent, site, scratch, counts)` を共有する。site はネイティブ
  バイト順の即値、Span、結果番号、入力数、入力番号列と付加データである。
  非公開のタグ付きスロットで型を消去し、配列や箱の子にも同じスロットを使う。
  フィールドなし enum は即値。Closure は関数番号と環境、dyn は実体の箱と
  静的メソッド番号表を使い、呼び出し位置で番号をコードアドレスに変換する。
  ビューは owner、内部アドレス、長さを保持する。これらは公開 FFI 向けの
  密な配置ではない。直接呼び出しでも local は呼び出し側の所有者を残す。
  受け手が保持した一時参照は両出口で解放する。関数値の転送用ラッパーでは
  enter / leave と呼び出し位置の追加を省く。
- 最終使用の Own を受け渡す際は受け手のフレーム確保後に移す。それ以前の
  enter 失敗ではまだ呼び出し側にあるスロットを異常辺で解放する。同一値を
  複数回渡す場合や callee の固定中は追加保持する。更新は最終使用かつ
  strong が 1 の場合だけ元の領域を再利用する。辺の引数を退避・保持してから
  不要な所有者を落とす。失敗時には handler に必要な入力を残し、最初の
  診断とフレーム列を保存してから後始末を実行する。深い値の解放と表示は反復する。
- `SHIKI_NATIVE_COUNTS=1` は実行後に参照カウント対象のヘッダの確保・解放数を
  stderr に出す。作業フレームや realloc は含まない。これは全 malloc の検査ではない。
  `SHIKI_NATIVE_TIMEOUT_MS` は単独実行の検証用。JIT は Instant、C99 実行ファイルは
  clock() を使うため、負荷下の停止時刻は一致しない。タイムアウトは入口関数で報告する。

## 再現と結果

macOS arm64、debug CLI。次の各コマンドを別プロセスで 6 回ずつ実行し、
初回を除く 5 回の経過時間の中央値を取った。ビルドにはリンクを含む。
キャッシュを保持し、他のビルドも動く環境での参考値である。

```sh
cargo build -p shiki-cli
printf 'fn main() effects { Console } { let a = [1, 2, 3]\n println(a[1] + 1) }\n' > /tmp/bench475.shiki
target/debug/shiki run /tmp/bench475.shiki --target interpreter
target/debug/shiki run /tmp/bench475.shiki --target jit
target/debug/shiki build /tmp/bench475.shiki --target native --pipeline core -o /tmp/bench475app
target/debug/shiki build /tmp/bench475.shiki --target native --release -o /tmp/bench475app
```

| 試行 | interpreter | JIT | Object | release |
| --- | ---: | ---: | ---: | ---: |
| 1 (ms) | 32.66 | 22.44 | 112.73 | 167.55 |
| 2 (ms) | 7.79 | 11.38 | 64.32 | 77.01 |

```sh
cargo test -p shiki-interpreter --test native_abi --test native_clif --test native_jit --test native_composites --test ir_phase1c --test guide
cargo test -p shiki-cli --test jit --test native_object --test selfhost_ir
cargo test -p shiki-cli --test suite pipeline_fallback
python3 -B scripts/test_conformance_fallback.py
python3 -B scripts/conformance.py --cli target/debug/shiki --backends-only
```

native_cases の共通入力で終了状態、stdout、計数行を除いたテキスト・JSON 診断
（UTF-8 バイト範囲、バックトレースを含む）を照合する。以下は実行 1 回あたりの
代表値。全例でそれぞれ確保数と解放数が一致した。

| 入力 | 結果 | JIT 解放数 | Object 解放数 |
| --- | --- | ---: | ---: |
| all（? による Err 返却を含む） | 正常 | 18 | 18 |
| cow（共有配列・ビュー・UTF-8） | 正常 | 6 | 6 |
| dyn（配列を捕捉） | 正常 | 5 | 5 |
| list（再帰型とガード） | 正常 | 5 | 5 |
| first（二次例外あり） | R001 | 3 | 3 |
| div / assert / contract | R002 / R003 / R004 | 各 1 | 各 1 |
| recursion / depth | R005 | 2 / 100000 | 2 / 100000 |
| trapped_update | R007 | 6 | 6 |
| cancelled_frames_run_cleanup | R009 | 1 | 1 |

キャンセルは CLI テストでインタプリタと JIT の報告を比較し、別途 JIT と
Object の無限ループで後始末の出力と解放数を比較する。既存の 4 ターゲット
差分試験は各 286 値、計 44 件のトラップ検査を通過した。Clang と GCC の
C99 警告検査は macOS で実施した。Windows / MSVC での実行は未確認。
