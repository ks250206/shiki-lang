# ADR 0455 — Wasm の Never、バイナリ配置、Plot の座標

2026-12-27 · [#827](https://github.com/ks250206/shiki-lang/issues/827)

## 決定

`wasm`、`wasip2`、`wasm-gc` は同じ Core 変換と WasmGC 型表を使う。

- `diverging` を有効にする。`Never` は値を作らない。関数の型や到達不能な
  バリアントのフィールドには i32 の枠を割り当て、停止する式で制御フローを閉じる。
  未解決の型パラメーターは引き続き拒否する。
- [ADR 0108](0108-bitfields-and-endian-integers.md) の `@bitfield` と `@packet` は構文解析時に展開した
  メソッドをそのまま固定幅整数演算に変換する。ビット順、バイト順、未使用ビット、
  長さと範囲の検査は展開側に一元化する。
- `coordinates()` は配列を一度だけ評価する。`Array[F64]` は空のラベルと
  元の配列を返す。量の配列は次元の表示名と各要素の SI 値を順に返す。
  空配列のラベルは常に空文字列とする。`std.plot.show` は通常の JSON 生成を使う。
  プロバイダーが必要な `Plot.paper` は `SHK-B001` で拒否する。

## 検証

[回帰テスト](../crates/shiki-cli/tests/selfhost_wasm_codecs.rs) は単独のコンパイラーで
`--pipeline core` を指定し、3 ターゲットで構文、2 件のバイナリ配置、Plot の例、
空配列と単位変換の出力をインタープリターとバイト単位で比較する。
マトリクスの対象は変更しない。

[ADR 0446](0446-v013-final-gate-and-measurements.md) と同じく Stage 2 生成時に
保存した Core の関数数を数える。基準は v0.13.0 の 6,584 件。
今回の取得値は **6,585 件（+1）**。既存の展開と固定幅演算を再利用したため、
見積もりの +5〜50 件を下回った。追加した関数は `lower.coordinates` のみ。
この計測後、既存の `lower.emit` 内で `Never` を返す呼び出しの正常経路を
`Unreachable` で閉じた。この追加修正は新しい関数や特殊化を導入せず、
専用の `match` 回帰例を含め Stage 1 で検証した。Stage 2 の再生成は行っていない。
