// Load the emitted modules with the same fetch and script APIs used in a web app.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { chromium } from 'playwright-core'

test('Chromium loads generated ES modules and Wasm libraries with no host imports', async t => {
  const dir = mkdtempSync(join(tmpdir(), 'shiki-web-'))
  t.after(() => rmSync(dir, {recursive: true, force: true}))
  const cli = process.env.SHIKI_BIN || '../target/debug/shiki'
  function compile(file, target, name) {
    execFileSync(cli, ['build', '../examples/' + file + '.shiki', '--target', target, '-o', join(dir, name)])
  }
  compile('interop/calibration', 'browser', 'sample.mjs')
  compile('javascript/readings', 'js', 'readings.mjs')
  const files = new Map(readdirSync(dir).map(name => ['/' + name, readFileSync(join(dir, name))]))
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding: 'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  t.after(() => browser.close())
  const page = await browser.newPage()
  await page.route('**/*', route => {
    const { pathname: path } = new URL(route.request().url())
    if (path === '/') return route.fulfill({contentType: 'text/html', body: '<!doctype html><title>Shiki</title>'})
    const body = files.get(path)
    if (!body) return route.abort()
    return route.fulfill({contentType: path.endsWith('.wasm') ? 'application/wasm' : 'text/javascript', body})
  })
  await page.goto('https://example.test/')
  const result = await page.evaluate(async () => {
    const js = await import('/readings.mjs')
    const { instantiate, url } = await import('/sample.mjs')
    const bytes = await (await fetch(url)).arrayBuffer()
    const api = instantiate(bytes)
    return {
      imports: WebAssembly.Module.imports(new WebAssembly.Module(bytes)),
      pair: Array.from(api.calibrate(Float64Array.of(1.25, 2.5), 0.25)),
      label: api.label('測定🧪'),
      integer: api.combine(9007199254740993n, 1n).toString(),
      squared: String(await js.energy(Promise.resolve(3n), 4n)),
      calibrated: js.calibrate({tag: 'Some', value: 40n}, n => js.adjust(n, 2n)),
    }
  })
  assert.deepEqual(result, {
    imports: [], pair: [1, 2.25], label: 'sample 測定🧪', integer: '9007199254740994',
    squared: '25', calibrated: {tag: 'Ok', value: 42n},
  })
})
