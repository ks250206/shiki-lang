---
title: 多次元配列・表データ・ローカル推論
description: 配列をコピーせずに軸を入れ替え、欠損を含む観測値を集計し、小さな Safetensors モデルで続きを生成します。
---

## 配列の向きを変えて列ごとに値を足す

[配列の例を実行](../../playground/?example=ndarray)すると、2 行 3 列の行列を転置し、行を逆順にしてから、各行に同じ 2 個の値を足します。

```shiki title="examples/ndarray.shiki"
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let x = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0], [2, 3])?
  let t = np.transpose(x)?
  let reversed = np.slice(t, 0, 2, -1, -1)?
  let bias = np.array([10.0, 20.0], [2])?
  let y = np.add(reversed, bias)?
  println(reversed.strides)
  println(y.shape)
  println(np.values(y))
  Ok(())
}
```

| 操作 | 形状 | ストライド | 先頭行 |
| --- | --- | --- | --- |
| 作成 | [2, 3] | [3, 1] | [1, 2, 3] |
| 転置 | [3, 2] | [1, 3] | [1, 4] |
| 逆順 | [3, 2] | [−1, 3] | [3, 6] |
| 加算 | [3, 2] | [2, 1] | [13, 26] |

**ストライド**は、ある軸を 1 つ進むと元の配列の何要素先に移るかを表します。転置とスライスは元の領域を共有する読み取り専用のビューです。`slice` の引数は配列、軸、開始、終了、刻みの順です。終了は含みません。負の刻みで位置 0 まで読むときは終了を −1 にします。

**ブロードキャスト**は末尾の軸から形状を比較します。長さが同じか、一方が 1 なら計算できます。足りない軸の長さは 1 として扱います。例の `bias` を `np.broadcast_to(bias, [3, 2])?` で明示的に広げると、ストライドは `[0, 1]` になります。どの行でも同じ 2 要素を読みます。

`np.at(y, [1, 0])?` は 12、`np.values(y)` は行優先の `[13, 26, 12, 25, 11, 24]` です。`np.reshape(y, [6])?` で 1 次元にできます。`NDArray` のメソッド形式（`y.at([1, 0])?`、`y.reshape([6])?`、`y.transpose()?`、`y.slice_range(np.SliceRange { axis: 0, start: 2, stop: -1, step: -1 })?`、`y.to_values()`）を推奨します。要素数の変更や範囲外の添字は `Err` になります。`std.numpy` は実行時に形状を検査する CPU 用の F64 配列です。最大 16 軸、65,536 要素です。固定形状と微分を使う場合は [Tensor と勾配](../tensor-grad/) も参照してください。

### 行列積と軸ごとの集計

```shiki
import std.numpy as np

fn main() -> Result[Unit, String] effects { Console } {
  let a = np.array([1.0, 2.0, 3.0, 4.0, 5.0, 6.0], [2, 3])?
  let r = np.slice(a, 1, 2, -1, -1)?
  let w = np.array([2.0, 0.0, 1.0], [3])?
  println(np.values(np.matmul(r, w)?))
  println(np.values(np.mean(r, Some(1))?))
  println(np.at(np.argmax(r, None)?, [])?)
  Ok(())
}
```

```text title="実行結果"
[7, 16]
[2, 5]
3
```

- `matmul` はベクトル同士ならスカラー、行列とベクトルならベクトル、行列同士なら行列を返します。長さが合わない場合は `Err` です。
- `sum`、`mean`、`max`、`min`、`argmax` の第 2 引数は、全体なら `None`、最後の軸なら `Some(-1)` です。指定した軸は結果の形状から取り除きます。`argmax` は同じ最大値のうち最初の位置を 0 始まりの F64 で返します。全体なら行優先で数えます。
- 長さ 0 の列の合計は 0、それ以外の集計は `Err` です。集計結果自体が 0 件なら空配列です。
- `divide` はブロードキャストに対応します。`map` には純粋関数を渡します。`exp`、`sqrt`、`abs` も要素ごとに適用します。0 除算や非有限値が生じた場合は `Err` です。

## 欠損のある観測値を集計する

[表の例を実行](../../playground/?example=dataframe)して、観測地点ごとの平均を求めます。`Series[T]` の各要素は `Option[T]` です。`series` は必須の列、`nullable` は欠損を許す列を作ります。

```shiki title="examples/dataframe.shiki"
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let stations = data.Strings(data.series("station", ["海", "山", "海", "山"]))
  let values = data.Floats(data.nullable("temp", [Some(12.0), None, Some(18.0), Some(20.0)]))
  let df = data.frame([stations, values])?
  let selected = data.filter(df, [true, true, true, false])?
  let means = data.group_mean(selected, "station", "temp")?
  println(data.strings(means, "station")?.values)
  println(data.floats(means, "temp")?.values)
  Ok(())
}
```

海は 12 と 18 の平均で `Some(15)` です。山の最後の観測を除くと、残る観測は欠損だけなので平均は `None` です。

- `data.frame` は列名の重複、行数の不一致、必須列の欠損、非有限値を拒否します。上限は 64 列、合計 65,536 セルです。
- `df.schema` に列名、型、欠損の可否が順番に入ります。`data.validate(df, expected)?` で期待するスキーマと比較できます。
- `data.select(df, ["temp", "station"])?` は指定順に列を取り出します。`data.inner_join(left, right, "station")?` は文字列キーが同じ行をすべて組み合わせ、欠損キーは除外します。新しいコードでは `df.select(["temp", "station"])?`、`df.filter(mask)?`、`df.group_by("station")?.mean("temp")?`、`df.to_json()?` のメソッド形式を推奨します。

### CSV から列の型を推定する

`data.read_csv(text)` は見出し付きの CSV 文字列を受け取り、`Result[DataFrame, String]` を返します。先頭行の列名と順序をそのまま使うため、`time/s` のような列名を持つデータも読めます。ファイルを使う場合は、先に [ファイルの内容](../files/) を文字列として読み込みます。

```shiki
import std.data as data

fn main() -> Result[Unit, String] effects { Console } {
  let df = data.read_csv("cycle,time/s,ready\n1,0,true\n2,1.25,false\n3,,true")?
  println(data.ints(df, "cycle")?.values)
  println(data.floats(df, "time/s")?.values)
  println(data.bools(df, "ready")?.values)
  Ok(())
}
```

```text title="実行結果"
[Some(1), Some(2), Some(3)]
[Some(0), Some(1.25), None]
[Some(true), Some(false), Some(true)]
```

引用符のない空欄だけが欠損です。`""` は長さ0の文字列です。欠損以外の全行を確認し、整数だけなら `Int`、小数や指数を含む有限の数値なら `F64`、`true` と `false` なら `Bool` と推定します。値がない列や数値と文字列が混ざった列では元の文字列を残します。整数と小数が混在し、絶対値が 2⁵³ を超える整数がある場合も、丸めを避けるため文字列のままにします。

タブ区切りで小数点がカンマの場合は `data.read_csv_with(text, '\t', ',')` を使います。上限は 4 MiB、64列、見出しを除いて合計 65,536 セルです。番号の先頭のゼロを残すなど、変換の型を指定したいときは [構造体を使った CSV 読み込み](../data-exchange/) を選べます。`Csv.columns(text, '\t')` なら推定前の各列を `Result[Array[(String, Array[Option[String]])], String]` として受け取れます。

### 順序を保ちながら集計する

```shiki
import std.data as d

fn main() -> Result[Unit, String] effects { Console } {
  let key = d.Ints(d.series("station", [2, 1, 2]))
  let v = d.Floats(d.nullable("temp", [Some(12.0), None, Some(18.0)]))
  let df = d.sort_by(d.frame([key, v])?, "station", false)?
  let groups = d.group_by(df, "station")?
  println(d.ints(d.count(groups, "temp")?, "temp")?.values)
  println(d.floats(d.mean(groups, "temp")?, "temp")?.values)
  Ok(())
}
```

```text title="実行結果"
[Some(0), Some(2)]
[None, Some(15)]
```

- `sort_by(df, name, descending)` は同値の行の順序を保ち、欠損を昇順・降順とも末尾に置きます。`head(df, n)` は先頭から最大 n 行、`row(df, i)` は 0 始まりの i 行目を列順の `Array[Cell]` で返します。
- `with_column(df, column)` は同名列を置き換え、新しい名前なら末尾に追加します。`drop(df, name)` は列の削除、`rename(df, name, replacement)` は名前の変更です。最後の列の削除や重複する名前への変更はできません。
- `group_by` と `inner_join`、`left_join` のキーは String または Int です。結合する左右の型を揃えます。重複は左の各行について右の順に全件を返し、欠損キーは一致しません。左外部結合では該当のない左の行も残し、右側の追加列を欠損可能にします。
- 集計はキーが現れた順で、欠損キーと欠損値を除きます。Int と F64 に対し `sum`、`min`、`max` は元の型、`mean` は F64、`count` は Int です。値が全件欠損なら件数は 0、ほかは `None` です。整数の合計が範囲を超えれば `Err` です。

## Arrow IPC と Parquet で受け渡す

`std.columnar` は CLI の `Process.run` から付属の `scripts/columnar.py` を起動します。PyArrow が Arrow IPC ファイルと Parquet ファイルを読み書きします。型は String、Int、F64、Bool で、列の順番と欠損の可否を保ちます。

次の手順はリポジトリ直下で実行します。最初に仮想環境を用意します。

```sh
python3 -m venv .venv
.venv/bin/python -m pip install numpy 'pyarrow>=19'
cargo build --locked -p shiki-cli
```

次に、専用の作業ディレクトリを作り、許可する 4 回の呼び出しを引数まで指定します。`examples/columnar.shiki` が表を Arrow IPC に保存して読み戻し、同じ表を Parquet に保存して再読込します。どちらも元の表との一致を検査します。

```sh
root="$PWD"
work="$(mktemp -d)"
python="$root/.venv/bin/python"
script="$root/scripts/columnar.py"
"$python" - "$work/policy.json" "$script" <<'PY'
import json, sys
command = [sys.executable, "-I", sys.argv[2]]
calls = [
    ["write", "first.json", "samples.arrow"],
    ["read", "samples.arrow"],
    ["write", "second.json", "samples.parquet"],
    ["read", "samples.parquet"],
]
with open(sys.argv[1], "x") as f:
    json.dump({"files": {"root": ".", "allow": ["create"]}, "processes": [command + c for c in calls]}, f)
PY
(
  cd "$work" &&
  "$root/target/debug/shiki" run "$root/examples/columnar.shiki" \
    --policy policy.json -- "$python" "$script"
)
```

出力は `[Some(12), None, Some(18)]` です。`$work` に 2 つのファイルと受け渡し用の JSON が残ります。既存のファイルは上書きしません。再実行するときは新しい作業ディレクトリを使ってください。

この変換は小さな信頼できる表が対象です。ファイルは 4 MiB 以下、読み込んだ表を標準出力に返す JSON は 64 KiB 以下です。作業ディレクトリと `files` の `root` を一致させてください。外部プロセスは実行ユーザーの権限で動くため、[Shiki のファイル権限](../files/) は Python の操作には適用されません。

## Safetensors の重みで続きを生成する

```sh
shiki run examples/inference/main.shiki --policy examples/inference/policy.json
```

`式` を入力すると、続きの 2 トークンが `言語`、`。` の順で選ばれ、`式言語。` と出力されます。推論のためのネットワーク接続や Python は不要です。

1. `Fs.read_bytes` で同梱の 200 バイトの重みを読み、SHA-256 を照合します。`std.safetensors.load_as` が名前、型、形状、格納範囲を検査します。
2. `std.ai.tokenizer` に渡す語彙の順番が ID です。`encode` は現在位置から最長の語を選び、未登録の文字で `Err` を返します。`decode` は ID を文字列に戻します。
3. `model` が埋め込み行列 `[4, 2]` と出力行列 `[2, 4]` を受け取ります。`infer` は最後の位置の注意機構の出力から次の ID を選びます。`generate` は指定個数の続きを返します。

この例は手で決めた重みと 1 ヘッドの自己注意を使う教材です。`ai.attention(q, k, v, true)` で各位置より未来を除外した計算を単独でも実行できます。上限は 128 位置、256 チャネルです。学習は [XOR の例](../neural/)、外部サービスの利用は [AI と開発支援](../assist/) を参照してください。

## 学習済みの位置と複数のヘッドを使う

語彙数を N、幅を d、位置数を T とします。`std.safetensors.load_transformer(bytes, tokens, heads)?` で 6 個のテンソルを読み込みます。`embedding` は [N, d]、`output` は [d, N]、`query`・`key`・`value` は各 [d, d]、`positions` は [T, d] です。手元の配列から `ai.transformer(base, q, k, v, positions, heads)?` でも作れます。

`ai.transformer_logits(m, ids)?` は各埋め込みに位置を足し、3 つの行列で別々に射影します。幅をヘッド数で等分し、各ヘッドで未来を除いた注意を計算します。最後の行を出力行列で語彙のスコアに変換します。T は最大 128、ヘッド数は d の正の約数です。

`ai.generate_sampled(m, prompt, 4, 0.8, 3, 42)?` は、スコア上位 3 件から温度 0.8 で 4 個の ID を順に抽選し、続きを返します。同じ計算環境、重み、入力、シードなら抽選を再現できます。温度は正にします。候補が 1 件なら最大値を選び、同点では ID の小さい順に優先します。スコアだけから選ぶ場合は `ai.sample(scores, temperature, top_k, seed)?` を使います。
