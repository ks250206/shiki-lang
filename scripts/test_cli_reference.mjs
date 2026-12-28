import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { checkCliReference } from './check_cli_reference.mjs'

const realRead = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')

function withOverrides(overrides) {
  return path => (Object.hasOwn(overrides, path) ? overrides[path] : realRead(path))
}

test('repository CLI reference matches HELP, OPTIONS, and explain()', () => {
  assert.deepEqual(checkCliReference(), [])
})

test('detects missing parsed flag in OPTIONS', () => {
  const mainRs = realRead('crates/shiki-cli/src/main.rs').replace('    "--webgpu",\n', '')
  const errors = checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/main.rs': mainRs }) })
  assert.ok(errors.some(e => e.includes('--webgpu') && e.includes('OPTIONS')), errors.join('\n'))
})

test('detects missing HELP flag in JA or EN cli.md', () => {
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('--no-dbg', '--removed-flag')
  const errors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCli }) })
  assert.ok(errors.some(e => e.includes('en/reference/cli.md') && e.includes('--no-dbg')), errors.join('\n'))
})

test('detects missing command in EN cli.md', () => {
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('shiki fuzz', 'shiki removed')
  const errors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCli }) })
  assert.ok(errors.some(e => e.includes('en/reference/cli.md') && e.includes('shiki fuzz')), errors.join('\n'))
})

test('detects missing SHK-* explain code in JA or EN cli.md', () => {
  const jaCli = realRead('docs/src/content/docs/reference/cli.md').replaceAll('SHK-T006', 'SHK-X999')
  const errors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/reference/cli.md': jaCli }) })
  assert.ok(errors.some(e => e.includes('reference/cli.md') && e.includes('SHK-T006')), errors.join('\n'))
})
