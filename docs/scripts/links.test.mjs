import assert from 'node:assert/strict'
import { existsSync, readdirSync, readFileSync } from 'node:fs'
import test from 'node:test'

test('Pages links, assets and README point inside the built project', () => {
  const base = new URL(process.env.SHIKI_BASE || '/', 'https://ks250206.github.io')
  const pages = readdirSync('dist', {recursive: true}).filter(f => f.endsWith('.html'))
  assert.ok(pages.includes('index.html') && pages.includes('playground/index.html'))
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
      // Starlight emits a canonical 404/ URL for the static error document.
      if (file === '404.html' && link === base.href + '404/') continue
      check(link, file)
    }
  }
  const readme = readFileSync('../README.md', 'utf8')
  assert.ok(readme.includes('](' + base.href + ')'))
  for (const [, link] of readme.matchAll(/\]\((https:\/\/ks250206\.github\.io\/[^)]+)\)/g)) {
    check(link, 'README.md')
  }
  for (const name of ['shiki.wasm', 'shiki-lang.vsix', 'pagefind/pagefind.js']) check(name, '')
})

test('published compatibility evidence matches the tested revision', () => {
  if (!process.env.GITHUB_SHA && !existsSync('dist/conformance.json')) return
  const report = JSON.parse(readFileSync('dist/conformance.json', 'utf8'))
  const capabilities = JSON.parse(readFileSync('../capabilities.json', 'utf8'))
  const baseline = JSON.parse(readFileSync('../specification/edition-2026.json', 'utf8'))
  if (process.env.GITHUB_SHA) assert.equal(report.revision, process.env.GITHUB_SHA)
  assert.equal(report.compiler, 'shiki ' + capabilities.version)
  assert.equal(report.compatibility.methodsChecked, Object.keys(baseline.methods).length)
  assert.equal(report.status, 'passed')
  assert.equal(report.oracle.valuesPerTarget, 236)
  assert.equal(report.oracle.trapChecks, 6)
  for (const target of ['interpreter', 'native', 'wasm']) {
    assert.equal(report.oracle.observedSha256[target], report.oracle.expectedSha256)
  }
  const page = readFileSync('dist/reference/compatibility/index.html', 'utf8')
  assert.ok(page.includes('conformance.json'))
})
