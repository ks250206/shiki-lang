// Automated CLI reference sync gate (Issue #879).
// Verifies that crates/shiki-cli/src/main.rs (HELP, COMMANDS, OPTIONS, parsed flags)
// and crates/shiki-cli/src/development.rs (explain()) stay synchronized with both
// Japanese and English CLI reference documentation.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

const readRepoFile = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')

function extractRustConstString(source, name) {
  const re = new RegExp(`const\\s+${name}:\\s*&str\\s*=\\s*"((?:[^"\\\\]|\\\\.)*)";`, 's')
  const match = source.match(re)
  if (!match) throw new Error(`could not find const ${name}: &str`)
  return match[1]
}

function extractRustConstList(source, name) {
  const re = new RegExp(`const\\s+${name}:\\s*&\\[&str\\]\\s*=\\s*&\\[(.*?)\\];`, 's')
  const match = source.match(re)
  if (!match) throw new Error(`could not find const ${name}: &[&str]`)
  return [...match[1].matchAll(/"([^"]+)"/g)].map(m => m[1])
}

function extractMainParsedFlags(mainRs) {
  const start = mainRs.indexOf('fn command() -> ExitCode {')
  const end = mainRs.indexOf('if show_version {', start)
  if (start < 0 || end < 0) throw new Error('could not locate command() flag parser in main.rs')
  const slice = mainRs.slice(start, end)
  return [...new Set([...slice.matchAll(/"(--[a-z][a-z0-9-]*)"/g)].map(m => m[1]))].sort()
}

function extractHelpFlags(helpText) {
  const longFlags = [...new Set([...helpText.matchAll(/(?<![a-zA-Z0-9_-])(--[a-z][a-z0-9-]*)/g)].map(m => m[1]))].sort()
  const shortFlags = [...new Set([...helpText.matchAll(/(?<![a-zA-Z0-9_-])(-[a-zA-Z])(?![a-zA-Z0-9-])/g)].map(m => m[1]))].sort()
  return { longFlags, shortFlags }
}

function extractExplainCodes(developmentRs) {
  const match = developmentRs.match(/fn\s+explain\(code:\s*&str\)\s*->\s*Option<&'static\s+str>\s*\{([\s\S]*?)\n\}/)
  if (!match) throw new Error('could not find fn explain() in development.rs')
  return [...new Set([...match[1].matchAll(/"(SHK-[A-Z]\d{3})"/g)].map(m => m[1]))].sort()
}

function hasFlagMention(doc, flag) {
  const escaped = flag.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  return new RegExp(`(?<![a-zA-Z0-9_-])${escaped}(?![a-zA-Z0-9-])`).test(doc)
}

function hasCommandMention(doc, cmd) {
  const escaped = cmd.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  // Match either `shiki <cmd>` or `shiki <...|cmd|...>` (grouped command synopsis).
  return new RegExp(`\\bshiki\\s+(?:<[^>]*\\b${escaped}\\b[^>]*>|${escaped}\\b)`).test(doc)
}

function hasCodeMention(doc, code) {
  const escaped = code.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  return new RegExp(`(?<![A-Z0-9-])${escaped}(?![0-9])`).test(doc)
}

export function checkCliReference({ read = readRepoFile } = {}) {
  const errors = []
  const mainRs = read('crates/shiki-cli/src/main.rs')
  const developmentRs = read('crates/shiki-cli/src/development.rs')
  const jaCli = read('docs/src/content/docs/reference/cli.md')
  const enCli = read('docs/src/content/docs/en/reference/cli.md')

  const helpText = extractRustConstString(mainRs, 'HELP')
  const commands = extractRustConstList(mainRs, 'COMMANDS')
  const options = new Set(extractRustConstList(mainRs, 'OPTIONS'))
  const parsedFlags = extractMainParsedFlags(mainRs)
  const { longFlags, shortFlags } = extractHelpFlags(helpText)
  const explainCodes = extractExplainCodes(developmentRs)

  for (const flag of parsedFlags) {
    if (!options.has(flag)) {
      errors.push(`crates/shiki-cli/src/main.rs: parsed flag ${flag} is missing from OPTIONS`)
    }
  }

  for (const cmd of commands) {
    if (!hasCommandMention(helpText, cmd)) {
      errors.push(`crates/shiki-cli/src/main.rs: COMMANDS entry '${cmd}' is missing from HELP`)
    }
  }

  const docs = [
    ['docs/src/content/docs/reference/cli.md', jaCli],
    ['docs/src/content/docs/en/reference/cli.md', enCli],
  ]

  for (const [label, doc] of docs) {
    for (const cmd of commands) {
      if (!hasCommandMention(doc, cmd)) {
        errors.push(`${label}: missing command 'shiki ${cmd}'`)
      }
    }
    for (const flag of [...longFlags, ...shortFlags]) {
      if (!hasFlagMention(doc, flag)) {
        errors.push(`${label}: missing CLI flag '${flag}' from HELP`)
      }
    }
    for (const code of explainCodes) {
      if (!hasCodeMention(doc, code)) {
        errors.push(`${label}: missing diagnostic code '${code}' from explain()`)
      }
    }
  }

  return errors
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const errors = checkCliReference()
  for (const err of errors) console.error(err)
  process.exitCode = errors.length ? 1 : 0
}
