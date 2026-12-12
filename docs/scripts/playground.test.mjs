// Exercise the built Starlight page, including the worker lifecycle and
// CodeMirror edit events that are absent from the direct WASI tests.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readdirSync, readFileSync } from 'node:fs'
import { extname } from 'node:path'
import { chromium } from 'playwright-core'

const types = {'.js':'text/javascript', '.css':'text/css', '.html':'text/html', '.svg':'image/svg+xml', '.wasm':'application/wasm'}
const path = process.env.SHIKI_BASE || '/'
const base = 'https://guide.test' + path
const built = new Set(readdirSync('dist', {recursive:true}))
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
    await page.route('**/*', route => {
      const url = new URL(route.request().url())
      if (!url.href.startsWith(base)) return route.abort()
      let file = url.pathname.slice(path.length)
      if (!file || file.endsWith('/')) file += 'index.html'
      if (!built.has(file)) return route.abort()
      if (file === 'shiki.wasm' && rejectNext) {
        rejectNext = false
        return route.fulfill({status:503, body:''})
      }
      return route.fulfill({body:readFileSync('dist/' + file), contentType:types[extname(file)] || 'application/octet-stream'})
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
    await page.keyboard.press('Control+a')
    await page.keyboard.insertText(readFileSync('../examples/notebook.shiki','utf8').replace('20', '21'))
    await page.keyboard.press('Control+Enter')
    await results.locator('[data-cell="answer"][data-status="computed"] pre').waitFor()
    assert.equal(await results.locator('[data-cell="answer"] pre').textContent(), '44')
    assert.equal(await results.locator('[data-cell="unrelated"]').getAttribute('data-status'), 'cached')
    assert.equal(await results.locator('[data-cell="show"]').getAttribute('data-status'), 'approval_required')
    await page.selectOption('#samples','notebook-plot')
    await calculate()
    await results.getByRole('button',{name:'拡大', exact:true}).click()
    assert.equal(await results.locator('output').first().textContent(), '200%')
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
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
      await page.keyboard.press('Control+a')
      await page.keyboard.insertText(text)
    }
    await replace('fn main() effects { Console } { println("after edit") }')
    await calculate()
    await page.locator('#output').getByText('after edit', {exact:true}).waitFor()
    assert.equal(starts.length, 1)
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
