# 実用アプリの全出力先比較（#663）

20 個のアプリと、出力が決定的な `examples/` 13 個を、インタプリタ、Native Core、`js`、`wasm-gc`、`wasip2` で動かして比較する。最初の測定結果は [REPORT.md](REPORT.md) にある。

## 準備

```sh
cargo build --release --locked -p shiki-cli --bin shiki
python3 scripts/selfhost_bootstrap.py --release --keep-stage2-standalone target/selfhost-bootstrap/standalone
# regex、exact、time などが使う計算プロバイダー。ないと該当アプリは tool_unavailable になる
cargo build --release --locked -p shiki-providers
cargo build --release --locked -p shiki-providers --target wasm32-wasip1
export SHIKI_STAGE2_BIN=$PWD/target/selfhost-bootstrap/standalone/stage2
```

`js` と `wasm-gc` には Node.js、`wasip2` には Wasmtime が必要になる。

## 実行

```sh
python3 -B scripts/test_practical_apps.py --jobs 6 --require-tools --json target/apps.json  # 約 1 分
python3 -B scripts/check_practical_complexity.py --jobs 4                                   # 約 70 秒
python3 -B scripts/diff_fuzz_native.py --seed 663 --count 100 --jobs 6                      # 約 1 分と縮小の時間
(cd scripts && python3 -B -m unittest test_practical_harness)                               # 検査自体の負例
python3 -B tests/apps/oracle.py                                                             # 期待値の照合
$PWD/target/release/shiki fmt --check tests/apps
```

- 1 つだけ動かすには `--app 01_log --target native` を付ける。
- `fmt` には `SHIKI_STAGE2_BIN` が必要になる。凍結した Stage 0 の構文解析器は f 文字列を読めない。
- `--strict` は、記録済みの O(N²) も失敗にする。#659 と #660 の完了の確認に使う。
- 時間も測るため、`check_practical_complexity.py` は他の重い処理と同時に動かさない。
- `diff_fuzz_native.py` は、診断の位置だけが違うプログラムも縮小する。#656 の修正までは、全体で約 3 分半かかる。

## ファイル

| ファイル | 内容 |
|---|---|
| `NN_*.shiki` | アプリ。先頭に期待値の根拠を書く |
| `manifest.json` | 引数、権限、入力ファイル、終了コード、期待する標準エラー |
| `oracle.py` | Shiki を使わずに期待する標準出力を求める。`--write` で書き直す |
| `*.stdout`、`expected/` | `oracle.py` が書いた期待値 |
| `known.json` | 今は通らない組み合わせ、失敗の内容、担当の Issue |
| `complexity.json` | 今は O(N²) の処理と担当の Issue |
| `baseline/` | 最初の測定の JSON |

## 判定

標準出力、標準エラー、終了コードがすべて一致し、**経路も確認できたとき**だけ `pass` になる。

| 出力先 | 経路の確認 |
|---|---|
| Native | 経路の記録の全項目、この OS の実行ファイルの形式、インタプリタを同梱した印がないこと。`--pipeline auto` は、対応しない式があるとインタプリタを同梱して成功するため |
| `js`、`wasm-gc`、`wasip2` | 処理を渡す相手がいない Stage 2 単体で生成する |
| `wasm-gc` | 生成したファイルが Wasm のモジュールであること。そのファイルを、`shiki run` と同じ ES ホストで実行する |
| `wasip2` | WASI 0.2 のコンポーネントで、公開するものが `wasi:cli/run@0.2.x` だけであること |

`wasip2` のコマンドは、成功と失敗の 2 通りしか返せない（ADR 0335）。そのため `11_files_usage` の終了コード 2 は、`wasip2` に限り 1 を期待する。JSON では `exitSemantics` に理由が残る。標準エラーは完全に一致する必要がある。ファイルの権限は、`policy` から ADR 0335 と同じ `/read`、`/create`、`/modify` の順に渡す。

### `known.json`

失敗の内容を `fingerprint` に書く。1 つでも違うと失敗になる。

| 項目 | 内容 |
|---|---|
| `phase`、`status` | `build` の `rejected`、または `run` の `runtime_mismatch` |
| `diagnostic_code`、`exit_code` | 診断コードと実際の終了コード |
| `message` | `build` だけ。位置を除いた最初の診断 |
| `allowed_diff` | `run` だけ。違ってよい出力ごとの期待値と実際の値。ここにない出力は、一致しなければならない |

担当は `issues` に書く。担当の Issue がないものは、`"triage": "new-issue-candidate"` と、関連する Epic の番号 `epic_context`、まとめる単位 `group` を書く。

- 載っていない失敗（`unexpected`）と、内容の変わった失敗（`changed`）は、原因を調べる。
- 直った項目（`fixed`）は `known.json` から消す。消すと、その後の後退を検出できる。

### 計算量

コピー量などの計数と時間の**両方**が線形のときだけ、線形と判定する。速すぎて測れない処理と、測り直すと結果が変わるか 10 ミリ秒を下回る処理は `inconclusive` になり、失敗として扱う。時間だけに現れる O(N²) は、最大の N でも時間のごく一部なら検出できない。

### 式の生成

両方が正常に終わり、結果が同じときだけ一致とする。時間切れ、異常終了、コンパイラの内部検証エラーは、両方で同じように起きても失敗になる。Native が拒否した式は、理由が `UNSUPPORTED` の一覧にある「未対応の機能」のときだけ失敗に数えない。一覧にない拒否は、同じ `SHK-B001` でも失敗になる。両方で動いたものが 9 割を下回ると全体を失敗にする。

## 追加と変更

1. アプリを書き、`shiki fmt` で整形する。
2. `oracle.py` に、同じ結果を別の方法で求める関数を加え、`--write` を実行する。**インタプリタの出力を期待値に写さない。**
3. `manifest.json` に登録する。登録のないアプリがあると、実行時にエラーになる。
