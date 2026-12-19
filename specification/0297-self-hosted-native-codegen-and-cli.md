# ADR 0297 — Shiki で Native ABI を計画し、コンパイル用 CLI を構築する

- **状態** 提案
- **日付** 2026-12-19
- **対象** [#498](https://github.com/ks250206/shiki-lang/issues/498)、Epic #455 Phase 5.3
- **前提** ADR 0292、0296

## Stage 0 から Stage 1 へ

通常の `shiki build compiler/main.shiki` は到達可能な外部 C 関数を SHK-B001 で拒否する。また、通常の単体ランタイムには CLI の標準入力とプロセス起動の組がない。そこで Stage 0 の `stage1` ビルダーだけが、リポジトリの信頼済み compiler/main.shiki と依存モジュールに対して `Checked::lower_bootstrap` を使う。検査済みの各関数を既存の Rust バックエンドで変換し、専用のホストアダプターと Cargo が報告した shiki_compiler の rlib を rustc でリンクする。一般の build、run、Wasm の権限は変更しない。

この Stage 1 は Shiki ソースや Stage 0 の実行ファイルを起動時に必要としない。ホストは CLI が使うファイル、標準入出力、引数、子プロセスと `link::shiki_emit_v1` を提供する。子プロセスはホストの環境を継承する。ユーザー指定の CC と run の生成物を実行するため、信頼できる入力で使う。インタープリターで link ステージを直接呼ぶ場合のポリシーは ADR 0292 のままである。

## パッケージと出力

エントリーをファイル 0 とし、import の記述順に深さ優先で初出時に番号を振る。エントリーの親から a/b.shiki、a/b/mod.shiki の順で a.b を探す。モジュール名による入力配列と診断用のファイル名による配列は同じ順序にする。インポートした型の関連関数もリンク時に解決する。標準入力は単一ファイルに限る。check と fmt は引数なしなら従来の標準入力ステージを使う。

`lower.package` が検証した Core について、native_abi は標準設定の値表現、スカラー列、引数の Immediate・Borrow・Own を決める。native_clif は後続ブロックと unwind に必要な所有者を不動点まで伝播し、最後の使用と同一呼び出し内の借用を調べ、Move・Retain・Borrow と失敗時および辺ごとの逆順 Release を出す。F64、Char、未対応の効果・命令・終端を出力先の作成前に拒否する。

`--emit clif` のコメント部分は Shiki 側の RC 省略前の計画である。サイトとフレームは記号名で示し、スロット用の操作番号を iconst.i32 とランタイム呼び出しに変換する。続くターゲット固有の完全な CLIF は、同一オブジェクトを生成する Cranelift の関数表示である。Rust 側が Core を再検証し、ABI 計画を独立に計算し、最適化と最終的な命令選択を行う。Shiki の表示用命令列を入力に取るアセンブラは含まない。Native の最適化環境変数を変更した場合、後半の表示だけがその設定を反映する。

core_json は Rust serde の外部タグ、タプル、列挙型、関数内の次の値 ID を復元し、abi 3、sources、core を core.json に書く。link は非公開の作業ディレクトリを作成し、ADR 0292 の shiki_emit_v1 を呼ぶ。CLIF の要求だけは emit-clif ファイルを置き、同じ生成で得た program.clif を読み取る。obj は program.o を、exe は program.o と ABI 3 の runtime.c を C ドライバでリンクした結果を rename で公開する。既定の作業場所は出力先と同じディレクトリである。別の prefix を指定する場合も同じファイルシステムを使う。ユーザーの実行ファイルにコンパイラをリンクしない。

## 再現と観測

リポジトリ直下で実行する。Rust、Cargo、ホストの C コンパイラが必要である。

```sh
cargo run --locked -p shiki-cli --example stage1 -- /tmp/stage1
/tmp/stage1 check examples/modules/main.shiki
/tmp/stage1 build examples/modules/main.shiki --emit clif
/tmp/stage1 build examples/modules/main.shiki -o /tmp/points
/tmp/points
printf 'fn main() effects { Console } { println(42) }\n' | /tmp/stage1 build --stdin -o /tmp/answer
/tmp/answer
cargo test --locked -p shiki-cli --test selfhost_link --test selfhost_native
```

macOS arm64 の開発ビルドで、Stage 1 が math.geometry の Point.new と norm2 を含む 2 ファイルから作った実行ファイルは 25 を表示し、終了コードは 0 だった。標準入力の例は 42 を表示した。別の 2 ファイルの例ではジェネリクス、トレイト、クロージャ、配列、契約、Result の早期復帰を組み合わせ、42、2、1 の順で出力した。2 と 1 はそれぞれ errdefer と defer の出力である。

Stage 1 が扱うソースは ADR 0296 と Native が共通に受け付ける範囲に限る。コンパイラ自身の非同期ホスト処理を Native Core へ変換して次段を生成する検証は後続の課題である。

この環境の selfhost_native の 1 回の実行時間は 78.15 秒だった。これは Stage 1 構築、複数回のコンパイル、Rust 版との比較を含むテスト全体の値である。各スロットの表現と各命令・分岐の所有権操作および解放順を Rust の lower_staged と照合し、CLIF の再出力の一致を確認した。helper.bad 内のゼロ除算では SHIKI_BACKTRACE=full と --format=json を使い、SHK-R002 の位置と 2 フレームを含む標準エラー、標準出力、終了コードが一致した。実行ファイルのシンボル表に shiki_emit、shiki_compiler、shiki_jit、Cranelift、regalloc2 の名前はなかった。
