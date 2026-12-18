// Run the shared Playground and Notebook renderer with a real SVG layout,
// event handlers, browser download and PNG decoder.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { chromium } from 'playwright-core'
import sharp from 'sharp'
import { execute } from '../src/runner.mjs'

test('zoom, pan, reset, legend and two-panel PNG in Chromium', async () => {
  const wasm = await WebAssembly.compile(readFileSync('public/shiki.wasm'))
  const source = name => readFileSync('../examples/plot/' + name, 'utf8')
  const result = await execute(wasm, {'main.shiki': source('main.shiki'), 'chart.shiki': source('chart.shiki')}, 'run')
  assert.equal(result.code, 0, result.stderr)
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding: 'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  try {
    const page = await browser.newPage()
    const renderer = readFileSync('../crates/shiki-cli/src/plot.mjs', 'utf8')
    await page.addScriptTag({type: 'module', content: renderer + '\nwindow.draw = s => renderPlot(document.body, readPlot(s))'})
    await page.waitForFunction(() => typeof window.draw === 'function')
    await page.evaluate(text => window.draw(text), result.stdout)
    const x = async () => Number(await page.locator('circle').first().getAttribute('cx'))
    const button = name => page.getByRole('button', {name, exact: true})
    const original = await x()
    await button('拡大').click()
    const zoomed = await x()
    assert.equal(await page.locator('output').first().textContent(), '200%')
    assert.ok(zoomed < original)
    await page.locator('svg').first().press('ArrowRight')
    assert.ok(await x() < zoomed)
    await button('リセット').click()
    assert.equal(await x(), original)
    const legend = page.locator('[aria-pressed]').first()
    await legend.click()
    assert.equal(await page.locator('polyline').count(), 0)
    assert.equal(await page.locator('circle').count(), 6)
    await legend.click()
    assert.equal(await page.locator('polyline').count(), 1)

    const pending = page.waitForEvent('download')
    await button('PNG に保存').click()
    const download = await pending
    assert.equal(download.suggestedFilename(), 'shiki.png')
    const png = sharp(await download.path())
    const {format, width, height} = await png.metadata()
    assert.deepEqual([format, width, height], ['png', 1160, 1480])
    // Each panel must contain series ink (#126b70) below its legend.
    for (const top of [160, 848]) {
      const pixels = await png.clone().extract({left: 0, top, width, height: 570}).removeAlpha().raw().toBuffer()
      let ink = 0
      for (let i = 0; i < pixels.length; i += 3) {
        if (pixels[i] === 18 && pixels[i + 1] === 107 && pixels[i + 2] === 112) ink++
      }
      assert.ok(ink > 100, 'missing series at ' + top)
    }
  } finally {
    await browser.close()
  }
})

test('auto log axes preserve geometric spacing on zoom and reject invalid scales', async () => {
  const wasm = await WebAssembly.compile(readFileSync('public/shiki.wasm'))
  const result = await execute(wasm, {'main.shiki': `
import std.plot as plot
fn chart() -> Result[String, String] {
  let s = plot.line("x", ("s",[1.0,10.0,100.0]), ("V",[0.1,1.0,10.0]))
  let p = plot.auto_panel("t","u",[s,s,s,s,s,s],true,true)?
  plot.show("log",[p])
}
fn main() effects { Console } { println(chart().unwrap_or("")) }
`}, 'run')
  assert.equal(result.code, 0, result.stderr)
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding: 'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  try {
    const page = await browser.newPage()
    const renderer = readFileSync('../crates/shiki-cli/src/plot.mjs', 'utf8')
    await page.addScriptTag({type:'module', content: renderer + '\nwindow.draw = s => renderPlot(document.body, readPlot(s)); window.check = readPlot'})
    await page.evaluate(text => window.draw(text), result.stdout)
    assert.equal(await page.locator('[aria-pressed]').count(), 6)
    const coords = () => page.locator('circle').evaluateAll(nodes => nodes.slice(0,3).map(n=>+n.getAttribute('cx')))
    const [a,b,c] = await coords()
    assert.ok(Math.abs(a+c-2*b) < 1e-8)
    await page.getByRole('button', {name:'拡大',exact:true}).click()
    const [d,e,f] = await coords()
    assert.ok(d<a && f>c && Math.abs(e-b)<1e-8)
    const invalid = JSON.parse(result.stdout)
    invalid.panels[0].x.low = 0
    assert.equal(await page.evaluate(x=>window.check(JSON.stringify(x)),invalid), null)
  } finally {
    await browser.close()
  }
})

test('publication displays a physical page, styled uncertainty and math labels without parsing markup', async () => {
  const wasm = await WebAssembly.compile(readFileSync('public/shiki.wasm'))
  const source = readFileSync('../examples/plot/publication.shiki','utf8')
  const result = await execute(wasm, {'main.shiki': source}, 'run')
  assert.equal(result.code, 0, result.stderr)
  const fig = JSON.parse(result.stdout)
  assert.equal(fig.shiki_plot, 2)
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding:'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  try {
    const page = await browser.newPage()
    const renderer = readFileSync('../crates/shiki-cli/src/plot.mjs', 'utf8')
    await page.addScriptTag({type:'module', content: renderer + '\nwindow.draw = s => renderPlot(document.body,readPlot(s)); window.check = readPlot'})
    await page.evaluate(text=>window.draw(text),result.stdout)
    const svg = page.getByRole('img',{name:'Ionic conductivity'})
    const box = await svg.boundingBox()
    assert.ok(Math.abs(box.width - 89*96/25.4) < 0.05)
    assert.ok(Math.abs(box.height - 65*96/25.4) < 0.05)
    assert.equal(await svg.getAttribute('font-family'), 'Arial')
    assert.equal(await svg.locator('text').first().getAttribute('font-size'), '7')
    assert.equal(await svg.locator('path.line').getAttribute('stroke-dasharray'), '4 2')
    assert.equal(await svg.locator('path.error').count(), 1)
    assert.equal(await svg.locator('path.band').count(), 1)
    assert.deepEqual(await svg.locator('tspan[baseline-shift="super"]').allTextContents(), ['-1','+'])
    assert.equal(await svg.locator('tspan[baseline-shift="sub"]').textContent(), 'ion')
    const invalid = structuredClone(fig)
    invalid.shapes[0].Path[2] = 'url(https://example.invalid/external)'
    assert.equal(await page.evaluate(x=>window.check(JSON.stringify(x)),invalid),null)
    fig.shapes[1].Text[2][0][0]='<script>throw 1</script>'
    await page.evaluate(x=>window.draw(JSON.stringify(x)),fig)
    assert.equal(await page.locator('svg script').count(),0)
    assert.equal(await page.locator('svg').last().locator('text').first().textContent(),'<script>throw 1</script>')
  } finally {
    await browser.close()
  }
})

test('reversed axes place low on the left and keep bins visible', async () => {
  const panel = (low, high) => JSON.stringify({shiki_plot: 1, title: 'Co 2p', panels: [{
    x: {label: 'Binding energy (eV)', low, high, intervals: 6},
    y: {label: 'Intensity', low: 0, high: 10, intervals: 2},
    series: [
      {name: 'peaks', kind: 'scatter', x: [780, 795], y: [8, 4], x_unit: 'eV', y_unit: '', edges: []},
      {name: 'bins', kind: 'histogram', x: [778, 790], y: [3, 5], x_unit: 'eV', y_unit: '', edges: [776, 780, 800]},
    ],
  }]})
  const executablePath = process.env.CHROME_BIN ||
    execFileSync('sh', ['-c', 'command -v google-chrome || command -v chromium'], {encoding: 'utf8'}).trim()
  const browser = await chromium.launch({executablePath})
  try {
    const page = await browser.newPage()
    const renderer = readFileSync('../crates/shiki-cli/src/plot.mjs', 'utf8')
    await page.addScriptTag({type: 'module', content: renderer + '\nwindow.draw = s => renderPlot(document.body, readPlot(s)); window.check = readPlot'})
    assert.notEqual(await page.evaluate(s => window.check(s), panel(805, 775)), null)
    assert.equal(await page.evaluate(s => window.check(s), panel(805, 805)), null)
    assert.equal(await page.evaluate(s => window.check(s), panel(790, 775)), null)
    await page.evaluate(s => window.draw(s), panel(805, 775))
    const [high, low] = await page.locator('circle').evaluateAll(nodes => nodes.map(n => +n.getAttribute('cx')))
    // 780 eV lies right of 795 eV when binding energy decreases to the right.
    assert.ok(high > low)
    const widths = await page.locator('rect[rx="1"]').evaluateAll(nodes => nodes.map(n => +n.getAttribute('width')))
    assert.equal(widths.length, 2)
    assert.ok(widths.every(w => w > 0))
    // The third interval lands at zero up to floating-point rounding.
    const reversed = JSON.parse(panel(805, 775))
    const p = reversed.panels[0]
    p.y = {label: 'Intensity', low: 0.3, high: -0.1, intervals: 4}
    for (const s of p.series) s.y = s.y.map(value => value / 100)
    await page.evaluate(s => { document.body.replaceChildren(); window.draw(s) }, JSON.stringify(reversed))
    assert.ok((await page.locator('svg text').allTextContents()).includes('0'))
  } finally {
    await browser.close()
  }
})
