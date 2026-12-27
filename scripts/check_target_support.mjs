// ADR 0447. Check the cells returned to Astro, including inherited defaults.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { TARGET_COLUMNS, moduleTargetSupport, statusLabel, statusSymbol } from '../docs/src/target-support.mjs'

const readFile = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')
const targets = { wasm: 'wasm', wasip2: 'wasip2:cli', wasm_gc: 'wasm-gc' }
const statuses = ['full', 'partial', 'no', 'out_of_scope', 'impossible']

// A passing call proves that operation only. Stream rejection, absent entropy
// and unavailable host operations still constrain the module-level claim.
const measured = [
  ['compress', 'gzip_text', 'partial'],
  ['archive', 'default_extract_options', 'partial'],
  ['sync', 'channel', 'full'],
  ['sql', 'first_row', 'partial'],
  ['net', 'tcp_exchange', 'partial', ['wasip2']],
  ['crypto', 'aes256gcm_seal', 'full', ['wasm', 'wasip2']],
]

// Implementation dispatch and the corresponding executable regression fixture.
const js = 'crates/shiki-cli/src/backend/javascript/'
const tests = 'crates/shiki-cli/tests/'
const host = 'crates/shiki-host-providers/'
const dispatch = [
  ['sparse', 'js', 'partial', js + 'linalg.mjs', 'Linear.spmv', tests + 'lang_js_dx_batch.rs', 'sparse.mul('],
  ['compress', 'js', 'partial', js + 'compress.mjs', 'Compress.gzip_compress', tests + 'lang_js_dx_batch.rs', 'compress.gzip_compress('],
  ['uuid', 'js', 'partial', js + 'digest.mjs', 'Uuid.parse', tests + 'lang_js_dx_batch.rs', 'uuid.parse('],
  ['net', 'native', 'full', host + 'src/tcp.rs', 'Tcp.exchange', host + 'tests/executor.rs', 'shiki_host_v2_tcp_exchange('],
  ['sql', 'native', 'full', host + 'src/sql.rs', 'Sql.query_int', tests + 'fixtures/native_net/database.shiki', 'Sql.query_int('],
  ['sys', 'native', 'partial', 'crates/shiki-rt/c/host_ops.c', 'Sys.platform', 'crates/shiki-rt/tests/host_ops.c', 'ok("Sys.platform"'],
]

export function checkTargetSupport({ support = moduleTargetSupport, read = readFile,
  manifest = JSON.parse(read('tests/wasm-matrix/manifest.json')),
  report = JSON.parse(read('tests/wasm-matrix/baseline/report.json')) } = {}) {
  const errors = []
  const rows = new Map(report.results.map(row => [row.id, row]))
  const probes = new Map(report.probes.map(probe => [probe.module, probe]))
  const modules = new Map(manifest.std.filter(m => m.class === 'public').map(m => [m.module.slice(4), m]))
  for (const slug of modules.keys()) {
    const cells = support(slug)
    const probe = probes.get('std.' + slug)
    for (const [column, target] of Object.entries(targets)) {
      const row = rows.get(modules.get(slug).input + '@' + target)
      const cell = cells[column]
      if (probe?.calls > 0 && row?.category === 'required_ok' && row.status === 'pass' &&
          !['full', 'partial'].includes(cell?.operations?.[probe.operation] ?? cell?.status))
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
  expect('crypto', 'wasm_gc', 'partial')
  operation('crypto', 'wasm_gc', 'aes256gcm_seal', 'full')
  operation('crypto', 'wasm_gc', 'Random.bytes', 'no')
  operation('net', 'wasip2', 'tcp_exchange', 'full')
  operation('net', 'wasip2', 'tcp_connect_tls', 'no')
  operation('sparse', 'js', 'mul', 'full')
  operation('uuid', 'js', 'parse', 'full')
  operation('compress', 'js', 'gzip_compress', 'full')
  operation('compress', 'js', 'gzip_reader', 'no')
  passed('tests/conformance/crypto.shiki@wasm-gc')
  evidence('tests/conformance/crypto.shiki', 'crypto.aes256gcm_seal(')
  const random = rows.get('examples/crypto.shiki@wasm-gc')
  if (random?.status !== 'gap' || !random.reason?.includes('Random'))
    errors.push('crypto/wasm_gc: review Random.bytes support')
  for (const [slug, target, status, source, op, fixture, call] of dispatch) {
    expect(slug, target, status)
    evidence(source, '"' + op + '"')
    evidence(fixture, call)
  }
  for (const op of ['compress.gzip_reader(', 'archive.tar_writer('])
    evidence(tests + 'portable_standard.rs', op)
  expect('archive', 'js', 'partial')
  expect('net', 'wasm', 'impossible')
  expect('net', 'wasm_gc', 'no')
  expect('fs', 'wasm_gc', 'out_of_scope')
  for (const column of Object.keys(targets)) {
    operation('compress', column, 'gzip_reader', 'no')
    operation('archive', column, 'tar_writer', 'no')
    expect('process', column, 'out_of_scope')
    expect('ffi', column, 'partial')
  }
  for (const column of [...Object.keys(targets), 'js']) {
    operation('ffi', column, 'extern "C"', 'out_of_scope')
    operation('sql', column, 'query_int', 'out_of_scope')
  }
  for (const column of ['wasm', 'wasip2']) {
    operation('sys', column, 'platform', 'full')
    operation('sys', column, 'cwd', 'out_of_scope')
  }
  return errors
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const errors = checkTargetSupport()
  for (const error of errors) console.error(error)
  process.exitCode = errors.length ? 1 : 0
}
