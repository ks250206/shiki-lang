// The parser supplies the public API. Keep navigation, categories, and usage notes here.
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import edition from '../../specification/edition-2026.json' with { type: 'json' }
import { EXTRA_BUILTIN_METHODS } from './extra-builtins.mjs'
import { BUILTIN_CATEGORIES, BUILTIN_META, MODULE_EXAMPLES } from './std-examples.mjs'
import {
  BUILTIN_CATEGORIES_EN,
  BUILTIN_DESCRIPTIONS_EN,
  CATEGORIES_EN,
  EXAMPLE_TITLES_EN,
  MODULE_DESCRIPTIONS_EN,
  builtinMethodDoc,
  guideTitleEn,
} from './std-i18n.mjs'
import {
  TARGET_COLUMNS,
  builtinTargetSupport,
  moduleTargetSupport,
} from './target-support.mjs'

const __dirname = dirname(fileURLToPath(import.meta.url))
const DOCS_CONTENT_ROOT = [
  join(__dirname, 'content', 'docs'),
  join(process.cwd(), 'src', 'content', 'docs'),
  join(process.cwd(), 'docs', 'src', 'content', 'docs'),
].find(p => existsSync(p))

export const CATEGORIES = [
  { id: 'core', title: 'コア・文字列・コレクション', description: 'バイト列、テキスト処理、正規表現、高精度数値、データ構造・グラフ・状態機械' },
  { id: 'formats', title: 'データ形式・シリアライズ', description: 'JSON/serde、CSV、XML、INI、Markdown、アーカイブ、CBOR、MessagePack、Protocol Buffers、スキーマ検証' },
  { id: 'web', title: 'Web・HTTP・ネットワーク', description: 'HTTP ルーティング、URL・HTML・テンプレート、Cookie、IP/CIDR、MIME、キャッシュ、メール' },
  { id: 'system', title: 'システム・並行・開発支援', description: 'CLI、ファイル・パス、日時・cron、ログ、リトライ、SQLite、並行プリミティブ、テスト・診断' },
  { id: 'crypto', title: '暗号・ハッシュ・認証・ID', description: '暗号プリミティブ、ハッシュ関数、JWT、OTP、再現可能な乱数、UUID・ULID・NanoID' },
  { id: 'math', title: '数値計算・線形代数・統計', description: '特殊関数、数値積分・ODE、最適化・補間、行列分解、疎行列、統計検定、不確かさ伝播' },
  { id: 'data_ml', title: 'データ科学・機械学習・AI', description: 'DataFrame、Parquet、多次元配列、古典 ML、ガウス過程、ニューラルネット、ベクトル検索・RAG、プロンプト' },
  { id: 'science', title: '科学計算・信号・画像・可視化', description: '物理定数・単位、PDE、信号処理・DSP、音声 WAV、画像・TIFF、NetCDF・HDF5・Zarr、グラフ描画・色空間、分光・XPS・結晶・地理・地図投影' },
]

const MODULE_CATEGORY = {
  // core
  bytes: 'core', collections: 'core', compress: 'core', exact: 'core',
  fsm: 'core', graph: 'core', order: 'core', regex: 'core', semver: 'core', text: 'core',
  // formats
  archive: 'formats', binary: 'formats', csv: 'formats', ini: 'formats',
  markdown: 'formats', msgpack: 'formats', protobuf: 'formats', schema: 'formats',
  serde: 'formats', xml: 'formats',
  // web
  cache: 'web', email: 'web', html: 'web', http: 'web', ip: 'web',
  mime: 'web', net: 'web', session: 'web', template: 'web', url: 'web', web: 'web', webformat: 'web',
  // system
  cli: 'system', cron: 'system', db: 'system', diag: 'system', env: 'system', eventstore: 'system',
  fs: 'system', i18n: 'system', log: 'system', path: 'system', process: 'system',
  bench: 'system', ffi: 'system', js: 'system', retry: 'system', sql: 'system', sync: 'system', test: 'system', time: 'system',
  // crypto
  crypto: 'crypto', hash: 'crypto', ident: 'crypto', jwt: 'crypto', nanoid: 'crypto',
  otp: 'crypto', random: 'crypto', ulid: 'crypto', uuid: 'crypto',
  // math
  autodiff: 'math', integrate: 'math', special: 'math',
  control: 'math', expr: 'math', geometry: 'math', interp: 'math', linalg: 'math',
  math: 'math', numeric: 'math', optimize: 'math', polynomial: 'math',
  sparse: 'math', stats: 'math', uncertain: 'math',
  'proof.int': 'math', 'proof.array': 'math',
  // data_ml
  ai: 'data_ml', columnar: 'data_ml', data: 'data_ml', gp: 'data_ml',
  learn: 'data_ml', ml: 'data_ml', nn: 'data_ml', numpy: 'data_ml',
  parquet: 'data_ml', prompt: 'data_ml', safetensors: 'data_ml', ui: 'data_ml', vector: 'data_ml',
  // science
  audio: 'science', color: 'science', constants: 'science', crystal: 'science',
  battery: 'science', dsp: 'science', eis: 'science', fft: 'science', geo: 'science', hdf5: 'science',
  image: 'science', modbus: 'science', mqtt: 'science', netcdf: 'science', opcua: 'science',
  pde: 'science', plot: 'science', 'plot.export': 'science', scpi: 'science', signal: 'science',
  spectroscopy: 'science', tiff: 'science', units: 'science', xps: 'science', zarr: 'science',
}

const descriptions = {
  url: ['web-apps', 'UTF-8 のパーセント符号化と、キーの重複や順序を保つクエリ文字列の解析・組み立て。'],
  webformat: ['web-apps', 'Shiki で書いた WebFormat 組み込み。パーセント符号化、クエリとフォームの復号、multipart/form-data、Cookie の値をすべてのターゲットで同じ結果にします。'],
  html: ['web-apps', 'HTML の特殊文字のエスケープと、テキストを挿入するテンプレート。'],
  session: ['web-apps', '有効期限と HMAC-SHA256 署名の付いた Cookie の値を発行・検証します。'],
  http: ['http-server', 'HTTP の要求・応答、JSON、バイナリ本文、ルーティングとミドルウェア、純粋な CookieJar と HTTP 日時解析を扱います。'],
  web: ['http-server', 'HTTP/1.1 と HTTP/2 のクライアント（リダイレクト・gzip 自動展開・Cookie ジャー・明示的 HTTP プロキシを含む設定付きクライアント `web.client` / `web.fetch`）、継続的な待受と同期・非同期ハンドラーによる応答。実行には通信許可が必要です（インタプリタと Native Core 対応）。web.http3 は http3 機能を有効にした試作版で使えます。'],
  ai: ['gpu-inference', '語彙を使った分割、多頭注意、位置埋め込み、量子化モデルと top-k によるテキスト生成。'],
  bytes: ['standard', '不変の Bytes と編集用の ByteBuf。UTF-8、16 進数、Base64、Array[Int] との相互変換。'],
  cli: ['cli-tools', '構造体と列挙型から cli.parse がコマンドの引数とヘルプを生成します。行単位の標準入力、端末の色・進捗表示、終了コードにも対応します。'],
  constants: ['science', '単位を持つボルツマン定数、ファラデー定数、気体定数、電気素量、アボガドロ定数など。'],
  columnar: ['data-science', 'Arrow と Parquet の読み書き。from_parquet・to_parquet は std.parquet で処理し、read・write は CLI で Python と PyArrow を起動する許可が必要です。'],
  crypto: ['crypto', 'HMAC、HKDF、AES-256-GCM、Ed25519、パスワードのハッシュと照合。CLI のインタプリタで使います。'],
  eventstore: ['eventstore', 'SQLite に版付きのイベントとスナップショットを保存し、射影を構築します。キーごとの文書も扱えます。'],
  data: ['data-science', 'CSV の列推定、欠損値を含む列と表の作成、選択、結合、グループ集計と JSON 変換。'],
  battery: ['eis', '非推奨。Edition 2026 では維持します。新規コードでは zairyo パッケージの zairyo.battery を使ってください。不等間隔の電流・電圧の測定値から充電量、放電量、入出力エネルギーを求めます。'],
  eis: ['eis', '非推奨。Edition 2026 では維持します。新規コードでは zairyo パッケージの zairyo.eis を使ってください。単位付きのインピーダンス、Nyquist・Bode データと等価回路の推定。残差や標準誤差も取得できます。'],
  env: ['standard', '環境変数の読み取りと許可された変数の一覧。許可した名前が未設定なら Ok(None)、許可がなければ Err です。'],
  exact: ['standard', '多倍長整数、有理数、十進数、高精度浮動小数点数と区間演算（四則・初等関数 sqrt/exp/ln/sin/cos/atan/sinh/cosh/powi/sqr の外向き丸め包含と neg/abs/hull/intersect/overlaps/subset_of）。多倍長整数・有理数・十進数は演算子で計算し、数として表示します。丸め方は Rounding で選びます。'],
  hash: ['crypto', 'SHA-2、SHA-3、BLAKE3、xxHash、SipHash と互換性専用の MD5・SHA-1。方式を選ぶ digest、逐次処理の Hasher、HMAC も使えます。'],
  hdf5: ['scientific-formats', 'Python なしの HDF5 読み込み。グループ・データセット・属性の一覧と、数値・文字列データセットの読み出し（gzip・shuffle）。等間隔の信号の保存だけは、許可した Python と h5py を使います。'],
  i18n: ['localization', 'ロケールの選択、複数形を含む翻訳、数値・通貨・日時の地域別表示。'],
  image: ['images', 'Image は画素形式、Bytes、DPI を保持します。Gray8、Gray16、Rgb8、Rgba8、F32 画像の切り出し・反転・回転、Gray16 を保つ PNG、周辺画素を含むタイル分割、WebP・GIF の読み書きと AVIF のヘッダー確認に対応します。'],
  ml: ['classification', '訓練と評価の分割、標準化、回帰と多クラス分類、元の単位の係数、評価指標とモデル保存。'],
  learn: ['classification', 'k-means++ と DBSCAN のクラスタリング、主成分分析、決定木・ランダムフォレスト・勾配ブースティングの回帰と分類、k 近傍法、混同行列・適合率・再現率・F1・ROC AUC。乱数は std.random の Rng で、全環境でビット単位に一致します。'],
  nn: ['neural', 'ニューラルネットワークの全結合層、ドロップアウト、損失、SGD・Adam・AdamW、畳み込みモデルの分類と平均二乗誤差による回帰の学習。uniform はシードから再現できる擬似乱数です。'],
  special: ['numerics', 'ベッセル関数、Faddeeva 関数と Voigt 分布、逆誤差関数、フェルミ・ディラック積分、Boys 関数、直交多項式を計算します。'],
  fft: ['fft', '多次元 FFT、離散コサイン・サイン変換、ヒルベルト変換、クラマース・クローニッヒ変換、チャープ Z 変換と周波数軸の生成。NDArray のビューを 2 次元・3 次元 FFT にそのまま渡せます。'],
  ffi: ['async', 'extern "C" の宣言で使う C の int と出力配列。長さを決めて out で渡すと、C が書いた配列が呼び出し結果に入ります。success は状態コード 0 の出力を取り出します。'],
  js: ['javascript', 'JavaScript が中身を見ずに保持する値 Opaque[T]。公開関数の引数と戻り値に使うと、大きな値も変換せず一定時間で受け渡せます。'],
  integrate: ['numerics', 'ガウス求積、Clenshaw–Curtis 求積、長方形上の二重積分と Lebedev 球面求積。標本値による積分は座標 x、値 y の順に渡します。'],
  autodiff: ['autodiff', '双対数による前進モード自動微分。ヤコビ行列とベクトルの積、勾配、グラフ彩色による疎なヤコビ行列を計算します。'],
  numeric: ['numerics', 'スプライン補間、シンプソン積分と無限区間にも使える適応型 Gauss–Kronrod 積分（quad）、適応刻みの常微分方程式と硬い問題向けの Rosenbrock 法、多変数の最小化、範囲・共分散・相関行列付きの非線形最小二乗（curve_fit / curve_fit_bounded）と CSR 形式の疎行列積。'],
  numpy: ['data-science', '多次元配列、転置、スライス、コピーなしの軸の選択、ブロードキャスト、行列積、単項演算、軸別集計、連結、等間隔の配列。`+ - * /` は要素ごとに計算し、形が合わなければ停止します。NaN と無限大は結果へ伝わり、all_finite で検査します。単一チャンネルの画像と相互に変換できます。添字は 0 から始まります。'],
  stats: ['numerics', '平均・分散・分位点、連続・離散確率分布の共通トレイト、t 検定・カイ二乗検定・分散分析・ノンパラメトリック検定・KS 検定、多重比較補正、KDE、ブートストラップ信頼区間、MCMC（Metropolis–Hastings・HMC）、相関と単回帰。'],
  sparse: ['pde', 'CSR・COO、帯行列、RCM・最小次数による並び替えと疎直接 Cholesky・LU 分解、ヤコビと不完全コレスキー前処理、CG と BiCGSTAB による反復解法。'],
  pde: ['pde', '2 次元・3 次元のセル中心格子、境界条件、ラプラシアン、時間発展とポアソン方程式の反復・疎直接解法、行列を組み立てないステンシル、風上差分の移流と非線形問題の陽的な時間発展。'],
  'plot.export': ['plot', 'Scene から SVG、PDF、EPS、PNG、TIFF、JPEG、BMP を Bytes に出力します。ラスター画像は 72〜2400 dpi、最大 2400 万画素です。measure_text で文字列の幅・ascent・descent を実測し、load_fonts と encode_with で Sans・Serif・Mono・代替書体を使えます。既定の書体 Plate Sans はギリシャ文字と ⁻ や ∇ などの科学記号を含みます。∥ ⟨ ⟩ と日本語はありません。'],
  plot: ['plot', 'Scene にパス、テキスト、画像とクリップを配置します。用紙は mm、描画座標は pt で指定し、最大 12 パネルを組み合わせます。'],
  process: ['async', '許可されたコマンドを実行し、終了コードが 0 のとき標準出力を返します。spawns と従来の processes に対応します。長時間のコマンドは start で起動し、出力をファイルに書きながら監視・停止できます（starts）。'],
  random: ['crypto', 'シードを固定して再現できる一様分布、正規分布、ベルヌーイ分布、指数分布、ポアソン分布、重み付き抽出、非復元抽出とシャッフル。状態を受け渡す生成器 Rng も使えます。暗号用の乱数には使えません。'],
  regex: ['standard', '正規表現の検索、番号・名前付きグループの抽出、分割と置換（`$1`・`${name}` の参照と関数による置換）。find は一致しないときに Ok(None) を返します。Match の start / end は String の chars や substring と同じ Unicode スカラー単位、byte_start / byte_end は UTF-8 のバイト位置です。入力は 16 MiB、一致は 1,048,576 件まで（WASM と Playground では 1 MiB と 65,536 件）。'],
  safetensors: ['data-science', '名前で重みを読み込みます。load_as は指定した要素型と形状も検査します。'],
  serde: ['formats', 'アプリケーションの型と保存用の型を変換する関数を、形式ごとの読み書きと組み合わせます。'],
  signal: ['timeseries', '時刻と欠損値を扱う時系列、ピーク検出、Savitzky–Golay 平滑化・微分、ベースライン補正。'],
  time: ['daylight', '暦日、時刻と期間を扱います。地域の時刻は夏時間の切り替え時に候補が 0 件や 2 件になることがあります。'],
  uuid: ['crypto', 'UUID と文字列・バイト列の変換、v3・v5 の名前ベース UUID、nil・max と版の取得。v4 はホストの乱数を使い、v4_from と v7 では乱数を呼び出し側が渡します。'],
  ident: ['crypto', 'Shiki で書いた Ident 組み込み。ULID の Crockford Base32 と単調増加、UUID の版の刻印と名前ベース UUID、nanoid の棄却法をすべてのターゲットで同じ結果にします。乱数は呼び出し側が渡します。'],
  ulid: ['crypto', '時刻順に並ぶ 26 文字の ULID。Crockford Base32 の解析・変換と、同じミリ秒でも単調に増える生成器を備えます。'],
  nanoid: ['crypto', '文字の種類と長さを指定できる短い乱数 ID。剰余による偏りのない棄却法で文字を選びます。'],
  math: ['numerics', '逆双曲線・数値安定関数、特殊関数（erf、gamma、beta、不完全ガンマ・ベータ）、整数論（冪剰余・逆元・素因数分解・篩）と等間隔数列。'],
  path: ['files', 'POSIX 形式パスの結合・正規化・拡張子・親・相対パス計算とワイルドカード（*、?、**）照合。expand_braces と matches_glob_braces は {a,b} の展開を扱います。'],
  compress: ['standard', 'サイズ上限付きの gzip、zstd、zlib、raw deflate 圧縮と展開。展開爆弾を防ぐ上限検査を備えます。gzip_reader・gzip_writer などは Reader / Writer を包み、大きなデータを少しずつ処理します。'],
  bench: ['development', 'マイクロベンチマークで入力と結果を black_box に通し、定数畳み込みや未使用の計算の削除を抑えます。'],
  test: ['development', '等値・浮動小数点誤差・Option/Result 検証と、シード指定で再現できるプロパティテスト支援。'],
  log: ['effects', 'ログレベル、テキストと JSON の構造化書式化、エフェクト多相な出力先差し替え。'],
  graph: ['next/collections', '有向・無向グラフの BFS、DFS、最短路（Dijkstra）、トポロジカルソート、連結成分と最小全域木。'],
  csv: ['data-exchange', 'CSV の方言（区切り・引用符・小数点・見出し・BOM・未知の列）のオプションと、引用符内の改行を含むレコードを 1 件ずつ読むファイルリーダー。Csv.decode_options などの型付き変換に渡します。'],
  fs: ['files', '権限付き Fs 操作の標準ラッパーに加え、再帰探索、glob 検索、行一括読込とファイル複製を提供します。fs.glob は {a,b} を展開し、一致し得ないディレクトリに入りません。fs.write_at は既存のファイルの一部を書き換えます。'],
  io: ['files', 'ファイル・標準入出力・TCP・メモリ上のバッファに共通の Reader / Writer。上限付きの読み取り、行と区切りによる読み取り、バッファ付きのファイル書き込みと copy。io.read_at・io.seek・io.position でファイルの任意の位置から読めます。'],
  net: ['reference/http', '権限付き DNS 解決、TCP のクライアントとサーバー、WebSocket 接続の型付き標準ラッパー。'],
  sync: ['concurrency', 'Send 制約付きチャネル、Mutex、セマフォ、アトミック変数と1回だけの非同期初期化 Once の標準ラッパー。'],
  sql: ['database', 'SQLite の型付きクエリと 1 行取得・厳密 1 行検証のヘルパー。'],
  db: ['database', 'SQLite と PostgreSQL に共通の Db 操作の誤りを分類する DbError、SQLSTATE の取り出し、再試行の判定、Db.handle で使う模擬応答の組み立て。'],
  uncertain: ['numerics', 'GUM 準拠の標準不確かさと誤差伝播（独立・相関・自動微分・モンテカルロ）。'],
  optimize: ['numerics', '求根（二分法・Brent・Newton）、準ニュートン法 BFGS・範囲制約付き L-BFGS-B、評価を呼び出し側で行う L-BFGS-B の段階実行、等式・不等式制約付き最適化（拡張ラグランジュ法）、Nelder–Mead、差分進化と単体法。'],
  geometry: ['science', '2D/3D ベクトル、クォータニオン回転、境界ボックス、凸包、多角形判定と 3D 空間格子。'],
  audio: ['audio', 'WAV（PCM 8/16/24/32 ビット、IEEE 32 ビット浮動小数点、WAVE_FORMAT_EXTENSIBLE）の読み書きと、不変条件つきの音声サンプル列 Audio。std.dsp と組み合わせます。'],
  dsp: ['timeseries', 'Butterworth IIR・ゼロ位相フィルタ、畳み込み、窓関数、Welch PSD、STFT とリサンプリング。'],
  linalg: ['linear', '密行列の LU・Cholesky・QR・対称・エルミート固有値（eigh/eigvalsh/eigh_complex/eigvalsh_complex は昇順、jacobi_eigen は降順）・一般非対称固有値（eig/eigvals）・SVD・擬似逆行列（pinv）・数値ランク・条件数、前進・後退代入と分解済み Cholesky 因子による求解、行列式、逆行列と最小二乗法。`Matrix` の `+ - * /` は要素ごとの演算で、行列積は `matmul` です。'],
  gp: ['gaussian-process', 'RBF・Matern カーネルのガウス過程回帰、対数周辺尤度によるハイパーパラメーター調整、EI・PI・UCB 獲得関数とラテン超方格から始める範囲付きベイズ最適化。'],
  spectroscopy: ['eis', '非推奨。Edition 2026 では維持します。新規コードでは zairyo パッケージの zairyo.spectroscopy を使ってください。ピーク形状（Gaussian/Lorentzian/擬 Voigt/GL 積/Doniach–Šunjić）、Shirley 背景、XRD 面間隔・hkl 生成と XYZ 解析。'],
  xps: ['xps', '非推奨。Edition 2026 では維持します。新規コードでは zairyo パッケージの zairyo.xps を使ってください。XPS スペクトルの VAMAS・CSV 読み込み、Shirley・Tougaard 背景、ダブレットの当てはめ、相対感度係数による定量と図。'],
  crystal: ['crystal', '非推奨。Edition 2026 では維持します。新規コードでは zairyo パッケージの zairyo.crystal を使ってください。CIF の読み込み、230 空間群の対称操作と原子位置の展開、周期境界を含む原子間距離、消滅則と多重度つきの反射、構造因子と粉末回折強度。'],
  text: ['text', 'ケース変換、Unicode 正規化（NFC・NFD・NFKC・NFKD）、東アジア表示幅、折り返し、Levenshtein 距離、行差分と自然順比較。'],
  collections: ['next/collections', 'Union-Find、BitSet、上限付き LRU キャッシュ、RingBuffer と前方一致集合。par_flat_map_chunks は連続した範囲ごとの計算を並列に行い、結果を入力順に連結します。'],
  order: ['next/arrays', 'sort_by_key・min_by_key・top_k_by_key などのキーを逆順にする Reverse。タプルと組み合わせて複数キー・降順に並べます。'],
  semver: ['next/packages', 'Semantic Versioning 2.0.0 のパース、順序比較、バージョン更新と範囲制約判定。'],
  archive: ['standard', 'パストラバーサルと展開サイズを検証する TAR・tar.gz・ZIP のエンコード・デコード。tar_reader・tar_writer・zip_reader・zip_writer は大きなアーカイブを 1 エントリずつ処理します。'],
  binary: ['standard', '境界検査付きの不変バイナリカーソル Reader/Writer と RFC 8949 CBOR エンコード・デコード。'],
  xml: ['formats', 'XML の解析と直列化。コメント・処理命令・CDATA を元の位置に残すには parse_lossless または parse_lossless_with を使います。LosslessDocument は prolog、root、epilog を持ちます。XML 1.0 宣言は prolog の先頭に Declaration ノードとして保持します。to_string() は属性の引用符を統一し、名前・文字・区切りが不正な場合は Err を返します。既定の上限は 256 KiB、深さ 64（ルートは 0）です。parse_with や parse_lossless_with に渡す ParseOptions で max_bytes（1 バイト〜64 MiB）と max_depth（1〜256）を指定できます。'],
  markdown: ['text', 'Markdown ブロック・インライン解析と XSS 安全な HTML 変換・プレーンテキスト抽出。'],
  jwt: ['crypto', 'HS256・EdDSA 固定検証とクレーム有効期限検査を備えた JWT 署名・検証。'],
  template: ['web-apps', '変数展開、条件分岐、ループと自動 HTML エスケープを備えた純粋テンプレートエンジン。'],
  retry: ['concurrency', '再現可能なジッター付き指数バックオフ、トークンバケットレート制限とサーキットブレーカー。'],
  cron: ['daylight', '5 フィールド cron 式のパースと IANA タイムゾーン対応の次回実行時刻算出。'],
  prompt: ['ai-services', 'AI 対話メッセージ組み立て、トークン予算トリミングと厳密 JSON Schema ツール定義。'],
  control: ['numerics', 'アンチワインドアップ付き PID 制御器、離散状態空間シミュレーションと 1 次元・多変量カルマンフィルタ。'],
  interp: ['numerics', '単調 PCHIP・Akima 補間、2 次元格子（双線形・双三次）、Chebyshev 近似と薄板スプライン RBF 補間。'],
  polynomial: ['numerics', '多項式の四則・除算・微積分、最小二乗当てはめ、実根（Brent）および複素全根（Durand–Kerner）探索。'],
  color: ['plot', '0〜1 の sRGB と非乗算アルファを持つ Rgba、色空間の変換と科学向けカラーマップ。'],
  geo: ['scientific-formats', '緯度経度（WGS84 球面）の Haversine 距離・方位角・目的地計算、Geohash 符号化・復号と GeoJSON 変換。WGS 84・GRS80 楕円体の EPSG 地図投影（UTM、Web メルカトル、横メルカトル、ランベルト正角円錐、アルベルス正積円錐、平面直角座標系）の順変換・逆変換。'],
  tiff: ['scientific-formats', '多ページ TIFF（II/MM、ストリップとタイル、非圧縮・Deflate・PackBits・LZW、8〜64 ビットの整数と浮動小数点、グレースケール・RGB・RGBA）の読み込みと書き出し、指定したページや矩形だけの復号、z スタックの集約。'],
  parquet: ['scientific-formats', 'Python なしの Parquet 読み書き。SNAPPY・GZIP、辞書符号化、v1/v2 データページ、欠損値を std.data の DataFrame と相互変換します。'],
  netcdf: ['scientific-formats', 'NetCDF classic と 64 ビットオフセット形式の次元・属性・変数の読み書き、無制限次元、_FillValue と scale_factor、units 属性から Quantity への変換。'],
  zarr: ['scientific-formats', 'Zarr v2・v3 のチャンク配列をメモリ上のストアやディレクトリで読み書きします。zlib・gzip、両バイト順、fill_value と属性の単位に対応します。'],
  msgpack: ['scientific-formats', 'MessagePack の全型（拡張型とタイムスタンプを含む）の符号化・復号。深さと長さの上限を検査し、std.serde.Value と相互変換します。'],
  protobuf: ['scientific-formats', 'Protocol Buffers のワイヤー形式（varint、zigzag、fixed、packed、入れ子）と .proto 定義（proto2/proto3、enum、oneof、map）による型付きの符号化・復号。'],
  units: ['scientific-formats', 'ファイルの単位文字列（UDUNITS・CF）を SI の倍率と次元に解析し、次元を確かめて静的な単位を持つ Quantity に変換します。'],
  schema: ['formats', 'std.serde.Value に対する純粋な JSON Schema バリデーターと構造化エラー経路報告。'],
  ip: ['http-server', 'IPv4/IPv6 アドレスと CIDR サブネットのパース、RFC 5952 圧縮表記、アドレス種別判定と包含検査。'],
  otp: ['crypto', 'RFC 4648 Base32、RFC 4226 HOTP・RFC 6238 TOTP（SHA-1/SHA-256）の定数時間検証と otpauth URI 変換。'],
  email: ['email', 'RFC 5322 のアドレス検証、日本語ヘッダー（RFC 2047）と添付を含むメッセージの組み立て・解析、ポリシーで許可した SMTP サーバーへの送信。'],
  mime: ['http-server', 'MIME メディア型のパース、拡張子からの推定、RFC 9110 Accept ヘッダーの品質値付きネゴシエーション。'],
  cache: ['web-apps', '明示時刻ベースの純粋 TTL+LRU キャッシュ、Cache-Control ヘッダー解析と ETag 生成・照合。'],
  ini: ['formats', 'セクション・コメント・引用値に対応する純粋な INI / .cfg 設定ファイルのパースとシリアライズ。'],
  expr: ['numerics', '安全な数式パーサー、変数評価、記号微分、代数簡約と括弧最小化フォーマット。'],
  fsm: ['typestate', '決定性有限状態機械の遷移検証、実行トレース、到達可能性・デッドロック解析と Mermaid 出力。'],
  diag: ['development', 'ソーススパン追跡、行・列番号計算とキャレット下線付きのコンパイラ風診断メッセージ整形。'],
  ui: ['notebook', 'Notebook のスライダー・選択・テキスト・数値・チェックボックスのウィジェット（shiki run では既定値）と、表・DataFrame・SVG・PNG・Markdown のリッチ出力。'],
  sys: ['system', 'ポリシーで許可したプラットフォーム・ホスト名・PID・作業ディレクトリなどの取得、defer で片付く一時ファイルと一時ディレクトリ、SIGINT・SIGTERM の待機とシェル慣習の終了コード。'],
  'proof.int': ['proof', '`shiki prove` が証明した整数の補題。truncation の除算・剰余の範囲と恒等式、abs・min・max・clamp・sign・pow の ghost fn と、絶対値の三角不等式や乗算の単調性。実行時には何もしません。'],
  'proof.array': ['proof', '`shiki prove` が証明した Array[Int] の補題。先頭 n 要素の和・個数・最大・最小の ghost fn と、その範囲・単調性、ソート済み・置換・push・concat・slice の性質。実行時には何もしません。'],
  vector: ['rag', 'ベクトル演算、厳密索引と再現可能な HNSW 近似検索、日本語対応のチャンク分割、CJK bigram の BM25、RRF による順位統合と検証付き JSON 保存。'],
  scpi: ['science', 'VISA / SCPI 計測器制御（*IDN?・*RST・*OPC?・SYST:ERR?、IEEE 488.2 確定長バイナリブロック、USBTMC 1.0 フレーミング、Quantity 単位付き計測値、インジェクション防止、モック・エフェクト・TCP/シリアル対応）。'],
  modbus: ['science', 'Modbus TCP（MBAP）および RTU（CRC-16/Modbus）のプロトコル符号化・復号（FC01〜FC06・FC15・FC16、例外応答、ビット・ワード補助、モックスレーブ、エフェクト、TCP/シリアル対応）。'],
  mqtt: ['reference/http', 'MQTT 3.1.1 パケットコーデック（CONNECT〜DISCONNECT、残余長 varint、トピックワイルドカード照合）、ポリシー検証付き TCP/TLS 非同期クライアントと Channel 連携。'],
  opcua: ['science', 'OPC UA バイナリプロトコル初期読み取り専用サブセット（HEL/ACK、OPN/CLO、Session、ReadRequest/ReadResponse、NodeId/Variant/DataValue/StatusCode、ループバック既定セキュリティ境界、モック対応）。'],
}

// Modules that rely on CLI-only host ops unavailable in browser WASM Playground.
const CLI_ONLY_MODULES = new Set([
  'web', 'columnar', 'hdf5', 'eventstore', 'process', 'fs', 'net', 'sql', 'db',
  'sync', 'crypto', 'session', 'jwt', 'env', 'cli', 'email',
  'scpi', 'modbus', 'mqtt', 'opcua',
])

const HOST_EFFECT_RE = /\b(Async|FileSystem|Network|Process|Database|Environment|Serial|LLM|Random|Clock)\b/

function isPlaygroundRunnable(code) {
  if (!/\bfn\s+main\s*\(/.test(code)) return false
  if (/\basync\s+fn\s+main\b/.test(code)) return false
  if (HOST_EFFECT_RE.test(code)) return false
  if (/\b(Fs|Http|Https|Http2|Http3|Tcp|Dns|WebSocket|WebRtc|Sql|Db|Process|Env|Cli|Crypto|Smtp|Ai|Serial)\./.test(code)) {
    return false
  }
  const imports = [...code.matchAll(/^import\s+std\.([a-z0-9_]+(?:\.[a-z0-9_]+)*)/gm)].map(m => m[1])
  if (imports.some(m => CLI_ONLY_MODULES.has(m))) return false
  return code.length <= 3500
}

/**
 * Scan the official guide Markdown files once and extract tested `shiki` code blocks
 * paired with their `実行結果` output, keyed by imported `std.<slug>`.
 */
function extractGuideExamples() {
  const byModule = new Map()
  const subdirs = ['guide', 'next', 'reference']
  const fenceRe = /```shiki[^\n]*\n([\s\S]*?)```(?:\s*```text[^\n]*\n([\s\S]*?)```)?/g

  for (const sub of subdirs) {
    const dir = join(DOCS_CONTENT_ROOT, sub)
    for (const file of readdirSync(dir).sort()) {
      if (!file.endsWith('.md') && !file.endsWith('.mdx')) continue
      const text = readFileSync(join(dir, file), 'utf8')
      const stem = file.replace(/\.(md|mdx)$/, '')
      const guideSlug = `${sub}/${stem}`
      const titleMatch = text.match(/^title:\s*(.+)$/m)
      const pageTitle = titleMatch ? titleMatch[1].trim().replace(/^['"]|['"]$/g, '') : stem
      let pageTitleEn = null
      for (const ext of ['.mdx', '.md']) {
        const enPath = join(DOCS_CONTENT_ROOT, 'en', `${guideSlug}${ext}`)
        if (existsSync(enPath)) {
          const enText = readFileSync(enPath, 'utf8')
          const em = enText.match(/^title:\s*(.+)$/m)
          if (em) pageTitleEn = em[1].trim().replace(/^['"]|['"]$/g, '')
          break
        }
      }
      if (!pageTitleEn) pageTitleEn = guideTitleEn(guideSlug)

      for (const m of text.matchAll(fenceRe)) {
        const code = m[1].trimEnd()
        const output = m[2] ? m[2].trimEnd() : null
        const lineCount = code.split('\n').length
        if (lineCount > 45 || lineCount < 3) continue
        if (!/\bfn\s+main\s*\(/.test(code)) continue

        // Find the nearest preceding markdown heading for a descriptive title.
        const before = text.slice(0, m.index)
        const headings = [...before.matchAll(/^#{2,3}\s+(.+)$/gm)]
        const title = headings.length ? headings[headings.length - 1][1].trim() : pageTitle

        const imports = [...new Set([...code.matchAll(/^import\s+std\.([a-z0-9_]+(?:\.[a-z0-9_]+)*)/gm)].map(x => x[1]))]
        for (const mod of imports) {
          if (!byModule.has(mod)) byModule.set(mod, [])
          const list = byModule.get(mod)
          if (list.some(ex => ex.code === code)) continue
          // Score examples: prefer focused single-module examples with verified output and compact length.
          const score =
            (output ? 40 : 0) +
            (imports.length === 1 ? 25 : 0) +
            (isPlaygroundRunnable(code) ? 15 : 0) -
            Math.abs(lineCount - 14)
          list.push({
            title,
            titleEn: `std.${mod} Example`,
            code,
            output,
            sourceGuide: guideSlug,
            sourceTitle: pageTitle,
            sourceTitleEn: pageTitleEn,
            runnable: isPlaygroundRunnable(code),
            _score: score,
          })
        }
      }
    }
  }

  for (const [mod, list] of byModule) {
    list.sort((a, b) => b._score - a._score)
    byModule.set(
      mod,
      list.slice(0, 2).map(({ _score, ...rest }, idx) => ({
        ...rest,
        titleEn: idx === 0 ? `std.${mod} Example` : `std.${mod} Example ${idx + 1}`,
      })),
    )
  }
  return byModule
}

export function legacyKey(name) {
  return name.replace(/[^a-zA-Z0-9_]+/g, '-')
}

function makeUniqueAnchor(used, base) {
  const clean = base.replace(/[^a-zA-Z0-9_.-]+/g, '-')
  if (!used.has(clean)) {
    used.add(clean)
    return clean
  }
  let i = 2
  while (used.has(`${clean}-${i}`)) i++
  const next = `${clean}-${i}`
  used.add(next)
  return next
}

let cached = null

export function catalog() {
  if (cached) return cached

  const raw = JSON.parse(
    execFileSync('cargo', ['run', '--quiet', '--locked', '-p', 'shiki-syntax', '--example', 'std_reference'], {
      maxBuffer: 32 * 1024 * 1024,
    }),
  )
  const guideExamples = extractGuideExamples()
  const allModuleTypes = new Map()
  // The overview lists all modules on one page. A type can have a method of the
  // same name from several impls, such as `Add` and `Add[F64]`.
  const usedLegacyIds = new Set()

  const groups = Object.entries(raw).map(([name, mod]) => {
    const slug = name.slice(4)
    if (!descriptions[slug]) throw new Error('Missing guide for ' + name)
    if (!MODULE_DESCRIPTIONS_EN[slug]) throw new Error('Missing English description for ' + name)
    const [guideRaw, description] = descriptions[slug]
    const descriptionEn = MODULE_DESCRIPTIONS_EN[slug]
    const guide = guideRaw.includes('/') ? guideRaw : 'guide/' + guideRaw
    const category = MODULE_CATEGORY[slug] || 'core'
    const usedAnchors = new Set([
      '_top',
      'targets',
      'examples',
      'index',
      'traits',
      'types',
      'consts',
      'aliases',
      'functions',
      'macros',
      'impls',
    ])

    const traits = []
    const types = []
    const typeMap = new Map()
    const consts = []
    const aliases = []
    const functions = []
    const macros = []
    const orphanImpls = []
    const effectSet = new Set()

    const entries = mod.entries.map(item => {
      const fullName = `${name}.${item.name}`
      const legacyId = makeUniqueAnchor(usedLegacyIds, legacyKey(fullName))
      const effects = item.effects || []
      for (const ef of effects) effectSet.add(ef)

      const isMethod = item.kind === 'method' || item.kind === 'async_method'
      const owner = item.owner || (isMethod && item.name.includes('.') ? item.name.split('.')[0] : null)
      const shortName = owner && item.name.startsWith(owner + '.') ? item.name.slice(owner.length + 1) : item.name
      const anchor = makeUniqueAnchor(usedAnchors, item.name)

      const enriched = {
        ...item,
        fullName,
        shortName,
        owner,
        effects,
        anchor,
        legacyId,
      }

      if (item.kind === 'trait') {
        const traitObj = {
          ...enriched,
          methods: (item.methods || []).map(m => ({
            ...m,
            anchor: makeUniqueAnchor(usedAnchors, `${item.name}.${m.name}`),
          })),
        }
        traits.push(traitObj)
        typeMap.set(item.name, traitObj)
      } else if (item.kind === 'struct' || item.kind === 'enum') {
        const typeObj = { ...enriched, methods: [], consts: [] }
        types.push(typeObj)
        typeMap.set(item.name, typeObj)
      } else if (item.kind === 'const') {
        if (owner && typeMap.has(owner) && typeMap.get(owner).consts) {
          typeMap.get(owner).consts.push(enriched)
        } else {
          consts.push(enriched)
        }
      } else if (item.kind === 'type') {
        aliases.push(enriched)
      } else if (item.kind === 'macro') {
        macros.push(enriched)
      } else if (isMethod && owner) {
        const parent = typeMap.get(owner)
        if (parent && parent.methods) {
          parent.methods.push(enriched)
        } else {
          orphanImpls.push(enriched)
        }
      } else {
        functions.push(enriched)
      }

      return enriched
    })

    allModuleTypes.set(slug, new Set(typeMap.keys()))

    // Combine extracted guide examples with curated fallbacks.
    let examples = guideExamples.get(slug) || []
    if (MODULE_EXAMPLES[slug] && (!examples.length || ['bytes', 'image', 'plot'].includes(slug))) {
      examples = MODULE_EXAMPLES[slug].map(ex => ({
        ...ex,
        titleEn: ex.titleEn || EXAMPLE_TITLES_EN[ex.title] || `std.${slug} Example`,
        runnable: ex.runnable && isPlaygroundRunnable(ex.code),
      })).concat(examples)
    }

    return {
      slug,
      name,
      category,
      guide,
      description,
      descriptionEn,
      targets: moduleTargetSupport(slug),
      moduleDoc: mod.doc || '',
      imports: mod.imports || {},
      // std.proof.int lives in std/proof/int.shiki.
      file: slug.replaceAll('.', '/') + '.shiki',
      entries,
      traits,
      types,
      consts,
      aliases,
      orphanImpls,
      functions,
      macros,
      effects: [...effectSet].sort(),
      examples,
    }
  })

  // Keep the compatibility baseline frozen. Complex signatures are additions
  // in ADR 0343 (compiler prelude), and EXTRA_BUILTIN_METHODS supplies
  // prelude-external built-in types such as Soa[T] (ADR 0109).
  const signatures = readFileSync(join(DOCS_CONTENT_ROOT, '../../../../compiler/signatures.shiki'), 'utf8')
  const complex = Object.fromEntries(
    [...signatures.matchAll(/"((?:Complex|Complex\[F64\])\.\w+) => (fn[^"]+)"/g)].map(([, name, type]) => [name, type]),
  )
  const receivers = new Map()
  for (const [fullName, type] of Object.entries({ ...edition.methods, ...complex, ...EXTRA_BUILTIN_METHODS })) {
    const receiver = fullName.match(/^\w+/)[0]
    if (!receivers.has(receiver)) receivers.set(receiver, [])
    receivers.get(receiver).push({
      name: fullName,
      signature: fullName + type.replace(/^fn/, ''),
    })
  }

  const builtins = Array.from(receivers, ([name, rawEntries]) => {
    const meta = BUILTIN_META[name] || {
      category: 'core',
      guide: 'guide/values',
      description: `${name} 型の組み込みメソッド一覧です。`,
      examples: [],
    }
    const usedAnchors = new Set(['_top', 'targets', 'examples', 'index', 'methods'])
    const entries = rawEntries.map(item => {
      const dotIdx = item.name.lastIndexOf('.')
      const shortName = dotIdx >= 0 ? item.name.slice(dotIdx + 1) : item.name
      const receiverHeader = dotIdx >= 0 ? item.name.slice(0, dotIdx) : name
      const anchor = makeUniqueAnchor(usedAnchors, shortName)
      return {
        ...item,
        shortName,
        receiverHeader,
        anchor,
        legacyId: legacyKey(item.name),
        docJa: builtinMethodDoc(name, shortName, 'ja'),
        docEn: builtinMethodDoc(name, shortName, 'en'),
      }
    })
    if (!BUILTIN_DESCRIPTIONS_EN[name]) throw new Error('Missing English description for built-in ' + name)
    return {
      name,
      category: meta.category,
      guide: meta.guide,
      description: meta.description,
      descriptionEn: BUILTIN_DESCRIPTIONS_EN[name],
      targets: builtinTargetSupport(name),
      examples: (meta.examples || []).map(ex => ({
        ...ex,
        titleEn: ex.titleEn || EXAMPLE_TITLES_EN[ex.title] || `${name} Example`,
      })),
      entries,
    }
  })

  const builtinNames = new Set(builtins.map(b => b.name))
  const categories = CATEGORIES.map(cat => ({
    ...cat,
    titleEn: CATEGORIES_EN[cat.id]?.title || cat.title,
    descriptionEn: CATEGORIES_EN[cat.id]?.description || cat.description,
  }))
  const builtinCategories = BUILTIN_CATEGORIES.map(cat => ({
    ...cat,
    titleEn: BUILTIN_CATEGORIES_EN[cat.id]?.title || cat.title,
    descriptionEn: BUILTIN_CATEGORIES_EN[cat.id]?.description || cat.description,
  }))

  cached = {
    groups,
    methods: builtins,
    builtins,
    categories,
    builtinCategories,
    targetColumns: TARGET_COLUMNS,
    allModuleTypes,
    builtinNames,
  }
  return cached
}
