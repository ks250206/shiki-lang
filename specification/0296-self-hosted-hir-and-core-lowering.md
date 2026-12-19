# ADR 0296 — Shiki で検査済みパッケージを HIR と Core IR に変換する

- **状態** 提案
- **日付** 2026-12-19
- **対象** [#497](https://github.com/ks250206/shiki-lang/issues/497)、Epic #455 Phase 5.2

## 入力と境界

`lower.package` は `("@", source)` とインポート先の `(path, source)` の配列を受け取る。ADR 0293–0295 の処理を通すため、入口を `check.check_package` に統一する。検査結果には宣言表と展開後の式アリーナを残す。

`hir.Package` はこのアリーナを共有し、各式の型と参照先をファイル番号・開始・終了バイトの組で引く。関数本体は所属モジュールの式 ID で参照する。同名の変数は宣言位置で区別する。型宣言には整数 ID を割り当て、フィールド型中の型引数は宣言内の位置で表す。合成された invariant コンストラクタでは複数の式が同じ位置を持つため、検査済みの戻り型からレコード型を復元する。

`lower.core` は閉じた `ir.Program` を構築し、ADR 0264 の `verify.verify` の違反が空のときだけ返す。ドライバはその後で初めて `dump.core` を呼ぶ。診断は `! code file:start:end message` の 1 行で、変換できない型や演算には SHK-B001 を使う。出力途中のプログラムは返さない。

## 単相化と呼び出し

Rust の `lower_checked_to_core` と比較するため、既定の根は型引数のない自由関数である。関数と具体型列の組を呼び出し時に登録してから本体を処理する。既存の組は同じ関数 ID を使う。上限は 4096 インスタンス、型の深さ 32、型あたり 256 ノードとする。具体的な受け手に対して実装を探し、該当するトレイトの既定メソッドには Self を代入する。動的な受け手には宣言順のメソッド表を持つ MakeDyn と、トレイトとスロットごとに共有する本体なしの関数宣言を使う。

複数モジュールでは自由関数と型の名前にパスを付け、実装と既定メソッドは Rust と同じくパッケージのモジュールに置く。モジュール ID は名前順で、各宣言の位置は元のファイルを指す。

ラムダを関数に持ち上げ、外側の宣言への最初の参照順に環境を構築する。入れ子のラムダが使う外側の変数も含める。先頭引数は環境で、入口の Capture が元の束縛を復元する。名前付き関数値には空の環境を持つ転送関数を使う。local 引数の印は署名に保存し、ビューの流出を再検査する。

## 制御フロー

分岐の合流点は最初に到達したときに作り、式の値と可変束縛をブロック引数で渡す。短絡演算では左辺だけで決まる経路から右辺を通さず合流する。範囲の終端は一度だけ評価する。閉区間では最後の値を加算前に検査する。continue は for の更新ブロックまたは while の条件へ戻る。

配列と Slice の反復は長さと添字を使う。String の chars() は UTF-8 のバイト位置をループ引数とし、先頭バイトで 1〜4 バイトの経路を選ぶ。合流点には復号した Char と次の文字のバイト位置を渡す。continue でも次の文字の境界から再開する。

match の対象は一度評価し、各行に未検査のパターンと SSA 値の組を持たせる。先頭行の検査を選び、列挙型は Switch、整数と真偽値は Branch、レコードは必要なフィールドの抽出で行を絞る。ガードが偽なら残りの行に進む。同じ腕に達する経路は本体ブロックを共有し、束縛を引数で渡す。レコードリテラルは記述順に評価し、検証用の引数は宣言順に並べる。検証失敗時は SHK-R004 を送出する。

## 終了処理

defer と errdefer はスコープの深さを記録し、内側から逆順に処理する。通常の脱出時は必要な範囲を実行し、Result の Err では errdefer も実行する。? は成功値を継続ブロックに渡し、失敗時は戻り型の該当 variant を再構築する。Option の None は Err と区別する。

トラップを起こし得る命令の前で、有効な後始末と可変束縛の値に対応するハンドラを用意する。入口で参照できる値だけを使うため、必要ならブロックを分割する。各後始末を取り出してから本体を変換するため、その本体の unwind は残りの処理に進む。Resume で最初の障害を再送出する。requires は入口、ensures は後始末後の共通の戻り先で検査する。result はそのブロック引数である。

## 検証と再現

```sh
cargo build -p shiki-cli --bin shiki
target/debug/shiki run compiler/main.shiki --stdin -- lower < tests/conformance/option.shiki
SHIKI_OPT_DISABLE=all target/debug/shiki build --target core-ir tests/conformance/option.shiki
cargo test --locked -p shiki-cli --test selfhost_lower -- --nocapture
cargo test --locked -p shiki-cli --test selfhost_check --test selfhost_ir
target/debug/shiki test compiler
```

CI の `selfhost_lower` は最適化前の shiki-core v1 をバイト単位で比較する。正規化は恒等変換とし、宣言・命令・型・位置・unwind・終端・ID をすべて残す。テスト用 Rust リーダーは Shiki の出力を独立に読み、再出力の一致と Rust verifier の成功を要求する。実行可能なケースでは両方を CoreVm に渡し、出力先と出力順、戻り値、障害のコード・位置を含む診断を比較する。assert には Rust の Extensions::NATIVE を使う。

### 実測結果

- Rust と Shiki の 58 件すべてでダンプが完全一致し、両 verifier を通過した。対象には `examples/hello.shiki`、`tests/conformance/classify.shiki`、`tests/conformance/option.shiki`、別モジュールの型と実装を呼ぶ例を含む。
- うち 53 件で両方を CoreVm で実行し、結果が一致した。集約値は `call_with` では Unit になるため `call_shown` でも比較した。残る 5 件は F64・Char の型または文字列の intrinsic に対するコンパイル拒否が一致した。
- Rust の厳密な変換が拒否した追加 7 件も両 verifier を通過した。3 件は CoreVm で期待値と比較し、4 件は生成命令と VM の拒否理由を検査した。別途 U8 入力では SHK-B001 の 1 行だけが出ることを確認した。

## 制限

Rust の厳密な変換は一部のトレイトや ghost 関数を拒否する。スーパートレイトの既定メソッド、演算子実装と ghost 節の追加ケースは Shiki の結果を両 verifier と VM の期待値で検査する。派生 Eq・Display、ビット演算、文字反復は生成する intrinsic と両 verifier、Phase 0 VM の拒否を検査する。これらをダンプ一致数に含めない。全標準ライブラリ、複雑な関連型・スーパートレイト、任意の派生実装、テンソル、単位、バイナリ配置、コンパイラ自身の変換について互換性を保証しない。自己コンパイルは #498 で検証する。
