import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { builtinTargetSupport, moduleTargetSupport } from '../docs/src/target-support.mjs'
import { checkTargetSupport } from './check_target_support.mjs'

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')
const report = JSON.parse(read('tests/wasm-matrix/baseline/report.json'))

test('published cells agree with operation evidence', () => {
  assert.deepEqual(checkTargetSupport({ report }), [])
})

test('EnumMap and Soa need full coverage on all five compiled targets', () => {
  for (const type of ['EnumMap', 'Soa']) {
    for (const column of ['native', 'js', 'wasm', 'wasip2', 'wasm_gc']) {
      const builtin = name => {
        const cells = builtinTargetSupport(name)
        if (name === type) cells[column] = { ...cells[column], status: 'partial' }
        return cells
      }
      assert.ok(checkTargetSupport({ builtin, report }).includes(type + '/' + column + ': expected full'))
    }
  }
})

test('browser and component libraries reject EnumMap with SHK-B001 in both languages', () => {
  const { browser } = builtinTargetSupport('EnumMap')
  assert.equal(browser.status, 'no')
  for (const lang of ['ja', 'en']) assert.match(browser[lang], /SHK-B001/)
  for (const [patch, message] of [
    [{ status: 'partial' }, 'expected no'],
    [{ ja: '未対応' }, 'missing SHK-B001 in ja'],
    [{ en: 'Unsupported' }, 'missing SHK-B001 in en'],
  ]) {
    const builtin = name => {
      const cells = builtinTargetSupport(name)
      if (name === 'EnumMap') cells.browser = { ...cells.browser, ...patch }
      return cells
    }
    assert.ok(checkTargetSupport({ builtin, report }).includes('EnumMap/browser: ' + message))
  }
})

test('broad defaults cannot hide a partial implementation or an explicit exclusion', () => {
  for (const [slug, column, status] of [
    ['crypto', 'wasm_gc', 'partial'], ['text', 'wasm_gc', 'partial'], ['plot', 'wasm_gc', 'full'],
    ['uuid', 'wasm_gc', 'no'], ['nanoid', 'wasm_gc', 'partial'], ['ulid', 'wasm_gc', 'partial'],
    ['fs', 'native', 'partial'], ['fs', 'js', 'full'], ['compress', 'wasip2', 'full'], ['archive', 'wasm_gc', 'full'],
    ['parquet', 'js', 'no'], ['parquet', 'js', 'full'], ['image', 'js', 'no'], ['image', 'js', 'full'],
    ['numpy', 'js', 'no'], ['numpy', 'js', 'partial'],
    ['sync', 'wasm_gc', 'no'], ['net', 'wasip2', 'no'], ['net', 'wasm', 'no'],
    ['fs', 'wasm_gc', 'no'], ['sql', 'native', 'no'], ['uuid', 'js', 'no'],
    ['tiff', 'js', 'no'],
  ]) {
    const support = name => {
      const cells = moduleTargetSupport(name)
      if (name === slug) cells[column] = { ...cells[column], status }
      return cells
    }
    assert.ok(checkTargetSupport({ support, report }).some(e => e.startsWith(slug + '/' + column)))
  }
})

test('the same partial label cannot hide a changed operation', () => {
  const support = slug => {
    const cells = moduleTargetSupport(slug)
    if (slug === 'net') cells.wasip2 = { ...cells.wasip2, operations: { ...cells.wasip2.operations, tcp_exchange: 'no' } }
    return cells
  }
  assert.match(checkTargetSupport({ support, report }).join(' '), /net.*tcp_exchange/)
})

test('a missing operation, failed run or empty probe invalidates a claim', () => {
  const bad = structuredClone(report)
  bad.results.find(row => row.id === 'tests/wasm-matrix/std/net.shiki@wasip2:cli').status = 'gap'
  bad.probes.find(p => p.module === 'std.sync').calls = 0
  const errors = checkTargetSupport({
    report: bad,
    read: path => read(path).replaceAll('Linear.spmv', 'removed').replaceAll('Sql.query_int', 'removed'),
  }).join('\n')
  for (const name of ['net.shiki@wasip2:cli', 'sync: no execution', 'Linear.spmv', 'Sql.query_int'])
    assert.ok(errors.includes(name), errors)
})

test('JS runtime executes the documented sparse, compression and UUID operations', async () => {
  const { compressBytes } = await import('../crates/shiki-cli/src/backend/javascript/compress.mjs')
  const { digestOp } = await import('../crates/shiki-cli/src/backend/javascript/digest.mjs')
  const bytes = Uint8Array.of(0, 42, 255)
  const packed = compressBytes('Compress.gzip_compress', [bytes])
  assert.deepEqual(compressBytes('Compress.gzip_decompress', [packed, 3n]), bytes)
  const id = '550e8400-e29b-41d4-a716-446655440000'
  assert.deepEqual(digestOp('Uuid.parse', [id.toUpperCase()]), { tag: 'Ok', fields: [id] })

  // Use the same kernel exported to the Wasm-GC host.
  const values = await import('../crates/shiki-cli/src/backend/wasmgc/values.mjs')
  const { linearOp } = await import('../crates/shiki-cli/src/backend/javascript/linalg.mjs')
  const csr = values.variant('@tuple', [2n, 2n, [0n, 1n, 2n], [1n, 0n], [3, 4]])
  const result = linearOp('Linear.spmv', [csr, [2, 5]])
  assert.equal(result.tag, 'Ok')
  assert.deepEqual(Array.from(result.fields[0]), [15, 8])
})

test('every emitted status needs both a catalog chip and a matrix style', () => {
  for (const prefix of ['.t-', '.target-']) {
    for (const status of ['full', 'partial', 'no', 'impossible', 'out_of_scope']) {
      const selector = prefix + status
      const errors = checkTargetSupport({
        report,
        read: path => path.endsWith('.css') ? read(path).replaceAll(selector, '.missing') : read(path),
      })
      assert.ok(errors.includes('missing CSS rule for ' + selector), selector)
    }
  }
})

test('full support requires a passing probe or the exact unrelated failure', () => {
  const bad = structuredClone(report)
  const row = bad.results.find(row => row.id === 'tests/conformance/bitfields.shiki@wasm')
  row.status = 'gap'
  row.reason = 'unsupported Core binary layout'
  assert.match(checkTargetSupport({ report: bad }).join(' '), /binary\/wasm: full support/)
})

test('detects status drift, unverified operations and unexplained WASI divergence', () => {
  for (const [slug, column, patch, expected] of [
    ['safetensors', 'wasip2', { status: 'full' }, /safetensors\/wasip2: expected partial/],
    ['net', 'wasip2', { operations: { tcp_connect: 'no' } }, /expected tcp_connect to be full/],
    ['pde', 'wasm_gc', { status: 'no' }, /pde\/wasm_gc: expected full/],
    ['web', 'wasip2', { status: 'no' }, /web\/wasip2: expected partial/],
    ['cli', 'wasm_gc', { status: 'full' }, /cli\/wasm_gc: expected out_of_scope/],
    ['net', 'js', { status: 'full' }, /net\/js: expected no/],
    ['uuid', 'js', { status: 'partial' }, /uuid\/js: expected full/],
    ['uuid', 'wasm', { operations: { v4: 'no' } }, /uuid\/wasm: expected v4 to be full/],
    ['env', 'native', { status: 'no' }, /env\/native: expected full/],
    ['web', 'js', { operations: { https: 'full' } }, /expected https to be no/],
    ['compress', 'js', { operations: { zstd_compress: 'no' } }, /expected zstd_compress to be full/],
    ['crypto', 'native', { status: 'no' }, /crypto\/native: expected full/],
    ['net', 'wasip2', { operations: { dns_resolve: 'no' } }, /expected dns_resolve to be full/],
    ['fs', 'js', { operations: { exists: 'no' } }, /expected exists to be full/],
    ['fs', 'native', { operations: { write_at: 'no' } }, /expected write_at to be full/],
    ['plot', 'wasm', { operations: { paper: 'full' } }, /expected paper to be no/],
    ['plot', 'wasip2', { operations: { coordinates: 'no' } }, /expected coordinates to be full/],
    ['plot.export', 'wasm_gc', { status: 'full' }, /plot\.export\/wasm_gc: expected partial/],
    ['crypto', 'wasm_gc', { operations: { 'Random.bytes': 'no' } }, /expected Random.bytes to be full/],
    ['sys', 'js', { operations: { unknown: 'full' } }, /unknown: no operation evidence/],
    ['sync', 'wasip2', { status: 'partial' }, /unexplained WASI/],
  ]) {
    const support = name => {
      const cells = moduleTargetSupport(name)
      if (name === slug) {
        const cell = cells[column]
        cells[column] = { ...cell, ...patch, operations: { ...cell.operations, ...patch.operations } }
      }
      return cells
    }
    assert.match(checkTargetSupport({ support, report }).join(' '), expected)
  }
})

test('UUID generation requires the grant and a passing run on each WASI target', () => {
  const manifest = JSON.parse(read('tests/wasm-matrix/manifest.json'))
  const input = 'examples/environment.shiki'
  manifest.inputs.find(row => row.path === input).grants.random = false
  const bad = structuredClone(report)
  for (const target of ['wasm', 'wasip2:cli'])
    bad.results.find(row => row.id === input + '@' + target).run.exit = 1
  const errors = checkTargetSupport({ manifest, report: bad })
  assert.ok(errors.includes('uuid.v4: missing random grant'))
  for (const target of ['wasm', 'wasip2:cli'])
    assert.ok(errors.includes(input + '@' + target + ': missing passing execution'))
})

test('host and crypto claims require matching dispatch and executable fixtures', () => {
  const errors = checkTargetSupport({
    report,
    read: path => {
      const source = read(path)
      if (path === 'compiler/core_js.shiki') return source.replace('"parquetOp"', '""')
      if (path.endsWith('/core_js.rs')) return source.replaceAll('"pixelOp"', '""')
      if (path === 'compiler/shapes.shiki') return source.replaceAll('"Http.request"', '"Https.request"')
      if (path === 'compiler/compute_std.shiki') return source.replace('Crypto.es256_sign ', '')
      if (path.endsWith('/crypto.mjs')) return source.replace('case "Crypto.rs256_sign"', '')
      if (path.endsWith('/windows_native_hosts.rs')) return source.replaceAll('await Env.list(', '')
      return source
    },
  }).join('\n')
  for (const op of ['Http.request', 'Https.request', 'Crypto.rs256_sign', 'Crypto.es256_sign', 'SciFormat.parquet_decode', 'Raster.rgb', 'Env.list'])
    assert.ok(errors.includes(op), errors)
})

test('Wasm command support requires EnumSet, entropy denial and Unicode evidence', () => {
  const bad = structuredClone(report)
  bad.results.find(row => row.id === 'tests/wasm-matrix/capability/random.shiki#denied@wasm-gc').status = 'gap'
  bad.results.find(row => row.id === 'tests/wac/shiki/ledger/app.shiki@wasm').status = 'gap'
  const errors = checkTargetSupport({
    report: bad,
    builtin: name => ({ ...builtinTargetSupport(name), wasip2: { status: 'full' } }),
    read: path => read(path).replaceAll('shiki:unicode', 'removed'),
  }).join('\n')
  for (const term of ['EnumSet/wasip2', 'ledger/app.shiki@wasm', 'missing denial test', 'shiki:unicode'])
    assert.ok(errors.includes(term), errors)
})
