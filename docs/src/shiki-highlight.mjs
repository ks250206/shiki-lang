// Lightweight dependency-free Shiki syntax highlighter & rustdoc-style type linker
// for API signatures, code examples, and doc comments in the official reference.

const KEYWORDS = new Set([
  'pub', 'fn', 'async', 'await', 'generator', 'yield', 'defer', 'ghost', 'lemma',
  'struct', 'enum', 'trait', 'impl', 'type', 'macro', 'module', 'import', 'as',
  'let', 'mut', 'if', 'else', 'match', 'for', 'in', 'while', 'loop', 'break',
  'continue', 'return', 'assert', 'requires', 'ensures', 'invariant', 'decreases',
  'forall', 'exists', 'effects', 'effect', 'handle', 'comptime', 'affine', 'linear',
  'true', 'false', 'self', 'Self', 'where',
])

export function escapeHtml(str) {
  return String(str)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
}

/**
 * Format a plain-text doc comment into clean HTML with inline `code` spans
 * and paragraph breaks. Safe against raw HTML injection.
 */
export function formatDoc(doc) {
  if (!doc) return ''
  const paragraphs = doc.trim().split(/\n\s*\n/)
  return paragraphs
    .map(p => {
      const lines = p.split('\n').map(l => l.trimEnd())
      const isList = lines.every(l => /^[-*]\s+/.test(l.trimStart()))
      if (isList) {
        const items = lines
          .map(l => `<li>${inlineDoc(l.trimStart().replace(/^[-*]\s+/, ''))}</li>`)
          .join('')
        return `<ul>${items}</ul>`
      }
      return `<p>${inlineDoc(lines.join(' '))}</p>`
    })
    .join('')
}

function inlineDoc(text) {
  const escaped = escapeHtml(text)
  return escaped.replace(/`([^`]+)`/g, '<code>$1</code>')
}

/**
 * Highlight a Shiki declaration signature and turn known types into clickable links,
 * just like rustdoc and pkg.go.dev.
 *
 * @param {string} sig
 * @param {{
 *   baseUrl: string,
 *   localTypes?: Set<string>,
 *   imports?: Record<string, string>,
 *   allModuleTypes?: Map<string, Set<string>>,
 *   builtinTypes?: Set<string>,
 *   declName?: string,
 * }} ctx
 */
export function highlightSignature(sig, ctx = {}) {
  const {
    baseUrl = '/',
    langPrefix = '',
    localTypes = new Set(),
    imports = {},
    allModuleTypes = null,
    builtinTypes = new Set(),
    declName = '',
  } = ctx
  const refRoot = `${baseUrl}${langPrefix}reference/std/`

  // Tokenize qualified names (alias.Type), identifiers, strings, numbers, arrows, punctuation.
  const tokenRe = /("(?:\\.|[^"\\])*")|([A-Za-z_][A-Za-z0-9_]*\.[A-Z][A-Za-z0-9_]*)|([A-Za-z_][A-Za-z0-9_]*)|(\d+(?:\.\d+)?(?:[eE][+-]?\d+)?[a-zA-Z0-9_]*)|(->|==>|\.\.<|\.\.=|\.\.|::)|([()[\]{},:;…])/g

  let out = ''
  let last = 0
  let seenDecl = false
  let prevKeyword = ''

  for (const m of sig.matchAll(tokenRe)) {
    if (m.index > last) out += escapeHtml(sig.slice(last, m.index))
    const [full, str, qual, ident, num, op, punct] = m
    if (str) {
      out += `<span class="tk-str">${escapeHtml(str)}</span>`
    } else if (qual) {
      const [alias, typeName] = qual.split('.')
      const modPath = imports[alias]
      if (modPath && modPath.startsWith('std.')) {
        const slug = modPath.slice(4)
        const hasType = !allModuleTypes || allModuleTypes.get(slug)?.has(typeName)
        const href = hasType
          ? `${refRoot}${slug}/#${typeName}`
          : `${refRoot}${slug}/`
        out += `<span class="tk-mod">${escapeHtml(alias)}</span>.<a class="tk-type tk-link" href="${href}">${escapeHtml(typeName)}</a>`
      } else {
        out += `<span class="tk-mod">${escapeHtml(alias)}</span>.<span class="tk-type">${escapeHtml(typeName)}</span>`
      }
      prevKeyword = ''
    } else if (ident) {
      if (KEYWORDS.has(ident)) {
        out += `<span class="tk-kw">${escapeHtml(ident)}</span>`
        prevKeyword = ident
      } else if (!seenDecl && (prevKeyword === 'fn' || prevKeyword === 'struct' || prevKeyword === 'enum' || prevKeyword === 'trait' || prevKeyword === 'macro' || prevKeyword === 'type' || prevKeyword === 'const')) {
        const cls = prevKeyword === 'fn' || prevKeyword === 'macro' ? 'tk-fn' : 'tk-type'
        out += `<span class="${cls}">${escapeHtml(ident)}</span>`
        seenDecl = true
        prevKeyword = ''
      } else if (ident === declName && !seenDecl) {
        out += `<span class="tk-fn">${escapeHtml(ident)}</span>`
        seenDecl = true
        prevKeyword = ''
      } else if (/^[A-Z]/.test(ident)) {
        if (localTypes.has(ident)) {
          out += `<a class="tk-type tk-link" href="#${ident}">${escapeHtml(ident)}</a>`
        } else if (builtinTypes.has(ident)) {
          out += `<a class="tk-type tk-link" href="${refRoot}builtin/${ident}/">${escapeHtml(ident)}</a>`
        } else {
          out += `<span class="tk-type">${escapeHtml(ident)}</span>`
        }
        prevKeyword = ''
      } else {
        out += `<span class="tk-id">${escapeHtml(ident)}</span>`
        prevKeyword = ''
      }
    } else if (num) {
      out += `<span class="tk-num">${escapeHtml(num)}</span>`
      prevKeyword = ''
    } else if (op) {
      out += `<span class="tk-op">${escapeHtml(op)}</span>`
      prevKeyword = ''
    } else if (punct) {
      out += `<span class="tk-punc">${escapeHtml(punct)}</span>`
    }
    last = m.index + full.length
  }
  if (last < sig.length) out += escapeHtml(sig.slice(last))
  return out
}

/**
 * Syntax-highlight a multi-line Shiki code example cleanly without external deps.
 */
export function highlightCode(code) {
  const tokenRe = /(\/\/[^\n]*)|("(?:\\.|[^"\\])*")|('(?:\\.|[^'\\])')|(\b\d+(?:\.\d+)?(?:[eE][+-]?\d+)?(?:i8|i16|i32|i64|i128|u8|u16|u32|u64|u128|f16|bf16|f32|f64)?\b)|(\b[A-Za-z_][A-Za-z0-9_]*\b)|(->|==>|\.\.<|\.\.=|\.\.|::|\|>|&&|\|\||==|!=|<=|>=|\+=|-=|\*=|\/=|%=)/g
  let out = ''
  let last = 0
  for (const m of code.matchAll(tokenRe)) {
    if (m.index > last) out += escapeHtml(code.slice(last, m.index))
    const [full, comment, str, ch, num, ident, op] = m
    if (comment) {
      out += `<span class="tk-cmt">${escapeHtml(comment)}</span>`
    } else if (str || ch) {
      out += `<span class="tk-str">${escapeHtml(full)}</span>`
    } else if (num) {
      out += `<span class="tk-num">${escapeHtml(num)}</span>`
    } else if (ident) {
      if (KEYWORDS.has(ident)) {
        out += `<span class="tk-kw">${escapeHtml(ident)}</span>`
      } else if (/^[A-Z]/.test(ident)) {
        out += `<span class="tk-type">${escapeHtml(ident)}</span>`
      } else {
        // Peek ahead: if followed by '(', highlight as function/method call
        const after = code[m.index + full.length]
        if (after === '(') {
          out += `<span class="tk-fn">${escapeHtml(ident)}</span>`
        } else {
          out += escapeHtml(ident)
        }
      }
    } else if (op) {
      out += `<span class="tk-op">${escapeHtml(op)}</span>`
    }
    last = m.index + full.length
  }
  if (last < code.length) out += escapeHtml(code.slice(last))
  return out
}

/**
 * Pretty-print a struct or enum signature across multiple lines when it has
 * 3 or more members (rustdoc style), keeping compact types on one line.
 */
export function formatTypeDefinition(entry) {
  const members = entry.members || []
  if (members.length < 3) return entry.signature
  const head = entry.signature.slice(0, entry.signature.indexOf('{')).trimEnd()
  const body = members.map(m => `  ${m},`).join('\n')
  return `${head} {\n${body}\n}`
}

/**
 * Encode a Shiki snippet into URL-safe base64 for Playground `?code=` links.
 */
export function encodePlaygroundCode(code) {
  return Buffer.from(code, 'utf8')
    .toString('base64')
    .replace(/\+/g, '-')
    .replace(/\//g, '_')
    .replace(/=+$/, '')
}
