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
