// Target & execution environment support matrix for Shiki's standard library
// and built-in types. Grounded directly in:
//   - crates/shiki-interpreter/src/backend.rs (native / wasm / runtime_features / lower_library)
//   - crates/shiki-interpreter/src/standard.rs (runtime feature mapping & wasm crypto guard)
//   - compiler/core_js.shiki and crates/shiki-cli/src/backend/javascript/ (JS / TS routes)
//   - compiler/component.shiki and crates/shiki-cli/src/interop/wasm.rs (typed Wasm libraries)
//   - crates/shiki-syntax/std/*.shiki (transitive imports and host/builtin calls)

export const TARGET_COLUMNS = [
  {
    id: 'interpreter',
    label: { ja: 'インタプリタ', en: 'Interpreter' },
    short: { ja: 'Interp', en: 'Interp' },
    flag: 'shiki run',
  },
  {
    id: 'native',
    label: { ja: 'ネイティブ', en: 'Native' },
    short: { ja: 'Native', en: 'Native' },
    flag: '--target native',
  },
  {
    id: 'wasm',
    label: { ja: 'WASM (WASI P1)', en: 'WASM (WASI P1)' },
    short: { ja: 'WASM', en: 'WASM' },
    flag: '--target wasm',
  },
  {
    id: 'wasip2',
    label: { ja: 'WASI 0.2 コンポーネント', en: 'WASI 0.2 component' },
    short: { ja: 'WASI P2', en: 'WASI P2' },
    flag: '--target wasip2',
  },
  {
    id: 'wasm_gc',
    label: { ja: 'Wasm-GC', en: 'Wasm-GC' },
    short: { ja: 'Wasm-GC', en: 'Wasm-GC' },
    flag: '--target wasm-gc',
  },
  {
    id: 'js',
    label: { ja: 'JS / TS', en: 'JS / TS' },
    short: { ja: 'JS/TS', en: 'JS/TS' },
    flag: '--target js',
  },
  {
    id: 'playground',
    label: { ja: 'Playground', en: 'Playground' },
    short: { ja: 'Play', en: 'Play' },
    flag: 'Browser Wasm',
  },
  {
    id: 'browser',
    label: { ja: 'Browser / Component', en: 'Browser / Component' },
    short: { ja: 'Lib/Wasm', en: 'Lib/Wasm' },
    flag: '--target browser|component',
  },
]

const WASM_GC_NO = {
  status: 'no',
  ja: '未対応（Wasm-GC にホスト操作か provider がありません）',
  en: 'Unsupported (no host operation or provider on Wasm-GC)',
}

const NO_CARGO_LIB = (feat) => ({
  status: 'no',
  ja: `未対応（Wasm ライブラリに ${feat} プロバイダはありません）`,
  en: `Unsupported (Wasm libraries have no ${feat} provider)`,
})

function full(ja, en) {
  return { status: 'full', ja, en }
}
function partial(ja, en) {
  return { status: 'partial', ja, en }
}
function no(ja, en) {
  return { status: 'no', ja, en }
}

// Only an absent target can inherit a Core default (ADR 0447).
const outside = (ja, en) => ({ status: 'out_of_scope', ja, en })
const FFI = {
  ...partial('success などの値操作に対応。C ABI 呼び出しは対象外', 'Value helpers such as success work. C ABI calls are out of scope.'),
  operations: { success: 'full', 'extern "C"': 'out_of_scope' },
}
const PROCESS = outside('対象外（OS プロセスの起動）', 'Out of scope (OS processes)')
const SQL_HELPERS = {
  ...partial('first_row・exact_one に対応。実 DB 接続は対象外', 'first_row and exact_one are available. Live database access is out of scope.'),
  operations: { first_row: 'full', exact_one: 'full', query_int: 'out_of_scope' },
}
const SYNC = full('協調実行で Channel・Mutex・Semaphore・Atomic に対応', 'Cooperative Channel, Mutex, Semaphore and Atomic operations')
function buffered(operations) {
  return {
    ...partial('一括処理に対応。ストリームは未対応', 'Buffered operations only. Streaming is unsupported.'),
    operations,
  }
}
const SYS_HELPERS = partial('signal_number と exit_status のみ。OS シグナル操作は対象外', 'Only signal_number and exit_status. OS signal handling is out of scope.')
const WASI_UUID = {
  ...full('uuid.v4 には random: true が必要', 'uuid.v4 requires a random: true grant.'),
  operations: { v4: 'full' },
}
const GC_ENTROPY = full('OS 乱数には shiki:entropy の許可が必要。CLI では random: true を指定', 'OS randomness requires shiki:entropy. Grant random: true in the CLI policy.')
const WASI_EXPORT = partial(
  'SVG・PDF・EPS・PNG をメモリ上で生成。ファイル保存には書き込み権限が必要',
  'Encode SVG, PDF, EPS and PNG in memory. Saving files requires a write grant.',
)
const WASM_PLOT = {
  ...partial('coordinates() による単位変換と plot.show に対応。Plot.paper は SHK-B001', 'Supports unit conversion with coordinates() and plot.show. Plot.paper reports SHK-B001.'),
  operations: { coordinates: 'full', show: 'full', paper: 'no' },
}
// #1040. Raster.* needs a host codec, and Cnn.batch has no Wasm lowering.
const WASM_IMAGE = partial(
  'PNG・JPEG の読み書き、画素の演算、5 形式の切り出し・反転・回転、タイル分割、Gray16 PNG、WebP・GIF の読み書きに対応。AVIF はヘッダーの確認のみ。CNN へ渡す nchw は SHK-B001',
  'PNG and JPEG codecs, pixel operations, crop, flip and rotate in 5 formats, tiling, Gray16 PNG, and WebP and GIF codecs. AVIF headers only. nchw batches for CNNs report SHK-B001.',
)
const JS_IMAGE = {
  ...partial(
    'from_bytes で作る 5 形式の画像の切り出し・反転・回転、タイル分割、decode_exact・png_exact（Gray16 を含む）、WebP・GIF の読み書き、AVIF ヘッダーの確認に対応。decode_format・encode_format に JPEG を指定すると実行時に Err。rgb・decode・png・jpeg・resize・gray・convolve と CNN 用の変換は SHK-B001',
    'Images from from_bytes: crop, flip and rotate in 5 formats, tiling, decode_exact and png_exact (including Gray16), WebP and GIF codecs, and AVIF headers. decode_format and encode_format return Err for JPEG at run time. rgb, decode, png, jpeg, resize, gray, convolve and CNN batches report SHK-B001.',
  ),
  operations: { crop: 'full', map_tiles: 'full', decode_exact: 'full', png_exact: 'full', decode: 'no', jpeg: 'no' },
}
const JS_NUMPY = {
  ...partial('配列の演算、軸の選択、行列積、連立方程式に対応。from_image と to_image は SHK-B001', 'Array operations, axis selection, matrix products and solves. from_image and to_image report SHK-B001.'),
  operations: { from_image: 'no', to_image: 'no' },
}
const JS_RANDOM_ID = full('Random.bytes による生成には random: true が必要', 'Generation with Random.bytes requires a random: true grant.')
const WASI_SYS = {
  ...partial('Sys.platform と一時ファイルに対応。Sys.cwd とシグナルは対象外', 'Sys.platform and temp files are available. Sys.cwd and signals are out of scope.'),
  operations: { platform: 'full', cwd: 'out_of_scope', listen_signals: 'out_of_scope' },
}
const FRAMES = partial('フレーム操作とモックに対応。実通信は対象外', 'Frame helpers and mocks. Live protocol traffic is out of scope.')
const ADDRESS = partial('アドレス処理に対応。SMTP 送信は対象外', 'Address helpers are available. SMTP delivery is out of scope.')
const EIS_POINT = partial('point に対応。Eis.fit は対象外', 'Supports point. Eis.fit is out of scope.')

/** Pure Shiki module with zero Cargo runtime features and zero host effects. */
function purePortable(extra = {}) {
  return {
    interpreter: full('完全対応（純粋モジュール）', 'Full support (pure module)'),
    native: full('完全対応（追加依存なし・直接/ランタイム経路）', 'Full support (no Cargo features needed)'),
    js: full('完全対応（ESM / TypeScript 型生成対応）', 'Full support (ESM & TypeScript bindings)'),
    playground: full('完全対応（ブラウザ Playground で実行可能）', 'Full support (runs in browser Playground)'),
    browser: partial('一部対応（ホスト呼び出しのない Core と WIT 境界型）', 'Partial (freestanding Core and WIT boundary types)'),
    ...extra,
  }
}

/** Bundled pure-Rust builtin (no Cargo feature: Linear/Cnn/Eis/Random/Digest/Ai). */
function bundledPortable(extra = {}) {
  return {
    interpreter: full('完全対応（組み込み純粋 Rust 実装）', 'Full support (bundled pure-Rust runtime)'),
    native: full('完全対応', 'Full support'),
    js: full('完全対応（JS ランタイムに同梱）', 'Full support (bundled in JS runtime)'),
    playground: full('完全対応（Playground で実行可能）', 'Full support (runs in Playground)'),
    browser: no('未対応（組み込み Rust ランタイムが必要）', 'Unsupported (requires the bundled Rust runtime)'),
    ...extra,
  }
}

/** Module requiring Cargo runtime feature(s) (e.g. binary, pattern, calendar, exact, compress, plot, raster, safetensors). */
function cargoFeatureModule(feat, extra = {}) {
  return {
    interpreter: full('完全対応', 'Full support'),
    native: full(`完全対応（同梱: ${feat}）`, `Full support (bundled: ${feat})`),
    js: full('完全対応（JS ランタイムモジュールに実装）', 'Full support (implemented in JS runtime)'),
    playground: full('完全対応（ブラウザ Playground で実行可能）', 'Full support (runs in browser Playground)'),
    browser: NO_CARGO_LIB(feat),
    ...extra,
  }
}

/** std.compress and std.archive: the streaming functions (ADR 0382) need the interpreter, bundled or not, or Native Core. */
function streams(operations) {
  const supported = buffered(operations)
  return {
    native: full('完全対応（ストリームは --pipeline core。--pipeline legacy ではファイルを使うプログラムのみ。Windows の Native Core でもファイルを使うストリームに対応・同梱: binary, compress）', 'Full support (streams with --pipeline core, or with --pipeline legacy in programs that use files; Native Core on Windows supports file-backed streams; bundled: binary, compress)'),
    wasm: supported, wasip2: supported, wasm_gc: supported,
    playground: partial('一部対応（一括処理のみ。ストリームは未実装）', 'Partial (buffered functions only, no streams)'),
  }
}

/** Scientific/data module combining in-memory codecs (Cargo compress/sciformat + files) with file helpers. */
function sciFormatModule(feat = 'compress, files', extra = {}) {
  return {
    interpreter: full('完全対応（メモリ内デコード/エンコード・ファイル入出力は --policy 要）', 'Full support (in-memory codecs; file I/O requires --policy)'),
    native: full(`完全対応（ファイル入出力は --policy・同梱: ${feat}）`, `Full support (file I/O needs --policy; bundled: ${feat})`),
    wasm: partial('一部対応（WASI P1 はメモリ内デコード/エンコードのみ。P1 のファイル I/O は --policy で使えるが、これらのコーデックと同じプログラムでは使えない）', 'Partial (WASI P1: in-memory codecs only. P1 file I/O works with --policy, but not in one program with these codecs)'),
    js: no('未対応（SciFormat 組み込みは JS ターゲット未実装）', 'Unsupported (SciFormat builtins are not lowered to JS)'),
    playground: partial('一部対応（メモリ内デコード/エンコードのみ・ホスト FS なし）', 'Partial (in-memory codecs only; no host filesystem)'),
    browser: NO_CARGO_LIB(feat),
    ...extra,
  }
}

/** Host-effect module backed strictly by the CLI native interpreter + --policy. */
function cliOnlyModule(reasonJa, reasonEn, extra = {}) {
  return {
    interpreter: full(`完全対応（${reasonJa}）`, `Full support (${reasonEn})`),
    native: no(`未対応（${reasonJa} は CLI インタプリタ専用）`, `Unsupported (${reasonEn} is CLI interpreter only)`),
    wasm: no('未対応（ホスト I/O・外部接続は WASI 非対応）', 'Unsupported (host I/O & network unavailable in WASI)'),
    js: no('未対応（JS ターゲットでは利用不可）', 'Unsupported on the JS target'),
    playground: no('未対応（ブラウザ Playground にはホスト権限なし）', 'Unsupported (no host capabilities in Playground)'),
    browser: no('未対応（ブラウザ/コンポーネントライブラリでは利用不可）', 'Unsupported (unavailable in browser/component exports)'),
    ...extra,
  }
}

/** Industrial protocol module: pure frame codecs + mocks work, real TCP/Serial I/O is CLI-only (uses Cargo binary + files). */
function protocolModule(proto) {
  return {
    wasm: FRAMES, wasip2: FRAMES, wasm_gc: FRAMES,
    interpreter: full(`完全対応（純粋コーデック＋モック、実 TCP/シリアル通信は --policy 要）`, `Full support (pure codecs + mocks; live TCP/Serial requires --policy)`),
    native: partial(`一部対応（純粋フレーム構築・モックのみ。実 TCP/シリアルは CLI 専用・同梱: binary, files）`, `Partial (pure frame codecs & mocks only; live TCP/Serial is CLI-only; bundled: binary, files)`),
    js: partial(`一部対応（純粋フレーム構築・モックのみ。実 TCP/シリアル通信は非対応）`, `Partial (pure frame codecs & mocks only; live TCP/Serial unsupported)`),
    playground: partial(`一部対応（純粋フレーム構築・モックのみ動作）`, `Partial (pure frame codecs & mocks work in Playground)`),
    browser: NO_CARGO_LIB('binary, files'),
  }
}

// ADR 0456. Both WASI command worlds link the Rust science provider.
const DENSE = full('密行列の連立方程式、最小二乗法、SVD、固有値分解に対応', 'Dense solves, least squares, SVD and eigendecomposition.')
const SOLVES = full('密行列の連立方程式と最小二乗法に対応', 'Dense linear solves and least squares.')
const GC_DENSE = full('密行列の計算には shiki:science の許可が必要', 'Dense linear algebra requires shiki:science.')
const ITERATIVE = partial('CSR・COO、帯行列、CG、BiCGSTAB に対応', 'Supports CSR, COO, banded systems, CG and BiCGSTAB.')
const GRID = partial('ラプラシアン、反復法による Poisson 方程式の解法と拡散の時間発展に対応', 'Laplacians, iterative Poisson solves and diffusion time stepping.')
const WEIGHTS = partial('メモリ上の F32・F64 と許可されたファイルの読み込みに対応。型付き CNN 保存は未対応', 'Loads F32 and F64 weights from memory or granted files. Typed CNN checkpoints are unsupported.')

// Per-module target overrides.
// Modules not listed in OVERRIDES fall back to purePortable() ONLY if verified pure.
const MODULE_OVERRIDES = {
  // ---- Bundled pure-Rust scientific / PRNG modules (NO Cargo features) ----
  random: bundledPortable({
    wasm_gc: GC_ENTROPY,
    native: full('Windows を含め、Random.bytes には random: true が必要', 'Random.bytes requires a random: true grant, including on Windows.'),
    js: full('シード付き乱数に対応。Random.bytes には Web Crypto と random: true が必要', 'Seeded draws work without a grant. Random.bytes requires Web Crypto and random: true.'),
    interpreter: full('完全対応（純粋 PRNG。暗号学的乱数 Random.bytes は別途 entropy 機能・--policy random:true 要）', 'Full support (pure PRNG; cryptographic Random.bytes separately uses entropy feature + policy random:true)'),
  }),
  retry: bundledPortable(),
  stats: bundledPortable(),
  test: bundledPortable(),
  uncertain: bundledPortable(),
  optimize: bundledPortable(),
  linalg: bundledPortable({
    wasm: DENSE, wasip2: DENSE, wasm_gc: GC_DENSE,
    js: full('完全対応（Linear.svd / Linear.eig は JS linalg.mjs で実装。eigh / eigh_complex 系は全ターゲット共通の Shiki 実装）', 'Full support (Linear.svd / Linear.eig implemented in JS linalg.mjs; eigh / eigh_complex and their eigenvalue-only forms are the same Shiki code on every target)'),
  }),
  numpy: bundledPortable({
    wasm: SOLVES, wasip2: SOLVES, wasm_gc: GC_DENSE,
    js: JS_NUMPY,
  }),
  interp: bundledPortable(),
  polynomial: bundledPortable(),
  control: bundledPortable(),
  gp: bundledPortable(),
  learn: bundledPortable(),
  sparse: bundledPortable({
    wasm: ITERATIVE, wasip2: ITERATIVE,
    wasm_gc: partial('shiki:science で CSR・COO、帯行列、CG、BiCGSTAB に対応。疎行列の直接分解は未対応', 'shiki:science supports CSR, COO, banded systems, CG and BiCGSTAB. Sparse direct factorization is unsupported.'),
    js: {
      ...partial('CSR・行列ベクトル積・帯行列・反復法に対応。疎 LU・Cholesky は未対応', 'CSR, matrix-vector products, banded and iterative solvers. No sparse LU or Cholesky.'),
      operations: { mul: 'full', cholesky: 'no', lu: 'no' },
    },
  }),
  pde: bundledPortable({
    wasm: GRID, wasip2: GRID,
    wasm_gc: partial('shiki:science でラプラシアン、拡散と反復解法に対応。平均ゼロの直接解法は未対応', 'shiki:science supports Laplacians, diffusion and iterative solves. The direct mean-zero solver is unsupported.'),
    js: no('未対応（Linear.evolve / laplacian / mean_zero_* は JS 未実装）', 'Unsupported (Linear.evolve / laplacian / mean_zero_* not lowered to JS)'),
  }),
  eis: bundledPortable({
    wasm: EIS_POINT, wasip2: EIS_POINT, wasm_gc: EIS_POINT,
    js: no('未対応（Eis.impedance / Eis.fit は JS 未実装）', 'Unsupported (Eis.impedance / Eis.fit not lowered to JS)'),
  }),
  nn: bundledPortable({
    js: no('未対応（Cnn.* 学習・推論組み込みは JS 未実装）', 'Unsupported (Cnn.* training/forward builtins not lowered to JS)'),
  }),
  ml: bundledPortable({
    js: partial('一部対応（回帰・指標は動作。fit_classifier は Cnn.softmax_fit を使うため JS 未対応）', 'Partial (regression & metrics work; fit_classifier uses Cnn.softmax_fit which is unsupported on JS)'),
  }),
  ai: bundledPortable({
    js: partial('量子化と logits に対応。multi_head の実行には --webgpu が必要', 'Quantization and logits supported. Use --webgpu for multi_head.'),
    wasm_gc: partial('--webgpu で multi_head・logits・INT8 推論に対応', 'Use --webgpu for multi_head, logits and INT8 inference.'),
  }),
  // WebFormat is std.webformat, one Shiki implementation for every target (ADR 0291).
  url: purePortable(),
  webformat: purePortable({
    interpreter: full('完全対応（Shiki 実装。`WebFormat.*` は暗黙に import）', 'Full support (Shiki implementation; `WebFormat.*` imports it implicitly)'),
  }),
  // Only the eight normalization functions need a provider (ADR 0385).
  text: purePortable({
    interpreter: full('完全対応（正規化の表は Unicode 18.0.0）', 'Full support (normalization uses Unicode 18.0.0 tables)'),
    native: full('完全対応（正規化は同梱の unicode プロバイダ・Unicode 18.0.0）', 'Full support (normalization uses the bundled unicode provider, Unicode 18.0.0)'),
    wasm: full('完全対応（正規化を呼ぶ場合だけプロバイダを同梱・Unicode 18.0.0）', 'Full support (bundles the provider only for programs that normalize; Unicode 18.0.0)'),
    js: full('完全対応（正規化は実行環境の Unicode の版に従い、新しい文字の結果が異なる場合あり）', 'Full support (normalization follows the Unicode version of the JS runtime, so newer characters can differ)'),
    wasm_gc: full('正規化は shiki:unicode を使い、JavaScript と同じく実行環境の Unicode 版に従います', 'Normalization uses shiki:unicode and follows the runtime Unicode version, as in JavaScript.'),
    playground: full('完全対応（正規化の表は Unicode 18.0.0）', 'Full support (normalization uses Unicode 18.0.0 tables)'),
    browser: partial('一部対応（ホスト呼び出しのない Core と WIT 境界型。正規化は非対応）', 'Partial (freestanding Core and WIT boundary types; no normalization)'),
  }),
  // Ident is std.ident, Shiki with no Cargo feature; uuid_name hashes with Digest.
  ident: purePortable({
    interpreter: full('完全対応（Shiki 実装。`Ident.*` は暗黙に import）', 'Full support (Shiki implementation; `Ident.*` imports it implicitly)'),
  }),

  // Numerical fixtures exercised by the WasmGC runner (ADR 0345).
  special: purePortable({ wasm_gc: full('特殊関数に対応', 'Supports special functions') }),
  fft: purePortable({ wasm_gc: full('実数・複素数の変換と NDArray の 2 次元・3 次元 FFT に対応', 'Supports real and complex transforms, and 2D and 3D FFTs of an NDArray') }),
  integrate: purePortable({ wasm_gc: full('数値積分に対応', 'Supports numerical quadrature') }),
  autodiff: purePortable({ wasm_gc: full('前進モード自動微分に対応', 'Supports forward-mode differentiation') }),

  // ---- Pure modules with special notes ----
  dsp: purePortable({
    js: partial('一部対応（フィルタ・窓・畳み込み等は動作。配列の rfft/FFT メソッドは JS 未実装）', 'Partial (filters, windows & convolution work; array rfft/FFT methods unsupported on JS)'),
  }),
  sync: purePortable({
    wasm: SYNC, wasip2: SYNC, wasm_gc: SYNC,
    js: full('完全対応（Channel・Mutex・Semaphore・Atomic すべて単一スレッド JS ランタイムで動作）', 'Full support (Channel, Mutex, Semaphore & Atomic all work on the JS runtime)'),
  }),
  db: purePortable({
    interpreter: full('完全対応（std.db 自体は純粋エラー分類・行検査ヘルパー。Db.* ホスト操作は --policy 要）', 'Full support (std.db itself is pure error/row helpers; Db.* host builtins require --policy)'),
    native: full('完全対応（純粋ヘルパーは利用可。実 DB 接続の Db.* ホスト操作は CLI インタプリタ専用）', 'Full support (pure helpers work; live Db.* host operations are CLI interpreter only)'),
    wasm: full('完全対応（純粋ヘルパーは利用可。Db.* ホスト操作は CLI 専用）', 'Full support (pure helpers work; Db.* host operations are CLI-only)'),
    js: full('完全対応（純粋ヘルパーは利用可。Db.* ホスト操作は CLI 専用）', 'Full support (pure helpers work; Db.* host operations are CLI-only)'),
    playground: full('完全対応（純粋ヘルパーは利用可。Db.* ホスト操作は CLI 専用）', 'Full support (pure helpers work; Db.* host operations are CLI-only)'),
    browser: full('完全対応（純粋ヘルパーはライブラリ出力可。Db.* ホスト操作は CLI 専用）', 'Full support (pure helpers exportable; Db.* host operations are CLI-only)'),
  }),

  // ---- Cargo runtime-feature modules (binary, pattern, calendar, exact, compress, plot, raster, safetensors, entropy) ----
  bytes: cargoFeatureModule('binary'),
  hash: cargoFeatureModule('binary'),
  binary: cargoFeatureModule('binary'),
  msgpack: cargoFeatureModule('binary'),
  protobuf: cargoFeatureModule('binary'),
  cache: cargoFeatureModule('binary'),
  ui: cargoFeatureModule('binary'),
  audio: cargoFeatureModule('binary', {
    js: partial('一部対応（WAV / PCM エンコード・デコードは動作。rfft を使うスペクトル解析は JS 未実装）', 'Partial (WAV/PCM encode & decode work; rfft-based spectral analysis unsupported on JS)'),
  }),
  // WebFormat is std.webformat, which JS runs like every target (ADR 0291).
  http: cargoFeatureModule('binary', {
    js: full('リクエストとレスポンスの操作に対応。Node.js での Http.request は std.web を参照', 'Request and response helpers. See std.web for Http.request on Node.js.'),
    wasm: partial('Request・Response・ヘッダーに対応。HTTP ハンドラーは WASI P2 のみ', 'Request, Response and headers. HTTP handlers require WASI P2.'),
  }),
  otp: cargoFeatureModule('binary'),
  uuid: cargoFeatureModule('binary', {
    native: full('Windows を含め、uuid.v4 には random: true が必要', 'uuid.v4 requires a random: true grant, including on Windows.'),
    wasm: WASI_UUID, wasip2: WASI_UUID,
    wasm_gc: { ...GC_ENTROPY, operations: { v4: 'full' } },
    js: {
      ...full('parse・bytes・from_bytes・v7 に対応。v4 には Web Crypto と random: true が必要', 'Supports parse, bytes, from_bytes and v7. v4 requires Web Crypto and random: true.'),
      operations: { parse: 'full', bytes: 'full', from_bytes: 'full', v7: 'full', v4: 'full' },
    },
  }),
  compress: cargoFeatureModule('binary, compress', {
    ...streams({ gzip_text: 'full', gzip_reader: 'no' }),
    js: {
      ...partial('gzip・zlib・deflate の一括処理に対応。ストリームは未対応。zstd は SHK-B001', 'Buffered gzip, zlib and deflate. No streams. zstd reports SHK-B001.'),
      operations: { gzip_compress: 'full', gzip_reader: 'no', zstd_compress: 'no', zstd_decompress: 'no' },
    },
  }),
  archive: cargoFeatureModule('binary, compress', {
    ...streams({ default_extract_options: 'full', tar_writer: 'no' }),
    js: partial('tar と gzip の一括処理に対応。ストリームは未対応', 'Buffered tar and gzip. Streaming is unsupported.'),
  }),
  regex: cargoFeatureModule('pattern'),
  exact: cargoFeatureModule('exact'),
  time: cargoFeatureModule('calendar'),
  cron: cargoFeatureModule('calendar'),
  i18n: cargoFeatureModule('calendar'),
  signal: cargoFeatureModule('calendar'),
  plot: cargoFeatureModule('plot', {
    js: partial('Scene の構築と SVG 出力に対応', 'Scene construction and SVG output are supported.'),
    wasm: WASM_PLOT, wasip2: WASM_PLOT, wasm_gc: WASM_PLOT,
  }),
  'plot.export': purePortable({
    js: partial('形式の選択に対応。バイナリ出力はホスト機能に依存します。', 'Format selection works. Binary output requires host codecs.'),
    native: full('Native Core で SVG・PDF・EPS・PNG 出力に対応', 'Native Core encodes SVG, PDF, EPS and PNG.'),
    wasm: WASI_EXPORT, wasip2: WASI_EXPORT,
    wasm_gc: partial('メモリ上で出力。ファイル保存は対象外。フォント埋め込み時の圧縮結果はホストに依存', 'In-memory export only. Compressed bytes for embedded fonts can vary by host.'),
  }),
  xps: cargoFeatureModule('plot', {
    js: partial('一部対応（ピークフィッティング・バックグラウンド除去は動作。Plot 描画は JS 未実装）', 'Partial (peak fitting & background subtraction work; Plot rendering unsupported on JS)'),
  }),
  image: cargoFeatureModule('raster', {
    js: JS_IMAGE,
    wasm: WASM_IMAGE, wasip2: WASM_IMAGE, wasm_gc: WASM_IMAGE,
  }),
  safetensors: cargoFeatureModule('safetensors', {
    wasm: WEIGHTS, wasip2: WEIGHTS,
    wasm_gc: partial('shiki:science でメモリ上の F32・F64 と生の CNN パラメーターに対応。ファイルと型付きチェックポイントは未対応', 'shiki:science supports in-memory F32 and F64 weights and raw CNN parameters. Files and typed checkpoints are unsupported.'),
    js: no('未対応（Safetensors.* / Cnn.* 組み込みは JS ターゲット未実装）', 'Unsupported (Safetensors.* / Cnn.* builtins are not lowered to JS)'),
  }),
  nanoid: cargoFeatureModule('entropy', {
    wasm_gc: GC_ENTROPY,
    interpreter: full('完全対応（Random.bytes を使う生成は --policy random:true 要）', 'Full support (Random.bytes generation requires policy random:true)'),
    native: full('完全対応（--policy random:true・同梱: entropy）', 'Full support (policy random:true; bundled: entropy)'),
    wasm: full('完全対応（WASI・--policy random:true・同梱: entropy）', 'Full support (WASI; policy random:true; bundled: entropy)'),
    js: JS_RANDOM_ID,
    playground: partial('一部対応（決定論的ヘルパーのみ。OS 乱数生成は非対応）', 'Partial (deterministic helpers only; OS entropy unavailable)'),
  }),
  ulid: cargoFeatureModule('entropy', {
    wasm_gc: full('生成には shiki:entropy と時計の許可が必要。CLI では random: true と clock: true を指定', 'Generation requires shiki:entropy and clock access. Grant random: true and clock: true in the CLI policy.'),
    interpreter: full('完全対応（生成は --policy random:true 要、parse/format は純粋）', 'Full support (generation requires policy random:true; parse/format are pure)'),
    native: full('完全対応（--policy random:true・同梱: entropy）', 'Full support (policy random:true; bundled: entropy)'),
    wasm: full('完全対応（WASI・--policy random:true・同梱: entropy）', 'Full support (WASI; policy random:true; bundled: entropy)'),
    js: JS_RANDOM_ID,
    playground: partial('一部対応（parse / 単調増加生成ヘルパーは動作）', 'Partial (parse & monotonic helpers work)'),
  }),

  // ---- Crypto family (standard.rs:575-581 rejects Playground; JS has crypto.mjs!) ----
  crypto: {
    wasip2: full('同梱の暗号プロバイダ。乱数生成には random 権限が必要', 'Bundled crypto provider. Random generation requires a random grant.'),
    interpreter: full('完全対応（Random.bytes を使う鍵・ノンス生成は --policy random:true 要）', 'Full support (key/nonce generation via Random.bytes requires policy random:true)'),
    native: full('完全対応（同梱: crypto）', 'Full support (bundled: crypto)'),
    wasm: full('完全対応（同梱の暗号プロバイダ）', 'Full support (bundled crypto provider)'),
    wasm_gc: {
      ...full('暗号操作には shiki:crypto、鍵やノンスの乱数生成には shiki:entropy を使用', 'Uses shiki:crypto for cryptographic operations and shiki:entropy for random keys and nonces.'),
      operations: { aes256gcm_seal: 'full', 'Random.bytes': 'full' },
    },
    js: full('Node.js で RS256・ES256 の署名と検証を含む暗号操作に対応。Random.bytes には random: true が必要', 'Node.js supports crypto operations including RS256 and ES256 signing and verification. Random.bytes requires random: true.'),
    playground: no('未対応（ブラウザ WASM ビルドでは std.crypto は利用不可）', 'Unsupported (std.crypto is disabled in the browser WASM build)'),
    browser: NO_CARGO_LIB('crypto'),
  },
  jwt: {
    interpreter: full('完全対応', 'Full support'),
    native: full('完全対応（同梱: binary, crypto）', 'Full support (bundled: binary, crypto)'),
    wasm: full('完全対応（同梱の暗号プロバイダ）', 'Full support (bundled crypto provider)'),
    js: full('Node.js で HS256・Ed25519・RS256・ES256 の署名と検証に対応', 'Node.js supports HS256, Ed25519, RS256 and ES256 signing and verification.'),
    playground: no('未対応（std.crypto 依存のためブラウザ WASM ビルド非対応）', 'Unsupported (depends on std.crypto, disabled in Playground WASM)'),
    browser: NO_CARGO_LIB('binary, crypto'),
  },
  session: {
    interpreter: full('完全対応', 'Full support'),
    native: full('完全対応（同梱: binary, crypto）', 'Full support (bundled: binary, crypto)'),
    wasm: full('完全対応（同梱の暗号プロバイダ）', 'Full support (bundled crypto provider)'),
    js: full('完全対応（crypto.mjs + bytes.mjs で署名付きセッションが動作）', 'Full support (signed sessions work via crypto.mjs + bytes.mjs)'),
    playground: no('未対応（std.crypto 依存のためブラウザ WASM ビルド非対応）', 'Unsupported (depends on std.crypto, disabled in Playground WASM)'),
    browser: NO_CARGO_LIB('binary, crypto'),
  },

  // ---- CSV & Scientific binary formats (in-memory codecs + host files) ----
  csv: {
    interpreter: full('完全対応（メモリ内解析/生成＋ストリーム読み込みは --policy 要）', 'Full support (in-memory CSV + streaming file I/O with --policy)'),
    native: full('完全対応（ファイル操作は --policy・同梱: files）', 'Full support (file helpers need --policy & bundled: files)'),
    wasm: partial('一部対応（メモリ内 Csv.decode/encode のみ。ファイル I/O は非対応）', 'Partial (in-memory Csv.decode/encode only; file I/O unavailable)'),
    wasm_gc: partial('一部対応（メモリ内 Csv.decode/encode のみ）', 'Partial (in-memory Csv.decode/encode only)'),
    js: partial('一部対応（メモリ内 Csv.decode/encode のみ。Fs.csv / Fs.next_record は JS 未実装）', 'Partial (in-memory Csv.decode/encode only; Fs.csv / Fs.next_record not lowered to JS)'),
    playground: partial('一部対応（メモリ内 CSV 解析・生成のみ）', 'Partial (in-memory CSV parse & encode only)'),
    browser: NO_CARGO_LIB('files'),
  },
  parquet: sciFormatModule('compress, files', {
    js: {
      ...partial('一部対応（メモリ内の decode/encode は JS 全般で動作。read/write は Linux の Node.js と --policy の files 許可が必要で、macOS・Windows・ブラウザでは使えない。--pipeline core は未対応）', 'Partial (in-memory decode/encode work on every JS runtime; read/write need Node.js on Linux and a files grant in --policy, not macOS, Windows or browsers; no --pipeline core)'),
      operations: { decode: 'full', encode: 'full' },
    },
  }),
  tiff: sciFormatModule('compress, files'),
  netcdf: sciFormatModule('compress, files'),
  zarr: sciFormatModule('binary, compress, files'),

  // ---- Filesystem & Environment ----
  fs: {
    interpreter: full('完全対応（--policy の files 権限必須）', 'Full support (requires files grant in --policy)'),
    native: {
      ...full('Windows の Native Core はローカル NTFS で読み書きと一時ファイルに対応。ReFS は読み取り専用。要 --policy', 'Windows Native Core supports reads, writes and temporary entries on local NTFS. Local ReFS is read-only. Requires --policy.'),
      operations: { write_at: 'full' },
    },
    wasm: partial('一部対応（直接出力で許可したルートのみ。Fs.write_at は未実装）', 'Partial (granted roots on the direct backend; no Fs.write_at)'),
    wasm_gc: outside('対象外（ブラウザのローカルファイル操作）', 'Out of scope (local filesystem access)'),
    js: {
      ...partial('Linux の Node.js で /proc/self/fd を使い、Fs.exists、読み書き、置換、一覧、ディレクトリ作成に対応。macOS と Windows はファイル権限の付与を拒否', 'Node.js on Linux uses /proc/self/fd for Fs.exists, reads, writes, replacement, listing and directory creation. macOS and Windows reject file grants.'),
      operations: { exists: 'full', write_at: 'no' },
    },
    playground: no('未対応（ブラウザ Playground にはホスト FS なし）', 'Unsupported (no host filesystem in Playground)'),
    browser: NO_CARGO_LIB('files'),
  },
  env: {
    interpreter: full('完全対応（--policy の environment 権限必須）', 'Full support (requires environment grant in --policy)'),
    native: full('Windows を含め、environment で許可した名前の Env.get・Env.list に対応', 'Env.get and Env.list for names granted in environment, including on Windows.'),
    wasm: partial('一部対応（直接出力で許可した名前の Env.get）', 'Partial (Env.get for granted names on the direct backend)'),
    wasm_gc: WASM_GC_NO,
    js: full('Node.js の Env.get・Env.list は environment で許可した名前に対応', 'Node.js supports Env.get and Env.list for names granted in environment.'),
    playground: no('未対応（ブラウザ Playground に環境変数なし）', 'Unsupported (no host env vars in Playground)'),
    browser: NO_CARGO_LIB('environment'),
  },

  // ---- CLI / EventStore / Host-I/O modules ----
  cli: {
    interpreter: full('完全対応（型付き引数解析 cli.parse・補完・終了コード）', 'Full support (typed arg parsing cli.parse, completions, exit codes)'),
    native: partial('静的な cli.parse、行入力、標準エラー出力と終了コードに対応', 'Static cli.parse schemas, line input, stderr and exit codes.'),
    wasm: partial('コマンドの静的な cli.parse、標準入出力と終了コードに対応', 'Static cli.parse schemas, standard streams and exit codes.'),
    wasip2: partial('コマンドの静的な cli.parse には wasi:cli/exit@0.2.12 が必要。HTTP ハンドラーは対象外', 'Static cli.parse schemas require wasi:cli/exit@0.2.12. HTTP handlers have no cli.parse.'),
    wasm_gc: outside('Cli.args がないため cli.parse は SHK-B001', 'cli.parse reports SHK-B001 because Cli.args is unavailable.'),
    js: partial('Node.js コマンドで静的な cli.parse（--pipeline auto）、行入力、標準エラー出力と終了コードに対応', 'Node.js commands support static cli.parse schemas (--pipeline auto), line input, stderr and exit codes.'),
    playground: no('未対応', 'Unsupported'),
    browser: no('未対応', 'Unsupported'),
  },
  eventstore: {
    interpreter: full('完全対応（EventStore.* 永続化は --policy 要、project は純粋）', 'Full support (EventStore.* persistence requires --policy; project is pure)'),
    native: partial('一部対応（純粋投影関数 eventstore.project のみ。EventStore.* 永続化は CLI 専用）', 'Partial (pure eventstore.project works; EventStore.* persistence is CLI-only)'),
    wasm: partial('一部対応（eventstore.project のみ利用可）', 'Partial (pure eventstore.project only)'),
    wasm_gc: partial('project に対応。永続化は対象外', 'Supports project. Persistence is out of scope.'),
    js: partial('一部対応（eventstore.project のみ利用可）', 'Partial (pure eventstore.project only)'),
    playground: partial('一部対応（eventstore.project のみ利用可）', 'Partial (pure eventstore.project only)'),
    browser: partial('一部対応（eventstore.project のみライブラリ出力可）', 'Partial (pure eventstore.project exportable)'),
  },
  // `extern "C"` calls (ADR 0375).
  ffi: cliOnlyModule('C 関数の呼び出し (--policy c_functions)', 'C function calls (--policy c_functions)', {
    wasm: FFI, wasip2: FFI, wasm_gc: FFI, js: FFI,
    native: full('完全対応（64 ビット版。c_functions の許可が必須）', 'Full support (64-bit targets, requires a c_functions grant)'),
  }),
  sql: cliOnlyModule('SQLite / PostgreSQL (--policy databases)', 'SQLite / PostgreSQL (--policy databases)', {
    native: full('Native Core の SQL プロバイダ。接続先の許可が必要', 'Native Core SQL provider with granted database access'),
    wasm: SQL_HELPERS, wasip2: SQL_HELPERS, wasm_gc: SQL_HELPERS, js: SQL_HELPERS,
  }),
  net: cliOnlyModule('DNS / TCP / TLS / WebSocket (--policy network/dns)', 'DNS / TCP / TLS / WebSocket (--policy network/dns)', {
    native: full('Native Core のネットワークプロバイダ。接続先の許可が必要', 'Native Core network provider with granted destinations'),
    wasm: { status: 'impossible', ja: 'WASI P1 にはソケット接続 API がありません', en: 'WASI P1 has no socket connect API' },
    wasip2: {
      ...partial('コマンドとソケット対応ハンドラーで DNS、tcp_exchange、持続的な tcp_connect に対応。TLS ソケット・待ち受け・WebSocket は対象外', 'Commands and socket-enabled handlers support DNS, tcp_exchange and persistent tcp_connect streams. No TLS sockets, listeners or WebSockets.'),
      operations: { tcp_exchange: 'full', dns_resolve: 'full', tcp_connect: 'full', tcp_connect_tls: 'no', ws_connect: 'no' },
    },
  }),
  process: cliOnlyModule('外部プロセスの起動と監視 (--policy spawns/starts)', 'Subprocess spawning and monitoring (--policy spawns/starts)', {
    wasm: PROCESS, wasip2: PROCESS, wasm_gc: PROCESS,
    interpreter: full('完全対応（起動・監視・停止は --policy spawns/starts 要。start は Linux / macOS のみ）', 'Full support (requires --policy spawns/starts; start needs Linux or macOS)'),
    native: full('Linux・macOS の Native Core では spawns/starts 権限が必要。Windows の Process.* は SHK-B001', 'Native Core requires spawns/starts grants on Linux and macOS. Process.* reports SHK-B001 on Windows.'),
  }),
  io: cliOnlyModule('ストリーム I/O・標準入出力 (--policy files)', 'Streaming I/O & stdio (--policy files)', {
    native: full('完全対応（ファイルと標準入出力。read_at・seek・position を含む。--policy 必須）', 'Full support (files and stdio, including read_at, seek and position; requires --policy)'),
    wasm: partial('一部対応（直接出力のストリームのみ。read_at・seek・position は未実装）', 'Partial (streams on the direct backend; no read_at, seek or position)'),
    browser: NO_CARGO_LIB('binary, files'),
  }),
  sys: cliOnlyModule('システム情報・シグナル・一時ファイル (--policy system/signals/files)', 'System info, signals & temp files (--policy system/signals/files)', {
    native: partial('Windows でも許可した Sys.* のシステム情報に対応。Windows の Signal.* は SHK-B001', 'Granted Sys.* facts work on Windows too. Signal.* reports SHK-B001 on Windows.'),
    wasm: WASI_SYS, wasip2: WASI_SYS,
    wasm_gc: SYS_HELPERS, js: SYS_HELPERS,
    browser: NO_CARGO_LIB('files'),
  }),
  web: {
    interpreter: full('完全対応（HTTP/1.1・HTTP/2 サーバ/クライアント、本文ストリーミング・SSE、設定付きクライアント: リダイレクト・gzip 自動展開・Cookie・明示的プロキシ。HTTP/3 は http3 機能有効時のみ。--policy 要）', 'Full support (HTTP/1.1 & HTTP/2 servers/clients, streamed bodies & SSE, configurable client with redirects, gzip auto-decompress, cookies & explicit proxy; HTTP/3 behind the `http3` Cargo feature; requires --policy)'),
    native: full('完全対応（--pipeline core で単体実行ファイルに対応。HTTP/1.1・HTTP/2 の本文ストリーミング・SSE を含む。HTTP/3 は http3 機能有効時のみ。--policy 要。gzip 自動展開は同梱: compress）', 'Full support (standalone binary via --pipeline core, including streamed HTTP/1.1 and HTTP/2 bodies & SSE; HTTP/3 behind the `http3` Cargo feature; requires --policy; gzip auto-decompress bundles compress)'),
    wasm: { status: 'impossible', ja: 'WASI P1 には HTTP 通信機能がありません', en: 'Preview 1 has no HTTP transport.' },
    wasip2: partial('HTTP、https_hosts で許可した HTTPS、本文ストリーミング、SSE と受信ハンドラーに対応。IP 固定と待ち受けは対象外', 'HTTP, hostname HTTPS via https_hosts, streaming bodies, SSE and incoming handlers. No IP pinning or guest listeners.'),
    wasm_gc: WASM_GC_NO,
    js: {
      ...partial('Node.js で network の許可がある数値アドレスへの web.request（Http.request）に対応。Https.request は SHK-B001', 'Node.js supports web.request (Http.request) for numeric addresses granted in network. Https.request reports SHK-B001.'),
      operations: { request: 'full', https: 'no' },
    },
    playground: no('未対応（ブラウザ Playground にはホスト権限なし）', 'Unsupported (no host capabilities in Playground)'),
    browser: NO_CARGO_LIB('binary, compress, files'),
  },
  email: {
    interpreter: full('完全対応（MIME メッセージ構築は純粋、SMTP 送信は --policy smtp 要）', 'Full support (MIME builder is pure; SMTP delivery requires --policy smtp)'),
    native: partial('一部対応（純粋メッセージ構築のみ。SMTP 送信は CLI 専用・同梱: binary）', 'Partial (pure MIME builder only; SMTP delivery is CLI-only; bundled: binary)'),
    wasm: partial('一部対応（純粋メッセージ構築のみ・同梱: binary）', 'Partial (pure MIME builder only; bundled: binary)'),
    wasm_gc: ADDRESS, wasip2: ADDRESS,
    js: partial('一部対応（純粋メッセージ構築のみ。SMTP 送信は非対応）', 'Partial (pure MIME builder only; SMTP delivery unsupported)'),
    playground: partial('一部対応（純粋メッセージ構築のみ動作）', 'Partial (pure MIME builder works)'),
    browser: NO_CARGO_LIB('binary'),
  },
  columnar: cliOnlyModule('Parquet / Arrow / DuckDB 連携 (--policy files/spawns)', 'Parquet / Arrow / DuckDB bridge (--policy files/spawns)', {
    wasm: partial('メモリ内 Parquet 変換に対応', 'In-memory Parquet conversion'),
    browser: NO_CARGO_LIB('compress, files'),
  }),
  // Reading is a SciFormat codec. Only the h5py Bridge starts a process.
  hdf5: sciFormatModule('compress, calendar, files', {
    interpreter: full('完全対応（読み込みは Python 不要・ファイル入力は --policy。Bridge の書き込みは Python と spawns の許可が必要）', 'Full support (reading needs no Python; file input requires --policy; Bridge writes need Python and a spawns grant)'),
    native: partial('一部対応（読み込みは完全対応・ファイル入力は --policy。Bridge は Linux・macOS のみ・同梱: compress, calendar, files）', 'Partial (reading is fully supported; file input needs --policy; the Bridge needs Linux or macOS; bundled: compress, calendar, files)'),
  }),

  // ---- Industrial protocols (pure codecs + mocks vs live TCP/Serial) ----
  modbus: protocolModule('Modbus'),
  mqtt: protocolModule('MQTT'),
  opcua: protocolModule('OPC UA'),
  scpi: protocolModule('SCPI'),
}

// Direct commands have no bundled interpreter fallback. A module can
// use the operations that the Core emitter and its provider facades lower.
// These are defaults for missing direct-target cells only (ADR 0357, ADR 0447).
const CORE_FULL = new Set(`audio autodiff battery binary bytes cache
  bench collections color constants control cron crystal data db diag
  dsp exact expr fft fsm geo geometry gp graph hash html i18n ident ini
  integrate interp ip jwt learn markdown math mime msgpack order otp path polynomial
  prompt protobuf random regex schema semver serde session signal special
  spectroscopy template test text units url webformat xml`.split(/\s+/))
// These also need host operations, typed codecs or numerical providers.
const CORE_PARTIAL = new Set(`ai columnar csv http image log ml nanoid
  netcdf nn numeric optimize parquet plot retry stats tiff time ui
  ulid uncertain uuid vector xps zarr`.split(/\s+/))
const CORE = full('完全対応（Core として直接生成）', 'Full support (generated directly from Core)')
const CORE_SOME = partial(
  '一部対応（計算だけの関数。型付きの直列化、ホスト操作、数値計算 provider は対象外）',
  'Partial (compute-only functions, without typed codecs, host operations and numerical providers)',
)
const DIRECT_WASI = partial('一部対応（直接出力できる Core 演算）', 'Partial (directly supported Core operations)')
const COMMAND_MODULES = {
  http: partial('Request・Response・ヘッダーと HTTP ハンドラーに対応。本文ストリーミングと SSE は std.web を参照', 'Request, Response, headers and HTTP handlers. See std.web for body streaming and SSE.'),
  fs: partial('一部対応（許可したルートで読み取り・新規作成・一覧・移動・削除。write_at は未実装）', 'Partial (read, create, list, rename and remove under granted roots; no write_at)'),
  io: partial('一部対応（ファイルと標準入出力のストリーム。read_at・seek・position は未実装）', 'Partial (file and standard streams; no read_at, seek or position)'),
  env: partial('一部対応（許可した名前の Env.get）', 'Partial (Env.get for granted names)'),
}

export function moduleTargetSupport(slug) {
  const support = MODULE_OVERRIDES[slug] ?? purePortable()
  const core = CORE_FULL.has(slug) ? CORE : CORE_PARTIAL.has(slug) ? CORE_SOME : null
  const wasip2 = support.wasip2
    ?? COMMAND_MODULES[slug]
    ?? (support.wasm?.status === 'full' ? support.wasm : core)
    ?? (support.wasm?.status === 'no' ? support.wasm : DIRECT_WASI)
  // The two WASI targets share direct lowering unless a host service differs.
  const wasm = support.wasm ?? wasip2
  const wasm_gc = support.wasm_gc ?? core ?? WASM_GC_NO
  return { ...support, wasm, wasm_gc, wasip2 }
}

export function builtinTargetSupport(typeName) {
  if (typeName === 'EnumMap') {
    const total = full('データを持たない列挙型の全バリアントをキーにし、宣言順に走査', 'Maps every variant of a fieldless enum and iterates in declaration order.')
    return purePortable({
      native: total, wasm: total, wasip2: total, wasm_gc: total, js: total,
      browser: no('ブラウザ・コンポーネントライブラリでは EnumMap は未対応（SHK-B001）', 'Browser and component libraries reject EnumMap with SHK-B001.'),
    })
  }
  if (typeName === 'Soa') {
    const columns = full('共有 Core で列アクセス、行の更新と走査に対応', 'Shared Core supports column access, row updates and iteration.')
    return purePortable({
      native: columns, wasm: columns, wasip2: columns, wasm_gc: columns,
      js: full('Stage 2 の同期 JS は共有 Core、非同期 JS はホスト側で変換', 'Synchronous Stage 2 JS uses shared Core. Async JS uses the host backend.'),
    })
  }
  if (typeName === 'EnumSet') {
    const command = partial('宣言順で走査。所属判定には in の代わりに contains を使用', 'Iterates in declaration order. Use contains for membership. The in operator reports SHK-B001.')
    return purePortable({
      js: full('宣言順で走査。--pipeline auto でホスト側の JS 変換を使用', 'Iterates in declaration order via the host JS backend with --pipeline auto.'),
      native: full('宣言順で走査し、contains と in に対応', 'Iterates in declaration order and supports both contains and in.'),
      wasm: command, wasip2: command, wasm_gc: command,
    })
  }
  const support = builtinSupport(typeName)
  const wasm_gc = support.wasm_gc ?? (typeName === 'Cell' ? WASM_GC_NO : DIRECT_WASI)
  return { wasm: CORE, ...support, wasm_gc, wasip2: DIRECT_WASI }
}

function builtinSupport(typeName) {
  if (typeName === 'Tensor') {
    return {
      interpreter: full('完全対応（CPU / 自動微分対応）', 'Full support (CPU & autodiff)'),
      native: full('完全対応（BLAS / LLVM 最適化経路あり）', 'Full support (with optimized numeric kernels)'),
      wasm: full('完全対応（CPU WASI P1）', 'Full support (CPU WASI P1)'),
      wasm_gc: partial('CPU で基本演算・行列積・solve に対応。--webgpu で GPU 実行と自動微分に対応', 'Core operations, matmul and solve on the CPU. Use --webgpu for the GPU and autodiff.'),
      js: partial('基本演算・自動微分に対応。--webgpu で GPU 実行可。CNN・FFT などは対象外', 'Core tensor ops and autodiff, optionally with --webgpu. Excludes CNN and FFT.'),
      playground: full('完全対応（ブラウザ CPU Wasm で動作）', 'Full support (runs on browser CPU Wasm)'),
      browser: no('未対応（Tensor は WIT 境界型の対象外）', 'Unsupported (Tensor has no WIT representation)'),
    }
  }
  if (typeName === 'Cell') {
    return purePortable({
      interpreter: full('完全対応（State エフェクトで明示追跡）', 'Full support (tracked via State effect)'),
      native: full('完全対応（State エフェクト）', 'Full support (State effect)'),
      wasm: full('完全対応（State エフェクト）', 'Full support (State effect)'),
      js: full('完全対応（State エフェクト）', 'Full support (State effect)'),
      playground: full('完全対応（State エフェクト）', 'Full support (State effect)'),
      browser: no('未対応（State は公開不可）', 'Unsupported (cannot export the State effect)'),
    })
  }
  return purePortable()
}

export function statusSymbol(status) {
  if (status === 'full') return '✅'
  if (status === 'partial') return '⚠️'
  if (status === 'out_of_scope') return '—'
  if (status === 'impossible') return '∅'
  return '❌'
}

export function statusLabel(status, lang = 'ja') {
  if (status === 'out_of_scope') return lang === 'en' ? 'Out of scope' : '対象外'
  if (status === 'impossible') return lang === 'en' ? 'Impossible on this target' : '環境上不可能'
  if (lang === 'en') {
    if (status === 'full') return 'Supported'
    if (status === 'partial') return 'Partial'
    return 'Unsupported'
  }
  if (status === 'full') return '対応'
  if (status === 'partial') return '一部対応'
  return '未対応'
}
