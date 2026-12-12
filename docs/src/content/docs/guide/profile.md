---
title: 実行時間・メモリ割り当てと ABI
description: profile の JSON を読み、実行時間やメモリ割り当ての多い関数を絞り込みます。ビルドした実行ファイルの互換性も調べます。
---

## ビルドと実行の時間を分ける

`shiki run --target native` はプログラムをコンパイルしてから実行します。実行時間だけを知りたいときは `shiki build` で実行ファイルを保存し、そのファイルの起動から終了までを測ります。

リポジトリのルートで次のコマンドを実行すると、短い出力、手書きの Rust、浮動小数点演算 100 万回のループ、1,024 要素の配列を 2 万回更新する例を比較できます。

```sh
cargo build --release --locked -p shiki-cli
python3 scripts/bench_native.py target/release/shiki
```

各例は空の出力先と新しい[ビルド記録](../build/)で開始します。`first_ms` は初回 1 回、`rebuild_ms` は変更せずに再ビルドした 5 回の中央値、`run_ms` は生成物を起動した 5 回の中央値です。各回の値も JSON に残ります。OS のファイルキャッシュは消去しません。短い例ではプロセスの起動時間の影響が大きくなります。

ネイティブ版は、プログラム全体が対応する型と式で書かれていれば、整数や浮動小数点数を直接 Rust の数値として扱います。一次元の配列は共有し、書き込み時に必要に応じてコピーします。この方式でループを含む場合は rustc の最適化レベル 2 を使います。契約付きの関数、テンソル、クロージャなどを含むプログラムは共通ランタイムを使います。どちらの方式でも整数オーバーフローや添字の範囲を検査します。

## ブラウザで最初の結果が出るまでを測る

[Playground](../../playground/) は最初の計算に使う WebAssembly を、エディターの準備と並行して読み込みます。ブラウザがデータ節約モードを通知した場合は、操作があるまで取得を待ちます。普通のプログラムを続けて実行するときはワーカーを再利用します。実行ごとにメモリとファイルを作り直します。[Notebook](../notebook/) は別のワーカーでセルの計算結果を保持します。

Rust の `wasm32-wasip1` ターゲット、Node.js 24、Chrome または Chromium を用意します。次の例では、手元のガイドを使い、Wasm 本体の gzip 転送だけを 10 Mbps に制限します。最後の引数を `0` にすると速度制限を外せます。

```sh
cd docs
npm ci
SHIKI_BASE=/shiki-lang/ npm run build
node scripts/bench-playground.mjs dist 10
```

5 回それぞれ新しいブラウザコンテキストで Hello の例を開きます。`navigationMs` はページを開いてから最初の結果が出るまで、`firstClickMs` はエディターの準備直後に実行を指示してから結果が出るまでの中央値です。`repeatMs` は各ページで続けて 5 回ずつ実行した計 25 回の中央値です。`gzipBytes` はこの試験サーバーが送る Wasm の圧縮後のサイズです。実際の配信サーバーや回線によって値は変わります。

## どこに時間がかかるか調べる

`count.shiki` を作ります。`step` は小さな関数ですが、ループの中で何度も呼ばれます。

```shiki title="count.shiki"
fn step(x: Int) -> Int { x + 1 }

fn main() effects { Console } {
  let mut x = 0
  while x < 1000 { x = step(x) }
  println(x)
}
```

```text title="実行結果"
1000
```

```sh
shiki run count.shiki
shiki profile count.shiki --format json > profile.json
```

`run` の出力は改行を含めて 5 バイトです。`profile` はプログラムを実行し、標準出力の内容を捨てて `stdoutBytes` に `5` を記録します。`profile.json` の `functions` には `main` が 1 回、`step` が 1,000 回と記録されます。

| フィールド | 読み方 |
| --- | --- |
| `loadNs` | エントリと import の読み込み、構文解析、名前の解決にかかった時間。パッケージの解決は含みません。 |
| `checkNs` | 静的検査の時間 |
| `runNs` | インタプリタでの実行時間 |
| `functions[].inclusiveNs` | その関数を呼び出してから戻るまでの時間の合計。呼び出し先と待機時間を含みます。 |
| `functions[].calls` | 正常に完了した呼び出しの数。`file` と `startByte` で宣言位置を識別します。 |

時間の単位はナノ秒です。`main` の時間には `step` の時間が含まれます。再帰や並行タスクでも時間が重なるため、行を合計すると `runNs` を超えることがあります。`inclusiveNs` を `calls` で割ると、1 回あたりの平均が分かります。

## ヒープへの割り当てを調べる

`allocations.load`、`allocations.check`、`allocations.run` はそれぞれ読み込み・検査・実行中の集計です。`count` が割り当てに成功した回数、`bytes` が要求したバイト数の合計です。たとえば実行中の負荷を調べたいときは、ループの回数を変えて `allocations.run` の値を比較します。

`functions[].intervalAllocations` は各関数の呼び出し中の `count` と `bytes` の合計です。CLI プロセス全体で Rust が確保したヒープを数えるため、同時に動いていた別のタスクや測定自体による割り当ても含みます。再割り当てでは新しい要求サイズを加算し、解放時には差し引きません。ピーク時の使用量や GPU メモリは測定しません。

測定自体にも処理時間がかかります。修正前後の比較には同じ入力、同じ環境で通常の `run` も複数回実行してください。`profile` は手元の CLI のインタプリタ専用です。`--policy` で許可した外部操作は実際に行われます。

## ビルドしたファイルを照合する

ABI は実行時にプログラムと呼び出し側が共有する取り決めです。[ビルド環境](../build/)を用意し、次のコマンドで成果物と記録を別々のファイルに保存します。

```sh
shiki abi
shiki build count.shiki --target wasm -o count.wasm --format json > count.json
shiki abi count.wasm --metadata count.json
```

最後のコマンドはファイルを実行せず、信頼できるビルド記録と照合します。合致すると記録を表示します。SHA-256、対象環境、ABI 版、コンパイラの版、機能一覧に差があれば終了コード `1` を返します。ネイティブ実行ファイルも同じ方法で確認できます。

[v0.9・v1.0 開発版の成果物を照合](../../reference/compatibility/)するときは `--compatible` を付けます。開発版では ABI 3 を使います。Wasm の起動時には `shiki_abi_version()` の戻り値も確かめます。実行ファイルと記録の両方を置き換えられると改変を検出できません。記録は信頼できる場所に保管してください。
