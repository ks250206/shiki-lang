# ADR 0465 — 関数値としての列挙子、パッケージ単位の lint・doc、Core 実行での `run --policy`、同名の列挙子の codec

- **状態** 採択
- **日付** 2026-12-28
- **対象** [ADR 0389](0389-requires-stage2-routing-and-diagnostics.md)、[ADR 0407](0407-lint-and-doc-stage2.md)、[ADR 0410](0410-codec-generic-methods-and-typed-async-handlers.md) の追補。Stage 2（`compiler/` の `lower`、`mono`、`query`、`cli`、`native_formats`）と CLI（`crates/shiki-cli/src/` の `frontend`、`development`、`stage2_query`）。

## 背景

v0.14.0 へ公式パッケージを移すと、次の 4 点で回避が要った。

1. `T: Codec` のメソッドを持つパッケージで `r.map_err(Bad)` と書くと、`check` は通るのに `run` と `build` が `SHK-B001 unsupported Core binding Bad` で止まる。
2. `shiki lint .` と `shiki doc .` は、モジュールごとにその import 先をすべて検査し直す。モジュール数に対して検査量が二乗で増える。
3. Stage 2 が必要なパッケージでは、`shiki run --policy FILE` を既定の実行先で使えない。
4. 同じモジュールの 2 つの列挙型が同名の列挙子を持つと、`Json.decode` などの生成コードが `SHK-P001 expected ','` で止まる。

## 決定

Runtime ABI、Slot ABI、Provider ABI、および Stage 0 凍結ファイルは変更しない。

### 1. 列挙子を関数値として Core へ下ろす

型検査は、フィールドを持つ列挙子を関数値として受理する。Core への変換も同じ値を受理する。`mono.Target.Variant(tag)` を加え、`Op.Variant` を返す関数を、ほかの関数値と同じ `lift` で作る。

タグだけでは列挙型とその型引数が決まらない。そのため `find_lifted` での共有はせず、使う場所ごとに関数を作る。同じ名前のローカル変数があれば、その変数を使う。

### 2. 1 回の検査から複数モジュールの結果を返す

ホスト形式の `analysis` 要求では、バージョン情報 3 要素の直後に `\0views=番号,番号,…` を 1 要素追加できる。番号は要求内のモジュールの位置を表す。旧バックエンドは要素数の検査で拒否する。

応答の `views` は、要求した順に `file`・`diagnostics`・`docs` を持つ。それぞれは、そのモジュールを要求の先頭に置いたときの結果であり、位置情報の `file` は 0 になる。後から import する側での使用は、結果に含めない。`symbols`・`types`・`references` は空にする。エラーがあれば `views` を省く。

次のモジュールは、単独で調べた結果と異なる可能性があるため、応答から除く。CLI はそのモジュールを個別に調べる。

- 組み込み以外のエフェクトを `main` に書いたモジュール。入口でだけ、未処理のエフェクトをエラーにするため。
- import していないモジュールに、そのモジュール自身の型ではない型への `impl` があるモジュール。メソッドは、読み込んだすべての `impl` から探すため。

型名は、モジュール自身の接頭辞を外して示す。モジュールを単独で調べたときの表示と同じになる。

CLI は、パッケージの全モジュールを import する仮の入口を作り、1 回の要求でまとめて調べる。同じ `impl` を持つスクリプトが並ぶなど、全モジュールを 1 つのプログラムにできない場合は、import 先の多いモジュールから順に要求を作る。その import 先に全体が含まれるモジュールは、同じ要求でまとめて調べる。次の場合は、従来どおりモジュールごとに調べる。

- 要求にエラーがある。各モジュールに届くエラーだけを、そのモジュールの結果として報告するため。
- `--fix` などで、いずれかのモジュールの内容が要求の時点から変わった。

### 3. Core 実行で `--policy` を受け付ける

既定の実行先（`interpreter`）の `run --policy FILE` は、`--for-host` の事前検査へ回さず、ポリシーなしの `run` と同じ経路へ送る。

- `requires_stage2` でないパッケージは、従来どおりホストのインタプリタがポリシーを適用する。
- `requires_stage2` のパッケージは、ポリシーのファイルを検証してから `execute_core` で実行する。不正なポリシーは実行前に `SHK-I005` とする。

`execute_core` が行うホスト操作は Console への出力だけである。ほかの操作を含むプログラムは、実行を始める前に `SHK-B001` で拒否し、`--target native` を案内する。したがって、ポリシーの許可も禁止も無視されない。旧検査器へは流さない。

`check --policy` は、データベースの照合をホストの検査器が行う。これを省かないため、`requires_stage2` のパッケージでは引き続き拒否する。

### 4. 生成コードと外部形式では列挙子の短い名前を使う

同じモジュールの複数の列挙型が宣言した列挙子は、構文木の中で `列挙型@列挙子` という名前になる。codec とツールのスキーマの生成では、この名前を列挙子の表の検索だけに使う。生成するソースと、JSON・CSV などの外部の名前には、元の列挙子の名前を使う。

## 検証

- `selfhost_typed_handlers.rs`: 列挙子の関数値を、ジェネリックな型、複数フィールド、修飾名、import、同名のローカル変数で確かめる。
- `selfhost_codecs.rs`: 同名の列挙子を持つ列挙型を、タグの付け方ごとに JSON で往復し、参照インタプリタの出力と照合する。
- `selfhost_phase17_lint_doc.rs`: パッケージ単位の結果とモジュール単位の結果の一致、`--fix` の後、エラーのあるパッケージを確かめる。
- `selfhost_phase17_m0.rs`: ポリシー付きの実行、不正なポリシー、許可しても実行できない操作の拒否を確かめる。
- `python3 -B scripts/check_stage0_freeze.py`、`python3 -B scripts/check_spec_links.py`
