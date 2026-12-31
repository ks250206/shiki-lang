---
title: C# から Shiki を呼ぶ
description: 測定値を補正する Shiki 関数を .NET 8 から呼び出します。配列と文字列の受け渡し、契約違反の扱い、配布するファイルを確認します。
---

## 測定値を補正する

[ブラウザの例](../interop/)と同じ `examples/interop/calibration.shiki` を使います。次の関数は測定値の配列と、各値から引く補正量を受け取ります。

```shiki
fn correct(x: F64, bias: F64) -> F64 {
  x - bias
}

pub fn calibrate(samples: Array[F64], bias: F64) -> Array[F64] {
  samples.iter().map(fn(x: F64) { correct(x, bias) }).collect()
}
```

リポジトリのルートで、ネイティブ版の `shiki`、安定版の Rust とリンカー、.NET 8 SDK を用意します。次のコマンドで C# のコードと、実行する環境に合わせた共有ライブラリを生成します。

```sh
mkdir -p out/csharp
cp examples/interop/csharp/Calibration.csproj examples/interop/csharp/Program.cs out/csharp/
shiki build examples/interop/calibration.shiki --bindings csharp -o out/csharp/Calibration.cs
dotnet run --project out/csharp/Calibration.csproj -c Release
```

```text title="実行結果"
sample 測定🧪: 1, 2.25
```

`Calibration.cs` には静的クラス `ShikiCalibration` ができます。クラス名は出力ファイル名を PascalCase にしたもので、`api_bind.cs` なら `ShikiApiBind` です。公開関数は Shiki と同じ名前で呼び出せます。内部の `correct` は公開されません。

```csharp
double[] samples = [1.25, 2.5];
double[] corrected = ShikiCalibration.calibrate(samples, 0.25);
string label = ShikiCalibration.label("測定🧪");
```

`corrected` は C# が所有する新しい配列です。呼び出し後に `samples` を書き換えたり、もう一度 `calibrate` を呼び出したりしても、前の結果はそのまま読めます。呼び出し中の入力配列を他のスレッドから変更しないでください。

## 契約違反を処理する

同じファイルの `ratio` には、分母が 0 でないという事前条件があります。違反すると生成クラスの `CallException` に診断コードが入ります。例外を処理した後もライブラリを使えます。

```csharp
try
{
    ShikiCalibration.ratio(1, 0);
}
catch (ShikiCalibration.CallException ex) when (ex.Message.Contains("SHK-R004"))
{
    Console.WriteLine("分母を確認してください");
}
Console.WriteLine(ShikiCalibration.ratio(3, 2)); // 1.5
```

## 観測データとエラーを区別する

[観測データの例](../interop/)を同じプロジェクトに追加します。

```sh
shiki build examples/interop/observations.shiki --bindings csharp -o out/csharp/Observations.cs
```

生成された `ShikiObservations` の中に、構造体ごとの `record` と、列挙型の各ケースを表す派生 `record` ができます。構造体のプロパティ名は Shiki と同じで、ケースの引数は `Item0`、`Item1` の順です。

```csharp
using static ShikiObservations;

var row = new Reading(new Station(5), "北", new Option<double>.Some(2.5));
var report = new Report.Observed([row]);
if (relay(report) is Report.Observed received)
    Console.WriteLine(received.Item0[0].label); // 北

if (review([]) is Result<Reading, string>.Err problem)
    Console.WriteLine(problem.Error); // no readings
```

測定値がない場合は `new Option<double>.None()` を渡します。`review` は1〜2件なら先頭の観測を `Ok` の `Value` として返します。0件なら上の例のように `Err` を返します。3件以上は事前条件に反するので `CallException` になります。配列内の `Station` の番号が 0 以下、または `Reading` のラベルが空の場合も、入力時の検査で `SHK-R004` の `CallException` になります。

## 使える型

| Shiki | C# |
| --- | --- |
| `Int`、`I64` | `long` |
| `I8`、`I16`、`I32`、`I128` | `sbyte`、`short`、`int`、`Int128` |
| `U8`、`U16`、`U32`、`U64`、`U128` | `byte`、`ushort`、`uint`、`ulong`、`UInt128` |
| `(A, B)`、`Map[K, V]`、`Set[T]` | `(A, B)`、`(K, V)[]`、`T[]` |
| `F16`、`BF16` | `float`（入力時に丸める） |
| `F32`、`F64` | `float`、`double` |
| `Bool` | `bool` |
| `Char` | `System.Text.Rune` |
| `String` | `string` |
| `Array[Int]`、`Array[I64]` | `long[]` |
| `Array[F32]`、`Array[F64]` | `float[]`、`double[]` |
| `Array[T]` | `T[]`（入れ子も可） |
| 構造体・列挙型 | `record`・ケース別の派生 `record` |
| `Option[T]` | `Option<T>.Some`、`Option<T>.None` |
| `Result[T, E]` | `Result<T, E>.Ok`、`Result<T, E>.Err` |
| `Unit` | 戻り値は `void`、入れ子では `Unit`。単独の引数には使えない |

空の配列や文字列を渡せます。文字列中の `\0` も保持します。`null` は `ArgumentNullException`、対応するペアのないサロゲートは `EncoderFallbackException` になります。

入口のファイルにある、同期的で効果や型引数を持たない `pub fn` が対象です。テンソル、再帰型、アフィン型など、表にない型を公開すると `SHK-B001` になります。ライブラリには `main` は不要です。

## アプリに組み込む

生成した `.cs` をプロジェクトに加え、同時に生成した `shiki-…` という名前の共有ライブラリを実行ファイルと一緒に配布します。サンプルの `Calibration.csproj` は次の設定でビルド先と発行先にコピーします。

```xml
<ItemGroup>
  <Content Include="shiki-*.so;shiki-*.dylib;shiki-*.dll"
           CopyToOutputDirectory="PreserveNewest"
           CopyToPublishDirectory="PreserveNewest" />
</ItemGroup>
```

`--format json` を付けると、`path` が C# ファイル、`library` が対応する共有ライブラリを示します。実行時は `AppContext.BaseDirectory` にあるファイルの SHA-256 と ABI を検査します。生成した組をそろえ、実行環境の OS と CPU に合わせてビルドしてください。
