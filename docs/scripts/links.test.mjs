import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, readdirSync, readFileSync } from 'node:fs'
import test from 'node:test'

test('Pages links, assets and README point inside the built project', () => {
  const base = new URL(process.env.SHIKI_BASE || '/', 'https://ks250206.github.io')
  const pages = readdirSync('dist', {recursive: true}).filter(f => f.endsWith('.html'))
  assert.ok(
    pages.includes('index.html') &&
    pages.includes('playground/index.html') &&
    pages.includes('en/index.html') &&
    pages.includes('en/playground/index.html')
  )
  function check(link, origin) {
    const url = new URL(link, new URL(origin, base))
    if (url.origin !== base.origin) return
    assert.ok(url.pathname.startsWith(base.pathname), origin + ' links outside the site: ' + link)
    const path = decodeURIComponent(url.pathname.slice(base.pathname.length))
    const file = 'dist/' + path + (url.pathname.endsWith('/') ? 'index.html' : '')
    assert.ok(existsSync(file), origin + ' links to missing file ' + file)
    if (url.hash && file.endsWith('.html')) {
      const id = decodeURIComponent(url.hash.slice(1))
      assert.ok(readFileSync(file, 'utf8').includes('id="' + id + '"'), origin + ' broken anchor ' + link)
    }
  }
  for (const file of pages) {
    const html = readFileSync('dist/' + file, 'utf8')
    for (const [, link] of html.matchAll(/<(?:a|link|script|img)\s[^>]*?\b(?:href|src)="([^"]+)"/g)) {
      // Starlight emits canonical and alternate 404/ URLs for the static error document.
      if (file === '404.html' && (link === base.href + '404/' || link === base.href + 'en/404/')) continue
      check(link, file)
    }
  }
  for (const file of ['README.md', 'README.ja.md']) {
    const readme = readFileSync('../' + file, 'utf8')
    assert.ok(readme.includes('](' + base.href + ')'))
    for (const [, link] of readme.matchAll(/\]\((https:\/\/ks250206\.github\.io\/[^)]+)\)/g)) {
      check(link, file)
    }
  }
  for (const name of ['shiki.wasm', 'shiki-lang.vsix', 'pagefind/pagefind.js']) check(name, '')
  for (const file of pages.filter(p => p.startsWith('reference/std/') || p.startsWith('en/reference/std/'))) {
    const html = readFileSync('dist/' + file, 'utf8')
    const seen = new Set()
    for (const [, id] of html.matchAll(/\bid="([^"]+)"/g)) {
      assert.ok(!seen.has(id), `${file} has duplicate id="${id}"`)
      seen.add(id)
    }
  }
})

function checkBackendOracle(report) {
  assert.equal(report.oracle.valuesPerTarget, 286)
  assert.equal(report.oracle.trapChecks, 44)
  assert.deepEqual(report.oracle.targets, ['interpreter', 'native', 'wasm', 'js'])
  assert.equal(report.oracle.jsModuleRunner.oracleSha256, report.oracle.expectedSha256)
  assert.equal(report.oracle.jsModuleRunner.bareImportSilent, true)
  assert.equal(report.oracle.jsModuleRunner.trapChecks, 1)
  assert.equal(report.oracle.jsModuleRunner.bareImports, 2)
  assert.equal(report.oracle.jsModuleRunner.mainChecks, 2)
  assert.equal(report.oracle.differentialChecks.passingCases, 3)
  assert.equal(report.oracle.differentialChecks.trappingCases, 11)
  assert.equal(report.oracle.differentialChecks.totalRuns, 56)
  // ADR 0262: every run's actual route is accounted per target, and only explicit Core cases
  // that ran on "core" count as coreSucceeded: never "unsupported" or "legacy_fallback".
  const routes = report.oracle.pipelineAccounting
  const buckets = ['coreSucceeded', 'autoCore', 'unsupported', 'legacySucceeded', 'legacyFallback']
  assert.deepEqual(Object.keys(routes.targets).sort(), ['interpreter', 'js', 'native', 'wasm'])
  // ADR 0263: each registered Core case runs on "core" under --pipeline core and auto, and once
  // more on --pipeline legacy where available.
  const coreRuns = target => routes.coreCases.filter(c => c.targets.includes(target)).length
  for (const [target, row] of Object.entries(routes.targets)) {
    assert.equal(buckets.reduce((sum, b) => sum + row[b], 0), row.runs, target)
    assert.equal(row.unsupported, 1, target)
    assert.equal(row.coreSucceeded, coreRuns(target) + Number(target === 'js'), target)
    // Ordinary oracle runs and builds can also select Core automatically.
    // The seed native driver delegates five differential cases to its
    // evaluator. Stage 2 covers all fifteen on Core.
    if (target === 'native') assert.ok([0, 5].includes(row.legacyFallback))
    if (target === 'js') assert.equal(row.legacyFallback, 0)
    const otherAutoCore = { interpreter: 10, native: 15 - row.legacyFallback, wasm: 13, js: 17 }
    assert.equal(row.autoCore, coreRuns(target) + otherAutoCore[target], target)
    // ADR 0367 §non-preemption: on wasm, the 2 preemptive-spin cancellation
    // differential checks run on --pipeline legacy in addition to the oracle.
    const otherLegacy = { interpreter: 1, native: 1, wasm: 3, js: 0 }
    assert.equal(row.legacySucceeded, target === 'js' ? 0 : otherLegacy[target] + coreRuns(target), target)
  }
  assert.deepEqual(routes.coreCases.map(c => c.name),
    ['phase1b-branch-guarded-add', 'phase1b-branch-selected-overflow',
      'phase1c-dispatch', 'phase1c-cleanup',
      'phase1c-js-order', 'phase1c-js-ensures'])
  assert.ok(routes.targets.interpreter.coreSucceeded > 0)
  for (const c of routes.coreCases) {
    assert.deepEqual(c.targets, ['interpreter', 'native', 'wasm', 'js'], c.name)
    assert.match(c.coreIrSha256, /^[0-9a-f]{64}$/, c.name)
  }
  for (const b of [...buckets, 'runs']) {
    assert.equal(routes.totals[b], Object.values(routes.targets).reduce((sum, row) => sum + row[b], 0), b)
  }
  assert.equal(routes.totals.coreSucceeded, routes.coreCases.reduce((sum, c) => sum + c.targets.length, 1))
  assert.equal(routes.unsupportedProbes, 4)
  assert.equal(routes.fallbackDetection.forcedRuns, 3)
  assert.equal(routes.fallbackDetection.detected, 3)
  for (const target of ['interpreter', 'native', 'wasm', 'js']) {
    assert.equal(report.oracle.observedSha256[target], report.oracle.expectedSha256)
  }
}

if (process.env.SHIKI_BACKEND_REPORT) {
  test('backend oracle and Core route accounting', () => {
    const report = JSON.parse(readFileSync(process.env.SHIKI_BACKEND_REPORT, 'utf8'))
    assert.equal(report.status, 'passed')
    checkBackendOracle(report)
  })
}

test('published compatibility evidence matches the tested revision', () => {
  if (!process.env.GITHUB_SHA && !existsSync('dist/conformance.json')) return
  const report = JSON.parse(readFileSync('dist/conformance.json', 'utf8'))
  const capabilities = JSON.parse(readFileSync('../capabilities.json', 'utf8'))
  const baseline = JSON.parse(readFileSync('../specification/edition-2026.json', 'utf8'))
  if (process.env.GITHUB_SHA) assert.equal(report.revision, process.env.GITHUB_SHA)
  assert.equal(report.compiler, 'shiki ' + capabilities.version)
  assert.equal(report.compatibility.methodsChecked, Object.keys(baseline.methods).length)
  assert.equal(report.status, 'passed')
  assert.equal(report.migration.previous, 'shiki 0.9.0-dev')
  assert.equal(report.developmentMigration.previous, 'shiki 1.0.0-dev')
  assert.equal(report.developmentCompatibility.methodsChecked, 46)
  checkBackendOracle(report)
  assert.equal(report.gradients.valuesPerTarget, 84)
  assert.equal(report.gradients.tolerance, 1e-11)
  assert.equal(report.linearSystems.valuesPerTarget, 32)
  assert.equal(report.linearSystems.tolerance, 1e-11)
  assert.equal(report.fourier.valuesPerTarget, 64)
  assert.equal(report.fourier.tolerance, 1e-10)
  for (const target of ['interpreter', 'native', 'wasm']) {
    const grad = report.gradients.maxAbsoluteError[target]
    assert.ok(Number.isFinite(grad) && grad >= 0 && grad <= report.gradients.tolerance)
    const linear = report.linearSystems.maxAbsoluteError[target]
    assert.ok(Number.isFinite(linear) && linear >= 0 && linear <= report.linearSystems.tolerance)
    const error = report.fourier.maxAbsoluteError[target]
    assert.ok(Number.isFinite(error) && error >= 0 && error <= report.fourier.tolerance)
  }
  const page = readFileSync('dist/reference/compatibility/index.html', 'utf8')
  assert.ok(page.includes('conformance.json'))
})

test('published archives and lockfiles match the tested revision', () => {
  const revision = process.env.GITHUB_SHA
  if (!revision && !existsSync('dist/downloads')) return
  const read = file => JSON.parse(readFileSync(file, 'utf8'))
  const hash = file => createHash('sha256').update(readFileSync(file)).digest('hex')
  const audit = read('dist/audit.json')
  const report = read('dist/conformance.json')
  const page = readFileSync('dist/guide/rc/index.html', 'utf8')
  if (revision) assert.equal(audit.revision, revision)
  for (const file of ['Cargo.lock', 'docs/package-lock.json', 'editors/vscode/package-lock.json']) {
    const lock = audit.lockfiles[file]
    assert.equal(lock.sha256, hash('../' + file))
    assert.equal(lock.vulnerabilities, 0)
    assert.ok(lock.dependencies > 0)
  }
  const linux = 'x86_64-unknown-linux-gnu'
  const version = read('../capabilities.json').version
  const prOnly = process.env.GITHUB_EVENT_NAME === 'pull_request'
  for (const target of [linux, 'aarch64-apple-darwin', 'x86_64-pc-windows-msvc']) {
    const stem = 'shiki-' + version + '-' + target
    const path = 'dist/downloads/' + stem
    if ((!revision || (prOnly && target !== linux)) && !existsSync(path + '.json')) continue
    const info = read(path + '.json')
    if (revision) assert.equal(info.revision, revision)
    if (target === linux) assert.equal(info.cliSha256, report.cliSha256)
    assert.equal(info.status, 'passed')
    assert.equal(info.target, target)
    assert.equal(info.version, version)
    assert.equal(info.file, stem + '.zip')
    assert.equal(info.sha256, hash(path + '.zip'))
    assert.equal(readFileSync(path + '.zip.sha256', 'utf8'), info.sha256 + '  ' + info.file + '\n')
    assert.ok(page.includes(info.sha256) && page.includes(info.file + '.sha256'))
  }
})

test('guide contains every feature and its status in doctor order', () => {
  const html = readFileSync('dist/reference/status/index.html', 'utf8')
  const { features } = JSON.parse(readFileSync('../capabilities.json', 'utf8'))
  assert.deepEqual(Array.from(html.matchAll(/data-status="(\w+)"/g), m => m[1]),
    features.map(row => row[1]))
  const criteria = JSON.parse(readFileSync('../specification/support.json', 'utf8'))
  for (const [name] of features) assert.ok(html.includes(criteria[name].ja[0]), name)
  const enHtml = readFileSync('dist/en/reference/status/index.html', 'utf8')
  assert.deepEqual(Array.from(enHtml.matchAll(/data-status="(\w+)"/g), m => m[1]),
    features.map(row => row[1]))
  for (const [name] of features) assert.ok(enHtml.includes(name), name)
})

test('current CLI labels and historical review links survive the site build', () => {
  const { version } = JSON.parse(readFileSync('../capabilities.json', 'utf8'))
  for (const locale of ['', 'en/']) {
    const guide = readFileSync('dist/' + locale + 'guide/rc/index.html', 'utf8')
    const compatibility = readFileSync('dist/' + locale + 'reference/compatibility/index.html', 'utf8')
    assert.ok(guide.includes(`shiki ${version}`))
    assert.ok(compatibility.includes(`>${version}</code>`) ||
      compatibility.includes(`>shiki ${version}</code>`))
    for (const ext of ['md', 'json']) {
      const path = 'specification/reviews/1.44.0-dev.' + ext
      assert.ok(existsSync('../' + path) && compatibility.includes(`/${path}"`), path)
    }
  }
})
