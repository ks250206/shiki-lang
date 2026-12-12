// The parser supplies the public API. Keep navigation and usage notes here.
import { execFileSync } from 'node:child_process'
import edition from '../../specification/edition-2026.json' with {type:'json'}

const descriptions = {
  url: ['web-apps', 'UTF-8 のパーセント符号化と、キーの重複や順序を保つクエリ文字列の解析・組み立て。'],
  html: ['web-apps', 'HTML の特殊文字のエスケープと、テキストを挿入するテンプレート。'],
  session: ['web-apps', '有効期限と HMAC-SHA256 署名の付いた Cookie の値を発行・検証します。'],
  http: ['http-server', 'HTTP の要求・応答、JSON、バイナリ本文、ルーティングとミドルウェアを純粋な関数で扱います。'],
  web: ['http-server', 'HTTP/1.1 と HTTP/2 のクライアント、継続的な待受と同期・非同期ハンドラーによる応答。実行には CLI と通信許可が必要です。web.http3 は http3 機能を有効にした試作版で使えます。'],
  ai: ['gpu-inference', '語彙を使った分割、多頭注意、位置埋め込み、量子化モデルと top-k によるテキスト生成。'],
  bytes: ['standard', 'UTF-8・16 進数・Base64 とバイト列の変換、Latin-1・Windows-1252・Shift_JIS の復号。各バイトは 0〜255 の Int です。'],
  cli: ['cli-tools', '構造体と列挙型から cli.parse がコマンドの引数とヘルプを生成します。行単位の標準入力、端末の色・進捗表示、終了コードにも対応します。'],
  constants: ['science', '単位を持つボルツマン定数、ファラデー定数、気体定数、電気素量、アボガドロ定数など。'],
  columnar: ['data-science', 'Arrow と Parquet の読み書き。CLI で Python と PyArrow を起動する許可が必要です。'],
  crypto: ['crypto', 'HMAC、HKDF、AES-256-GCM、Ed25519、パスワードのハッシュと照合。CLI のインタプリタで使います。'],
  eventstore: ['eventstore', 'SQLite に版付きのイベントとスナップショットを保存し、射影を構築します。キーごとの文書も扱えます。'],
  data: ['data-science', 'CSV の列推定、欠損値を含む列と表の作成、選択、結合、グループ集計と JSON 変換。'],
  eis: ['eis', '単位付きのインピーダンス、Nyquist・Bode データと等価回路の推定。残差や標準誤差も取得できます。'],
  env: ['standard', '環境変数の読み取りと許可された変数の一覧。許可した名前が未設定なら Ok(None)、許可がなければ Err です。'],
  exact: ['standard', '多倍長整数、有理数、十進数、高精度浮動小数点数と区間演算。丸め方は Rounding で選びます。'],
  hash: ['standard', 'SHA-256 と SHA-512。ダイジェストを小文字の 16 進文字列で返します。'],
  hdf5: ['timeseries', 'HDF5 で等間隔の信号を保存・復元。CLI で Python と h5py を起動する許可が必要です。'],
  i18n: ['localization', 'ロケールの選択、複数形を含む翻訳、数値・通貨・日時の地域別表示。'],
  image: ['images', 'RGB 画像の切り抜き、拡大縮小、畳み込み、PNG と JPEG への変換。'],
  ml: ['classification', '訓練と評価の分割、標準化、回帰と多クラス分類、元の単位の係数、評価指標とモデル保存。'],
  nn: ['neural', 'ニューラルネットワークの全結合層、ドロップアウト、損失、SGD・Adam・AdamW。uniform はシードから再現できる擬似乱数です。'],
  numeric: ['numerics', 'スプライン補間、シンプソン積分、適応刻みの常微分方程式と硬い問題向けの Rosenbrock 法、多変数の最小化、範囲と固定パラメーターを指定できる非線形最小二乗（curve_fit）と CSR 形式の疎行列積。'],
  numpy: ['data-science', '多次元配列、転置、スライス、ブロードキャスト、行列積、単項演算と軸別集計。添字は 0 から始まります。'],
  stats: ['numerics', '平均・分散・分位点、t 検定、Pearson・Spearman 相関、誤差付きの単回帰と t 分布・正規分布。p 値は両側です。'],
  sparse: ['pde', 'CSR・COO、帯行列、ヤコビと不完全コレスキー前処理、CG と BiCGSTAB による反復解法。'],
  pde: ['pde', '2 次元・3 次元のセル中心格子、境界条件、ラプラシアン、時間発展とポアソン方程式。'],
  plot: ['plot', '対数軸、誤差棒、帯、等高線、複数パネル。物理寸法と組版を指定した図を SVG、PDF、EPS、PNG、TIFF に出力できます。'],
  process: ['async', '許可されたコマンドを実行し、終了コードが 0 のとき標準出力を返します。spawns と従来の processes に対応します。'],
  random: ['crypto', 'シードを固定して再現できる一様分布、正規分布、ベルヌーイ分布、非復元抽出とシャッフル。暗号用の乱数には使えません。'],
  regex: ['standard', '正規表現の検索、番号・名前付きグループの抽出、分割と置換。find は一致しないときに Ok(None) を返します。'],
  safetensors: ['data-science', '名前で重みを読み込みます。load_as は指定した要素型と形状も検査します。'],
  serde: ['formats', 'アプリケーションの型と保存用の型を変換する関数を、形式ごとの読み書きと組み合わせます。'],
  signal: ['timeseries', '時刻と欠損値を扱う時系列、ピーク検出、Savitzky–Golay 平滑化・微分、ベースライン補正。'],
  time: ['daylight', '暦日、時刻と期間を扱います。地域の時刻は夏時間の切り替え時に候補が 0 件や 2 件になることがあります。'],
  uuid: ['standard', 'UUID と文字列・バイト列の変換。v4 はホストの乱数を使います。v7 では時刻と 10 バイトの乱数を呼び出し側が渡します。'],
  math: ['numerics', '逆双曲線・数値安定関数、特殊関数（erf、gamma、beta、不完全ガンマ・ベータ）、整数論と等間隔数列。'],
  path: ['files', 'POSIX 形式パスの結合・正規化・拡張子・親・相対パス計算とワイルドカード（*、?、**）照合。'],
  compress: ['standard', 'サイズ上限付きの gzip、zlib、raw deflate 圧縮と展開。展開爆弾を防ぐ上限検査を備えます。'],
  test: ['development', '等値・浮動小数点誤差・Option/Result 検証と、シード指定で再現できるプロパティテスト支援。'],
  log: ['effects', 'ログレベル、テキストと JSON の構造化書式化、エフェクト多相な出力先差し替え。'],
  graph: ['next/collections', '有向・無向グラフの BFS、DFS、最短路（Dijkstra）、トポロジカルソート、連結成分と最小全域木。'],
  fs: ['files', '権限付き Fs 操作の標準ラッパーに加え、再帰探索、glob 検索、行一括読込とファイル複製を提供します。'],
  net: ['reference/http', '権限付き DNS 解決、TCP ストリーム、WebSocket 接続の型付き標準ラッパー。'],
  sync: ['concurrency', 'Send 制約付きチャネル、Mutex、セマフォ、アトミック変数の標準ラッパー。'],
  sql: ['database', 'SQLite の型付きクエリと 1 行取得・厳密 1 行検証のヘルパー。'],
}

export function catalog() {
  const modules = JSON.parse(execFileSync('cargo', ['run', '--quiet', '--locked', '-p', 'shiki-syntax', '--example', 'std_reference']))
  const groups = Object.entries(modules).map(([name, {entries, imports}]) => {
    const key = name.slice(4)
    if (!descriptions[key]) throw new Error('Missing guide for ' + name)
    const [guide, description] = descriptions[key]
    return {name, guide: guide.includes('/') ? guide : 'guide/' + guide, description, imports, entries, file:key + '.shiki'}
  })
  const receivers = new Map()
  for (const [name, type] of Object.entries(edition.methods)) {
    const receiver = name.match(/^\w+/)[0]
    if (!receivers.has(receiver)) receivers.set(receiver, [])
    receivers.get(receiver).push({name, signature:name + type.replace(/^fn/, '')})
  }
  const methods = Array.from(receivers, ([name, entries]) => ({name, entries}))
  return {groups, methods}
}
