// Curated, interpreter-verified Shiki code examples and metadata for
// built-in types and std modules that don't yet have a dedicated guide snippet.

export const BUILTIN_CATEGORIES = [
  { id: 'collections', title: 'コレクション・反復', description: '配列、遅延イテレータ、連想配列、集合、列指向配列（Soa）、両端キュー、優先度キュー' },
  { id: 'text', title: '文字列・文字', description: 'UTF-8 文字列と Unicode スカラー値の検索・分割・変換' },
  { id: 'core', title: '値・エラー・真偽', description: 'null を排した Option、失敗を型で扱う Result、真偽値' },
  { id: 'numbers', title: '数値・テンソル', description: '64 ビット整数・浮動小数点、固定幅数値型、静的形状テンソル' },
]

export const BUILTIN_META = {
  Complex: {
    category: 'numbers',
    guide: 'guide/fft',
    description: 'Complex[F64] の構築、極座標変換、べき乗、主平方根、三角関数と成分ごとの近似比較。',
    examples: [{
      title: '複素数を実数倍する',
      titleEn: 'Scale a complex number',
      code: `fn main() effects { Console } {
  let z = Complex(0.0, 1.0).scale(3.0)
  println(z.norm_sq() == 9.0)
}`,
      output: `true`,
      runnable: true,
    }],
  },
  Array: {
    category: 'collections',
    guide: 'next/arrays',
    description: '同じ型の要素を並べた可変長配列。添字アクセス、並べ替え、スライス、ウィンドウ処理、Array[F64] の一括演算と 2 次元ステンシルに加え、.iter() で遅延イテレータに変換できます。',
    examples: [
      {
        title: '一括演算・ずらした配列・マスクによる選択',
        code: `fn main() effects { Console } {
  let a = [1.0, 2.0, 3.0, 4.0]
  let b = [0.5, 0.5, 2.0, 2.0]
  println(a.add(b))
  println(a.mul(b).scale(10.0))
  println(a.add_scaled(-2.0, b))
  println(a.shift(1, 0.0))
  let big = a.iter().map(fn(x: F64) { x > 2.5 }).collect()
  println(big.select(a, b))
}`,
        output: `[1.5, 2.5, 5, 6]\n[5, 10, 60, 80]\n[0, 1, -1, 0]\n[2, 3, 4, 0]\n[0.5, 0.5, 3, 4]`,
        runnable: true,
      },
      {
        title: '並べ替え・スライス・イテレータ変換',
        code: `fn main() effects { Console } {
  let nums = [5, 2, 8, 2, 1]
  println(nums.sorted())
  println(nums.dedup())
  let doubled = nums.iter().filter(fn(x: Int) { x > 2 }).map(fn(x: Int) { x * 10 }).collect()
  println(doubled)
}`,
        output: `[1, 2, 2, 5, 8]\n[5, 2, 8, 2, 1]\n[50, 80]`,
        runnable: true,
      },
      {
        title: '条件で残す・固定長に区切る・数値をつなぐ',
        code: `fn main() effects { Console } {
  let nums = [3, 8, 1, 9, 4, 8]
  println(nums.retain(fn(x: Int) { x > 3 }))
  println((nums.starts_with([3, 8]), nums.last_index_of(8)))
  println(nums.chunks_exact(4))
  println(nums.unique_by_key(fn(x: Int) { x % 3 }))
  println(nums.set(0, 0).join("-"))
}`,
        output: `[8, 9, 4, 8]\n(true, Some(5))\n[[3, 8, 1, 9]]\n[3, 8, 1]\n0-8-1-9-4-8`,
        runnable: true,
      },
    ],
  },
  Iterator: {
    category: 'collections',
    guide: 'next/iterator-search',
    description: '配列・範囲・マップなどから生成される遅延評価の反復子。map / filter / fold / zip / enumerate などを中間配列なしで連鎖できます。',
    examples: [
      {
        title: 'map・filter・enumerate・sum の連鎖',
        code: `fn main() effects { Console } {
  let evens = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].iter().filter(fn(n: Int) { n % 2 == 0 })
  let total = evens.map(fn(n: Int) { n * n }).sum()
  println(total)

  let pairs = ["a", "b", "c"].iter().enumerate()
  let labeled = pairs.map(fn(p: (Int, String)) { p.0.to_string() + ":" + p.1 }).collect()
  println(labeled)
}`,
        output: `220\n["0:a", "1:b", "2:c"]`,
        runnable: true,
      },
      {
        title: 'map_while で途中まで変換し、counts で数える',
        code: `fn main() effects { Console } {
  let fields = ["12", "7", "x", "3"]
  println(fields.iter().map_while(fn(s: String) { s.to_int() }).collect())
  println("banana".chars().counts())
}`,
        output: `[12, 7]\nMap{'a': 3, 'b': 1, 'n': 2}`,
        runnable: true,
      },
    ],
  },
  String: {
    category: 'text',
    guide: 'guide/text',
    description: 'UTF-8 で符号化された不変文字列。文字数・バイト数、空白や接頭辞・接尾辞の除去、分割、置換、部分文字列検索を備えます。',
    examples: [
      {
        title: 'トリム・分割・置換と文字数',
        code: `fn main() effects { Console } {
  let raw = "  Shiki, Rust, Go  "
  let names = raw.trim().split(", ")
  println(names)
  println("式言語".len())
  println("式言語".byte_len())
  println("hello_world".replace("_", "-"))
}`,
        output: `["Shiki", "Rust", "Go"]\n3\n9\nhello-world`,
        runnable: true,
      },
      {
        title: '出現回数・後ろからの分割・文字の位置',
        code: `fn main() effects { Console } {
  println("a/b/c".rsplit("/"))
  println("banana".count("an"))
  println("--title--".trim_start_matches("-"))
  println("式a".char_indices().collect())
}`,
        output: `["c", "b", "a"]\n2\ntitle--\n[(0, '式'), (1, 'a')]`,
        runnable: true,
      },
    ],
  },
  Char: {
    category: 'text',
    guide: 'guide/text',
    description: 'Unicode スカラー値（1 文字）。ASCII・Unicode の文字種判定、基数指定の数値変換、大文字・小文字変換を提供します。',
    examples: [
      {
        title: '文字種判定と基数指定の数値変換',
        code: `fn main() effects { Console } {
  let c = 'A'
  println((c.is_alphabetic(), c.is_ascii_uppercase(), c.is_ascii_lowercase()))
  println('f'.to_digit(16))
  println('漢'.is_alphabetic())
}`,
        output: `(true, true, false)\nSome(15)\ntrue`,
        runnable: true,
      },
    ],
  },
  Map: {
    category: 'collections',
    guide: 'next/collections',
    description: 'キーと値を対応づける連想配列。挿入・検索・削除はすべて値セマンティクスを持ち、所有された変数の更新は線形時間で動作します。',
    examples: [
      {
        title: '挿入・取得・更新とエントリ走査',
        code: `fn main() effects { Console } {
  let mut scores = Map.new()
  scores = scores.insert("alice", 95)
  scores = scores.insert("bob", 82)
  println(scores.get("alice"))
  println(scores.contains_key("carol"))
  println(scores.len())
}`,
        output: `Some(95)\nfalse\n2`,
        runnable: true,
      },
    ],
  },
  Set: {
    category: 'collections',
    guide: 'next/collections',
    description: '重複のない要素の集合。包含判定、挿入・削除、イテレータ変換を高速に行えます。',
    examples: [
      {
        title: '集合への追加と包含判定',
        code: `fn main() effects { Console } {
  let mut tags = Set.new()
  tags = tags.insert("math")
  tags = tags.insert("lang")
  tags = tags.insert("math")
  println(tags.len())
  println(tags.contains("lang"))
  println(tags.remove("math").len())
}`,
        output: `2\ntrue\n1`,
        runnable: true,
      },
    ],
  },
  EnumSet: {
    category: 'collections',
    guide: 'next/collections',
    description: 'ユニット列挙型専用のビットセット集合。和・積・差・対称差・部分集合判定と宣言順の反復を提供します。',
    examples: [
      {
        title: '権限フラグの集合演算',
        code: `enum Perm { Read, Write, Exec }

fn main() effects { Console } {
  let rw = EnumSet.from_array([Perm.Write, Perm.Read])
  let all: EnumSet[Perm] = EnumSet.all()
  println(rw.to_array())
  println(all.difference(rw).to_array())
  println(rw.is_subset(all))
}`,
        output: `[Read, Write]\n[Exec]\ntrue`,
        runnable: true,
      },
    ],
  },
  EnumMap: {
    category: 'collections',
    guide: 'next/collections',
    description: 'ユニット列挙型の全列挙子を必ずキーに持つ密なマップ。構築時に網羅性を検査し、添字アクセスで直接 T を返します。',
    examples: [
      {
        title: '全列挙子マップの構築と添字アクセス',
        code: `enum Color { Red, Green, Blue }

fn main() effects { Console } {
  let mut weights: EnumMap[Color, Int] = EnumMap {
    Red: 1,
    Green: 2,
    Blue: 3,
  }
  weights[Color.Green] = 20
  println(weights[Color.Red])
  println(weights[Color.Green])
  println(weights.values().collect())
}`,
        output: `1\n20\n[1, 20, 3]`,
        runnable: true,
      },
    ],
  },
  Soa: {
    category: 'collections',
    guide: 'next/collections',
    description: '構造体 T の行をフィールドごとの共有配列（列）として保持する列指向コンテナ（ADR 0109、Edition 2026 prelude 外の組み込み型）。xs.f で列を Array[F] として複製せずに取り出し、xs.f = col や xs[i].f = v で Copy-on-Write 更新できます。',
    examples: [
      {
        title: '列の一括演算とスナップショットの保持',
        titleEn: 'Bulk column operations with shared snapshots',
        code: `struct Particle { x: F64, vx: F64, id: Int }

fn main() effects { Console } {
  let mut ps: Soa[Particle] = Soa.new()
  for i in 0..<3 {
    ps = ps.push(Particle { x: i.to_f64(), vx: 0.5, id: i })
  }
  let before = ps
  ps.x = ps.x.add_scaled(2.0, ps.vx)
  ps[1].id = 10
  println(ps.x)
  println(ps[1])
  println(before.x)
}`,
        output: `[1, 2, 3]\nParticle { id: 10, vx: 0.5, x: 2 }\n[0, 1, 2]`,
        runnable: true,
      },
      {
        title: '列からの構築と行の取り出し',
        titleEn: 'Constructing from columns and popping rows',
        code: `struct Point { x: Int, y: Int }

fn main() effects { Console } {
  let pts = Soa.from_columns(Point { x: [1, 2, 3], y: [10, 20, 30] })
  println((pts.len(), pts.is_empty(), pts.get(1)))
  let (last, rest) = pts.pop().unwrap()
  println((last, rest.to_array()))
}`,
        output: `(3, false, Some(Point { x: 2, y: 20 }))\n(Point { x: 3, y: 30 }, [Point { x: 1, y: 10 }, Point { x: 2, y: 20 }])`,
        runnable: true,
      },
    ],
  },
  Deque: {
    category: 'collections',
    guide: 'next/collections',
    description: '先頭・末尾の双方から O(1) で追加・取り出しできる両端キュー。BFS やスライディングウィンドウ処理に適しています。',
    examples: [
      {
        title: '先頭と末尾からの追加・取り出し',
        code: `fn main() effects { Console } {
  let q = Deque.new().push_back(10).push_back(20).push_front(5)
  println((q.front(), q.back(), q.len()))
  let (first, rest) = q.pop_front().unwrap()
  println((first, rest.iter().collect()))
}`,
        output: `(Some(5), Some(20), 3)\n(5, [10, 20])`,
        runnable: true,
      },
    ],
  },
  BinaryHeap: {
    category: 'collections',
    guide: 'next/collections',
    description: '最大値を O(1) で参照し O(log n) で取り出せる二分ヒープ（優先度付きキュー）。',
    examples: [
      {
        title: '優先度付きキューからの取り出し',
        code: `fn main() effects { Console } {
  let mut h = BinaryHeap.new()
  h = h.push(3).push(10).push(7)
  println(h.peek())
  let (top, next) = h.pop().unwrap()
  println((top, next.peek()))
}`,
        output: `Some(10)\n(10, Some(7))`,
        runnable: true,
      },
    ],
  },
  Option: {
    category: 'core',
    guide: 'guide/errors',
    description: '値の有無を型で表す Some(x) / None。map、and_then、unwrap_or による安全な合成とパターンマッチをサポートします。',
    examples: [
      {
        title: 'map・filter・unwrap_or による安全な変換',
        code: `fn main() effects { Console } {
  let present: Option[Int] = Some(21)
  let missing: Option[Int] = None
  println(present.map(fn(x: Int) { x * 2 }).unwrap_or(0))
  println(missing.unwrap_or(99))
  println(present.filter(fn(x: Int) { x > 10 }).is_some())
}`,
        output: `42\n99\ntrue`,
        runnable: true,
      },
    ],
  },
  Result: {
    category: 'core',
    guide: 'guide/errors',
    description: '成功 Ok(v) または失敗 Err(e) を表す型。? 演算子によるエラー伝播と map / map_err / and_then を備えます。',
    examples: [
      {
        title: '? 演算子と map / unwrap_or',
        code: `fn half_even(n: Int) -> Result[Int, String] {
  if n % 2 != 0 { return Err("奇数です") }
  Ok(n / 2)
}

fn main() effects { Console } {
  println(half_even(10).map(fn(x: Int) { x + 1 }))
  println(half_even(7).unwrap_or(-1))
}`,
        output: `Ok(6)\n-1`,
        runnable: true,
      },
    ],
  },
  Bool: {
    category: 'core',
    guide: 'guide/values',
    description: '真偽値 true / false。文字列変換や論理演算に使います。',
    examples: [
      {
        title: '真偽値の文字列変換',
        code: `fn main() effects { Console } {
  let ok = 2 + 2 == 4
  println(ok.to_string())
}`,
        output: `true`,
        runnable: true,
      },
    ],
  },
  Cell: {
    category: 'core',
    guide: 'guide/effects',
    description: 'effects { State } で明示的に読み書きを追跡する可変セル。共有状態を安全に管理します。',
    examples: [
      {
        title: 'Cell の作成・読み取り・更新・置換',
        code: `fn bump(c: Cell[Int]) -> Int effects { State } {
  c.update(fn(v: Int) { v + 1 })
  c.get()
}

fn main() effects { State, Console } {
  let counter = Cell.new(10)
  println(bump(counter))
  let prev = counter.replace(42)
  println((prev, counter.get()))
}`,
        output: `11\n(11, 42)`,
        runnable: true,
      },
    ],
  },
  Int: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号付き 64 ビット整数。オーバーフロー検査付きの checked_*・saturating_*・wrapping_* 演算とビット操作を備えます。',
    examples: [
      {
        title: 'オーバーフロー検査とビット演算',
        code: `fn main() effects { Console } {
  let n = 42
  println((n.abs(), n.count_ones(), n.leading_zeros()))
  println(n.checked_mul(100))
  println(n.min(30))
}`,
        output: `(42, 3, 58)\nSome(4200)\n30`,
        runnable: true,
      },
    ],
  },
  F64: {
    category: 'numbers',
    guide: 'guide/values',
    description: 'IEEE 754 倍精度浮動小数点数。数学定数（PI・E）、三角・双曲線・指数対数関数、丸め・NaN/無限大判定を備えます。',
    examples: [
      {
        title: '数学関数・定数と丸め',
        code: `fn main() effects { Console } {
  println(F64.PI.sin().abs() < 1.0e-12)
  println((2.0.sqrt() * 2.0.sqrt() - 2.0).abs() < 1.0e-12)
  println((3.7.floor(), 3.7.ceil(), 3.7.round()))
}`,
        output: `true\ntrue\n(3, 4, 4)`,
        runnable: true,
      },
    ],
  },
  Tensor: {
    category: 'numbers',
    guide: 'guide/science',
    description: 'コンパイル時に次元とサイズを検査する静的形状テンソル。行列積、転置、逆行列・連立一次方程式、自動微分（grad）をサポートします。',
    examples: [
      {
        title: '静的形状行列の演算と転置',
        code: `fn main() effects { Console } {
  let a = Tensor[F64, 2, 3]([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
  let b = a.matmul(a.transpose())
  println(b.shape())
  println(b.data())
}`,
        output: `[2, 2]\n[14, 32, 32, 77]`,
        runnable: true,
      },
    ],
  },
  I8: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号付き 8 ビット整数（-128..=127）。checked / saturating / wrapping 演算とビット操作を備えます。',
    examples: [
      {
        title: '固定幅 8 ビット符号付き整数の飽和・検査付き演算',
        code: `fn main() effects { Console } {
  let x = 120i8
  println(x.checked_add(20i8))
  println(x.saturating_add(20i8))
  println(x.wrapping_add(20i8))
}`,
        output: `None\n127\n-116`,
        runnable: true,
      },
    ],
  },
  I16: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号付き 16 ビット整数。バイナリ処理や音声サンプル演算で厳密なビット幅を保証します。',
    examples: [
      {
        title: '16 ビット整数のビット回転と飽和演算',
        code: `fn main() effects { Console } {
  let x = 30000i16
  println(x.saturating_add(10000i16))
  println(x.count_ones())
}`,
        output: `32767\n7`,
        runnable: true,
      },
    ],
  },
  I32: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号付き 32 ビット整数。FFI・ハッシュ計算・ビット操作で利用します。',
    examples: [
      {
        title: '32 ビット整数のビット演算と検査付き加算',
        code: `fn main() effects { Console } {
  let x = 255i32
  println((x.count_ones(), x.trailing_zeros(), x.rotate_left(4)))
}`,
        output: `(8, 0, 4080)`,
        runnable: true,
      },
    ],
  },
  I128: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号付き 128 ビット整数。高精度な金融計算や大きなタイムスタンプ差分をオーバーフローなく扱えます。',
    examples: [
      {
        title: '128 ビット整数での大数乗算',
        code: `fn main() effects { Console } {
  let big = 1000000000000i128
  println(big.checked_mul(big))
}`,
        output: `Some(1000000000000000000000000)`,
        runnable: true,
      },
    ],
  },
  U8: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号なし 8 ビット整数（0..=255）。バイト処理・暗号・画像ピクセル演算に適しています。',
    examples: [
      {
        title: '8 ビット符号なし整数のビット操作',
        code: `fn main() effects { Console } {
  let b = 240u8
  println((b.count_ones(), b.rotate_right(4), b.saturating_add(30u8)))
}`,
        output: `(4, 15, 255)`,
        runnable: true,
      },
    ],
  },
  U16: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号なし 16 ビット整数（0..=65535）。ポート番号やネットワークヘッダーなどの表現に使います。',
    examples: [
      {
        title: '16 ビット符号なし整数のビット演算と検査付き減算',
        code: `fn main() effects { Console } {
  let port = 443u16
  println((port.count_ones(), port.checked_sub(500u16)))
}`,
        output: `(7, None)`,
        runnable: true,
      },
    ],
  },
  U32: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号なし 32 ビット整数。CRC・SHA・IPv4 アドレスなどの 32 ビット演算を明示的に記述できます。',
    examples: [
      {
        title: '32 ビット符号なし整数のビット回転',
        code: `fn main() effects { Console } {
  let mask = 255u32
  println((mask.rotate_left(8), mask.leading_zeros()))
}`,
        output: `(65280, 24)`,
        runnable: true,
      },
    ],
  },
  U64: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号なし 64 ビット整数。xxHash・SipHash・擬似乱数生成器などの 64 ビット論理演算に使います。',
    examples: [
      {
        title: '64 ビット符号なし整数のラッピング乗算と回転',
        code: `fn main() effects { Console } {
  let x = 1u64
  println((x.rotate_left(10), x.count_ones()))
}`,
        output: `(1024, 1)`,
        runnable: true,
      },
    ],
  },
  U128: {
    category: 'numbers',
    guide: 'guide/values',
    description: '符号なし 128 ビット整数。UUID や IPv6 アドレスの 128 ビット表現に利用できます。',
    examples: [
      {
        title: '128 ビット符号なし整数のビットカウント',
        code: `fn main() effects { Console } {
  let x = 255u128
  println((x.count_ones(), x.leading_zeros()))
}`,
        output: `(8, 120)`,
        runnable: true,
      },
    ],
  },
  F32: {
    category: 'numbers',
    guide: 'guide/values',
    description: 'IEEE 754 単精度（32 ビット）浮動小数点数。GPU 推論や音声・信号データでメモリを節約できます。',
    examples: [
      {
        title: '単精度浮動小数点数の有限判定と F64 変換',
        code: `fn main() effects { Console } {
  let x = 1.5f32
  println((x.is_finite(), x.to_f64()))
}`,
        output: `(true, 1.5)`,
        runnable: true,
      },
    ],
  },
  F16: {
    category: 'numbers',
    guide: 'guide/values',
    description: 'IEEE 754 半精度（16 ビット）浮動小数点数。機械学習の重み表現に使います。',
    examples: [
      {
        title: '半精度浮動小数点数の変換と有限判定',
        code: `fn main() effects { Console } {
  let x = 2.5f16
  println((x.is_finite(), x.to_f64()))
}`,
        output: `(true, 2.5)`,
        runnable: true,
      },
    ],
  },
  BF16: {
    category: 'numbers',
    guide: 'guide/values',
    description: 'Brain Floating Point（16 ビット）。F32 と同じ指数部を持ち、ニューラルネットワークの学習・推論に広く使われます。',
    examples: [
      {
        title: 'BF16 の有限判定と F64 への変換',
        code: `fn main() effects { Console } {
  let x = 3.25bf16
  println((x.is_finite(), x.to_f64()))
}`,
        output: `(true, 3.25)`,
        runnable: true,
      },
    ],
  },
}

// Curated examples for std.* modules that do not yet appear in guide/*.md
export const MODULE_EXAMPLES = {
  bytes: [{
    title: 'UTF-8 をバッファに追記する',
    titleEn: 'Append UTF-8 to a byte buffer',
    code: `import std.bytes
fn main() effects { Console } {
  let b = bytes.ByteBuf.new().extend_utf8("abc").to_bytes()
  println(b.to_array())
}`,
    output: `[97, 98, 99]`,
    runnable: true,
  }],
  image: [{
    title: 'RGBA 画素のアルファ値を読む',
    titleEn: 'Read the alpha byte of an RGBA pixel',
    code: `import std.image
import std.bytes
fn main() effects { Console } {
  let data = bytes.from_array([30, 80, 120, 128]).unwrap()
  let pixel = image.from_bytes(1, 1, image.Rgba8, data).unwrap()
  println(pixel.data.to_array()[3])
}`,
    output: `128`,
    runnable: true,
  }],
  plot: [{
    title: '用紙の幅をポイントに換算する',
    titleEn: 'Convert page width to points',
    code: `import std.plot
fn main() effects { Console } {
  let page = plot.Scene { width_mm: 25.4, height_mm: 25.4, title: "Sample", marks: [] }
  println(page.width_pt().round().to_int().unwrap())
}`,
    output: `72`,
    runnable: true,
  }],
  linalg: [{
    title: '対称行列とエルミート行列の固有値',
    titleEn: 'Eigenvalues of symmetric and Hermitian matrices',
    code: `import std.linalg

fn main() -> Result[Unit, String] effects { Console } {
  let a = linalg.from_rows([[2.0, 0.0, 0.0], [0.0, 3.0, 4.0], [0.0, 4.0, 9.0]])?
  for x in linalg.eigvalsh(a)? { println(x.to_fixed(6).unwrap()) }
  let i = Complex(0.0, 1.0)
  let zero = Complex(0.0, 0.0)
  let e = linalg.eigh_complex(linalg.complex_from_rows([[zero, -i], [i, zero]])?)?
  for x in e.values { println(x.to_fixed(6).unwrap()) }
  Ok(())
}`,
    output: `1.000000
2.000000
11.000000
-1.000000
1.000000`,
    runnable: true,
  }],
  'plot.export': [{
    title: '出力形式を拡張子から選ぶ',
    titleEn: 'Choose an encoder by file extension',
    code: `import std.plot.export as output
fn main() effects { Console } {
  println(output.format("figure.tif").unwrap() == output.Tiff)
}`,
    output: `true`,
    runnable: true,
  }, {
    title: '文字列の幅を測る',
    titleEn: 'Measure a label',
    code: `import std.plot
import std.plot.export as output
import std.color

fn main() -> Result[Unit, String] effects { Console } {
  let ink = color.rgba(0.0, 0.0, 0.0, 1.0)?
  let label = plot.Span { text: "Time (s)", size: 10.0, bold: false, italic: false, rise: 0.0, ink }
  let size = output.measure_text([label], output.default_fonts()?)?
  println(size.width.to_fixed(2).unwrap_or(""))
  println(size.height().to_fixed(2).unwrap_or(""))
  Ok(())
}`,
    output: `36.66\n11.17`,
    runnable: true,
  }],
  special: [{
    title: '誤差関数の逆関数',
    titleEn: 'Invert the error function',
    code: `import std.special

fn main() effects { Console } {
  let x = special.erfinv(0.5).unwrap()
  println((special.erf(x) - 0.5).abs() < 1e-14)
}`,
    output: `true`,
    runnable: true,
  }],
  fft: [{
    title: '実数信号の周波数軸',
    titleEn: 'Frequency bins for real samples',
    code: `import std.fft

fn main() effects { Console } {
  println(fft.rfftfreq(4, 0.5).unwrap())
}`,
    output: `[0, 0.5, 1]`,
    runnable: true,
  }],
  ffi: [{
    title: 'C 関数の出力配列と状態コード（CLI 実行）',
    titleEn: 'Output array and status of a C function (CLI only)',
    code: `import std.ffi as ffi

extern "C" fn forces(x: Array[F64], out: ffi.Out[F64]) -> (ffi.CInt, Array[F64]) effects { Unsafe }

async fn main() -> Result[Unit, String] effects { Async, Unsafe, Console } {
  let x = [1.5, -2.0]
  let f = ffi.success(await forces(x, ffi.out(x.len()))?)?
  println(f)
  Ok(())
}`,
    output: null,
    runnable: false,
  }],
  js: [{
    title: '中身を公開せずに状態を受け渡す',
    titleEn: 'Pass a state without exposing its contents',
    code: `import std.js.{Opaque}

struct Model { rows: Array[Int] }

pub fn start() -> Opaque[Model] {
  Opaque.new(Model { rows: [1, 2] })
}

pub fn update(model: Opaque[Model], row: Int) -> Opaque[Model] {
  Opaque.new(Model { rows: model.value().rows.push(row) })
}

pub fn size(model: Opaque[Model]) -> Int {
  model.value().rows.len()
}

fn main() effects { Console } {
  println(size(update(start(), 3)))
}`,
    output: `3`,
    runnable: true,
  }],
  integrate: [{
    title: '多項式のガウス求積',
    titleEn: 'Integrate a polynomial by Gaussian quadrature',
    code: `import std.integrate

fn main() effects { Console } {
  let square = fn(x: F64) { x * x }
  let area = integrate.gauss_legendre(square, 0.0, 1.0, 2).unwrap()
  println((area - 1.0 / 3.0).abs() < 1e-14)
}`,
    output: `true`,
    runnable: true,
  }],
  autodiff: [{
    title: '関数値と導関数',
    titleEn: 'Evaluate a function and its derivative',
    code: `import std.autodiff as ad

fn main() effects { Console } {
  let square = fn(x: ad.Dual) { x.mul(x) }
  println(ad.forward_diff(square, 3.0))
}`,
    output: `(9, 6)`,
    runnable: true,
  }],
  archive: [
    {
      title: 'tar.gz の作成と安全な展開',
      code: `import std.archive
import std.bytes

fn main() -> Result[Unit, String] effects { Console } {
  let raw = bytes.utf8("hello tar")?
  let item = archive.entry("docs/hello.txt", raw)?
  let gz = archive.to_tar_gz([item])?
  let entries = archive.from_tar_gz(gz, archive.default_extract_options())?
  println((entries[0].name, bytes.from_utf8(entries[0].data)?))
  Ok(())
}`,
      output: `("docs/hello.txt", "hello tar")`,
      runnable: true,
    },
  ],
  binary: [
    {
      title: 'バイナリ読み書きと CBOR エンコード',
      code: `import std.binary
import std.serde

fn main() -> Result[Unit, String] effects { Console } {
  let buf = binary.writer().write_u16_be(443)?.write_u8(7)?.to_bytes()
  let r = binary.reader(buf)?
  let (port, r2) = r.read_u16_be()?
  let (flag, _) = r2.read_u8()?
  println((port, flag))

  let cbor = binary.to_cbor(serde.Int(2026))?
  println(binary.from_cbor(cbor)?)
  Ok(())
}`,
      output: `(443, 7)\nInt(2026)`,
      runnable: true,
    },
  ],
  cache: [
    {
      title: 'TTL キャッシュと Cache-Control / ETag',
      code: `import std.cache

fn main() -> Result[Unit, String] effects { Console } {
  let c = cache.ttl_cache(4)?.put("k", "value", 500, 1000)?
  let (hit, c2) = c.get("k", 1200)
  let (expired, _) = c2.get("k", 1600)
  println((hit, expired))

  let tag = cache.etag("hello", false)?
  println(cache.etag_matches(tag, tag))
  Ok(())
}`,
      output: `(Some("value"), None)\ntrue`,
      runnable: true,
    },
  ],
  collections: [
    {
      title: 'Union-Find と BitSet',
      code: `import std.collections

fn main() -> Result[Unit, String] effects { Console } {
  let mut uf = collections.union_find(5)?
  uf = uf.union(0, 1)?
  uf = uf.union(1, 2)?
  println((uf.is_connected(0, 2)?, uf.is_connected(0, 4)?))

  let bs = collections.bit_set(16)?.insert(3)?.insert(10)?
  println((bs.contains(3)?, bs.count_ones()))
  Ok(())
}`,
      output: `(true, false)\n(true, 2)`,
      runnable: true,
    },
    {
      title: '画像を行ごとに並列で二値化する',
      code: `import std.collections

fn threshold(xs: Array[F64], width: Int) -> Array[Int] {
  collections.par_flat_map_chunks(xs.len(), width, fn(start, end) {
    let mut row: Array[Int] = []
    for i in start..<end {
      row = row.push(if xs[i] >= 0.5 { 1 } else { 0 })
    }
    row
  })
}

fn main() effects { Console } {
  let pixels = [0.1, 0.9, 0.5, 0.7, 0.2, 0.4, 0.8]
  println(threshold(pixels, 3))
  println(threshold(pixels, 0))
}`,
      output: `[0, 1, 1, 1, 0, 0, 1]\n[]`,
      runnable: true,
    },
  ],
  color: [
    {
      title: '半透明の赤を青に重ねる',
      titleEn: 'Composite translucent red over blue',
      code: `import std.color

fn main() -> Result[Unit, String] effects { Console } {
  let red = color.Rgba.from_hex("#ff000080")?
  let blue = color.Rgba.from_hex("#0000ff")?
  println(red.over(blue).to_hex())
  Ok(())
}`,
      output: `#80007fff`,
      runnable: true,
    },
    {
      title: 'HEX 解析・コントラスト比・Viridis カラーマップ',
      code: `import std.color

fn main() -> Result[Unit, String] effects { Console } {
  let fg = color.from_hex("#1d1c1c")?
  let bg = color.from_hex("#fffdf9")?
  println(fg.contrast_ratio(bg) > 15.0)
  let mid = color.viridis(0.5)?
  println(mid.to_hex())
  Ok(())
}`,
      output: `true\n#21918c`,
      runnable: true,
    },
  ],
  compress: [
    {
      title: 'gzip 圧縮と上限付き展開',
      code: `import std.compress
import std.bytes

fn main() -> Result[Unit, String] effects { Console } {
  let input = bytes.utf8("shiki shiki shiki shiki")?
  let gz = compress.gzip_compress(input)?
  let out = compress.gzip_decompress_limit(gz, 1024)?
  println(bytes.from_utf8(out)?)
  Ok(())
}`,
      output: `shiki shiki shiki shiki`,
      runnable: true,
    },
  ],
  control: [
    {
      title: 'アンチワインドアップ付き PID 制御ステップ',
      code: `import std.control

fn main() -> Result[Unit, String] effects { Console } {
  let cfg = control.pid_config(1.5, 0.2, 0.05, -10.0, 10.0)?
  let pid = control.pid(cfg)
  let (u1, pid2) = pid.step(10.0, 4.0, 0.1)?
  let (u2, _) = pid2.step(10.0, 7.0, 0.1)?
  println((u1 > u2, u1 <= 10.0))
  Ok(())
}`,
      output: `(true, true)`,
      runnable: true,
    },
  ],
  cron: [
    {
      title: 'cron 式のパースと次回実行時刻の算出',
      code: `import std.cron
import std.time

fn main() -> Result[Unit, String] effects { Console } {
  let expr = cron.parse("0 9 * * 1-5")?
  let now = time.parse("2026-04-03T08:30:00Z")?
  let next = expr.next_after(now, "UTC", 7)?.unwrap()
  println(next.format("UTC")?)
  Ok(())
}`,
      output: `2026-04-03T09:00:00Z`,
      runnable: true,
    },
  ],
  time: [
    {
      title: 'strftime 形式の書式化と解析',
      code: `import std.time

fn main() -> Result[Unit, String] effects { Console } {
  let t = time.parse("2024-07-14T17:31:59.041987Z")?
  println(t.format_with("%Y年%m月%d日 %H:%M:%S.%3f %Z", "Asia/Tokyo")?)
  match time.parse_with("Mon, 15 Jul 2024 16:24:59 -0400", "%a, %d %b %Y %T %z", "UTC")? {
    time.Unique(u) => println(u.format("UTC")?),
    _ => println("ambiguous"),
  }
  Ok(())
}`,
      output: `2024年07月15日 02:31:59.041 JST\n2024-07-15T20:24:59Z`,
      runnable: true,
    },
  ],
  diag: [
    {
      title: 'ソーススパン付きコンパイラ風診断の整形',
      code: `import std.diag

fn main() -> Result[Unit, String] effects { Console } {
  let src = "let x = 1 + \\"a\\""
  let sp = diag.span(12, 15)?
  let d = diag.error("Int と String は加算できません", "main.shiki", sp)
  println(diag.render(src, d)?)
  Ok(())
}`,
      output: `error: Int と String は加算できません\n --> main.shiki:1:13\n  |\n1 | let x = 1 + "a"\n  |             ^^^`,
      runnable: true,
    },
  ],
  expr: [
    {
      title: '数式のパース・記号微分・代数簡約と評価',
      code: `import std.expr

fn main() -> Result[Unit, String] effects { Console } {
  let e = expr.parse("x^3 + 2*x")?
  let d = e.diff("x")?.simplify()
  println(d.to_string())
  println(d.eval([("x", 3.0)])?)
  Ok(())
}`,
      output: `3 * x^2 + 2\n29`,
      runnable: true,
    },
  ],
  fsm: [
    {
      title: '有限状態機械の遷移検証と Mermaid 出力',
      code: `import std.fsm

fn main() -> Result[Unit, String] effects { Console } {
  let m = fsm.machine(
    "idle",
    ["idle", "running", "done"],
    [
      fsm.Transition { from: "idle", event: "start", to: "running" },
      fsm.Transition { from: "running", event: "finish", to: "done" },
    ],
  )?
  let states = m.run(["start", "finish"])?
  println((states, m.terminal_states()))
  Ok(())
}`,
      output: `(["idle", "running", "done"], ["done"])`,
      runnable: true,
    },
  ],
  geo: [
    {
      title: '東京〜大阪間の球面距離と Geohash',
      code: `import std.geo

fn main() -> Result[Unit, String] effects { Console } {
  let tokyo = geo.lat_lon(35.6812, 139.7671)?
  let osaka = geo.lat_lon(34.7025, 135.4959)?
  let km = tokyo.distance_km(osaka)
  println((km > 390.0 && km < 410.0, tokyo.to_geohash(5)?))
  Ok(())
}`,
      output: `(true, "xn76u")`,
      runnable: true,
    },
  ],
  geometry: [
    {
      title: '2D ベクトル演算と凸包',
      code: `import std.geometry

fn main() -> Result[Unit, String] effects { Console } {
  let a = geometry.Vec2 { x: 3.0, y: 4.0 }
  println(a.norm())
  let pts = [
    geometry.Vec2 { x: 0.0, y: 0.0 },
    geometry.Vec2 { x: 2.0, y: 0.0 },
    geometry.Vec2 { x: 1.0, y: 1.0 },
    geometry.Vec2 { x: 2.0, y: 2.0 },
    geometry.Vec2 { x: 0.0, y: 2.0 },
  ]
  let hull = geometry.convex_hull(pts)
  println(hull.len())
  Ok(())
}`,
      output: `5\n4`,
      runnable: true,
    },
  ],
  ini: [
    {
      title: 'INI 設定ファイルのパースと値取得',
      code: `import std.ini

fn main() -> Result[Unit, String] effects { Console } {
  let cfg = ini.parse("[server]\\nhost = 127.0.0.1\\nport = 8080\\n")?
  println((cfg.get("server", "host"), cfg.get("server", "port")))
  Ok(())
}`,
      output: `(Some("127.0.0.1"), Some("8080"))`,
      runnable: true,
    },
  ],
  interp: [
    {
      title: '単調 PCHIP 補間',
      code: `import std.interp

fn main() -> Result[Unit, String] effects { Console } {
  let p = interp.pchip([0.0, 1.0, 2.0, 3.0], [0.0, 1.0, 4.0, 9.0])?
  let y = p.eval(1.5)?
  println(y > 2.0 && y < 2.5)
  Ok(())
}`,
      output: `true`,
      runnable: true,
    },
  ],
  ip: [
    {
      title: 'IPv4 / CIDR サブネットのパースと包含検査',
      code: `import std.ip

fn main() -> Result[Unit, String] effects { Console } {
  let net = ip.parse_cidr4("192.168.1.0/24")?
  let addr = ip.parse_v4("192.168.1.42")?
  println((net.contains(addr), addr.is_private()))
  Ok(())
}`,
      output: `(true, true)`,
      runnable: true,
    },
  ],
  jwt: [
    {
      title: 'HS256 JWT の署名と検証',
      code: `import std.jwt
import std.bytes
import std.serde

fn main() -> Result[Unit, String] effects { Console } {
  let key = bytes.utf8("super-secret-key-at-least-32bytes!")?
  let claims = jwt.Claims {
    sub: Some("u42"),
    iss: None,
    aud: None,
    exp: Some(2000),
    iat: None,
    nbf: None,
    extra: [],
  }
  let token = jwt.sign_hs256(key, claims)?
  let opts = jwt.verify_options(1500)?
  let verified = jwt.verify_hs256(key, token, opts)?
  println(verified.sub)
  Ok(())
}`,
      output: `Some("u42")`,
      runnable: true,
    },
  ],
  log: [
    {
      title: '構造化 JSON ログの書式化',
      code: `import std.log

fn main() effects { Console } {
  let rec = log.record(log.Level.Info, "http", "server started", [("port", "8080")])
  println(log.format_text(rec))
  println(log.format_json(rec))
}`,
      output: `[INFO] http: server started port=8080\n{"level":"INFO","target":"http","message":"server started","fields":{"port":"8080"}}`,
      runnable: true,
    },
  ],
  markdown: [
    {
      title: 'Markdown から安全な HTML とプレーンテキストへの変換',
      code: `import std.markdown

fn main() -> Result[Unit, String] effects { Console } {
  let doc = "# Shiki\\n\\n**型安全**な\`式\`言語です。"
  println(markdown.to_html(doc)?)
  println(markdown.to_plain_text(doc)?)
  Ok(())
}`,
      output: `<h1>Shiki</h1>\n<p><strong>型安全</strong>な<code>式</code>言語です。</p>\nShiki\n型安全な式言語です。`,
      runnable: true,
    },
  ],
  mime: [
    {
      title: '拡張子からの MIME 推定と Accept ネゴシエーション',
      code: `import std.mime

fn main() -> Result[Unit, String] effects { Console } {
  println(mime.from_extension("svg"))
  let picked = mime.negotiate(
    "text/html;q=0.8, application/json;q=0.9",
    ["text/html", "application/json"],
  )?
  println(picked)
  Ok(())
}`,
      output: `Some("image/svg+xml")\nSome("application/json")`,
      runnable: true,
    },
  ],
  optimize: [
    {
      title: 'Brent 法による求根',
      code: `import std.optimize

fn main() -> Result[Unit, String] effects { Console } {
  let res = optimize.brent(fn(x: F64) { x * x - 2.0 }, 0.0, 2.0, optimize.default_root_options())?
  println((res.root - 2.0.sqrt()).abs() < 1.0e-10)
  Ok(())
}`,
      output: `true`,
      runnable: true,
    },
  ],
  otp: [
    {
      title: 'TOTP ワンタイムコードの生成と定数時間検証',
      code: `import std.otp
import std.bytes

fn main() -> Result[Unit, String] effects { Console } {
  let secret = bytes.utf8("12345678901234567890")?
  let opts = otp.default_totp_options()?
  let code = otp.totp(secret, 59, opts)?
  println((code.len(), otp.verify_totp(secret, code, 59, opts)?.is_some()))
  Ok(())
}`,
      output: `(6, true)`,
      runnable: true,
    },
  ],
  path: [
    {
      title: 'パスの結合・正規化・拡張子・glob 照合',
      code: `import std.path

fn main() effects { Console } {
  let p = path.normalize(path.join("src/app", "../lib/main.shiki"))
  println((p, path.extension(p), path.matches_glob("src/**/*.shiki", p)))
}`,
      output: `("src/lib/main.shiki", Some("shiki"), true)`,
      runnable: true,
    },
  ],
  polynomial: [
    {
      title: '多項式の評価・微分と実根探索',
      code: `import std.polynomial

fn main() -> Result[Unit, String] effects { Console } {
  // p(x) = -2 + 0*x + 1*x^2 = x^2 - 2
  let p = polynomial.from_coeffs([-2.0, 0.0, 1.0])?
  println(p.eval(3.0))
  println(p.deriv()?.eval(3.0))
  Ok(())
}`,
      output: `7\n6`,
      runnable: true,
    },
  ],
  prompt: [
    {
      title: 'チャットメッセージの構築とトークン予算トリミング',
      code: `import std.prompt

fn main() -> Result[Unit, String] effects { Console } {
  let b = prompt.builder().system("簡潔に答えてください。").user("Shiki の特徴は？")
  let built = b.fit_budget(500)?
  println(built.to_messages().len())
  Ok(())
}`,
      output: `2`,
      runnable: true,
    },
  ],
  retry: [
    {
      title: '再現可能なジッター付き指数バックオフ',
      code: `import std.retry

fn main() -> Result[Unit, String] effects { Console } {
  let opts = retry.backoff_options(4, 100, 5000, 42)?
  let d0 = retry.delay_ms(opts, 0)?
  let d2 = retry.delay_ms(opts, 2)?
  println((d0 >= 0, d2 <= 5000))
  Ok(())
}`,
      output: `(true, true)`,
      runnable: true,
    },
  ],
  schema: [
    {
      title: 'JSON Schema による構造化バリデーション',
      code: `import std.schema

fn main() -> Result[Unit, String] effects { Console } {
  let s = "{\\"type\\":\\"object\\",\\"required\\":[\\"name\\"],\\"properties\\":{\\"name\\":{\\"type\\":\\"string\\"}}}"
  let ok_errs = schema.validate_json(s, "{\\"name\\":\\"Shiki\\"}")?
  let ng_errs = schema.validate_json(s, "{}")?
  println((ok_errs.len(), ng_errs.len()))
  Ok(())
}`,
      output: `(0, 1)`,
      runnable: true,
    },
  ],
  semver: [
    {
      title: 'SemVer のパース・比較と範囲制約判定',
      code: `import std.semver

fn main() -> Result[Unit, String] effects { Console } {
  let v = semver.parse("1.4.2")?
  let req = semver.parse_req("^1.2.0")?
  println((semver.matches_req(v, req), v.bump_minor()?.to_string()))
  Ok(())
}`,
      output: `(true, "1.5.0")`,
      runnable: true,
    },
  ],
  session: [
    {
      title: 'HMAC-SHA256 署名付きセッション値の検証',
      code: `import std.session
import std.bytes

fn main() -> Result[Unit, String] effects { Console } {
  let key = bytes.utf8("session-signing-secret-32-bytes!")?
  let token = session.sign(key, "user=42", 2000)?
  println(session.verify(key, token, 1500)?)
  Ok(())
}`,
      output: `user=42`,
      runnable: true,
    },
  ],
  template: [
    {
      title: '自動 HTML エスケープ付きテンプレート展開',
      code: `import std.template
import std.serde

fn main() -> Result[Unit, String] effects { Console } {
  let ctx = serde.Object([("name", serde.Text("<Shiki>"))])
  let html = template.render_html("<p>こんにちは {{ name }}</p>", ctx)?
  println(html)
  Ok(())
}`,
      output: `<p>こんにちは &lt;Shiki&gt;</p>`,
      runnable: true,
    },
  ],
  test: [
    {
      title: '浮動小数点の近似等値検査',
      code: `import std.test

fn main() -> Result[Unit, String] effects { Console } {
  println(test.approx_eq(0.1 + 0.2, 0.3, 1.0e-12))
  test.assert_true(2 + 2 == 4, "算数が一致すること")?
  Ok(())
}`,
      output: `true`,
      runnable: true,
    },
  ],
  text: [
    {
      title: 'ケース変換・slugify・Levenshtein 距離',
      code: `import std.text

fn main() effects { Console } {
  println(text.to_snake_case("HelloWorld"))
  println(text.slugify("Shiki Language 2026!"))
  println(text.levenshtein("kitten", "sitting"))
}`,
      output: `hello_world\nshiki-language-2026\nOk(3)`,
      runnable: true,
    },
    {
      title: '全角・半角の違いを無視する検索キー',
      code: `import std.text

fn main() effects { Console } {
  println(text.nfkc("ＡＢＣ１２３ ｶﾞｽ"))
  println(text.is_nfc("か\\u{3099}"))
}`,
      output: `Ok("ABC123 ガス")\nfalse`,
      runnable: true,
    },
  ],
  uncertain: [
    {
      title: 'GUM 準拠の標準不確かさと誤差伝播',
      code: `import std.uncertain

fn main() -> Result[Unit, String] effects { Console } {
  let v = uncertain.new(5.0, 0.1)?
  let i = uncertain.new(2.0, 0.05)?
  let p = v.mul(i)?
  println((p.value, (p.sigma - 0.320156).abs() < 1.0e-4))
  Ok(())
}`,
      output: `(10, true)`,
      runnable: true,
    },
  ],
  url: [
    {
      title: 'URL パースとクエリ文字列の組み立て',
      code: `import std.url

fn main() -> Result[Unit, String] effects { Console } {
  let u = url.parse("https://example.com:8443/search?q=shiki&lang=ja")?
  println((u.scheme, u.host, u.port, u.path))
  println(url.build_query([("q", "式"), ("page", "1")])?)
  let login = url.parse("https://ana@example.com/a/./b/../c")?
  println((login.userinfo, login.path, login.origin()))
  println(url.parse("mailto:ana@example.com")?.origin())
  Ok(())
}`,
      output: `("https", "example.com", Some(8443), "/search")\nq=%E5%BC%8F&page=1\n(Some("ana"), "/a/c", "https://example.com")\nnull`,
      runnable: true,
    },
  ],
  xml: [
    {
      title: '安全な XML パースと要素・属性の取得',
      code: `import std.xml

fn main() -> Result[Unit, String] effects { Console } {
  let opts = xml.ParseOptions { max_bytes: 16777216, .. }
  let root = xml.parse_with("<book lang=\\"ja\\"><title>式入門</title></book>", opts)?
  let title = root.first_child("title").unwrap()
  println((root.attr("lang"), title.text_content()))
  Ok(())
}`,
      output: `(Some("ja"), "式入門")`,
      runnable: true,
    },
    {
      title: 'コメント・処理命令・CDATA を残す',
      code: `import std.xml

fn main() -> Result[Unit, String] effects { Console } {
  let doc = xml.parse_lossless("<!--a--><x><![CDATA[1 < 2]]></x><?end?>")?
  assert doc.root.children == [xml.Cdata("1 < 2")]
  println(doc.to_string()?)
  Ok(())
}`,
      output: `<!--a--><x><![CDATA[1 < 2]]></x><?end?>`,
      runnable: true,
    },
  ],
  fs: [
    {
      title: '権限付きファイル読み取りと glob 検索（CLI 実行）',
      code: `import std.fs

async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  let files = await fs.glob("src/**/*.shiki")?
  println(files.len())
  Ok(())
}`,
      output: null,
      runnable: false,
    },
  ],
  net: [
    {
      title: '権限付き DNS 解決（CLI 実行）',
      code: `import std.net

async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
  let addrs = (await net.dns_resolve("example.com", 443))?
  println(addrs)
  Ok(())
}`,
      output: null,
      runnable: false,
    },
  ],
  web: [
    {
      title: '応答を受け取りながらファイルに保存する（CLI 実行）',
      titleEn: 'Save a response to a file while it arrives (CLI)',
      code: `import std.http
import std.io
import std.web

async fn main() -> Result[Unit, String] effects { Async, Console, FileSystem, Network } {
  let reply = await web.request_stream("127.0.0.1:8080", http.get("/big.bin"), web.stream_options())?
  let file = await Fs.create_writer("copy.bin")?
  println(await io.copy(reply.body, file, 67108864)?)
  await Io.close(file)
}`,
      output: null,
      runnable: false,
    },
  ],
  sync: [
    {
      title: '型付きチャネルによる非同期メッセージ受け渡し',
      code: `import std.sync

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let ch: Channel[Int] = await sync.channel(4)?
  await sync.send(ch, 42)?
  println(await sync.recv(ch)?)
  Ok(())
}`,
      output: `Some(42)`,
      runnable: false,
    },
  ],
  sql: [
    {
      title: '型付き SQLite 結果からの厳密 1 行取得',
      code: `import std.sql

fn main() -> Result[Unit, String] effects { Console } {
  println(sql.first_row([10, 20])?)
  println(sql.exact_one(["only"])?)
  Ok(())
}`,
      output: `Some(10)\nonly`,
      runnable: true,
    },
  ],
  db: [
    {
      title: 'サーバーなしで Db 操作を試すメモリ内ハンドラー',
      code: `import std.db

fn fake(op: String, database: String, statement: String, params: Array[Option[String]]) -> Result[(Int, Array[String], Array[Array[Option[String]]]), String] {
  if op == "query" {
    db.rows(["id", "name"], [[params[0], Some("Ada")]])
  } else {
    Err("constraint: SQLSTATE 23505")
  }
}

struct User { id: Int, name: String }

async fn main() effects { Async, Console, Database } {
  let users: Result[Array[User], String] = await Db.handle(Db.query("app", "user", 7), fake)
  println(users)
  let added = await Db.handle(Db.execute("app", "add_user", "Bob"), fake)
  match added {
    Err(message) => println(db.describe(db.classify(message))),
    Ok(n) => println(n),
  }
}`,
      output: `Ok([User { id: 7, name: Ada }])\nconstraint: SQLSTATE 23505`,
      runnable: false,
    },
  ],
  process: [
    {
      title: '許可された外部コマンドの安全な実行（CLI 実行）',
      code: `import std.process

async fn main() -> Result[Unit, String] effects { Async, Process, Console } {
  let out = await process.checked("echo", ["hello"])?
  println(out.trim())
  Ok(())
}`,
      output: null,
      runnable: false,
    },
  ],
  columnar: [
    {
      title: 'Parquet / Arrow テーブルの読み書き（CLI 実行）',
      code: `import std.columnar

async fn main() -> Result[Unit, String] effects { Async, Process, Console } {
  let bridge = columnar.Bridge { python: "python3", script: "bridge.py" }
  let df = await columnar.read(bridge, "data.parquet")?
  println(df.rows)
  Ok(())
}`,
      output: null,
      runnable: false,
    },
  ],
  hdf5: [
    {
      title: 'HDF5 の一覧とデータセットの読み込み（ファイルの許可が必要）',
      code: `import std.hdf5

async fn main() -> Result[Unit, String] effects { Async, FileSystem, Console } {
  let file = await hdf5.inspect_file("run.h5")?
  println(file.dataset_paths())
  let x = await hdf5.read_dataset("run.h5", "/run/positions")?
  println((x.shape, x.values.len()))
  Ok(())
}`,
      output: null,
      runnable: false,
    },
    {
      title: 'HDF5 信号データの読み込み（CLI 実行）',
      code: `import std.hdf5

async fn main() -> Result[Unit, String] effects { Async, Process, Console } {
  let bridge = hdf5.Bridge { python: "python3", script: "hdf5_bridge.py" }
  let sig = (await hdf5.read(bridge, "sensor.h5"))?
  println(sig.values.len())
  Ok(())
}`,
      output: null,
      runnable: false,
    },
  ],
  html: [
    {
      title: 'HTML エスケープと安全なタグ生成',
      code: `import std.html

fn main() -> Result[Unit, String] effects { Console } {
  println(html.escape("<script>alert(1)</script>"))
  println(html.tag("a", [("href", "https://example.com")], "Shiki & Co.")?)
  Ok(())
}`,
      output: `&lt;script&gt;alert(1)&lt;/script&gt;\n<a href="https://example.com">Shiki &amp; Co.</a>`,
      runnable: true,
    },
  ],
  eventstore: [
    {
      title: 'イベント列からの純粋な射影構築（project）',
      code: `import std.eventstore

fn main() effects { Console } {
  let entries = [
    eventstore.Entry { position: 1, stream: "acct-1", version: 1, event: 100 },
    eventstore.Entry { position: 2, stream: "acct-1", version: 2, event: -30 },
  ]
  let balance = eventstore.project(0, entries, fn(acc: Int, delta: Int) { acc + delta })
  println(balance)
}`,
      output: `70`,
      runnable: true,
    },
  ],
  modbus: [
    {
      title: 'Modbus コイルのパック・アンパックとレジスタビット操作・CRC-16',
      code: `import std.modbus

fn main() -> Result[Unit, String] effects { Console } {
  let packed = modbus.pack_coils([true, false, true, true, false])
  let unpacked = modbus.unpack_coils(packed, 5)?
  let reg = modbus.reg_with_bit(0, 3, true)?
  let crc = modbus.crc16([1, 3, 0, 0, 0, 2])?
  println((unpacked, modbus.reg_bit(reg, 3)?, crc))
  Ok(())
}`,
      output: `([true, false, true, true, false], true, 3012)`,
      runnable: true,
    },
  ],
  mqtt: [
    {
      title: 'MQTT トピック検証・ワイルドカード照合・残余長 varint',
      code: `import std.mqtt

fn main() -> Result[Unit, String] effects { Console } {
  let m1 = mqtt.topic_matches("sensors/+/temp", "sensors/lab1/temp")?
  let m2 = mqtt.topic_matches("sensors/#", "sensors/lab1/hum/raw")?
  let enc = mqtt.encode_remaining_length(321)?
  let dec = mqtt.decode_remaining_length(enc, 0)?
  println((m1, m2, enc, dec))
  Ok(())
}`,
      output: `(true, true, [193, 2], (321, 2))`,
      runnable: true,
    },
  ],
  opcua: [
    {
      title: 'OPC UA ステータスコードと NodeId / Variant の構築',
      code: `import std.opcua

fn main() effects { Console } {
  let node = opcua.NodeId.StringId(2, "Reactor.Temp")
  let dv = opcua.DataValue {
    value: Some(opcua.Variant.Double(373.15)),
    status: opcua.StatusCode { code: opcua.status_good() },
    source_timestamp: None,
    server_timestamp: None,
  }
  println((node, dv.status.code, opcua.security_policy_none()))
}`,
      output: `(StringId(2, "Reactor.Temp"), 0, "http://opcfoundation.org/UA/SecurityPolicy#None")`,
      runnable: true,
    },
  ],
  scpi: [
    {
      title: 'SCPI 機器応答（*IDN?・電圧・エラー応答）の安全なパース',
      code: `import std.scpi

fn main() -> Result[Unit, String] effects { Console } {
  let idn = scpi.parse_identity("Keysight,34461A,MY123456,A.02.17")?
  let v = scpi.parse_voltage("3.302E+00")?
  let err = scpi.parse_error("0,\\"No error\\"")?
  println((idn.manufacturer, idn.model, v, err.code))
  Ok(())
}`,
      output: `("Keysight", "34461A", 3.302 Volt, 0)`,
      runnable: true,
    },
  ],
  ui: [
    {
      title: 'Notebook ウィジェットとリッチ表出力（shiki run では既定値）',
      code: `import std.ui

fn main() -> Result[Unit, String] effects { Console } {
  let step = ui.slider("反復回数", 1, 100, 25)
  let mode = ui.select("手法", ["fast", "exact"], "exact")
  let md = ui.markdown("# 結果: " + mode)
  println((step, mode, md.is_ok()))
  Ok(())
}`,
      output: `(25, "exact", true)`,
      runnable: true,
    },
  ],
}
