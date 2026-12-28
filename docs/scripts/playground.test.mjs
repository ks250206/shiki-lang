// Exercise the built Starlight page, including the worker lifecycle and
// CodeMirror edit events that are absent from the direct WASI tests.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readdirSync, readFileSync } from 'node:fs'
import { extname } from 'node:path'
import { chromium } from 'playwright-core'
import { EXTRA_BUILTIN_METHODS } from '../src/extra-builtins.mjs'

const types = {'.js':'text/javascript', '.css':'text/css', '.html':'text/html', '.svg':'image/svg+xml', '.wasm':'application/wasm'}
const path = process.env.SHIKI_BASE || '/'
const base = 'https://guide.test' + path
const built = new Set(readdirSync('dist', {recursive:true}))
async function serveGuide(page, rejectWasm = () => false) {
  await page.route('**/*', route => {
    const url = new URL(route.request().url())
    if (!url.href.startsWith(base)) return route.abort()
    let file = url.pathname.slice(path.length)
    if (!file || file.endsWith('/')) file += 'index.html'
    if (!built.has(file)) return route.abort()
    if (file === 'shiki.wasm' && rejectWasm()) {
      return route.fulfill({status:503, body:''})
    }
    return route.fulfill({body:readFileSync('dist/' + file), contentType:types[extname(file)] || 'application/octet-stream'})
  })
}

test('switching the ndarray project to Notebook retains code and runs after approval', async t => {
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding:'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  t.after(() => browser.close())
  const page = await browser.newPage()
  await serveGuide(page)
  await page.goto(base + 'playground/?example=ndarray')
  const editor = page.locator('.cm-content')
  await editor.waitFor()
  const before = await editor.textContent()
  await page.locator('#book-mode').click()
  assert.equal(await page.locator('#samples').inputValue(), 'ndarray')
  assert.equal(await editor.textContent(), before)
  await page.locator('#run').click()
  const results = page.locator('#book-output')
  await results.getByRole('checkbox').check()
  await results.locator('.approve').click()
  await results.locator('[data-cell="main"][data-status="computed"]').waitFor()
  assert.match(await results.textContent(), /\[13, 26, 12, 25, 11, 24\]/)
  await page.locator('#program-mode').click()
  assert.equal(await editor.textContent(), before)
})

test('Notebook mode handles edits, approvals, charts and switching back to a program', async t => {
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding:'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  t.after(() => browser.close())
  for (const width of [390, 1280]) {
    const page = await browser.newPage({viewport:{width, height:920}})
    const errors = []
    let fetches = 0, rejectNext = false
    page.on('request', r => { if (r.url() === base + 'shiki.wasm') fetches++ })
    page.on('pageerror', e => errors.push(e.message))
    page.setDefaultTimeout(10000)
    await serveGuide(page, () => {
      if (!rejectNext) return false
      rejectNext = false
      return true
    })
    await page.goto(base)
    await page.getByRole('link',{name:'なぜ Shiki？',exact:true}).first().click()
    assert.equal(new URL(page.url()).pathname, path+'guide/why/')
    await page.goto(base + 'playground/')
    await page.locator('.cm-content').waitFor()
    await page.locator('#book-mode').click()
    assert.equal(await page.locator('#samples').inputValue(), 'notebook')
    const calculate = () => page.locator('#run').click()
    const results = page.locator('#book-output')
    await calculate()
    await results.getByText('42', {exact:true}).waitFor()
    await results.getByRole('checkbox').check()
    await results.locator('.approve').click()
    await results.locator('[data-cell="show"] pre').waitFor()
    assert.equal(await results.locator('[data-cell="show"] pre').textContent(), '42\n')
    assert.equal(await results.getByRole('checkbox').isChecked(),false)
    const editor = page.locator('.cm-content')
    await editor.click()
    await page.keyboard.press('ControlOrMeta+a')
    await page.keyboard.insertText(readFileSync('../examples/notebook.shiki','utf8').replace('20', '21'))
    await page.keyboard.press('ControlOrMeta+Enter')
    await results.locator('[data-cell="answer"][data-status="computed"] pre').waitFor()
    assert.equal(await results.locator('[data-cell="answer"] pre').textContent(), '44')
    assert.equal(await results.locator('[data-cell="unrelated"]').getAttribute('data-status'), 'cached')
    assert.equal(await results.locator('[data-cell="show"]').getAttribute('data-status'), 'approval_required')
    await page.selectOption('#samples','notebook-plot')
    await calculate()
    await results.getByRole('button',{name:'拡大', exact:true}).click()
    assert.equal(await results.locator('output').first().textContent(), '200%')
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
    await page.selectOption('#samples', 'portable-async')
    await calculate()
    await page.locator('#output').getByText('Err("timeout")').waitFor()
    assert.equal(await page.locator('#output').textContent(), '4\n5\n[16, 25]\nErr("timeout")\n')
    await page.selectOption('#samples','resistance')
    const starts = []
    page.on('worker', worker => starts.push(worker))
    await calculate()
    await page.locator('#output').getByText('2.5 Ohm').waitFor()
    // Reuse the worker, but never guest memory, in-memory files or output.
    const worker = starts[0]
    assert.ok(worker)
    const replace = async text => {
      await editor.click()
      await page.keyboard.press('ControlOrMeta+a')
      await page.keyboard.insertText(text)
    }
    await replace('fn main() effects { Console } { println("after edit") }')
    await calculate()
    await page.locator('#output').getByText('after edit', {exact:true}).waitFor()
    assert.equal(starts.length, 1)
    await replace('fn main() effects { Console } { eprintln("注意") }')
    await calculate()
    await page.locator('#output').getByText('注意', {exact:true}).waitFor()
    await replace('fn main() { let n: Int = true }')
    await calculate()
    await page.locator('#output').getByText(/SHK-T001/).waitFor()
    assert.equal(starts.length, 1)
    await replace('fn main() { while true {} }')
    await calculate()
    // Termination and the next worker's first reply can arrive in either order.
    const closed = worker.waitForEvent('close', {timeout:15000})
    await page.locator('#stop').click()
    await replace('fn main() effects { Console } { println(81) }')
    await calculate()
    await page.locator('#output').getByText('81', {exact:true}).waitFor()
    await closed
    assert.equal(starts.length, 2)
    assert.equal(fetches, 1)
    if (width === 1280) {
      // A failed speculative request must not permanently cache a rejection.
      rejectNext = true
      const failed = page.waitForResponse(r => r.url() === base + 'shiki.wasm' && r.status() === 503)
      await page.goto(base + 'playground/?example=hello')
      await failed
      await editor.waitFor()
      await calculate()
      await page.locator('#output').getByText('Hello, Shiki!', {exact:true}).waitFor()
      assert.equal(fetches, 3)
    }
    assert.deepEqual(errors,[])
    await page.close()
  }
})

test('standard library keeps one compact search row above the API cards', async t => {
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding:'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  t.after(() => browser.close())
  for (const prefix of ['', 'en/']) {
    for (const width of [390, 1280]) {
      const page = await browser.newPage({
        viewport:{width,height:920}, reducedMotion:'reduce', colorScheme: width === 390 ? 'dark' : 'light',
      })
      await serveGuide(page)
      await page.goto(base + prefix + 'reference/std/#std-exact-BigInt-add')
      const bar = page.locator('.filters')
      const row = bar.locator('.search-row')
      const input = row.locator('input#find-api[type=search][autocomplete=off][aria-keyshortcuts="/"]')
      const toggle = row.locator('button[aria-controls="api-filters"]')
      const panel = bar.locator('#api-filters')
      await input.waitFor()
      assert.equal(await row.locator('.search-kbd').textContent(), '/')
      assert.match(await row.locator('[role=status] .result-count').textContent(), /^\d+$/)
      assert.equal(await toggle.getAttribute('aria-expanded'), 'false')
      assert.ok(await panel.isHidden())
      const bounds = await bar.boundingBox()
      t.diagnostic(`${prefix || 'ja/'} at ${width}px: ${bounds.height}px sticky row`)
      assert.equal(await bar.evaluate(el => getComputedStyle(el).position), 'sticky')
      assert.ok(await bar.evaluate(el => Math.abs(el.getBoundingClientRect().top - parseFloat(getComputedStyle(el).top)) < 1))
      assert.ok(bounds.height >= 44 && bounds.height <= 52, JSON.stringify(bounds))
      assert.ok((await page.locator('#std-exact-BigInt-add').boundingBox()).y >= bounds.y + bounds.height)
      await page.keyboard.press('/')
      assert.ok(await input.evaluate(el => el === document.activeElement))
      await page.keyboard.press('Tab')
      await page.keyboard.press('Enter')
      assert.equal(await toggle.getAttribute('aria-expanded'), 'true')
      assert.ok(await panel.locator('.cat-pills').isVisible())
      await panel.locator('[data-cat]:not([data-cat=all])').first().click()
      await panel.locator('[data-target-filter=native]').click()
      await page.keyboard.press('Escape')
      assert.ok(await toggle.evaluate(el => el === document.activeElement))
      assert.equal(await toggle.getAttribute('aria-expanded'), 'false')
      assert.match(await toggle.textContent(), /\(2\)/)
      assert.equal((await bar.boundingBox()).height, bounds.height)
      assert.ok(await row.evaluate(el => el.scrollWidth <= el.clientWidth))
      await row.locator('.filter-reset').click()
      assert.equal(await panel.locator('[data-cat=all]').getAttribute('aria-pressed'), 'true')
      assert.equal(await panel.locator('[data-target-filter=all]').getAttribute('aria-pressed'), 'true')
      await toggle.click()
      assert.ok(await panel.isVisible())
      if (width === 1280) assert.ok(await row.locator('.search-kbd').isVisible())
      await input.click()
      assert.ok(await panel.isHidden())
      assert.ok(await row.locator('.search-kbd').isHidden())
      await input.fill('BigInt')
      await toggle.click()
      assert.ok(await panel.isVisible())
      assert.ok(await row.locator('.search-kbd').isHidden())
      await page.mouse.click(2, 800)
      assert.ok(await panel.isHidden())
      await page.close()
    }
  }
})

test('standard library search, public declarations and deep links', async t => {
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding:'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  t.after(() => browser.close())
  for (const width of [390, 1280]) {
    const page = await browser.newPage({viewport:{width,height:920}})
    const errors = []
    page.on('pageerror', e => errors.push(e.message))
    page.setDefaultTimeout(10000)
    await serveGuide(page)
    await page.goto(base + 'reference/std/#std-exact-BigInt-add')
    await page.locator('#std-exact-BigInt-add').waitFor()
    const input = page.locator('#find-api')
    const matches = page.locator('[data-api]:visible')
    const modules = readdirSync('../crates/shiki-syntax/std', {recursive: true}).filter(f =>
      f.endsWith('.shiki') && f !== 'sync_extensions.shiki' && !f.startsWith('plot/export/'))
    assert.equal(await page.locator('#modules details').count(), modules.length)
    const api = JSON.parse(readFileSync('../specification/edition-2026.json'))
    const methods = page.locator('#methods [data-api]')
    assert.equal(await methods.count(), Object.keys(api.methods).length + Object.keys(EXTRA_BUILTIN_METHODS).length)
    assert.equal(await page.locator('[data-api="Complex[F64].sqrt"]').count(), 1)
    assert.equal(await page.locator('[data-api="Soa.from_array"]').count(), 1)
    assert.equal(await page.locator('[data-api="std.plot.export.encode"]').count(), 1)
    assert.equal(await page.locator('[data-api^="std.plot.export.bitmap."]').count(), 0)
    assert.equal(await page.locator('[data-api="std.data.field"]').count(),0)
    assert.doesNotMatch(await page.locator('[data-api="std.numpy.NDArray"]').textContent(), /storage/)
    assert.match(await page.locator('#std-exact-BigInt-add').textContent(), /impl BigInt/)
    await input.fill('std.numeric.min_int!')
    assert.match(await matches.first().textContent(), /macro min_int/)
    await input.fill('std.process.checked')
    assert.match(await matches.first().textContent(), /async fn checked/)
    await input.fill('std.eis.impedance')
    assert.equal(await matches.count(), 1)
    await input.fill('time.parse')
    assert.equal(await page.locator('#modules h2 span').textContent(),'2 件')
    assert.equal(await page.locator('#std-time summary span').textContent(),'2 件')
    assert.deepEqual((await matches.evaluateAll(items => items.map(i => i.dataset.api))).sort(), ['std.time.parse', 'std.time.parse_with'])
    assert.match(await page.locator('[data-api="std.time.parse"]').textContent(), /Result\[Timestamp, String\]/)
    assert.match(await page.locator('[data-api="std.time.parse_with"]').textContent(), /Result\[Local, String\]/)
    await input.fill('画像 resize')
    assert.deepEqual(await matches.evaluateAll(items => items.map(i => i.dataset.api)), ['std.image.resize', 'std.image.Image.resize'])
    await input.fill('String.byte_len')
    assert.equal(await matches.count(),1)
    await input.fill('WebSocket')
    assert.ok(await page.locator('a[data-terms][href="../http/"]').isVisible())
    for (const query of ['WebSocket.send_binary', 'Http2.connect', 'Http3.request', 'WebRtc.loopback']) {
      await input.fill(query)
      assert.ok(await page.locator('a[data-terms][href="../http/"]').isVisible())
    }
    for (const query of ['Random.bytes', 'Http.handle_request', 'Fs.handle_read']) {
      await input.fill(query)
      assert.ok(await page.locator('a[data-terms][href="../effects/"]').isVisible())
    }
    for (const name of ['std.http.route', 'std.web.http3', 'std.random.sample', 'std.crypto.ed25519_sign']) {
      await input.fill(name)
      assert.ok(await page.locator('[data-api="' + name + '"]').isVisible())
    }
    await input.fill('no_such_method')
    assert.equal(await matches.count(),0)
    assert.match(await page.locator('.catalog [role=status]').textContent(), /該当する標準モジュール/)
    await input.fill('Tensor')
    assert.ok(await matches.count() > 1)
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
    assert.deepEqual(errors,[])
    await page.close()
  }
})

test('per-module and built-in API pages render examples, type links and launch Playground', async t => {
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding:'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  t.after(() => browser.close())
  for (const width of [390, 1280]) {
    const page = await browser.newPage({viewport:{width, height:920}})
    const errors = []
    page.on('pageerror', e => errors.push(e.message))
    page.setDefaultTimeout(10000)
    await serveGuide(page)

    // Portal category filter pill & link into dedicated std module page.
    await page.goto(base + 'reference/std/')
    await page.locator('.filter-toggle').click()
    await page.locator('.cat-pill[data-cat="math"]').click()
    assert.ok(await page.locator('#std-linalg').isVisible())
    assert.equal(await page.locator('#std-image').isVisible(), false)
    await page.locator('.cat-pill[data-cat="all"]').click()
    await page.keyboard.press('Escape')
    assert.ok(await page.locator('#std-exact').isVisible())

    // Dedicated std module page (rustdoc / pkg.go.dev layout).
    await page.locator('#std-exact .mod-name').click()
    await page.waitForURL(base + 'reference/std/exact/')
    assert.ok(await page.locator('.api-example-card .api-code .tk-kw').first().isVisible())
    assert.ok(await page.locator('#BigInt .api-impl-block').isVisible())
    assert.ok(await page.locator('#BigInt\\.add').isVisible())
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))

    // Dedicated built-in type page + clickable cross-link + Playground ?code= execution.
    await page.goto(base + 'reference/std/builtin/String/')
    assert.ok(await page.locator('.api-example-card .api-play-btn').first().isVisible())
    assert.ok(await page.locator('.api-sig a.tk-link').first().isVisible())
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))

    await page.locator('.api-example-card .api-play-btn').first().click()
    await page.waitForURL(/\/playground\/\?code=/)
    await page.locator('.cm-content').waitFor()
    await page.locator('#run').click()
    await page.locator('#output').getByText('hello-world').waitFor()
    assert.deepEqual(errors, [])
    await page.close()
  }
})
