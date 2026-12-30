// Automated CLI reference sync gate (Issues #879, #908).
// Strictly parses crates/shiki-cli/src/help.rs (COMMAND_SPECS, GLOBAL_OPTIONS,
// COMMON_COMMAND_OPTIONS, VERSION_USAGE, EXTRA_PARSED_OPTIONS) and verifies
// independent coverage against:
//   - dispatched commands and parsed flags in crates/shiki-cli/src/main.rs
//   - delegated CLI parser flags across shiki-cli subcommand modules
//   - diagnostic codes in crates/shiki-cli/src/development.rs (explain())
//   - Japanese and English CLI reference documentation (strict token boundaries)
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

function scanRustStringEnd(source, start) {
  // Plain "..." string literal starting at `start` (source[start] === '"').
  let i = start + 1
  while (i < source.length) {
    const ch = source[i]
    if (ch === '\\') {
      i += 2
      continue
    }
    if (ch === '"') return i + 1
    i += 1
  }
  throw new Error('unterminated Rust string literal')
}

function tryScanRustRawStringEnd(source, start) {
  // Raw string literal r"..." or r#"..."# starting at `start` (source[start] === 'r').
  if (source[start] !== 'r') return -1
  let hashes = 0
  let i = start + 1
  while (source[i] === '#') {
    hashes += 1
    i += 1
  }
  if (source[i] !== '"') return -1
  i += 1
  const closing = '"' + '#'.repeat(hashes)
  const end = source.indexOf(closing, i)
  if (end < 0) throw new Error('unterminated Rust raw string literal')
  return end + closing.length
}

function extractBalancedSlice(source, openIndex, openChar, closeChar) {
  let depth = 0
  let i = openIndex
  while (i < source.length) {
    const ch = source[i]
    const next = source[i + 1]
    if (ch === '/' && next === '/') {
      const nl = source.indexOf('\n', i + 2)
      i = nl < 0 ? source.length : nl + 1
      continue
    }
    if (ch === '/' && next === '*') {
      let blockDepth = 1
      i += 2
      while (i < source.length && blockDepth > 0) {
        if (source[i] === '/' && source[i + 1] === '*') {
          blockDepth += 1
          i += 2
        } else if (source[i] === '*' && source[i + 1] === '/') {
          blockDepth -= 1
          i += 2
        } else {
          i += 1
        }
      }
      continue
    }
    if (ch === '"') {
      i = scanRustStringEnd(source, i)
      continue
    }
    if (ch === 'r' && (next === '"' || next === '#')) {
      const prev = i > 0 ? source[i - 1] : ''
      if (!/[A-Za-z0-9_]/.test(prev)) {
        const rawEnd = tryScanRustRawStringEnd(source, i)
        if (rawEnd >= 0) {
          i = rawEnd
          continue
        }
      }
    }
    if (ch === openChar) depth += 1
    else if (ch === closeChar) {
      depth -= 1
      if (depth === 0) return source.slice(openIndex + 1, i)
    }
    i += 1
  }
  throw new Error(`unterminated ${openChar}...${closeChar} block`)
}

function stripRustComments(text) {
  let out = ''
  let i = 0
  while (i < text.length) {
    const ch = text[i]
    const next = text[i + 1]
    if (ch === '/' && next === '/') {
      const nl = text.indexOf('\n', i + 2)
      if (nl < 0) break
      out += '\n'
      i = nl + 1
      continue
    }
    if (ch === '/' && next === '*') {
      let depth = 1
      i += 2
      while (i < text.length && depth > 0) {
        if (text[i] === '/' && text[i + 1] === '*') {
          depth += 1
          i += 2
        } else if (text[i] === '*' && text[i + 1] === '/') {
          depth -= 1
          i += 2
        } else {
          i += 1
        }
      }
      out += ' '
      continue
    }
    if (ch === '"') {
      const end = scanRustStringEnd(text, i)
      out += text.slice(i, end)
      i = end
      continue
    }
    if (ch === 'r' && (next === '"' || next === '#')) {
      const prev = i > 0 ? text[i - 1] : ''
      if (!/[A-Za-z0-9_]/.test(prev)) {
        const rawEnd = tryScanRustRawStringEnd(text, i)
        if (rawEnd >= 0) {
          out += text.slice(i, rawEnd)
          i = rawEnd
          continue
        }
      }
    }
    out += ch
    i += 1
  }
  return out
}

function splitTopLevelComma(text) {
  const clean = stripRustComments(text)
  const items = []
  let start = 0
  let paren = 0
  let bracket = 0
  let brace = 0
  let i = 0
  while (i < clean.length) {
    const ch = clean[i]
    if (ch === '"') {
      i = scanRustStringEnd(clean, i)
      continue
    }
    if (ch === 'r' && (clean[i + 1] === '"' || clean[i + 1] === '#')) {
      const prev = i > 0 ? clean[i - 1] : ''
      if (!/[A-Za-z0-9_]/.test(prev)) {
        const rawEnd = tryScanRustRawStringEnd(clean, i)
        if (rawEnd >= 0) {
          i = rawEnd
          continue
        }
      }
    }
    if (ch === '(') paren += 1
    else if (ch === ')') paren -= 1
    else if (ch === '[') bracket += 1
    else if (ch === ']') bracket -= 1
    else if (ch === '{') brace += 1
    else if (ch === '}') brace -= 1
    else if (ch === ',' && paren === 0 && bracket === 0 && brace === 0) {
      const item = clean.slice(start, i).trim()
      if (item.length > 0) items.push(item)
      start = i + 1
    }
    i += 1
  }
  const tail = clean.slice(start).trim()
  if (tail.length > 0) items.push(tail)
  return items
}

function parseStrictRustStringLiteral(expr, context) {
  const trimmed = stripRustComments(expr).trim()
  if (!trimmed) throw new Error(`${context}: empty string expression`)
  if (/^r#*"/.test(trimmed)) {
    throw new Error(`${context}: unsupported raw string literal (use plain "..." string literal)`)
  }
  if (!trimmed.startsWith('"')) {
    throw new Error(`${context}: expected plain string literal, found unsupported expression '${trimmed}'`)
  }
  const end = scanRustStringEnd(trimmed, 0)
  if (trimmed.slice(end).trim().length > 0) {
    throw new Error(`${context}: unexpected trailing tokens after string literal in '${trimmed}'`)
  }
  return unescapeRustString(trimmed.slice(1, end - 1))
}

function parseStructFields(structBody, context) {
  const fields = new Map()
  for (const entry of splitTopLevelComma(structBody)) {
    const colon = entry.indexOf(':')
    if (colon < 0) {
      throw new Error(`${context}: expected 'field: expr', found '${entry}'`)
    }
    const key = entry.slice(0, colon).trim()
    const value = entry.slice(colon + 1).trim()
    if (!/^[a-z_][a-z0-9_]*$/.test(key)) {
      throw new Error(`${context}: invalid struct field name '${key}'`)
    }
    fields.set(key, value)
  }
  return fields
}

function extractStrictSliceBody(expr, context) {
  const trimmed = stripRustComments(expr).trim()
  if (!trimmed.startsWith('&[')) {
    throw new Error(`${context}: expected slice literal '&[...]', found unsupported expression '${trimmed}'`)
  }
  const openIdx = trimmed.indexOf('[')
  const inner = extractBalancedSlice(trimmed, openIdx, '[', ']')
  const closeIdx = openIdx + inner.length + 2
  if (trimmed.slice(closeIdx).trim().length > 0) {
    throw new Error(`${context}: unexpected trailing tokens after slice literal in '${trimmed}'`)
  }
  return inner
}

function extractConstExpr(source, name) {
  const re = new RegExp(`(?:pub(?:\\([^)]*\\))?\\s+)?const\\s+${name}:[^=]*=`)
  const match = re.exec(source)
  if (!match) throw new Error(`could not find const ${name}`)
  let i = match.index + match[0].length
  let paren = 0
  let bracket = 0
  let brace = 0
  while (i < source.length) {
    const ch = source[i]
    const next = source[i + 1]
    if (ch === '/' && next === '/') {
      const nl = source.indexOf('\n', i + 2)
      i = nl < 0 ? source.length : nl + 1
      continue
    }
    if (ch === '/' && next === '*') {
      let depth = 1
      i += 2
      while (i < source.length && depth > 0) {
        if (source[i] === '/' && source[i + 1] === '*') {
          depth += 1
          i += 2
        } else if (source[i] === '*' && source[i + 1] === '/') {
          depth -= 1
          i += 2
        } else {
          i += 1
        }
      }
      continue
    }
    if (ch === '"') {
      i = scanRustStringEnd(source, i)
      continue
    }
    if (ch === 'r' && (next === '"' || next === '#')) {
      const prev = i > 0 ? source[i - 1] : ''
      if (!/[A-Za-z0-9_]/.test(prev)) {
        const rawEnd = tryScanRustRawStringEnd(source, i)
        if (rawEnd >= 0) {
          i = rawEnd
          continue
        }
      }
    }
    if (ch === '(') paren += 1
    else if (ch === ')') paren -= 1
    else if (ch === '[') bracket += 1
    else if (ch === ']') bracket -= 1
    else if (ch === '{') brace += 1
    else if (ch === '}') brace -= 1
    else if (ch === ';' && paren === 0 && bracket === 0 && brace === 0) {
      return source.slice(match.index + match[0].length, i).trim()
    }
    i += 1
  }
  throw new Error(`unterminated const ${name}`)
}

function extractStrictStringList(sliceExpr, context) {
  const inner = extractStrictSliceBody(sliceExpr, context)
  return splitTopLevelComma(inner).map((item, idx) =>
    parseStrictRustStringLiteral(item, `${context}[${idx}]`),
  )
}

function extractStrictOptionSpecFlags(sliceExpr, context) {
  const inner = extractStrictSliceBody(sliceExpr, context)
  const flags = []
  for (const [idx, item] of splitTopLevelComma(inner).entries()) {
    const itemCtx = `${context}[${idx}]`
    if (!/^OptionSpec\s*\{/.test(item)) {
      throw new Error(`${itemCtx}: expected 'OptionSpec { ... }', found unsupported expression '${item}'`)
    }
    const braceIdx = item.indexOf('{')
    const body = extractBalancedSlice(item, braceIdx, '{', '}')
    if (item.slice(braceIdx + body.length + 2).trim().length > 0) {
      throw new Error(`${itemCtx}: unexpected trailing tokens after OptionSpec in '${item}'`)
    }
    const fields = parseStructFields(body, itemCtx)
    if (!fields.has('flags')) {
      throw new Error(`${itemCtx}: OptionSpec missing 'flags' field`)
    }
    flags.push(parseStrictRustStringLiteral(fields.get('flags'), `${itemCtx}.flags`))
  }
  return flags
}

function extractCommandSpecs(helpRs) {
  const sliceExpr = extractConstExpr(helpRs, 'COMMAND_SPECS')
  const inner = extractStrictSliceBody(sliceExpr, 'COMMAND_SPECS')
  const specs = []
  for (const [idx, item] of splitTopLevelComma(inner).entries()) {
    const itemCtx = `COMMAND_SPECS[${idx}]`
    if (!/^CommandSpec\s*\{/.test(item)) {
      throw new Error(`${itemCtx}: expected 'CommandSpec { ... }', found unsupported expression '${item}'`)
    }
    const braceIdx = item.indexOf('{')
    const body = extractBalancedSlice(item, braceIdx, '{', '}')
    if (item.slice(braceIdx + body.length + 2).trim().length > 0) {
      throw new Error(`${itemCtx}: unexpected trailing tokens after CommandSpec in '${item}'`)
    }
    const fields = parseStructFields(body, itemCtx)
    if (!fields.has('name')) throw new Error(`${itemCtx}: CommandSpec missing 'name' field`)
    const name = parseStrictRustStringLiteral(fields.get('name'), `${itemCtx}.name`)
    if (!fields.has('usage')) throw new Error(`CommandSpec '${name}' missing 'usage' field`)
    if (!fields.has('options')) throw new Error(`CommandSpec '${name}' missing 'options' field`)
    const usage = extractStrictStringList(fields.get('usage'), `CommandSpec '${name}'.usage`)
    const optionFlags = extractStrictOptionSpecFlags(fields.get('options'), `CommandSpec '${name}'.options`)
    specs.push({ name, usage, optionFlags })
  }
  if (!specs.length) throw new Error('no CommandSpec entries found in COMMAND_SPECS')
  return specs
}

function extractFnBody(source, sigRegex, label) {
  const match = sigRegex.exec(source)
  if (!match) throw new Error(`could not locate ${label}`)
  const braceIdx = source.indexOf('{', match.index + match[0].length - 1)
  if (braceIdx < 0) throw new Error(`could not locate opening brace for ${label}`)
  return extractBalancedSlice(source, braceIdx, '{', '}')
}

function extractQuotedLongFlags(rustSlice) {
  const clean = stripRustComments(rustSlice)
  const flags = new Set()
  for (const match of clean.matchAll(/"(--[a-z][a-z0-9-]*)(?:=[^"]*)?"/g)) {
    flags.add(match[1])
  }
  return [...flags].sort()
}

function extractMainDispatchedCommands(mainRs) {
  const commands = new Set()
  const helpBody = extractFnBody(mainRs, /fn\s+help\s*\([^)]*\)\s*->\s*Option<ExitCode>\s*\{/, 'fn help() in main.rs')
  for (const m of stripRustComments(helpBody).matchAll(/first\s*==\s*"([a-z][a-z0-9-]*)"/g)) {
    commands.add(m[1])
  }

  const cmdBody = stripRustComments(
    extractFnBody(mainRs, /fn\s+command\s*\(\s*\)\s*->\s*ExitCode\s*\{/, 'fn command() in main.rs'),
  )
  // Scope early subcommand dispatch checks to the section before the flag loop.
  const flagLoopStart = cmdBody.indexOf('let mut positional = vec![];')
  if (flagLoopStart < 0) {
    throw new Error('could not locate flag loop in fn command() in main.rs')
  }
  const earlyDispatch = cmdBody.slice(0, flagLoopStart)
  for (const m of earlyDispatch.matchAll(/(?:cmd|arg)\s*==\s*"([a-z][a-z0-9-]*)"/g)) {
    commands.add(m[1])
  }
  // Match `args.peek().is_some_and(|...| matches!(..., "a" | "b"))` dispatchers.
  for (const m of earlyDispatch.matchAll(/matches!\([^,]+,\s*([^)]+)\)/g)) {
    for (const c of m[1].matchAll(/"([a-z][a-z0-9-]*)"/g)) commands.add(c[1])
  }
  // Match `positional == ["<cmd>"]` and `cmd == "update"` normalization after flag loop.
  const postFlagLoop = cmdBody.slice(flagLoopStart)
  for (const m of postFlagLoop.matchAll(/positional\s*==\s*\[\s*"([a-z][a-z0-9-]*)"\s*\]/g)) {
    commands.add(m[1])
  }
  for (const m of postFlagLoop.matchAll(/positional\.first\(\)\.is_some_and\(\|cmd\|\s*cmd\s*==\s*"([a-z][a-z0-9-]*)"\)/g)) {
    commands.add(m[1])
  }
  // Match `["<cmd>", ...]` and `[cmd @ ("a" | "b"), ...]` in `args.as_slice()` dispatch arms.
  const sliceDispatchStart = cmdBody.indexOf('let args = positional.iter().map(String::as_str)')
  if (sliceDispatchStart < 0) {
    throw new Error('could not locate positional command dispatcher in main.rs')
  }
  const sliceDispatchEnd = cmdBody.indexOf('if *cmd == "profile"', sliceDispatchStart)
  if (sliceDispatchEnd < 0) {
    throw new Error('could not locate end of positional command dispatcher in main.rs')
  }
  const dispatchSlice = cmdBody.slice(sliceDispatchStart, sliceDispatchEnd)
  for (const m of dispatchSlice.matchAll(/\[\s*"([a-z][a-z0-9-]*)"\s*(?:,|\])/g)) {
    commands.add(m[1])
  }
  for (const m of dispatchSlice.matchAll(/\[\s*cmd\s*@\s*\(([^)]+)\)/g)) {
    for (const c of m[1].matchAll(/"([a-z][a-z0-9-]*)"/g)) commands.add(c[1])
  }
  return [...commands].sort()
}

function extractMainParsedFlags(mainRs) {
  const start = mainRs.indexOf('fn command() -> ExitCode {')
  const end = mainRs.indexOf('if show_version {', start)
  if (start < 0 || end < 0) throw new Error('could not locate command() flag parser in main.rs')
  return extractQuotedLongFlags(mainRs.slice(start, end))
}

const DELEGATED_FLAG_SOURCES = [
  {
    path: 'crates/shiki-cli/src/incremental.rs',
    fns: [/pub\s+fn\s+options\s*\([^)]*\)\s*\{/],
    // Internal ADR 0332 capture hook, not a user-facing CLI flag.
    ignore: ['--save-temps'],
  },
  {
    path: 'crates/shiki-cli/src/frontend.rs',
    fns: [/pub\s+fn\s+debug_options\s*\([^)]*\)\s*\{/],
  },
  {
    path: 'crates/shiki-cli/src/show.rs',
    fns: [/pub\s+fn\s+command\s*\([^)]*\)\s*->\s*ExitCode\s*\{/],
  },
  {
    path: 'crates/shiki-cli/src/guide.rs',
    fns: [/pub\s+fn\s+command\s*\([^)]*\)\s*->\s*ExitCode\s*\{/],
  },
  {
    path: 'crates/shiki-cli/src/plot_export.rs',
    fns: [/fn\s+export\s*\([^)]*\)\s*->\s*Result<\(\),\s*Failure>\s*\{/],
    // Stop after the CLI flag parser loop (before external Inkscape arguments).
    stopAt: 'let dpi = dpi.unwrap_or(600);',
  },
  {
    path: 'crates/shiki-cli/src/wit_bindings.rs',
    fns: [/pub\s+fn\s+command\s*\([^)]*\)\s*->\s*ExitCode\s*\{/],
  },
  {
    path: 'crates/shiki-cli/src/development.rs',
    fns: [/fn\s+options\s*\([^)]*\)\s*->\s*Option<Options>\s*\{/],
  },
  {
    path: 'crates/shiki-cli/src/logic.rs',
    fns: [
      /fn\s+proof\s*\([^)]*\)\s*->\s*Result<\(Value,\s*bool\)>\s*\{/,
      /pub\s+fn\s+command\s*\([^)]*\)\s*->\s*ExitCode\s*\{/,
    ],
  },
  {
    path: 'crates/shiki-cli/src/assist.rs',
    fns: [
      /fn\s+run\s*\([^)]*\)\s*->\s*Result<\(\)(?:,\s*Problem)?>\s*\{/,
      /fn\s+export\s*\([^)]*\)\s*->\s*Result<\(\)(?:,\s*Problem)?>\s*\{/,
    ],
  },
  {
    path: 'crates/shiki-cli/src/notebook/serve.rs',
    fns: [
      /pub\s+fn\s+flag<'a>\s*\([\s\S]*?\)\s*->\s*Result<bool(?:,\s*Problem)?>\s*\{/,
      /pub\(crate\)\s+fn\s+command\s*\([^)]*\)\s*->\s*Result<\(\)(?:,\s*Problem)?>\s*\{/,
    ],
  },
  {
    path: 'crates/shiki-cli/src/fmt.rs',
    fns: [/pub\s+fn\s+command\s*\([^)]*\)\s*->\s*ExitCode\s*\{/],
  },
  {
    path: 'crates/shiki-cli/src/cache.rs',
    fns: [
      /fn\s+run_info\s*\([^)]*\)\s*->\s*ExitCode\s*\{/,
      /fn\s+run_clean\s*\([^)]*\)\s*->\s*ExitCode\s*\{/,
    ],
  },
  {
    path: 'crates/shiki-cli/src/policy_cli.rs',
    fns: [
      /fn\s+run_explain\s*\([^)]*\)\s*->\s*ExitCode\s*\{/,
      /fn\s+run_check\s*\([^)]*\)\s*->\s*ExitCode\s*\{/,
    ],
  },
]

function extractDelegatedParserFlags(read) {
  const results = []
  for (const { path, fns, stopAt, ignore = [] } of DELEGATED_FLAG_SOURCES) {
    const src = read(path)
    const ignored = new Set(ignore)
    const flags = new Set()
    for (const sig of fns) {
      let body = extractFnBody(src, sig, `${sig} in ${path}`)
      if (stopAt) {
        const cut = body.indexOf(stopAt)
        if (cut < 0) throw new Error(`could not locate '${stopAt}' in ${path}`)
        body = body.slice(0, cut)
      }
      for (const flag of extractQuotedLongFlags(body)) {
        if (!ignored.has(flag)) flags.add(flag)
      }
    }
    results.push({ path, flags: [...flags].sort() })
  }
  return results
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

  const globalFlagSpecs = extractStrictOptionSpecFlags(
    extractConstExpr(helpRs, 'GLOBAL_OPTIONS'),
    'GLOBAL_OPTIONS',
  )
  const commonCommandFlagSpecs = extractStrictOptionSpecFlags(
    extractConstExpr(helpRs, 'COMMON_COMMAND_OPTIONS'),
    'COMMON_COMMAND_OPTIONS',
  )
  const versionUsage = parseStrictRustStringLiteral(
    extractConstExpr(helpRs, 'VERSION_USAGE'),
    'VERSION_USAGE',
  )
  const extraParsedOptions = extractStrictStringList(
    extractConstExpr(helpRs, 'EXTRA_PARSED_OPTIONS'),
    'EXTRA_PARSED_OPTIONS',
  )
  const specs = extractCommandSpecs(helpRs)

  const commands = []
  const commandSet = new Set()
  const allUsageLines = []
  const allLongFlags = new Set()
  const allShortFlags = new Set()

  for (const text of [versionUsage, ...globalFlagSpecs, ...commonCommandFlagSpecs]) {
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
      errors.push(
        `crates/shiki-cli/src/help.rs: CommandSpec '${spec.name}' usage does not mention 'shiki ${spec.name}'`,
      )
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

  // Independent check against main.rs command dispatcher.
  const dispatchedCommands = extractMainDispatchedCommands(mainRs)
  for (const cmd of dispatchedCommands) {
    if (!commandSet.has(cmd)) {
      errors.push(
        `crates/shiki-cli/src/help.rs: dispatched command '${cmd}' from main.rs is missing from COMMAND_SPECS`,
      )
    }
  }

  // Independent check against main.rs flag parser.
  const parsedFlags = extractMainParsedFlags(mainRs)
  for (const flag of parsedFlags) {
    if (!allLongFlags.has(flag)) {
      errors.push(`crates/shiki-cli/src/help.rs: parsed flag ${flag} from main.rs is missing from help metadata`)
    }
  }

  // Independent check against delegated CLI subcommand parsers.
  for (const { path, flags } of extractDelegatedParserFlags(read)) {
    for (const flag of flags) {
      if (!allLongFlags.has(flag)) {
        errors.push(`crates/shiki-cli/src/help.rs: delegated flag ${flag} from ${path} is missing from help metadata`)
      }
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
