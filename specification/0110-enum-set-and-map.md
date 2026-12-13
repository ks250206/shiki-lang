# 0110 — 列挙型の集合 `EnumSet[E]` と全列挙子マップ `EnumMap[E, T]`

採用。Issue #159。ペイロードを持たない（ユニット列挙子のみの）列挙型 `E` をキーとする、密で値意味論の集合 `EnumSet[E]` と全列挙子マップ `EnumMap[E, T]` を組み込みの非プレリュード総称型として導入する。

## 背景

権限フラグ、状態集合、曜日・設定項目ごとのテーブルなど、要素が固定された列挙型で表せる場面で、従来の `Set`・`Map` には次の課題があった。

- `Set`・`Map` のキーはプリミティブ型（整数、`Bool`、`Char`、`String`）に限られ、列挙型を直接キーにできない。
- 一般の `Map` は欠損を許容するため `get` が `Option[T]` を返し、すべての列挙子に値があることを型で表せない。列挙型に新しい列挙子を追加しても、構築箇所での抜けをコンパイル時に検出できない。
- 集合表現もビットセットではなく汎用木構造となるため、フラグ演算（和・積・差・対称差・包含判定）が冗長になる。

## 互換性

- `EnumSet` と `EnumMap` は `Deque`、`BinaryHeap`、`SortedMap`、`SortedSet` と同じ非プレリュードの組み込み型として解決する。`PRELUDE_TYPES`・`PRELUDE_VALUES`・予約語・演算子・ABI は変更しない。
- 利用者定義の同名型（`struct EnumSet` や型パラメータ `EnumSet`）がある場合は利用者定義を優先する。
- したがって `shiki compat --against specification/edition-2026.json` は `"compatible": true` のまま完全互換を保つ。
- 新しい Cargo / npm 依存関係は追加しない。

## 型制約（ユニット列挙型限定）

`EnumSet[E]` と `EnumMap[E, T]` のキー型 `E` は、次の条件をすべて満たす**ペイロードなし（ユニットのみ）の列挙型**でなければならない。

1. `E` は列挙型（`enum` 宣言）である。プリミティブ型、構造体、タプル、配列、未解決の型パラメータは `SHK-T002` で拒否する。
2. `E` のすべての列挙子がペイロードを持たない（引数 0 個）。1 つでもペイロードを持つ列挙子があれば `SHK-T002` で拒否し、該当する列挙子名を診断に示す。
3. `E` はアフィン型（`affine enum`）ではない。

`EnumMap[E, T]` の値型 `T` は任意の値型を取れる（ただし `EnumMap` の添字読み出しはコピーを返すため、アフィン型を `T` に含める場合はアフィン規則で制限される）。

- `EnumSet[E]` は常に等価比較（`==` / `!=`）、`Send`、`Sync` を満たす。
- `EnumMap[E, T]` は `T` が等価比較可能なら `==` / `!=` を満たし、`T` が `Send` / `Sync` なら同様に `Send` / `Sync` を満たす。

## `EnumSet[E]`

### 内部表現

- 宣言順の列挙子一覧（`EnumLayout`）と、64 ビット語（`u64`）の配列によるコンパクトなビットセット（`words: Vec<u64>`）で表現する。
- 列挙子数 `N <= 64` では 1 語（64 ビット）に収まり、`N > 64`（たとえば 100 列挙子や 200 列挙子）でも `ceil(N / 64)` 語へ自然に拡張される（任意の固定上限を 64 に置かない）。
- 末尾語の `N % 64` 以上の未使用ビットは常に `0` に正規化する。これにより等値比較は語の配列比較だけで完結し、`all()` やビット否定でも余分なビットが混入しない。
- JavaScript バックエンドでは任意長ビット演算として `BigInt` ビットマスク（下位 `N` ビットに正規化）で同一の意味を実現する。
- 値意味論を保ち、`s = s.insert(e)`・`s = s.remove(e)` のように単独所有時はインプレース更新（Copy-on-Write）する。

### 構築子とメソッド

| 操作 | 型 | 意味 |
| --- | --- | --- |
| `EnumSet.empty()` / `EnumSet.empty[E]()` | `EnumSet[E]` | 空集合 |
| `EnumSet.all()` / `EnumSet.all[E]()` | `EnumSet[E]` | `E` の全列挙子を含む集合 |
| `EnumSet.single(e)` | `EnumSet[E]` | `e` のみを含む単元集合 |
| `EnumSet.from_array(xs)` | `EnumSet[E]` | `Array[E]` の要素からなる集合（重複は吸収） |
| `s.insert(e)` | `EnumSet[E]` | `e` を追加した新しい集合 |
| `s.remove(e)` | `EnumSet[E]` | `e` を除いた新しい集合 |
| `s.contains(e)` | `Bool` | `e` を含むか |
| `s.union(other)` | `EnumSet[E]` | 和集合（ビット OR） |
| `s.intersection(other)` | `EnumSet[E]` | 積集合（ビット AND） |
| `s.difference(other)` | `EnumSet[E]` | 差集合 `s \ other`（`s & ~other`） |
| `s.symmetric_difference(other)` | `EnumSet[E]` | 対称差（ビット XOR） |
| `s.is_subset(other)` | `Bool` | `s ⊆ other`（`(s & ~other) == 0`） |
| `s.is_superset(other)` | `Bool` | `s ⊇ other`（`(other & ~s) == 0`） |
| `s.len()` | `Int` | 要素数（各語の `count_ones` の和） |
| `s.is_empty()` | `Bool` | 空集合か |
| `s.iter()` | `Iterator[E]` | **宣言順**に要素を列挙するイテレータ |
| `s.to_array()` | `Array[E]` | **宣言順**の配列 |
| `for e in s` | — | **宣言順**の反復 |

表示形式は `EnumSet{Red, Blue}` のように宣言順の短い列挙子名を並べる。

## `EnumMap[E, T]`

### 内部表現

- 宣言順の列挙子一覧（`EnumLayout`）と、長さ `N`（列挙子数に厳密に一致）の密な値配列（`values: Vec<Value>`）で表現する。
- 全列挙子に必ず値が存在するため、添字アクセス `m[e]` と `m.get(e)` は `Option[T]` ではなく **`T` を直接返す**（実行時トラップは発生しない）。
- 値意味論（Copy-on-Write）を保つ。`m.set(e, v)`・`m.with(e, v)`・`m[e] = v`・複合代入 `m[e] += 1` は、`m` が単独所有なら内部配列を O(1) で書き換え、共有されていれば複製してから更新する。別名やスナップショットは変更されない。

### コンパイル時網羅性検査を伴う構築

`EnumMap[E, T]` は欠損のない写像を型で保証する。以下の構築手段を提供する。

1. **網羅的リテラル構築（`EnumMap { ... }` / `EnumMap[E] { ... }` / `EnumMap[E, T] { ... }`）**:
   ```shiki
   enum Color { Red, Green, Blue }

   let hex: EnumMap[Color, String] = EnumMap {
     Red: "#ff0000",
     Green: "#00ff00",
     Blue: "#0000ff",
   }
   // 修飾された列挙子名や明示型引数でも書ける:
   let weights = EnumMap { Color.Red: 1, Color.Green: 2, Color.Blue: 3 }
   let scores = EnumMap[Color] { Red: 10, Green: 20, Blue: 30 }
   ```
   型検査時に次をすべて検査する。
   - キーが `E` の有効な列挙子であること（未知の列挙子は `SHK-T002`）。
   - 列挙子の重複がないこと（重複は `SHK-N002`）。
   - `E` の**すべての列挙子**が指定されていること（1 つでも不足していれば `SHK-T002` で不足列挙子名を報告）。したがって、`enum E` に新しい列挙子を追加すると、すべての `EnumMap { ... }` 構築箇所がコンパイルエラーになる。
   - 値式はソース記述順に評価され、宣言順の密配列へ格納される。

2. **関数による構築（`EnumMap.from_fn(f)` / `EnumMap.from_fn[E, T](f)`）**:
   ```shiki
   let m = EnumMap.from_fn(fn(c: Color) {
     match c {
       Color.Red => 1,
       Color.Green => 2,
       Color.Blue => 3,
     }
   })
   ```
   `f: fn(E) -> T` を全列挙子に対して宣言順に 1 回ずつ呼び出す。コールバック内の `match` により、新しい列挙子の追加は既存の網羅性検査でコンパイルエラーとなる。

3. **一様初期化（`EnumMap.filled(v)` / `EnumMap.filled[E, T](v)`）**:
   すべての列挙子を同じ値 `v: T` で埋める（初期カウンタ `0` のような用途向け）。

### メソッドと操作

| 操作 | 型 | 意味 |
| --- | --- | --- |
| `m[e]` / `m.get(e)` | `T` | 列挙子 `e` に対応する値を直接取得 |
| `m.set(e, v)` / `m.with(e, v)` | `EnumMap[E, T]` | `e` の値を `v` に置き換えた新しいマップ（COW） |
| `m[e] = v` / `m[e] += v` | `Unit` | 可変束縛 `mut m` に対する値意味論の要素更新 |
| `m.len()` | `Int` | 列挙子数 `N` |
| `m.is_empty()` | `Bool` | `N == 0` か |
| `m.keys()` | `Iterator[E]` | **宣言順**の全列挙子 |
| `m.values()` | `Iterator[T]` | **宣言順**の全値 |
| `m.entries()` / `m.iter()` | `Iterator[(E, T)]` | **宣言順**の `(E, T)` 組 |
| `for e in m` | — | **宣言順**にキー `E` を反復（`Map` と一貫） |

表示形式は `EnumMap{Red: 1, Green: 2, Blue: 3}` のように宣言順に並べる。

## JSON / TOML（および YAML）シリアライズ

`codec::Shape` に `EnumSet(String, Vec<String>)` と `EnumMap(String, Vec<String>, Box<Shape>)` を追加し、`Json.encode`・`Json.encode_declared`・`Json.decode`・`Json.decode_lenient`・`Toml.encode`・`Toml.decode`・`Yaml.encode`・`Yaml.decode` を一貫して支える。

### `EnumSet[E]`

- **エンコード**: 含まれる列挙子の短い名前を**宣言順**に並べた文字列配列（例: `["Red", "Blue"]`、空集合は `[]`）。
- **デコード**: 文字列の配列を受け取る。配列以外・文字列以外の要素・`E` に存在しない列挙子名はすべて `Err(...)` で拒否する。入力配列の順序は問わず、重複する有効な列挙子名は集合として吸収してビットセットへ正規化する。
- TOML では最上位に裸の配列を置けないため、構造体や `EnumMap` の値フィールドとして `flags = ["Red", "Blue"]` の形で往復する。

### `EnumMap[E, T]`

- **エンコード**: 列挙子の短い名前をキー、値を `T` のエンコード結果とする JSON オブジェクト／TOML テーブル（例: JSON `{"Red":1,"Green":2,"Blue":3}`、TOML `Red = 1\nGreen = 2\nBlue = 3\n`）。JSON の `encode` / `encode_declared` ともに宣言順でキーを出力する。
- **デコード**: オブジェクト／テーブルを受け取る。
  - 重複キーは拒否する。
  - 未知の列挙子名は厳密モード（`Json.decode`・`Toml.decode`）で拒否し、`Json.decode_lenient` では読み飛ばす。
  - **すべての列挙子が揃っていることを必須とする**。1 つでも欠けていれば（`T` が `Option[U]` であっても）`Err("missing variant ...")` を返し、網羅性不変条件を外部入力境界でも維持する。
- TOML では最上位値として直接 `EnumMap[E, T]` をエンコード・デコードでき、構造体内のネストしたテーブルとしても動作する。

## `shiki prove` における検証意味論

`E` は有限個（`N` 個）のユニット列挙子からなる閉じたデータ型 `D_e` であるため、過大近似や有限証人（witness）を必要としない**正確な** SMT-LIB 2.6（Z3 4.8.12 互換）モデルを与える。

### `EnumSet[E]`

- 幅 `N` のビットベクトル `(_ BitVec N)` を 1 フィールドに持つデータ型 `D{id}` として宣言する（`N >= 1`）。
- 列挙子から単一ビットマスクへの関数 `(define-fun mask{id} ((k D_e)) (_ BitVec N) ...)` を生成する。
- 各操作をそのままビット演算に写す：
  - `EnumSet.empty()` → `(_ bv0 N)`
  - `EnumSet.all()` → `(bvnot (_ bv0 N))`
  - `EnumSet.single(e)` → `(mask{id} e)`
  - `EnumSet.from_array([e1, ...])` → 各 `(mask{id} ei)` の `bvor`
  - `s.contains(e)` → `(not (= (bvand bits (mask{id} e)) (_ bv0 N)))`
  - `s.insert(e)` → `(bvor bits (mask{id} e))`
  - `s.remove(e)` → `(bvand bits (bvnot (mask{id} e)))`
  - `a.union(b)` → `(bvor a b)`
  - `a.intersection(b)` → `(bvand a b)`
  - `a.difference(b)` → `(bvand a (bvnot b))`
  - `a.symmetric_difference(b)` → `(bvxor a b)`
  - `a.is_subset(b)` → `(= (bvand a (bvnot b)) (_ bv0 N))`
  - `a.is_superset(b)` → `(= (bvand b (bvnot a)) (_ bv0 N))`
  - `s.is_empty()` → `(= bits (_ bv0 N))`
  - `s.len()` → `0..N` の各ビット `((_ extract j j) bits)` が `#b1` なら 1 の総和（正確な popcount）
  - `a == b` → 構造等値 `(= a b)`（すべての `N` ビット値が実在する `EnumSet[E]` と 1 対 1 に対応）

### `EnumMap[E, T]`

- 配列 `(Array D_e V)` を 1 フィールドに持つデータ型 `D{id}` として宣言する。
- 定義域述語 `valid{id}` は、有限個の全列挙子 `c_e_0 .. c_e_{N-1}` に対して `(valid_V (select table c_e_k))` の論理積を直接展開する（量化子なし、過大近似なし）。
- 各操作をそのまま写す：
  - `m[e]` / `m.get(e)` → `(select table e)`（トラップ条件なし；実行される本体では格納値の定義域が `valid{id}` により保証される）
  - `m.set(e, v)` / `m.with(e, v)` / `m[e] = v` → `(c{id}_0 (store table e v))`
  - `EnumMap { ... }` → 全列挙子の値を `store` した配列
  - `EnumMap.filled(v)` → `((as const (Array D_e V)) v)`
  - `EnumMap.from_fn(fn(e) { body })` → 各列挙子 `c_e_k` に `e` を束縛して評価した結果を `store` した配列
  - `m.len()` → 定数 `N`、`m.is_empty()` → `(= N 0)`
  - `m1 == m2` → 構造等値 `(= m1 m2)`（有限定義域 `D_e` 上の配列外延性により、全列挙子の値が等しいことと同値）

## 全 4 ターゲットの整合性

インタプリタ、ネイティブ（Rust AOT）、WASM（`wasm32-wasip1`）、JavaScript（ESM / Node.js）の全 4 ターゲットで以下の一致を差分適合試験で検証する。

- 宣言順の反復・`to_array`・`keys`・`values`・`entries`・`Display` 文字列
- ビット集合演算（64 列挙子以下および 64 列挙子超の列挙型）
- `EnumMap` の添字読み出し・更新（`set` / `with` / `m[e] = v`）・別名スナップショット不変性
- JSON / TOML 往復と異常系拒否（インタプリタ・ネイティブ・WASM）
