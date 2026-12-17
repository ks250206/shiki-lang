# ADR 0044 — 動的配列、表データとローカル推論

採用。§8.3、§8.4、§9.2 の初版の範囲を定める。[標準モジュール](0026-standard-modules.md) と同じ名前解決を使う。利用例と実行手順は [ガイド](../docs/src/content/docs/guide/data-science.md) にまとめた。

## 動的形状と読み取り専用ビュー

`std.numpy.NDArray` は CPU 上の `Array[F64]`、形状、要素単位のストライド、オフセット、要素数を保持する。ストレージは非公開。構築時に軸数 0〜16、各軸 0〜65,536、要素数 65,536 以下を検査する。形状 `[]` はスカラーで要素数 1。長さ 0 の軸を含む配列は空。演算の結果は通常の F64 の規則に従う。

- 作成時は行優先。位置は `offset + Σ index[i] * strides[i]` で求める。`at` は全添字を検査する。負の添字は使わない。
- `transpose` は軸の順序を反転する。`permute` は重複と欠落のない軸の順列を受け取る。`slice(a, axis, start, stop, step)` は終了を含まない。正の刻みの両端は 0〜軸長、負の刻みでは −1〜軸長−1。刻みの絶対値は 1〜65,536。進行方向と両端の順序が合わない区間は空になる。
- `broadcast_shape` は末尾から軸を対応させる。欠けた軸の長さは 1。異なる長さは一方が 1 のときだけ許し、もう一方の長さを採る。0 と 1 の結果は 0。`broadcast_to` は共有する軸のストライドを 0 とする。`zip_with`、`add`、`subtract`、`multiply` はこの規則を使う。
- 軸の並べ替え、スライス、ブロードキャストは元のストレージを共有する。`values` は論理上の行優先順で値を返す。`reshape` には要素数の一致を要求し、非連続なら行優先にコピーする。長さ 1 の軸のストライドは連続性に影響しない。
- 形状・添字・スライス・ブロードキャストの失敗は `Result` で返す。NumPy の全 API、可変ビュー、GPU、自動微分はこの型の範囲外。固定形状の `Tensor` は [ADR 0025](0025-tensor-grad.md) に従う。

## 表と外部形式

`std.data.Series[T]` は名前、欠損の可否、`Array[Option[T]]` を持つ。`DataFrame` は 1〜64 列の検査済みの表。行数 0 を許し、全体のセル数を 65,536 以下とする。列名は空でない UTF-8 で 256 バイト以下、重複不可。スキーマは列順も含めて比較する。型の対応は次の通り。

| Column | Shiki | Arrow |
| --- | --- | --- |
| Strings | String | utf8 |
| Ints | Int | int64 |
| Floats | F64（有限） | float64 |
| Bools | Bool | bool |

`select` は指定順、`filter` は行数と同じ長さの真偽値マスクを使う。`inner_join` は同名の文字列キーで照合する。欠損同士は一致しない。左の各行について一致した右の行を入力順にすべて列挙し、キー以外の同名列を拒否する。`group_mean` は文字列キーの初出順を保ち、欠損キーと欠損した測定値を除く。有効な値のないグループの平均は `None`。いずれも即時評価。列名は実行時に検査する。静的な列名の検査、遅延評価、ストリーミングは範囲外。

`to_json` と `from_json` は [ADR 0016](0016-data-exchange.md) の列挙型の表現で列の配列を変換する。例は `[{"Floats":[{"name":"x","nullable":true,"values":[1.0,null]}]}]`。読込時にも表の検査を通す。

表の書き出し、表示、列の計算は純粋な Shiki で実装し、実行時の機能を追加しない（[ADR 0067](0067-stdlib-api.md) の命名に従う）。

- `to_csv` と `to_csv_options` は `CsvOptions` を `read_csv_options` と同じ規則で検査し、RFC 4180 の引用と CRLF で書く。欠損は引用しない空欄、空文字列は `""`。F64 は最短の往復表記に小数点を補い、Int や Bool と区別できる表記にする。出力は読込上限と同じ 4 MiB 以下。値と列順は往復するが、型と欠損の可否は読込時に推定し直す。
- `to_table(max_rows)` は ASCII のパイプ表を返す。幅は `std.text.display_width` に従い、東アジアの全角・広幅文字を 2 桁とする。`|`、CR、LF、タブを表示用に逃がし、40 桁を超えるセルと `max_rows` を超える行を省略して示す。`DataFrame.to_string()` は 10 行の表。
- `int_values` などは欠損のない `Array[T]` を返し、欠損、型違い、未知の列を `Err` とする。`add`、`sub`、`mul`、`div` は Int と F64 の列を要素ごとに計算し、欠損を伝播する。Int の加減乗は検査付きで Int、除算と F64 を含む計算は F64。両方の値が揃った行だけで変換と計算を行い、F64 に変換する Int は絶対値 2⁵³ 以下に限る。長さの不一致、0 除算、非有限の結果を拒否する。`map` と `zip_with` は任意の型の `Series` に同じ欠損の規則で関数を適用する。
- `Groups.count_rows(name)`（`data.count_rows(groups, name)`）はキーと、指定した列名の欠損なしの Int 列を返す。キーの初出順を保ち、欠損キーを除く。数値列の欠損を除く `count` と異なり、測定値の有無を問わず行を数える。列名の検査は `frame` と同じ。
- `Groups.agg` は `(列名, Aggregate)` を 1〜63 個受け取り、`<列名>_<集計>` の列を指定順に並べる。名前の衝突は `frame` の検査で `Err` になる。

`std.columnar` はネイティブのインタプリタで信頼できる小さなファイルを扱う。利用者が用意した Python と PyArrow、および [付属の変換スクリプト](../scripts/columnar.py) を使う。拡張子 `.arrow` は Arrow IPC ファイル、`.parquet` は Parquet ファイル。表をコピーし、列型、順序、欠損の可否を保つ。外部の任意のメタデータを保存する保証はない。

- 読込には Async、Process、書込にはさらに FileSystem 効果が要る。`Process.run` は Python の絶対パスと全引数を許可リストで照合する。シェルを介さず `-I` で実行する。外部プロセスは OS の利用者権限を持つ。スクリプト、実行環境、入力元は利用者が信頼するものに限定する。
- 書込用 JSON は `Fs.write_text` で新規作成する。相対パスの基準を一致させるため、作業ディレクトリと `create_root` を同一にする。出力先も新規作成のみ。失敗を含めて JSON を自動削除しない。ファイル上限は 4 MiB、読込結果を渡す標準出力は 64 KiB。これらの制約は PyArrow が内部で確保する全メモリを制限するものではない。

## 重みの検査と推論

`std.safetensors.load` は先頭の符号なし 64 ビットのリトルエンディアン長、最大 65,536 バイトの UTF-8 JSON ヘッダー、データ部の順に読む。入力全体は [バイト列](0028-images.md) の上限に従う。`__metadata__` は文字列から文字列への辞書。テンソル名、記述子のフィールド、メタデータのキーの重複を拒否する。

記述子は `dtype`、`shape`、`data_offsets` のみ。形状には NDArray と同じ制約を適用する。全テンソルの半開範囲を開始・終了の順で整列し、重複や穴がなくデータ全体を覆うこと、型と要素数から計算した長さとの一致、各値の有限性を検査する。空テンソルを許す。リトルエンディアン F32 と F64 を読み、元の型名と F64 配列を返す。`load_as` は要求された型と形状の両方を照合する。ファイル内のコードを実行しない。単体ビルドでも [ADR 0030](0030-portable-science.md) の方法で同じ読込処理を使用する。

`std.ai.tokenizer` の語彙は 1〜1,024 個の重複しない文字列で、各語は 1〜64 Unicode スカラー値。ID は 0 始まり。正規化や後戻りは行わず、各位置で最長一致する語を選ぶ。入力は 4,096 文字以下。未知語と範囲外の ID はエラー。

`attention` は単一ヘッドで `softmax(Q Kᵀ / √d) V` を計算する。Q と K の列数 d、K と V の行数をそれぞれ一致させる。因果マスク付きでは Q と K の行数も等しく、行 i は列 i まで参照する。各行の最大値を引いて指数を取り、非有限の入力、内積の結果、出力を拒否する。各行列は 1〜128 行、1〜256 列。

`model` は語彙数 N、幅 d に対して埋め込み行列 [N, d] と出力行列 [d, N] を要求する。`infer` は埋め込みを Q、K、V とし、因果マスクの最終行だけを計算して出力行列を掛ける。最大ロジットが同じときは最小 ID を選ぶ。`generate` は各ステップの入力を最大 128 トークンとし、生成した続きのみを返す。ネットワーク、乱数、学習、外部モデル取得は行わない。

[入力例](../examples/inference/main.shiki) の `tiny.safetensors` はこのリポジトリ用に手で決めた F32 行列を `safetensors.numpy.save_file` で保存した MIT ライセンスの教材。埋め込みは `[[1,0],[0,1],[0,-1],[-1,0]]`、出力は `[[-1,2,0,0],[0,-1,2,0]]`。SHA-256 は `9b1da8b2aa79786b0df733af716211f95a4e90c30d0f264d56cb2dea598810e7`。例では読込時に照合する。

## 検証

```sh
cargo test --locked -p shiki-interpreter --test suite data_science::
cargo test --locked -p shiki-cli --test data_science
cargo test --locked -p shiki-cli --test portable_standard portable_data_frame -- --ignored
SHIKI_PYTHON="$PWD/.venv/bin/python" cargo test --locked -p shiki-cli --test data_science columnar_round_trip -- --ignored
```

最後の検査は NumPy と PyArrow を入れた仮想環境を使う。Shiki から Arrow IPC、Parquet の順で保存・再読込し、両形式のファイル識別子、表の同一性、上書き拒否を検査する。
