# ADR 0273 — JIT と Object の共通 CLIF 生成器

> #475 での拡張と既定切替の判断は [ADR 0277](0277-native-composites-cleanup-and-switchover.md) に記録した。

採用。#455 Phase 2a の #472。ADR 0272 の ABI を使い、ホスト用の
`shiki_interpreter::native_codegen::generate` が `ir::Verified` と空の
`cranelift_module::Module` を受け取る。JIT と Object で同じ変換を使う。
実行経路の選択、ランタイムのバージョン照合、JIT の確定と実行、オブジェクトの
リンクは呼び出し側に残す。既存の CLI と wasm Playground の経路は変えない。

ObjectModule には `native_codegen::object_isa()` で `is_pic=true` を設定し、
PIE リンク時にテキスト領域の絶対アドレスを書き換える必要がないようにする。
JITModule には JITBuilder::new を使う。cranelift-jit 0.138.2 では
AArch64 などは `is_pic=false` が必須。x86_64 だけはコードから ±2 GiB の
範囲外にあるシンボルも GOT 経由で参照できるよう `is_pic=true` が既定となる。

## 変換と失敗

全関数について、効果のない直接呼び出し、Unit・Int・Bool のリテラル、
CheckedAdd、CheckedDiv、Jump・Branch・Return に限定する。対象外なら
モジュールへの宣言前に Unsupported と位置を返す。native_abi の lower と
verify_plan を通し、参照操作を必要としないことを前提に CallLayout から
署名を作る。全関数を FnId 順に shiki_fn_<番号> として先に宣言し、再帰を許す。
各関数を verify_function で検証し、定義前の表示を Generated.clif に連結する。
同一ターゲット・設定・バージョンでの検査用であり、永続的な交換形式にはしない。
バックエンドの失敗時は構築中のモジュールを破棄する。

Core のブロック引数は CLIF のブロック引数にし、選択した辺で同時に渡す。
Unit を省略し、Bool は内部と出力先で i8、C 引数で i32 とする。
加算は sadd_overflow、符号付き除算は除数ゼロと MIN / -1 を先に検査する。
異常時は命令の元のファイル番号・半開バイト範囲、コード、モジュール内の
メッセージ、関数番号を Trap に格納する。shiki_rt_trap はその場で記録を
コピーする。非ゼロの呼び出し結果では out を読まず、以後の命令を飛ばす。

## フレーム表

Generated.frames の先頭は FnId 順の関数名と宣言位置、続いて呼び出し側の
関数名と呼び出し式の位置を置く。呼び出し直前に RtContext.frame に後者の
番号を書く。受け手はこれを保存し、最初の失敗点 shiki_rt_enter に自身の
関数番号を渡す。ランタイムは入場前の番号を呼び出し元として記録し、
深さ超過なら入場できなかった関数の宣言位置からトレースを開始する。
入場失敗時はそのまま戻り、成功後は正常・異常とも shiki_rt_leave に保存した
番号を一度渡す。呼び出し成功後は呼び出し元が自身の関数番号に戻す。
診断の復元までフレーム表とデータを保持する。Object 側での表の配布は #474 に残す。

## 再現

リポジトリのルートで次を実行する。

```sh
cargo test -p shiki-interpreter --test native_abi --test native_clif --test ir --test ir_vm --test guide
cargo check -p shiki-interpreter --target wasm32-unknown-unknown
```

native_clif はテスト用ランタイムを JIT に登録し、分岐、隠蔽、早期 return、
引数の評価順、深さ制限について既存評価器・VM と照合する。除算は Core の
加算命令を検証前に置き換えて検査する。同じ入力からホストのオブジェクトを
生成し、定義とランタイムへの再配置を読み戻す。
