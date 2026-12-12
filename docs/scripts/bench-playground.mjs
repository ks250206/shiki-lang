// Run from docs after SHIKI_BASE=/shiki-lang/ npm run build.
// Use a fresh Chromium context for each load. Pace only the gzip Wasm body,
// keeping the editor assets local so the compiler's cost is easy to compare.
import { strict as assert } from 'node:assert'
import { execFileSync } from 'node:child_process'
import { readdirSync, readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { extname, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { gzipSync } from 'node:zlib'
import { chromium } from 'playwright-core'

const root = resolve(process.argv[2] || 'dist')
const rate = Number(process.argv[3] ?? 10)
assert(Number.isFinite(rate) && rate >= 0, 'Expected a nonnegative Mbit/s rate (0 for unlimited)')
const files = new Set(readdirSync(root, {recursive: true}))
const prefix = process.env.SHIKI_BASE || '/shiki-lang/'
const types = {'.html':'text/html', '.js':'text/javascript', '.css':'text/css', '.svg':'image/svg+xml', '.wasm':'application/wasm'}
const wasm = readFileSync(resolve(root, 'shiki.wasm'))
const compressed = gzipSync(wasm)
const server = createServer(async (req, res) => {
  const url = new URL(req.url, 'http://localhost')
  let name = url.pathname.slice(prefix.length)
  if (name.endsWith('/')) name += 'index.html'
  if (!url.pathname.startsWith(prefix) || !files.has(name)) {
    res.writeHead(404).end()
    return
  }
  const headers = {'Content-Type':types[extname(name)] || 'application/octet-stream'}
  if (name !== 'shiki.wasm') {
    res.writeHead(200, headers).end(readFileSync(resolve(root, name)))
    return
  }
  res.writeHead(200, {...headers, 'Content-Encoding':'gzip', 'Content-Length':compressed.length})
  if (rate) {
    const start = performance.now()
    const step = Math.max(1, Math.ceil(rate * 1250))
    for (let pos = 0; pos < compressed.length; pos += step) {
      const end = Math.min(pos + step, compressed.length)
      const wait = start + end / (rate * 125) - performance.now()
      if (wait > 0) await sleep(wait)
      if (res.destroyed) return
      res.write(compressed.subarray(pos, end))
    }
    res.end()
  } else res.end(compressed)
})
const executablePath = process.env.CHROME_BIN ||
  execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding:'utf8'}).trim()
const browser = await chromium.launch({executablePath})
try {
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  const url = 'http://127.0.0.1:' + server.address().port + prefix + 'playground/?example=hello'
  const measurements = []
  for (let i = 0; i < 5; i++) {
    const context = await browser.newContext()
    const page = await context.newPage()
    await page.goto(url, {waitUntil:'domcontentloaded'})
    await page.locator('.cm-content').waitFor()
    const result = await page.evaluate(async () => {
      const output = document.getElementById('output')
      const calculate = () => new Promise((resolve, reject) => {
        const timeout = setTimeout(() => reject(new Error('Playground timed out')), 30000)
        const observer = new MutationObserver(() => {
          if (!['success', 'error'].includes(output.dataset.state)) return
          observer.disconnect()
          clearTimeout(timeout)
          if (output.textContent !== 'Hello, Shiki!\n') reject(new Error(output.textContent))
          else resolve(performance.now())
        })
        observer.observe(output, {attributes:true})
        document.getElementById('run').click()
      })
      const click = performance.now()
      const first = await calculate()
      const warm = []
      for (let i = 0; i < 5; i++) {
        const before = performance.now()
        warm.push(await calculate() - before)
      }
      const resources = performance.getEntriesByType('resource').filter(e => e.name.endsWith('/shiki.wasm'))
      const bytes = resources.reduce((sum, e) => sum + e.encodedBodySize, 0)
      return {bytes, first, clickToResult:first - click, warm}
    })
    assert.equal(result.bytes, compressed.length)
    measurements.push(result)
    await context.close()
  }
  const median = samples => samples.sort((a, b) => a - b)[Math.floor(samples.length / 2)]
  console.log(JSON.stringify({
    chromium:browser.version(), wasmBytes:wasm.length, gzipBytes:compressed.length, mbps:rate,
    navigationMs:median(measurements.map(m => m.first)),
    firstClickMs:median(measurements.map(m => m.clickToResult)),
    repeatMs:median(measurements.flatMap(m => m.warm)), measurements,
  }))
} finally {
  server.close()
  await browser.close()
}
