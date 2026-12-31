// ADR 0447. Check the cells returned to Astro, including inherited defaults.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { TARGET_COLUMNS, builtinTargetSupport, moduleTargetSupport, statusLabel, statusSymbol } from '../docs/src/target-support.mjs'

const readFile = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')
const targets = { wasm: 'wasm', wasip2: 'wasip2:cli', wasm_gc: 'wasm-gc' }
const statuses = ['full', 'partial', 'no', 'out_of_scope', 'impossible']

// ADR 0447. These fixtures fail outside the profiled operation. Match the
// exact input and diagnostic so a different failure cannot use the exemption.
const unrelated = [
  ['dsp', 'examples/audio/main.shiki', 'unsupported Core effect FileSystem', ['wasm_gc']],
]

// A passing call proves that operation only. Stream rejection
// and unavailable host operations still constrain the module-level claim.
const measured = [
  ['compress', 'gzip_text', 'partial'],
  ['archive', 'default_extract_options', 'partial'],
  ['sync', 'channel', 'full'],
  ['sql', 'first_row', 'partial'],
  ['ffi', 'success', 'partial'],
  ['net', 'tcp_exchange', 'partial', ['wasip2']],
  ['crypto', 'aes256gcm_seal', 'full'],
  ['binary', 'reader', 'full'],
  ['path', 'join', 'full'],
  ['plot', 'show', 'partial'],
  ['plot.export', 'format', 'partial'],
]

// Implementation dispatch and the corresponding executable regression fixture.
const js = 'crates/shiki-cli/src/backend/javascript/'
const tests = 'crates/shiki-cli/tests/'
const host = 'crates/shiki-host-providers/'
const dispatch = [
  ['fs', 'native', 'full', 'crates/shiki-rt/c/host_files_windows.c', 'Fs.write_at', tests + 'windows_native_hosts.rs', 'await Fs.write_at('],
  ['fs', 'js', 'partial', js + 'host.mjs', 'Fs.exists', tests + 'fixtures/javascript/files.shiki', 'await Fs.exists('],
  ['sparse', 'js', 'full', js + 'linalg.mjs', 'Linear.spmv', tests + 'lang_js_dx_batch.rs', 'sparse.mul('],
  ['compress', 'js', 'partial', js + 'compress.mjs', 'Compress.gzip_compress', tests + 'lang_js_dx_batch.rs', 'compress.gzip_compress('],
  ['net', 'native', 'full', host + 'src/tcp.rs', 'Tcp.exchange', host + 'tests/executor.rs', 'shiki_host_v2_tcp_exchange('],
  ['sql', 'native', 'full', host + 'src/sql.rs', 'Sql.query_int', tests + 'fixtures/native_net/database.shiki', 'Sql.query_int('],
  ['sys', 'native', 'partial', 'crates/shiki-rt/c/host_ops.c', 'Sys.platform', 'crates/shiki-rt/tests/host_ops.c', 'ok("Sys.platform"'],
]

export function checkTargetSupport({ support = moduleTargetSupport, builtin = builtinTargetSupport, read = readFile,
  manifest = JSON.parse(read('tests/wasm-matrix/manifest.json')),
  report = JSON.parse(read('tests/wasm-matrix/baseline/report.json')) } = {}) {
  const errors = []
  const verified = new Set()
  const css = read('docs/src/styles/theme.css').replace(/\/\*[\s\S]*?\*\//g, '')
  for (const status of statuses) {
    for (const prefix of ['.t-', '.target-']) {
      const selector = prefix + status
      const found = css.split('}').some(rule => {
        const [selectors, declarations] = rule.split('{')
        return declarations?.includes(':') && selectors.split(',').some(s => s.trim() === selector)
      })
      if (!found) errors.push('missing CSS rule for ' + selector)
    }
  }
  const rows = new Map(report.results.map(row => [row.id, row]))
  const probes = new Map(report.probes.map(probe => [probe.module, probe]))
  const modules = new Map(manifest.std.filter(m => m.class === 'public').map(m => [m.module.slice(4), m]))
  for (const slug of modules.keys()) {
    const cells = support(slug)
    const probe = probes.get('std.' + slug)
    if ((cells.wasm?.status === 'full') !== (cells.wasip2?.status === 'full'))
      errors.push(slug + ': unexplained WASI full-support divergence')
    for (const [column, target] of Object.entries(targets)) {
      const row = rows.get(modules.get(slug).input + '@' + target)
      const cell = cells[column]
      if (!row || !probe?.calls || probe.operation !== modules.get(slug).operation || probe.input !== modules.get(slug).input)
        errors.push(slug + '/' + column + ': missing row or operation probe')
      if (cell?.status === 'full' && row?.category?.startsWith('required_') && row.status !== 'pass') {
        const exempt = row.status === 'gap' && unrelated.some(([mod, input, reason, columns]) =>
          mod === slug && row.input === input && row.reason === reason && columns.includes(column))
        if (!exempt) errors.push(slug + '/' + column + ': full support contradicts ' + row.id)
      }
      const available = ['full', 'partial']
      if (probe?.calls > 0 && row?.category === 'required_ok' && row.status === 'pass' &&
          (!available.includes(cell?.status) || !available.includes(cell.operations?.[probe.operation] ?? cell.status)))
        errors.push(slug + '/' + column + ': passing probe ' + probe.operation + ' contradicts refusal')
    }
    for (const { id } of TARGET_COLUMNS) {
      const cell = cells[id]
      if (!statuses.includes(cell?.status) || !cell.ja?.trim() || !cell.en?.trim())
        errors.push(slug + '/' + id + ': invalid or untranslated cell')
    }
  }
  for (const render of [statusSymbol, s => statusLabel(s, 'ja'), s => statusLabel(s, 'en')]) {
    if (new Set(statuses.map(render)).size !== statuses.length) errors.push('indistinguishable support statuses')
  }
  function expect(slug, target, status) {
    if (!modules.has(slug) || support(slug)[target]?.status !== status)
      errors.push(slug + '/' + target + ': expected ' + status)
  }
  function operation(slug, target, name, status) {
    verified.add([slug, target, name].join('/'))
    if (support(slug)[target]?.operations?.[name] !== status)
      errors.push(slug + '/' + target + ': expected ' + name + ' to be ' + status)
  }
  function evidence(path, operation) {
    if (!read(path).includes(operation)) errors.push(path + ': missing ' + operation)
  }
  function passed(id) {
    const row = rows.get(id)
    if (row?.status !== 'pass' || row.category !== 'required_ok' || row.run?.exit !== 0)
      errors.push(id + ': missing passing execution')
  }
  for (const [slug, op, status, columns = Object.keys(targets)] of measured) {
    const spec = modules.get(slug)
    const probe = probes.get('std.' + slug)
    if (spec?.operation !== op || probe?.operation !== op || probe.input !== spec.input || !(probe.calls > 0)) {
      errors.push(slug + ': no execution probe for ' + op)
      continue
    }
    for (const column of columns) {
      expect(slug, column, status)
      passed(spec.input + '@' + targets[column])
    }
  }
  operation('crypto', 'wasm_gc', 'aes256gcm_seal', 'full')
  operation('crypto', 'wasm_gc', 'Random.bytes', 'full')
  operation('fs', 'native', 'write_at', 'full')
  operation('fs', 'js', 'exists', 'full')
  operation('fs', 'js', 'write_at', 'no')
  // The self-hosted driver and the Rust bindings/benchmark driver must
  // both dispatch the operation after verification.
  const rust = js + 'core_js.rs'
  const core = 'compiler/core_js.shiki'
  const jsHosts = read('compiler/shapes.shiki').split('pub const JS_HOST: Array[String] = [')[1]?.split(']')[0] || ''
  evidence(core, 'layout.JS_HOST.contains(name)')
  function jsHost(op) {
    evidence(rust, '"' + op + '"')
    if (!jsHosts.includes('"' + op + '"')) errors.push('JS_HOST: missing ' + op)
  }
  function jsCompute(op, helper) {
    evidence('compiler/compute_std.shiki', op + ' ')
    for (const path of [rust, core]) {
      if (!read(path).includes('"' + helper + '"')) errors.push(path + ': missing ' + op + ' dispatch to ' + helper)
    }
  }
  jsHost('Fs.exists')
  evidence(js + 'host.mjs', 'process.platform !== "linux"')
  evidence(tests + 'javascript.rs', 'filesystem_rejects_unsupported_platform')
  evidence(tests + 'fixtures/wasm-coordinates.shiki', '.coordinates()')
  evidence(tests + 'fixtures/wasm-plot-paper.shiki', 'Plot.paper(')
  evidence(tests + 'selfhost_wasm_enum_set.rs', 'Phase.Start in phases')
  evidence(tests + 'selfhost_wasm_enum_map.rs', 'fn operations_and_order()')
  evidence('tests/conformance/explicit-type-arguments-imported.shiki', 'EnumMap.from_fn(')
  evidence(tests + 'fixtures/enum-set.shiki', '.contains(')
  const enumSet = builtin('EnumSet')
  if (enumSet.native?.status !== 'full') errors.push('EnumSet/native: expected full')
  for (const [column, target] of Object.entries(targets)) {
    if (enumSet[column]?.status !== 'partial') errors.push('EnumSet/' + column + ': expected partial')
    passed('tests/wac/shiki/ledger/app.shiki@' + target)
    operation('plot', column, 'show', 'full')
    operation('plot', column, 'coordinates', 'full')
    operation('plot', column, 'paper', 'no')
    const paper = rows.get('examples/plot/publication.shiki@' + target)
    if (paper?.status !== 'gap' || !paper.reason?.includes('Plot.paper'))
      errors.push('plot/' + column + ': review Plot.paper support')
  }
  // The wrapper must call the operation the WASI scheduler actually lowers.
  const wasi = read('compiler/wasi_host.shiki')
  const tcp = wasi.match(/const TCP:[^=]+= \[([^\]]+)\]/)?.[1]
  const network = wasi.match(/fn network\([^}]+}/)?.[0]
  if (!tcp || !network?.includes('TCP.contains(name)')) errors.push('missing WASI network allowlist')
  evidence('compiler/async_sm.shiki', 'wasi_host.network(name)')
  for (const [wrapper, builtin] of [['dns_resolve', 'Dns.resolve'], ['tcp_exchange', 'Tcp.exchange'],
    ['tcp_connect', 'Tcp.connect'], ['tcp_connect_tls', 'Tcp.connect_tls'], ['ws_connect', 'WebSocket.connect']]) {
    const body = read('crates/shiki-syntax/std/net.shiki').split('fn ' + wrapper + '(')[1]?.split('}\n')[0]
    if (!body?.includes('await ' + builtin + '(')) errors.push('net: missing wrapper for ' + builtin)
    const supported = [tcp, network].some(group => group?.includes('"' + builtin + '"'))
    operation('net', 'wasip2', wrapper, supported ? 'full' : 'no')
  }
  evidence(tests + 'wasi_http_sockets.rs', 'await Dns.resolve(')
  evidence(tests + 'javascript.rs', 'unsupported on the js target: Tcp.exchange')
  expect('net', 'js', 'no')
  evidence('crates/shiki-providers/src/crypto.rs', '"aes256gcm_seal"')
  evidence(tests + 'fixtures/native_basic/compress.shiki', 'crypto.aes256gcm_seal(')
  expect('crypto', 'native', 'full')
  for (const [column, target] of Object.entries(targets)) {
    expect('safetensors', column, 'partial')
    for (const slug of ['linalg', 'numpy', 'sparse', 'pde']) expect(slug, column, 'full')
    for (const path of ['tests/conformance/explicit-type-arguments-imported.shiki',
      'tests/plot-scene/clip_rgba_cmyk.shiki', 'tests/plot-scene/bitmap_rasterizer_perf_parity.shiki',
      'tests/conformance/soa.shiki', 'tests/conformance/soa-direct.shiki',
      'tests/wasm-matrix/gaps/provider-linear.shiki', 'tests/conformance/std-linalg-dense.shiki',
      'tests/science-core/svd.shiki', 'examples/pde/diffusion.shiki', 'examples/pde/main.shiki', 'examples/pde/poisson.shiki'])
      passed(path + '@' + target)
    if (column !== 'wasm_gc') {
      passed('examples/inference/main.shiki@' + target)
      passed('examples/cli-tool.shiki@' + target)
    }
  }
  for (const column of ['native', 'js', ...Object.keys(targets)]) {
    for (const type of ['EnumMap', 'Soa']) {
      if (builtin(type)[column]?.status !== 'full') errors.push(type + '/' + column + ': expected full')
    }
    expect('cli', column, column === 'wasm_gc' ? 'out_of_scope' : 'partial')
  }
  const browserMap = builtin('EnumMap').browser
  if (browserMap?.status !== 'no') errors.push('EnumMap/browser: expected no')
  for (const lang of ['ja', 'en']) {
    if (!browserMap?.[lang]?.includes('SHK-B001'))
      errors.push('EnumMap/browser: missing SHK-B001 in ' + lang)
  }
  const cli = rows.get('examples/cli-tool.shiki@wasm-gc')
  if (cli?.category !== 'intentional_unsupported' || cli.status !== 'pass' ||
      cli.build?.diagnostic?.code !== 'SHK-B001' || !cli.build.diagnostic.message.includes('Cli.args'))
    errors.push('cli/wasm_gc: missing Cli.args refusal')
  expect('web', 'wasip2', 'partial')
  expect('web', 'wasm', 'impossible')
  for (const slug of ['safetensors', 'image', 'tiff', 'netcdf', 'zarr', 'hdf5']) expect(slug, 'js', 'partial')
  for (const slug of ['sparse', 'pde']) expect(slug, 'js', 'full')
  expect('hdf5', 'wasm_gc', 'partial')
  evidence('compiler/wasmgc.shiki', '"host.science"')
  evidence(tests + 'wasip2/https.rs', 'https_hosts')
  evidence(tests + 'wasip2/body.shiki', 'web.request_stream(')
  evidence(tests + 'wasip2/body_proxy.shiki', 'web.StreamIncoming')
  for (const name of ['Linear.solve', 'Linear.least_squares', 'Linear.svd', 'Linear.eig', 'Linear.evolve',
    'Linear.laplacian', 'Linear.cg', 'Linear.mean_zero_direct', 'Linear.sparse_ordering', 'Linear.sparse_cholesky',
    'Linear.sparse_cholesky_solve', 'Linear.sparse_lu', 'Linear.sparse_lu_solve', 'SciFormat.hdf5_inspect',
    'SciFormat.hdf5_decode', 'Safetensors.load', 'Safetensors.save_cnn', 'Safetensors.load_cnn']) {
    evidence('compiler/compute_std.shiki', name + ' ')
    evidence('crates/shiki-cli/src/backend/wasmgc/compute.mjs', name + ' ')
  }
  for (const column of ['wasm_gc', 'js']) expect('sys', column, 'partial')
  for (const helper of ['signal_number', 'exit_status'])
    evidence('crates/shiki-syntax/std/sys.shiki', 'pub fn ' + helper + '(')
  // Mapping rejected operations to diagnostic names does not implement them.
  const jsDispatch = jsHosts + read(rust).replace(/let unsupported = \|\| Unsupported \{[\s\S]*?\n        \};/g, '') + read(core)
  for (const name of ['cholesky', 'lu']) {
    const builtin = 'Linear.sparse_' + name
    evidence('crates/shiki-syntax/std/sparse.shiki', builtin + '(')
    jsCompute(builtin, 'sparseOp')
    evidence(tests + 'fixtures/wasm_compute/sparse_direct.shiki', 'sp.' + name + '_with(')
    operation('sparse', 'js', name, 'full')
  }
  for (const name of ['parse', 'bytes', 'from_bytes', 'v7']) {
    operation('uuid', 'js', name, 'full')
    evidence(js + 'digest.mjs', 'case "Uuid.' + name + '"')
    evidence(tests + 'lang_js_dx_batch.rs', name === 'bytes' ? 'parsed.to_bytes(' : 'uuid.' + name + '(')
  }
  // The std.uuid probe formats a value. The granted environment example
  // exercises the host call made by uuid.v4 on both WASI command targets.
  const environment = 'examples/environment.shiki'
  evidence('crates/shiki-syntax/std/uuid.shiki', 'await Uuid.v4(')
  evidence(environment, 'await Uuid.v4(')
  if (manifest.inputs.find(input => input.path === environment)?.grants?.random !== true)
    errors.push('uuid.v4: missing random grant')
  for (const column of ['wasm', 'wasip2']) {
    expect('uuid', column, 'full')
    operation('uuid', column, 'v4', 'full')
    passed(environment + '@' + targets[column])
  }
  for (const [slug, op] of [['uuid', 'Uuid.v4'], ['random', 'Random.bytes'],
    ['env', 'Env.get'], ['env', 'Env.list'], ['web', 'Http.request']]) {
    expect(slug, 'js', slug === 'web' ? 'partial' : 'full')
    jsHost(op)
    evidence(js + 'host.mjs', '"' + op + '"')
    evidence(tests + 'javascript.rs', 'await ' + op + '(')
    if (slug !== 'web') {
      expect(slug, 'native', 'full')
      evidence('crates/shiki-rt/c/host_ops.c', '"' + op + '"')
      evidence(tests + 'windows_native_hosts.rs', 'await ' + op + '(')
    }
  }
  operation('uuid', 'js', 'v4', 'full')
  operation('web', 'js', 'request', 'full')
  evidence('crates/shiki-syntax/std/web.shiki', 'await Http.request(')
  for (const name of ['zstd_compress', 'zstd_decompress']) {
    operation('compress', 'js', name, 'full')
    jsCompute('Compress.' + name, 'zstdOp')
    evidence(tests + 'fixtures/wasm_compute/zstd.shiki', 'compress.' + name + '(')
  }
  operation('web', 'js', 'https', 'no')
  evidence('crates/shiki-syntax/std/web.shiki', 'Https.request(')
  if (jsDispatch.includes('"Https.request"')) errors.push('review JS support for Https.request')
  for (const slug of ['ulid', 'nanoid']) {
    expect(slug, 'js', 'full')
    evidence('crates/shiki-syntax/std/' + slug + '.shiki', 'await Random.bytes(')
  }
  expect('crypto', 'js', 'full')
  expect('jwt', 'js', 'full')
  evidence(tests + 'javascript.rs', 'include_str!("fixtures/jwt.shiki")')
  for (const algorithm of ['rs256', 'es256']) {
    for (const action of ['sign', 'verify']) {
      const op = '"Crypto.' + algorithm + '_' + action + '"'
      jsCompute(op.slice(1, -1), 'cryptoOp')
      evidence(js + 'crypto.mjs', 'case ' + op)
      evidence(tests + 'fixtures/jwt.shiki', 'jwt.' + action + '_' + algorithm + '(')
    }
  }
  operation('sparse', 'js', 'mul', 'full')
  operation('compress', 'js', 'gzip_compress', 'full')
  operation('compress', 'js', 'gzip_reader', 'no')
  passed('tests/conformance/crypto.shiki@wasm-gc')
  evidence('tests/conformance/crypto.shiki', 'crypto.aes256gcm_seal(')
  const gc = 'crates/shiki-cli/src/backend/wasmgc/host.mjs'
  evidence(gc, 'imports["shiki:unicode"]')
  evidence(tests + 'wasm_provider_contract.rs', 'unicode_normalization_is_linked_only_when_used')
  evidence(tests + 'fixtures/native_basic/normalization.shiki', 'text.nfc(')
  expect('text', 'wasm_gc', 'full')
  evidence(gc, 'permissions.entropy === true')
  evidence(gc, 'imports["shiki:entropy"]')
  for (const [slug, call] of [['random', 'Random.bytes'], ['uuid', 'uuid.v4'], ['ulid', 'ulid.new'], ['nanoid', 'nanoid.new']]) {
    expect(slug, 'wasm_gc', 'full')
    evidence(tests + 'wasmgc/entropy.shiki', 'await ' + call + '(')
  }
  operation('uuid', 'wasm_gc', 'v4', 'full')
  const random = 'tests/wasm-matrix/capability/random.shiki'
  passed(random + '@wasm-gc')
  const denied = rows.get(random + '#denied@wasm-gc')
  if (denied?.category !== 'required_runtime_error' || denied.status !== 'pass')
    errors.push('random/wasm_gc: missing denial test')
  for (const [slug, target, status, source, op, fixture, call] of dispatch) {
    expect(slug, target, status)
    evidence(source, '"' + op + '"')
    evidence(fixture, call)
  }
  for (const op of ['compress.gzip_reader(', 'archive.tar_writer('])
    evidence(tests + 'portable_standard.rs', op)
  expect('archive', 'js', 'partial')
  // #1063 shares the Parquet codec with JS.
  expect('parquet', 'js', 'partial')
  for (const name of ['decode', 'encode']) {
    operation('parquet', 'js', name, 'full')
    jsCompute('SciFormat.parquet_' + name, 'parquetOp')
  }
  evidence(tests + 'javascript.rs', 'fn parquet_round_trip_matches_interpreter()')
  // Plain Shiki (#1034, #1038-#1040), then the shared host modules (ADR 0468).
  for (const name of ['decode_exact', 'png_exact', 'crop', 'map_tiles']) {
    operation('image', 'js', name, 'full')
    evidence('crates/shiki-syntax/std/image.shiki', 'pub fn ' + name + '(')
  }
  for (const name of ['image_tiles', 'image_png']) evidence(tests + 'images.rs', '"' + name + '"')
  evidence(tests + 'javascript.rs', '"raster"')
  for (const name of ['decode', 'png', 'jpeg', 'rgb', 'resize', 'gray', 'convolve']) {
    operation('image', 'js', name, 'full')
    jsCompute('Raster.' + name, ['decode', 'png', 'jpeg'].includes(name) ? 'rasterOp' : 'pixelOp')
  }
  evidence(tests + 'images.rs', 'fn jpeg_and_array_conversion_match_on_every_target()')
  operation('image', 'js', 'nchw', 'no')
  evidence('crates/shiki-syntax/std/image.shiki', 'Cnn.batch(')
  if (jsDispatch.includes('"Cnn.batch"')) errors.push('review JS support for Cnn.batch')
  expect('numpy', 'js', 'full')
  for (const [name, op] of [['from_image', 'SciFormat.unpack'], ['to_image', 'SciFormat.pack']]) {
    operation('numpy', 'js', name, 'full')
    evidence('crates/shiki-syntax/std/numpy.shiki', op + '(')
    jsCompute(op, 'scienceOp')
    evidence(tests + 'images.rs', 'np.' + name + '(')
  }
  for (const name of ['decode_page', 'decode_roi']) {
    operation('tiff', 'js', name, 'full')
    evidence(tests + 'images.rs', 'tiff.' + name + '(')
  }
  for (const name of ['read_index', 'read_page', 'read_roi']) operation('tiff', 'js', name, 'no')
  if (jsDispatch.includes('"Fs.open_reader"')) errors.push('review JS support for Fs.open_reader')
  expect('net', 'wasm', 'impossible')
  expect('net', 'wasm_gc', 'no')
  expect('fs', 'wasm_gc', 'out_of_scope')
  for (const column of Object.keys(targets)) {
    operation('compress', column, 'gzip_text', 'full')
    operation('archive', column, 'default_extract_options', 'full')
    operation('compress', column, 'gzip_reader', 'no')
    operation('archive', column, 'tar_writer', 'no')
    expect('process', column, 'out_of_scope')
    for (const [fixture, op] of [['extern-c', 'extern "C"'], ['sqlite', 'Sql.query_int']]) {
      const input = manifest.inputs.find(i => i.path === 'tests/wasm-matrix/unsupported/' + fixture + '.shiki')
      const exclusion = input?.unsupported?.[targets[column]]
      if (exclusion?.operation !== op || exclusion.kind !== 'out_of_scope')
        errors.push(column + ': missing scope evidence for ' + op)
    }
  }
  // The same pure helpers are available even where host calls are excluded.
  evidence('crates/shiki-syntax/std/ffi.shiki', 'pub fn success[')
  evidence('crates/shiki-syntax/std/sql.shiki', 'pub fn first_row[')
  evidence('crates/shiki-syntax/std/sql.shiki', 'pub fn exact_one[')
  evidence('tests/wasm-matrix/std/ffi.shiki', 'ffi.success(')
  evidence('tests/wasm-matrix/std/sql.shiki', 'sql.exact_one(')
  for (const column of [...Object.keys(targets), 'js']) {
    operation('ffi', column, 'success', 'full')
    operation('sql', column, 'first_row', 'full')
    operation('sql', column, 'exact_one', 'full')
    operation('ffi', column, 'extern "C"', 'out_of_scope')
    operation('sql', column, 'query_int', 'out_of_scope')
  }
  for (const column of ['wasm', 'wasip2']) {
    operation('sys', column, 'platform', 'full')
    operation('sys', column, 'cwd', 'out_of_scope')
    operation('sys', column, 'listen_signals', 'out_of_scope')
  }
  evidence('compiler/wasi_host.shiki', '"Sys.platform"')
  evidence(tests + 'wasi_host.rs', '"Sys.cwd()"')
  evidence(tests + 'wasi_host.rs', '"Signal.listen()"')
  for (const slug of modules.keys()) {
    for (const [column, cell] of Object.entries(support(slug))) {
      for (const name of Object.keys(cell?.operations ?? {})) {
        const key = [slug, column, name].join('/')
        if (!verified.has(key)) errors.push(key + ': no operation evidence')
      }
    }
  }
  return errors
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const errors = checkTargetSupport()
  for (const error of errors) console.error(error)
  process.exitCode = errors.length ? 1 : 0
}
