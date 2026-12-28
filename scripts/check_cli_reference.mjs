// Automated CLI reference sync gate (Issues #879, #908).
// Verifies that crates/shiki-cli/src/help.rs (COMMAND_SPECS, GLOBAL_OPTIONS,
// VERSION_USAGE, EXTRA_PARSED_OPTIONS), crates/shiki-cli/src/main.rs (parsed
// flags), and crates/shiki-cli/src/development.rs (explain()) stay synchronized
// with both Japanese and English CLI reference documentation using strict
// whole-token boundaries.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'

const readRepoFile = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')

function escapeRegex(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function unescapeRustString(raw) {
  return raw.replace(/\\(["\\nrt])/g, (_, ch) => {
    if (ch === 'n') return '\n'
    if (ch === 'r') return '\r'
    if (ch === 't') return '\t'
    return ch
  })
}

function extractBalancedSlice(source, openIndex, openChar, closeChar) {
  let depth = 0
  let inString = false
  let escaped = false
  for (let i = openIndex; i < source.length; i += 1) {
    const ch = source[i]
    if (inString) {
      if (escaped) {
        escaped = false
      } else if (ch === '\\') {
        escaped = true
      } else if (ch === '"') {
        inString = false
      }
      continue
    }
    if (ch === '"') {
      inString = true
      continue
    }
    if (ch === openChar) depth += 1
    else if (ch === closeChar) {
      depth -= 1
      if (depth === 0) return source.slice(openIndex + 1, i)
    }
  }
  throw new Error(`unterminated ${openChar}...${closeChar} block`)
}

function extractConstBlock(source, name, openChar, closeChar) {
  const re = new RegExp(`(?:pub(?:\\([^)]*\\))?\\s+)?const\\s+${name}:[^=]*=`)
  const match = re.exec(source)
  if (!match) throw new Error(`could not find const ${name}`)
  const start = source.indexOf(openChar, match.index + match[0].length)
  if (start < 0) throw new Error(`could not find ${openChar} for const ${name}`)
  return extractBalancedSlice(source, start, openChar, closeChar)
}

function extractRustConstString(source, name) {
  const re = new RegExp(`(?:pub(?:\\([^)]*\\))?\\s+)?const\\s+${name}:\\s*&str\\s*=\\s*"((?:[^"\\\\]|\\\\.)*)";`, 's')
  const match = source.match(re)
  if (!match) throw new Error(`could not find const ${name}: &str`)
  return unescapeRustString(match[1])
}

function extractRustStringLiterals(block) {
  return [...block.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(m => unescapeRustString(m[1]))
}

function extractOptionSpecFlags(block) {
  const flags = []
  const re = /OptionSpec\s*\{/g
  let match
  while ((match = re.exec(block)) !== null) {
    const braceIdx = block.indexOf('{', match.index)
    const body = extractBalancedSlice(block, braceIdx, '{', '}')
    const flagMatch = body.match(/flags:\s*"((?:[^"\\]|\\.)*)"/)
    if (flagMatch) flags.push(unescapeRustString(flagMatch[1]))
  }
  return flags
}

function extractCommandSpecs(helpRs) {
  const block = extractConstBlock(helpRs, 'COMMAND_SPECS', '[', ']')
  const specs = []
  const re = /CommandSpec\s*\{/g
  let match
  while ((match = re.exec(block)) !== null) {
    const braceIdx = block.indexOf('{', match.index)
    const body = extractBalancedSlice(block, braceIdx, '{', '}')
    const nameMatch = body.match(/name:\s*"((?:[^"\\]|\\.)*)"/)
    if (!nameMatch) throw new Error('CommandSpec missing name field')
    const name = unescapeRustString(nameMatch[1])

    const usageField = body.match(/usage:\s*&\[/)
    if (!usageField) throw new Error(`CommandSpec '${name}' missing usage field`)
    const usageStart = body.indexOf('[', usageField.index)
    const usage = extractRustStringLiterals(extractBalancedSlice(body, usageStart, '[', ']'))

    const optionsField = body.match(/options:\s*&\[/)
    if (!optionsField) throw new Error(`CommandSpec '${name}' missing options field`)
    const optionsStart = body.indexOf('[', optionsField.index)
    const optionFlags = extractOptionSpecFlags(extractBalancedSlice(body, optionsStart, '[', ']'))

    specs.push({ name, usage, optionFlags })
  }
  if (!specs.length) throw new Error('no CommandSpec entries found in COMMAND_SPECS')
  return specs
}

function extractMainParsedFlags(mainRs) {
  const start = mainRs.indexOf('fn command() -> ExitCode {')
  const end = mainRs.indexOf('if show_version {', start)
  if (start < 0 || end < 0) throw new Error('could not locate command() flag parser in main.rs')
  const slice = mainRs.slice(start, end)
  return [...new Set([...slice.matchAll(/"(--[a-z][a-z0-9-]*)"/g)].map(m => m[1]))].sort()
}

function extractFlagsFromText(text) {
  const longFlags = [
    ...new Set([...text.matchAll(/(?<![A-Za-z0-9_-])(--[a-z][a-z0-9-]*)(?![A-Za-z0-9_-])/g)].map(m => m[1])),
  ].sort()
  const shortFlags = [
    ...new Set([...text.matchAll(/(?<![A-Za-z0-9_-])(-[a-zA-Z])(?![A-Za-z0-9_-])/g)].map(m => m[1])),
  ].sort()
  return { longFlags, shortFlags }
}

function extractUsageCommandsAndSubcommands(usageLines) {
  const usageCommands = new Set()
  const usageSubcommands = new Set()
  for (const rawLine of usageLines) {
    const body = rawLine.trim().replace(/^Usage:\s+/, '')
    if (!body.startsWith('shiki ')) continue
    const parts = body.slice('shiki '.length).split(/\s+/)
    const head = parts[0]
    if (!head) continue
    if (head.startsWith('<') && head.endsWith('>')) {
      for (const item of head.slice(1, -1).split('|')) {
        if (/^[a-z][a-z0-9-]*$/.test(item)) usageCommands.add(item)
      }
    } else if (/^[a-z][a-z0-9-]*$/.test(head)) {
      usageCommands.add(head)
      const second = parts[1]
      if (second && /^[a-z][a-z0-9-]*$/.test(second)) {
        usageSubcommands.add(`${head} ${second}`)
      }
    }
  }
  return {
    usageCommands: [...usageCommands].sort(),
    usageSubcommands: [...usageSubcommands].sort(),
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
  const helpRs = read('crates/shiki-cli/src/help.rs')
  const mainRs = read('crates/shiki-cli/src/main.rs')
  const developmentRs = read('crates/shiki-cli/src/development.rs')
  const jaCli = read('docs/src/content/docs/reference/cli.md')
  const enCli = read('docs/src/content/docs/en/reference/cli.md')

  const globalFlagSpecs = extractOptionSpecFlags(extractConstBlock(helpRs, 'GLOBAL_OPTIONS', '[', ']'))
  const versionUsage = extractRustConstString(helpRs, 'VERSION_USAGE')
  const extraParsedOptions = extractRustStringLiterals(extractConstBlock(helpRs, 'EXTRA_PARSED_OPTIONS', '[', ']'))
  const specs = extractCommandSpecs(helpRs)

  const commands = []
  const commandSet = new Set()
  const allUsageLines = []
  const allLongFlags = new Set()
  const allShortFlags = new Set()

  for (const text of [versionUsage, ...globalFlagSpecs]) {
    const { longFlags, shortFlags } = extractFlagsFromText(text)
    for (const f of longFlags) allLongFlags.add(f)
    for (const f of shortFlags) allShortFlags.add(f)
  }
  for (const extra of extraParsedOptions) {
    if (extra.startsWith('--')) allLongFlags.add(extra)
    else if (/^-[a-zA-Z]$/.test(extra)) allShortFlags.add(extra)
  }

  for (const spec of specs) {
    if (commandSet.has(spec.name)) {
      errors.push(`crates/shiki-cli/src/help.rs: duplicate CommandSpec '${spec.name}'`)
    } else {
      commandSet.add(spec.name)
      commands.push(spec.name)
    }

    const specUsageText = spec.usage.join('\n')
    if (!hasCommandMention(specUsageText, spec.name)) {
      errors.push(`crates/shiki-cli/src/help.rs: CommandSpec '${spec.name}' usage does not mention 'shiki ${spec.name}'`)
    }

    const specOptionLongFlags = new Set()
    for (const flagText of spec.optionFlags) {
      const { longFlags, shortFlags } = extractFlagsFromText(flagText)
      for (const f of longFlags) {
        specOptionLongFlags.add(f)
        allLongFlags.add(f)
      }
      for (const f of shortFlags) allShortFlags.add(f)
    }

    for (const line of spec.usage) {
      allUsageLines.push(line)
      const { longFlags, shortFlags } = extractFlagsFromText(line)
      for (const f of longFlags) {
        allLongFlags.add(f)
        if (!specOptionLongFlags.has(f)) {
          errors.push(
            `crates/shiki-cli/src/help.rs: CommandSpec '${spec.name}' usage flag ${f} is missing from its options`,
          )
        }
      }
      for (const f of shortFlags) allShortFlags.add(f)
    }
  }

  const { usageCommands, usageSubcommands } = extractUsageCommandsAndSubcommands(allUsageLines)
  for (const cmd of usageCommands) {
    if (!commandSet.has(cmd)) {
      errors.push(`crates/shiki-cli/src/help.rs: usage command '${cmd}' is missing from COMMAND_SPECS`)
    }
  }

  const parsedFlags = extractMainParsedFlags(mainRs)
  for (const flag of parsedFlags) {
    if (!allLongFlags.has(flag)) {
      errors.push(`crates/shiki-cli/src/help.rs: parsed flag ${flag} from main.rs is missing from help metadata`)
    }
  }

  const explainCodes = extractExplainCodes(developmentRs)
  const allDocumentedFlags = [...new Set([...allLongFlags, ...allShortFlags, ...extraParsedOptions])].sort()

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
    for (const sub of usageSubcommands) {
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
