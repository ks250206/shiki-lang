---
title: AI サービスと型付きの生成
description: 文章をベクトルに変換し、候補を並べ替えます。生成中の文章を少しずつ受け取り、ツールに渡す引数を型と許可リストで検査します。
---

[型を指定した文章生成](../assist/) に続いて、ローカルの HTTP サービスを CLI のインタプリタから呼び出します。同じプログラムは `--target native --pipeline core` で[単体の実行ファイル](../build/)にもできます。どの操作にも `Async`、`Network`、`LLM` が必要です。表示には `Console` も使います。

## 4 種類の操作を試す

`shiki run examples/ai-services.shiki` を実行してください。最初はモデルを起動せず、権限の設定も省いて、どの操作が拒否されるか確認できます。

```shiki title="examples/ai-services.shiki"
struct Forecast {
  station: String,
  days: Int,
}

fn preview(args: Forecast) effects { Console } {
  println(args.station)
  println(args.days)
}

async fn answer() -> Result[Unit, String] effects { Async, Network, LLM, Console } {
  let stream = await Ai.stream("Describe rain in one sentence.")?
  while true {
    match await Ai.next(stream)? {
      Some(part) => print(part),
      None => break,
    }
  }
  println("")
  Ok(())
}

async fn main() effects { Async, Network, LLM, Console } {
  match await Ai.embed("rain") {
    Ok(vector) => println(vector.len()),
    Err(reason) => println(reason),
  }
  println(await Ai.rerank("rain", ["sunshine", "umbrella"]))
  println(await answer())
  let proposal: Result[Forecast, String] = await Ai.tool("forecast", "Osaka, two days")
  match proposal {
    Ok(args) => preview(args),
    Err(reason) => println(reason),
  }
}
```

```text title="実行結果"
permission denied: Ai.embed
Err("permission denied: Ai.rerank")
Err("permission denied: Ai.stream")
permission denied: Ai.tool
```

`Ai.embed` は 1 件の文章を `Array[F64]` に変換します。この例ではベクトルの次元数を表示します。複数の文章をまとめて変換する場合は `Ai.embed_batch([...])` を使います。1〜256 件を 1 回の要求で送り、入力と同じ順の `Array[Array[F64]]` を返します。検索への使い方は [ベクトル検索と RAG](../rag/) を参照してください。`Ai.rerank` は検索語と候補の配列を受け取り、関連度の高い順に「元の位置とスコア」の組を返します。例えば `Ok([(1, 0.9), (0, 0.1)])` なら、先頭が 0 なので 1 位の候補は `"umbrella"` です。

## 使うサービスだけを許可する

この4つの操作の接続先はループバックアドレスに限定します。`network` にアドレスとポートの組を登録し、各サービスにも同じ接続先とモデル名を指定します。不要な項目は削除してください。`Ai.generate` 用の `ai` とは別々に設定できます。

```json title="examples/ai-services-policy.json"
{
  "network": ["127.0.0.1:8080"],
  "ai_embed": { "address": "127.0.0.1:8080", "model": "local-embedding" },
  "ai_rerank": { "address": "127.0.0.1:8080", "model": "local-reranker" },
  "ai_stream": { "address": "127.0.0.1:8080", "model": "local-chat" },
  "ai_tools": {
    "address": "127.0.0.1:8080",
    "model": "local-chat",
    "tools": [
      {
        "name": "forecast",
        "arguments": [
          { "name": "station", "type": "String", "allowed": ["Osaka"] },
          { "name": "days", "type": "Int", "allowed": [1, 2] }
        ]
      }
    ]
  }
}
```

手元のサーバーに合わせてモデル名とポートを変更し、次のコマンドで実行します。サーバーが対応している形式は下の表で確認できます。

```sh
shiki run examples/ai-services.shiki --policy examples/ai-services-policy.json
```

| 操作 | HTTP POST の送信先 | 受け取る形式 |
| --- | --- | --- |
| `Ai.embed` | `/v1/embeddings` | `data[0].embedding` に 1〜8192 個の有限な数値 |
| `Ai.embed_batch` | `/v1/embeddings` | 入力と同数の `data` に、`index` が重複しない同じ次元の `embedding` |
| `Ai.rerank` | `/v1/rerank` | `results` の各要素に `index` と `relevance_score` |
| `Ai.stream` | `/v1/chat/completions` | Server-Sent Events の `delta.content` |
| `Ai.tool` | `/v1/chat/completions` | `message.tool_calls` に指定した関数の呼び出し候補 1 件 |

各リクエストと応答の本文はそれぞれ 64 KiB までです。ストリーミングではイベント全体の合計に上限がかかります。送信する文字列は明示的に渡してください。環境変数やプロジェクト内のファイルは自動で追加されません。

## 文章を少しずつ読む

`Ai.stream` が返す `AiStream` を `Ai.next` に渡すたびに、次のテキスト片が `Ok(Some(...))` として届きます。正常に最後まで読めたら `Ok(None)` です。途中で読み取りを終える場合は、次のように `Ai.cancel` を呼べます。

```shiki
async fn first() -> Result[Option[String], String] effects { Async, Network, LLM } {
  let stream = await Ai.stream("Describe rain.")?
  let part = await Ai.next(stream)
  let _ = await Ai.cancel(stream)
  part
}
```

同じハンドルを複数の変数に入れても、読み取り位置と中止の状態は共有されます。一度に読めるタスクは 1 つです。受信中に [タイムアウト](../async/) が発生すると接続を閉じます。途中まで届いた文章は表示できますが、完了前に途切れた応答は `Err` になります。

## ツールの引数を確認する

`Ai.tool("forecast", ...)` は `Result[Forecast, String]` という注釈から、必要なフィールドとその型を決めます。ポリシーの `arguments` には一致する名前と型が必要です。`allowed` を指定すると、返答に含めてよい値も制限できます。この例では `station` は `"Osaka"`、`days` は 1 または 2 に限ります。許可リストは手元で照合します。

モデルに実行権限はありません。検査済みの引数を受け取ったプログラムが、`Ok(args) => preview(args)` と明示した処理を実行します。ここでは引数を表示するだけです。型検査に通っても、返答が事実に合っている保証はありません。
## HTTPS で型付きの生成を依頼する

`Ai.generate`、`Ai.generate_int`、`Ai.chat` は、ホストが許可した HTTPS の Chat Completions 互換 API を呼び出せます。送信先は `/v1/chat/completions` です。接続先のホスト名とアドレス、モデル、認証に使う環境変数の名前をホスト側のポリシーで指定します。

```json title="provider.json"
{
  "network": ["192.0.2.10:443"],
  "tls": [{"name":"api.example.com","address":"192.0.2.10:443"}],
  "ai": {
    "address":"192.0.2.10:443",
    "tls_name":"api.example.com",
    "model":"example-model",
    "api_key_env":"SHIKI_PROVIDER_TOKEN"
  }
}
```

これは説明用の予約アドレスです。利用するプロバイダーの設定に置き換えます。プログラムには `LLM`、`Network`、`Async` を宣言します。ホストは TLS の検証後に環境変数から鍵を読み、認証ヘッダーに設定します。この設定だけでは Shiki コードから環境変数を直接読む権限は得られません。鍵の値はソースやポリシーに書きません。平文 HTTP は従来どおり鍵を使わないループバック接続に限ります。

```shiki
import std.image

struct Label { name: String, confidence: F64 }

async fn classify(photo: image.Image) -> Result[Label, String] effects { Async, LLM, Network } {
  let history = [("user", "植物の写真です"), ("assistant", "種名を調べます")]
  let png = image.png(photo)?
  await Ai.chat("分類結果を返してください", history, "この花の名前は？", [png], 0.2, 256, ["END"])
}
```

引数はシステム指示、履歴、今回の入力、画像、temperature、max_tokens、stop の順です。履歴は `user` と `assistant` のみで最大128件です。画像は PNG または JPEG を最大4枚まで渡せます。画像を省く場合は `[]` を渡してください。Base64 化した画像と出力スキーマを含む要求全体が64 KiB以内に収まるよう、必要に応じて `image.resize` で縮小します。temperature は0〜2、max_tokens は1〜65536、stop は最大4個です。モデル側で構造化出力と指定した入力に対応している必要があります。

外部に送信する内容はプログラムが選びます。応答は JSON Schema の要求に加えて、Shiki 側でも期待した型と一致するか検査します。
