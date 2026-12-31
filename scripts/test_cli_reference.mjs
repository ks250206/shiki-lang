import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { checkCliReference } from './check_cli_reference.mjs'

const realRead = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')

function withOverrides(overrides) {
  return path => (Object.hasOwn(overrides, path) ? overrides[path] : realRead(path))
}

test('repository CLI reference matches help.rs metadata, dispatchers, delegated parsers, and explain()', () => {
  assert.deepEqual(checkCliReference(), [])
})

test('detects missing parsed flag in help.rs metadata', () => {
  const helpRs = realRead('crates/shiki-cli/src/help.rs').replaceAll('--webgpu', '--removed-gpu-flag')
  const errors = checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/help.rs': helpRs }) })
  assert.ok(errors.some(e => e.includes('--webgpu') && e.includes('help metadata')), errors.join('\n'))
})

test('detects deleting an implemented command (fuzz) from help.rs and both docs', () => {
  const helpRs = realRead('crates/shiki-cli/src/help.rs').replace(
    /\s*CommandSpec\s*\{\s*name:\s*"fuzz",[\s\S]*?extra:\s*&\[\],\s*\},/,
    '',
  )
  const jaCli = realRead('docs/src/content/docs/reference/cli.md').replaceAll('shiki fuzz', 'shiki removed-cmd')
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('shiki fuzz', 'shiki removed-cmd')
  const errors = checkCliReference({
    read: withOverrides({
      'crates/shiki-cli/src/help.rs': helpRs,
      'docs/src/content/docs/reference/cli.md': jaCli,
      'docs/src/content/docs/en/reference/cli.md': enCli,
    }),
  })
  assert.ok(
    errors.some(e => e.includes("dispatched command 'fuzz'") && e.includes('COMMAND_SPECS')),
    errors.join('\n'),
  )
})

test('detects dropping a delegated flag (--impls in show) from help.rs and both docs', () => {
  const helpRs = realRead('crates/shiki-cli/src/help.rs')
    .replace('shiki show NAME [--impls] [--json | --format json]', 'shiki show NAME [--json | --format json]')
    .replace(/\s*OptionSpec\s*\{\s*flags:\s*"--impls",[\s\S]*?\},/, '')
  const jaCli = realRead('docs/src/content/docs/reference/cli.md').replaceAll('--impls', '--removed-impls')
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('--impls', '--removed-impls')
  const errors = checkCliReference({
    read: withOverrides({
      'crates/shiki-cli/src/help.rs': helpRs,
      'docs/src/content/docs/reference/cli.md': jaCli,
      'docs/src/content/docs/en/reference/cli.md': enCli,
    }),
  })
  assert.ok(
    errors.some(e => e.includes('delegated flag --impls') && e.includes('show.rs')),
    errors.join('\n'),
  )
})

test('rejects unsupported raw string literal in OptionSpec flags', () => {
  const helpRs = realRead('crates/shiki-cli/src/help.rs').replace('flags: "--impls",', 'flags: r"--impls",')
  assert.throws(
    () => checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/help.rs': helpRs }) }),
    /raw string literal/,
  )
})

test('rejects non-literal const identifier in OptionSpec flags and usage slice', () => {
  const helpConstFlag = realRead('crates/shiki-cli/src/help.rs').replace('flags: "--impls",', 'flags: IMPLS_FLAG,')
  assert.throws(
    () => checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/help.rs': helpConstFlag }) }),
    /expected plain string literal/,
  )

  const helpRawUsage = realRead('crates/shiki-cli/src/help.rs').replace(
    'usage: &["shiki show NAME [--impls] [--json | --format json]"],',
    'usage: &[r"shiki show NAME [--impls] [--json | --format json]"],',
  )
  assert.throws(
    () => checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/help.rs': helpRawUsage }) }),
    /raw string literal/,
  )

  const helpConstUsage = realRead('crates/shiki-cli/src/help.rs').replace(
    'usage: &["shiki show NAME [--impls] [--json | --format json]"],',
    'usage: &[SHOW_USAGE],',
  )
  assert.throws(
    () => checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/help.rs': helpConstUsage }) }),
    /expected plain string literal/,
  )
})

test('detects usage flag missing from per-command options in help.rs', () => {
  const helpRs = realRead('crates/shiki-cli/src/help.rs').replace('flags: "--impls",', 'flags: "--other",')
  const errors = checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/help.rs': helpRs }) })
  assert.ok(
    errors.some(e => e.includes("CommandSpec 'show'") && e.includes('--impls') && e.includes('options')),
    errors.join('\n'),
  )
})

test('detects usage command missing from COMMAND_SPECS', () => {
  const helpRs = realRead('crates/shiki-cli/src/help.rs').replace(
    'usage: &["shiki help [COMMAND | --all]"],',
    'usage: &["shiki bogus [FILE]", "shiki help [COMMAND | --all]"],',
  )
  const errors = checkCliReference({ read: withOverrides({ 'crates/shiki-cli/src/help.rs': helpRs }) })
  assert.ok(
    errors.some(e => e.includes("usage command 'bogus' is missing from COMMAND_SPECS")),
    errors.join('\n'),
  )
})

test('detects missing help flag in EN cli.md', () => {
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
  const enCli = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll(
    'shiki policy check',
    'shiki policy removed',
  )
  const errors = checkCliReference({ read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCli }) })
  assert.ok(
    errors.some(e => e.includes('en/reference/cli.md') && e.includes('shiki policy check')),
    errors.join('\n'),
  )
})

test('strict token boundaries reject shiki fuzz-extra, SHK-T006x, and --webgpu_extra', () => {
  const enCliFuzz = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('shiki fuzz', 'shiki fuzz-extra')
  const fuzzErrors = checkCliReference({
    read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCliFuzz }),
  })
  assert.ok(
    fuzzErrors.some(e => e.includes('en/reference/cli.md') && e.includes('shiki fuzz')),
    fuzzErrors.join('\n'),
  )

  const jaCliCode = realRead('docs/src/content/docs/reference/cli.md').replaceAll('SHK-T006', 'SHK-T006x')
  const codeErrors = checkCliReference({
    read: withOverrides({ 'docs/src/content/docs/reference/cli.md': jaCliCode }),
  })
  assert.ok(codeErrors.some(e => e.includes('reference/cli.md') && e.includes('SHK-T006')), codeErrors.join('\n'))

  const enCliFlag = realRead('docs/src/content/docs/en/reference/cli.md').replaceAll('--webgpu', '--webgpu_extra')
  const flagErrors = checkCliReference({
    read: withOverrides({ 'docs/src/content/docs/en/reference/cli.md': enCliFlag }),
  })
  assert.ok(
    flagErrors.some(e => e.includes('en/reference/cli.md') && e.includes('--webgpu')),
    flagErrors.join('\n'),
  )
})
