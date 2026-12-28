import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { checkCliReference } from './check_cli_reference.mjs'

const realRead = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')

function withOverrides(overrides) {
  return path => (Object.hasOwn(overrides, path) ? overrides[path] : realRead(path))
}

test('repository CLI reference matches HELP, COMMANDS, OPTIONS, and explain()', () => {
  assert.deepEqual(checkCliReference(), [])
})

test('detects missing parsed flag in OPTIONS', () => {
  const mainRs = realRead('crates/shiki-cli/src/main.rs').replace('    "--webgpu",\n', '')
  const errors = checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/main.rs': mainRs }) })
  assert.ok(errors.some(e => e.includes('--webgpu') && e.includes('OPTIONS')), errors.join('\n'))
})

test('detects missing HELP delegated flag (--impls) in OPTIONS', () => {
  const mainRs = realRead('crates/shiki-cli/src/main.rs').replace('    "--impls",\n', '')
  const errors = checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/main.rs': mainRs }) })
  assert.ok(errors.some(e => e.includes('--impls') && e.includes('OPTIONS')), errors.join('\n'))
})

test('detects HELP command missing from COMMANDS', () => {
  const mainRs = realRead('crates/shiki-cli/src/main.rs').replace(
    '       shiki help [COMMAND]',
    '       shiki bogus [FILE]\n       shiki help [COMMAND]',
  )
  const errors = checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/main.rs': mainRs }) })
  assert.ok(
    errors.some(e => e.includes("HELP command 'bogus' is missing from COMMANDS")),
    errors.join('\n'),
  )
})

test('detects missing HELP flag in EN cli.md', () => {
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('--no-dbg', '--removed-flag')
  const errors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCli }) })
  assert.ok(errors.some(e => e.includes('en/reference/cli.md') && e.includes('--no-dbg')), errors.join('\n'))
})

test('detects missing --frontend in EN cli.md', () => {
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('--frontend', '--removed')
  const errors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCli }) })
  assert.ok(errors.some(e => e.includes('en/reference/cli.md') && e.includes('--frontend')), errors.join('\n'))
})

test('detects missing subcommand (shiki policy check) in EN cli.md', () => {
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('shiki policy check', 'shiki policy removed')
  const errors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCli }) })
  assert.ok(errors.some(e => e.includes('en/reference/cli.md') && e.includes('shiki policy check')), errors.join('\n'))
})

test('strict token boundaries reject shiki fuzz-extra, SHK-T006x, and --webgpu_extra', () => {
  const enCliFuzz = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('shiki fuzz', 'shiki fuzz-extra')
  const fuzzErrors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCliFuzz }) })
  assert.ok(fuzzErrors.some(e => e.includes('en/reference/cli.md') && e.includes('shiki fuzz')), fuzzErrors.join('\n'))

  const jaCliCode = realRead('docs/src/content/docs/reference/cli.md').replaceAll('SHK-T006', 'SHK-T006x')
  const codeErrors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/reference/cli.md': jaCliCode }) })
  assert.ok(codeErrors.some(e => e.includes('reference/cli.md') && e.includes('SHK-T006')), codeErrors.join('\n'))

  const enCliFlag = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('--webgpu', '--webgpu_extra')
  const flagErrors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCliFlag }) })
  assert.ok(flagErrors.some(e => e.includes('en/reference/cli.md') && e.includes('--webgpu')), flagErrors.join('\n'))
})
