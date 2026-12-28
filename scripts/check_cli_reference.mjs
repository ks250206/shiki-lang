// Automated CLI reference sync gate (Issue #879).
// Verifies that crates/shiki-cli/src/main.rs (HELP, COMMANDS, OPTIONS, parsed flags)
// and crates/shiki-cli/src/development.rs (explain()) stay synchronized with both
// Japanese and English CLI reference documentation using strict token boundaries.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

const readRepoFile = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')

function escapeRegex(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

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
  const longFlags = [
    ...new Set([...helpText.matchAll(/(?<![A-Za-z0-9_-])(--[a-z][a-z0-9-]*)(?![A-Za-z0-9_-])/g)].map(m => m[1])),
  ].sort()
  const shortFlags = [
    ...new Set([...helpText.matchAll(/(?<![A-Za-z0-9_-])(-[a-zA-Z])(?![A-Za-z0-9_-])/g)].map(m => m[1])),
  ].sort()
  return { longFlags, shortFlags }
}

function extractHelpCommandsAndSubcommands(helpText) {
  const helpCommands = new Set()
  const helpSubcommands = new Set()
  for (const rawLine of helpText.split('\n')) {
    const body = rawLine.trim().replace(/^Usage:\s+/, '')
    if (!body.startsWith('shiki ')) continue
    const parts = body.slice('shiki '.length).split(/\s+/)
    const head = parts[0]
    if (!head) continue
    if (head.startsWith('<') && head.endsWith('>')) {
      for (const item of head.slice(1, -1).split('|')) {
        if (/^[a-z][a-z0-9-]*$/.test(item)) helpCommands.add(item)
      }
    } else if (/^[a-z][a-z0-9-]*$/.test(head)) {
      helpCommands.add(head)
      const second = parts[1]
      if (second && /^[a-z][a-z0-9-]*$/.test(second)) {
        helpSubcommands.add(`${head} ${second}`)
      }
    }
  }
  return {
    helpCommands: [...helpCommands].sort(),
    helpSubcommands: [...helpSubcommands].sort(),
  }
}

function extractExplainCodes(developmentRs) {
  const match = developmentRs.match(/fn\s+explain\(code:\s*&str\)\s*->\s*Option<&'static\s+str>\s*\{([\s\S]*?)\n\}/)
  if (!match) throw new Error('could not find fn explain() in development.rs')
  return [...new Set([...match[1].matchAll(/"(SHK-[A-Z]\d{3})"/g)].map(m => m[1]))].sort()
}

export function hasFlagMention(doc, flag) {
  const escaped = escapeRegex(flag)
  return new RegExp(`(?<![A-Za-z0-9_-])${escaped}(?![A-Za-z0-9_-])`).test(doc)
}

export function hasCommandMention(doc, cmd) {
  const escaped = escapeRegex(cmd)
  // Match `shiki <cmd>` or grouped `shiki <...|cmd|...>` with strict whole-token boundaries
  // (never matching `shiki fuzz-extra` or `shiki fuzz_extra`).
  return new RegExp(
    `(?<![A-Za-z0-9_-])shiki\\s+(?:<[^>]*?(?<![A-Za-z0-9_-])${escaped}(?![A-Za-z0-9_-])[^>]*>|${escaped}(?![A-Za-z0-9_-]))`,
  ).test(doc)
}

export function hasSubcommandMention(doc, subcommand) {
  const [cmd, sub] = subcommand.split(' ')
  return new RegExp(
    `(?<![A-Za-z0-9_-])shiki\\s+${escapeRegex(cmd)}\\s+${escapeRegex(sub)}(?![A-Za-z0-9_-])`,
  ).test(doc)
}

export function hasCodeMention(doc, code) {
  const escaped = escapeRegex(code)
  return new RegExp(`(?<![A-Za-z0-9_-])${escaped}(?![A-Za-z0-9_-])`).test(doc)
}

export function checkCliReference({ read = readRepoFile } = {}) {
  const errors = []
  const mainRs = read('crates/shiki-cli/src/main.rs')
  const developmentRs = read('crates/shiki-cli/src/development.rs')
  const jaCli = read('docs/src/content/docs/reference/cli.md')
  const enCli = read('docs/src/content/docs/en/reference/cli.md')

  const helpText = extractRustConstString(mainRs, 'HELP')
  const commands = extractRustConstList(mainRs, 'COMMANDS')
  const commandSet = new Set(commands)
  const optionsList = extractRustConstList(mainRs, 'OPTIONS')
  const options = new Set(optionsList)
  const parsedFlags = extractMainParsedFlags(mainRs)
  const { longFlags, shortFlags } = extractHelpFlags(helpText)
  const { helpCommands, helpSubcommands } = extractHelpCommandsAndSubcommands(helpText)
  const explainCodes = extractExplainCodes(developmentRs)

  for (const flag of parsedFlags) {
    if (!options.has(flag)) {
      errors.push(`crates/shiki-cli/src/main.rs: parsed flag ${flag} is missing from OPTIONS`)
    }
  }

  for (const flag of longFlags) {
    if (!options.has(flag)) {
      errors.push(`crates/shiki-cli/src/main.rs: HELP flag ${flag} is missing from OPTIONS`)
    }
  }

  for (const cmd of commands) {
    if (!hasCommandMention(helpText, cmd)) {
      errors.push(`crates/shiki-cli/src/main.rs: COMMANDS entry '${cmd}' is missing from HELP`)
    }
  }

  for (const cmd of helpCommands) {
    if (!commandSet.has(cmd)) {
      errors.push(`crates/shiki-cli/src/main.rs: HELP command '${cmd}' is missing from COMMANDS`)
    }
  }

  const allDocumentedFlags = [...new Set([...longFlags, ...shortFlags, ...optionsList])].sort()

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
    for (const sub of helpSubcommands) {
      if (!hasSubcommandMention(doc, sub)) {
        errors.push(`${label}: missing subcommand 'shiki ${sub}'`)
      }
    }
    for (const flag of allDocumentedFlags) {
      if (!hasFlagMention(doc, flag)) {
        errors.push(`${label}: missing CLI flag '${flag}'`)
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
