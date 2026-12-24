// YAML reading for Yaml.decode (ADR 0178): a port of the interpreter's
// granit-parser scanner and parser, of the serde-saphyr event layer with the
// budget the interpreter configures, and of its scalar resolution. Errors
// are rendered like serde-saphyr's snippet display, cut to 256 characters.

class YrFail {
  constructor(msg, line, col) {
    this.msg = msg;
    this.line = line;
    this.col = col;
  }
}
const yrAt = (msg, mark) => { throw new YrFail(msg, mark.line, mark.col + 1); };
const yrMark = m => ({ i: m.i, line: m.line, col: m.col });

const YR_Z = c => c === "\0";
const YR_BREAK = c => c === "\n" || c === "\r";
const YR_BREAKZ = c => c === "\n" || c === "\r" || c === "\0";
const YR_BLANK = c => c === " " || c === "\t";
const YR_BLANKZ = c => c === " " || c === "\t" || c === "\n" || c === "\r" || c === "\0";
const YR_FLOW = c => c === "," || c === "[" || c === "]" || c === "{" || c === "}";
const YR_DIGIT = c => c >= "0" && c <= "9";
const YR_ALPHA = c => /^[0-9A-Za-z_-]$/.test(c);
const YR_HEX = c => /^[0-9A-Fa-f]$/.test(c);
function yrPrintable(c) {
  const n = c.codePointAt(0);
  return n === 9 || n === 10 || n === 13 || (n >= 0x20 && n <= 0x7e) || n === 0x85
    || (n >= 0xa0 && n <= 0xd7ff) || (n >= 0xe000 && n <= 0xfffd) || (n >= 0x10000 && n <= 0x10ffff);
}
const YR_NON_SPACE = c => yrPrintable(c) && !YR_BREAK(c) && c !== "﻿" && !YR_BLANK(c);
const YR_ANCHOR_CHAR = c => YR_NON_SPACE(c) && !YR_FLOW(c) && !YR_Z(c);
const YR_URI_CHAR = c => (YR_ALPHA(c) && c !== "_") || "#;/?:@&=+$,_.!~*'()[]%".includes(c);
const YR_TAG_CHAR = c => YR_URI_CHAR(c) && !YR_FLOW(c) && c !== "!";
function yrNonPrintable(s) {
  for (const c of s) if (!yrPrintable(c)) return c;
  return undefined;
}
function yrEscapeDefault(c) {
  const n = c.codePointAt(0);
  if (c === "\t") return "\\t";
  if (c === "\r") return "\\r";
  if (c === "\n") return "\\n";
  if (c === "'" || c === "\"" || c === "\\") return "\\" + c;
  if (n >= 0x20 && n <= 0x7e) return c;
  return "\\u{" + n.toString(16) + "}";
}

const YR_MSG = {
  unexpectedEofFlowSequence: "unexpected EOF while parsing a flow sequence",
  unexpectedEofFlowMapping: "unexpected EOF while parsing a flow mapping",
  unexpectedEofImplicitFlowMapping: "unexpected EOF while parsing an implicit flow mapping",
  unexpectedEofBlockSequence: "unexpected EOF while parsing a block sequence",
  unexpectedEofBlockMapping: "unexpected EOF while parsing a block mapping",
  expectedNodeContent: "while parsing a node, did not find expected node content",
  expectedBlockMappingKey: "while parsing a block mapping, did not find expected key",
  expectedFlowMappingSeparator: "while parsing a flow mapping, did not find expected ',' or '}'",
  expectedFlowSequenceSeparator: "while parsing a flow sequence, expected ',' or ']'",
  expectedBlockSequenceEntry: "while parsing a block collection, did not find expected '-' indicator",
  expectedDocumentStart: "did not find expected <document start>",
  missingDocumentEndBeforeDirective: "missing explicit document end marker before directive",
  duplicateVersionDirective: "duplicate version directive",
  unsupportedYamlMajorVersion: "unsupported YAML major version",
  duplicateTagDirective: "the TAG directive must only be given at most once per handle in the same document",
  unknownAnchor: "alias references unknown anchor",
  undeclaredTagHandle: "the handle wasn't declared",
  expectedTagBang: "while scanning a tag, did not find expected '!'",
  expectedTagDirectiveBang: "while parsing a tag directive, did not find expected '!'",
  simpleKeyExpected: "simple key expected ':'",
  invalidSimpleKey: "simple key is no longer valid",
  invalidDocumentEnd: "invalid content after document end marker",
  bomInsideDocument: "a BOM must not appear inside a document",
  tabNotAllowed: "tabs disallowed in this context",
  tabInBlockIndentation: "tabs disallowed within this context (block indentation)",
  commentInterceptedScalar: "comment intercepting the multiline text",
  expectedWhitespace: "expected whitespace",
  commentNotSeparated: "comments must be separated from other tokens by whitespace",
  invalidDirectiveTerminator: "while scanning a directive, did not find expected comment or line break",
  missingYamlVersionSeparator: "while scanning a YAML directive, did not find expected digit or '.' character",
  missingDirectiveName: "while scanning a directive, could not find expected directive name",
  invalidDirectiveName: "while scanning a directive, found unexpected non-alphabetical character",
  directiveByteLimit: "directive exceeds the configured limit of 1024 bytes",
  tooManyReservedDirectiveParams: "reserved directive exceeds the configured limit of 16 parameters",
  yamlVersionTooLong: "while scanning a YAML directive, found extremely long version number",
  missingYamlVersion: "while scanning a YAML directive, did not find expected version number",
  invalidTagDirectiveTerminator: "while scanning TAG, did not find expected whitespace or line break",
  invalidTagTerminator: "while scanning a tag, did not find expected whitespace or line break",
  missingTagUri: "while parsing a tag, did not find expected tag URI",
  unclosedVerbatimTag: "while scanning a verbatim tag, did not find the expected '>'",
  invalidTagEscape: "while parsing a tag, found an invalid escape sequence",
  invalidTagUtf8: "while parsing a tag, found an invalid UTF-8 codepoint",
  missingAnchorOrAliasName: "while scanning an anchor or alias, did not find expected alphabetic or numeric character",
  misplacedFlowCollectionEnd: "misplaced bracket",
  recursionLimitExceeded: "recursion limit exceeded",
  blockEntryInFlowCollection: "\"-\" is only valid inside a block",
  blockSequenceEntryNotAllowed: "block sequence entries are not allowed in this context",
  invalidBlockEntryWhitespace: "'-' must be followed by a valid YAML whitespace",
  zeroBlockScalarIndent: "while scanning a block scalar, found an indentation indicator equal to 0",
  invalidBlockScalarHeader: "while scanning a block scalar, did not find expected comment or line break",
  tabAtBlockScalarStart: "a tab cannot be used to indent a block scalar line",
  invalidBlockScalarIndent: "wrongly indented line in block scalar",
  documentIndicatorInQuotedScalar: "while scanning a quoted scalar, found unexpected document indicator",
  unclosedQuotedScalar: "unclosed quote",
  invalidTrailingSingleQuotedScalar: "invalid trailing content after single-quoted scalar",
  invalidTrailingDoubleQuotedScalar: "invalid trailing content after double-quoted scalar",
  unknownQuotedScalarEscape: "while parsing a quoted scalar, found unknown escape character",
  invalidQuotedScalarHexEscape: "while parsing a quoted scalar, did not find expected hexadecimal number",
  invalidLowSurrogateHexEscape: "while parsing a quoted scalar, did not find expected hexadecimal number for low surrogate",
  invalidLowSurrogate: "while parsing a quoted scalar, found invalid low surrogate",
  missingLowSurrogate: "while parsing a quoted scalar, found high surrogate without following low surrogate",
  unpairedLowSurrogate: "while parsing a quoted scalar, found unpaired low surrogate",
  invalidUnicodeEscape: "while parsing a quoted scalar, found invalid Unicode character escape code",
  plainScalarStartsWithDash: "plain scalar cannot start with '-' followed by ,[]{}",
  tabInPlainScalar: "while scanning a plain scalar, found a tab",
  unexpectedEndOfPlainScalar: "unexpected end of plain scalar",
  mappingKeyNotAllowed: "mapping keys are not allowed in this context",
  flowMappingValueAdjacentCollection: "':' may not precede any of `[{` in flow mapping",
  invalidColonPlacement: "illegal placement of ':' indicator",
  mappingValueNotAllowed: "mapping values are not allowed in this context",
};
const yrUnexpectedChar = c => "unexpected character: `" + yrEscapeDefault(c) + "'";

// Token kinds.
const YT_STREAM_START = 1, YT_STREAM_END = 2, YT_VERSION = 3, YT_TAG_DIRECTIVE = 4, YT_RESERVED = 5,
  YT_DOC_START = 6, YT_DOC_END = 7, YT_BLOCK_SEQ = 8, YT_BLOCK_MAP = 9, YT_BLOCK_END = 10,
  YT_FLOW_SEQ = 11, YT_FLOW_SEQ_END = 12, YT_FLOW_MAP = 13, YT_FLOW_MAP_END = 14, YT_BLOCK_ENTRY = 15,
  YT_FLOW_ENTRY = 16, YT_KEY = 17, YT_VALUE = 18, YT_ALIAS = 19, YT_ANCHOR = 20, YT_TAG = 21, YT_SCALAR = 22;
const YR_FLOW_LIMIT = 48, YR_BLOCK_LIMIT = 255, YR_KEY_LOOKAHEAD = 1024;

function yrScanner(text) {
  const cs = Array.from(text);
  const s = {
    pos: 0,
    mark: { i: 0, line: 1, col: 0 },
    tokens: [],
    streamStartProduced: false, streamEndProduced: false,
    documentPrefixAllowed: true, adjacentValueAllowedAt: 0,
    simpleKeyAllowed: false, simpleKeys: [], firstSimpleKey: null,
    indent: -1, indents: [], flowLevel: 0, blockLevel: 0,
    tokensParsed: 0, tokenAvailable: false, leadingWhitespace: true,
    flowMappingStarted: [], implicitStates: [], interruptedPlainByComment: null,
    explicitKeyTabCheckPending: false, flowMarkers: [],
  };
  const peek = (n = 0) => cs[s.pos + n] ?? "\0";
  const tok = (t, start, end, extra) => Object.assign({ t, s: yrMark(start), e: yrMark(end ?? start) }, extra);
  const scanError = msg => yrAt(msg, s.mark);
  const printable = () => { const c = peek(); if (!(YR_Z(c) || yrPrintable(c))) scanError(yrUnexpectedChar(c)); };
  const skipBlank = () => { s.pos++; s.mark.i++; s.mark.col++; };
  const skipNonBlank = () => { s.pos++; s.mark.i++; s.mark.col++; s.leadingWhitespace = false; };
  const skipN = n => { for (let k = 0; k < n; k++) { s.pos++; s.mark.i++; s.mark.col++; } s.leadingWhitespace = false; };
  const skipNl = () => { s.pos++; s.mark.i++; s.mark.col = 0; s.mark.line++; s.leadingWhitespace = true; };
  const skipLinebreak = () => {
    if (peek() === "\r" && peek(1) === "\n") { skipBlank(); skipNl(); } else if (YR_BREAK(peek())) skipNl();
  };
  const skipBreak = () => { if (peek() === "\r" && peek(1) === "\n") skipBlank(); skipNl(); };
  const nextIsDocStart = () => peek() === "-" && peek(1) === "-" && peek(2) === "-" && YR_BLANKZ(peek(3));
  const nextIsDocEnd = () => peek() === "." && peek(1) === "." && peek(2) === "." && YR_BLANKZ(peek(3));
  const nextIsDocIndicator = () => nextIsDocStart() || nextIsDocEnd();
  const canBePlain = inFlow => {
    const c = peek(), nc = peek(1);
    if (c === ":" && (YR_BLANKZ(nc) || (inFlow && YR_FLOW(nc)))) return false;
    if (inFlow && YR_FLOW(c)) return false;
    return true;
  };
  const insert = (index, t) => s.tokens.splice(index, 0, t);
  const allowKey = () => { s.simpleKeyAllowed = true; };
  const disallowKey = () => { s.simpleKeyAllowed = false; };
  const lastKey = () => s.simpleKeys[s.simpleKeys.length - 1];
  const wsBlanks = tabs => {
    let found = false, ws = false;
    for (;;) {
      const c = peek();
      if (c === " ") { ws = true; skipBlank(); } else if (c === "\t" && tabs) { found = true; skipBlank(); } else break;
    }
    return { found, ws };
  };
  const skipComment = () => {
    skipBlank();
    while (!YR_BREAKZ(peek()) && yrPrintable(peek())) skipBlank();
    printable();
  };
  const skipWsToEol = tabs => {
    const r = wsBlanks(tabs);
    if (peek() !== "#") return r;
    if (!r.found && !r.ws) scanError(YR_MSG.commentNotSeparated);
    skipComment();
    return r;
  };
  const flowBlockIndent = () => {
    const last = s.indents[s.indents.length - 1];
    return last && !last.needsBlockEnd ? last.indent : s.indent;
  };
  const staleKeys = () => {
    while (s.firstSimpleKey !== null) {
      const sk = s.simpleKeys[s.firstSimpleKey];
      const lineStale = s.flowLevel === 0 && sk.mark.line < s.mark.line;
      const lengthStale = s.mark.i - sk.mark.i > YR_KEY_LOOKAHEAD;
      if (!lineStale && !lengthStale) break;
      if (sk.required) yrAt(YR_MSG.simpleKeyExpected, sk.mark);
      sk.possible = false;
      let next = null;
      for (let k = s.firstSimpleKey + 1; k < s.simpleKeys.length; k++) if (s.simpleKeys[k].possible) { next = k; break; }
      s.firstSimpleKey = next;
    }
  };
  const clearKey = () => {
    lastKey().possible = false;
    if (s.firstSimpleKey === s.flowLevel) s.firstSimpleKey = null;
  };
  const removeKey = () => {
    const k = lastKey();
    if (k.possible && k.required) yrAt(YR_MSG.simpleKeyExpected, k.mark);
    clearKey();
  };
  const saveKey = () => {
    if (!s.simpleKeyAllowed) return;
    const top = s.indents[s.indents.length - 1];
    const required = s.flowLevel === 0 && s.indent === s.mark.col && top.needsBlockEnd;
    s.simpleKeys[s.simpleKeys.length - 1] = {
      mark: yrMark(s.mark), possible: true, required, tokenNumber: s.tokensParsed + s.tokens.length,
    };
    if (s.firstSimpleKey === null) s.firstSimpleKey = s.flowLevel;
  };
  const rollIndent = (col, number, type, mark) => {
    if (s.flowLevel > 0) return;
    if (s.indent <= col) {
      const last = s.indents[s.indents.length - 1];
      if (last && !last.needsBlockEnd) { s.indent = last.indent; s.indents.pop(); }
    }
    if (s.indent < col) {
      if (s.blockLevel >= YR_BLOCK_LIMIT) yrAt(YR_MSG.recursionLimitExceeded, mark);
      s.indents.push({ indent: s.indent, needsBlockEnd: true });
      s.blockLevel++;
      s.indent = col;
      const t = tok(type, mark);
      if (number === null) s.tokens.push(t); else insert(number - s.tokensParsed, t);
    }
  };
  const unrollIndent = col => {
    if (s.flowLevel > 0) return;
    while (s.indent > col) {
      const last = s.indents.pop();
      s.indent = last.indent;
      if (last.needsBlockEnd) { s.blockLevel--; s.tokens.push(tok(YT_BLOCK_END, s.mark)); }
    }
  };
  const rollOneCol = () => {
    const last = s.indents[s.indents.length - 1];
    if (s.flowLevel === 0 && last && last.needsBlockEnd) {
      s.indents.push({ indent: s.indent, needsBlockEnd: false });
      s.indent++;
    }
  };
  const unrollNonBlock = () => {
    for (;;) {
      const last = s.indents[s.indents.length - 1];
      if (!last || last.needsBlockEnd) break;
      s.indent = last.indent;
      s.indents.pop();
    }
  };
  const isSeq = () => s.flowMarkers.length > 0 && s.flowMarkers[s.flowMarkers.length - 1][1] === "[";
  const mappingStarted = () => s.flowMappingStarted.length > 0 && s.flowMappingStarted[s.flowMappingStarted.length - 1];
  const setMappingStarted = v => { if (s.flowMappingStarted.length) s.flowMappingStarted[s.flowMappingStarted.length - 1] = v; };
  const endImplicitMapping = (mark, level) => {
    const n = s.implicitStates.length;
    if (n && s.implicitStates[n - 1] === level) {
      s.implicitStates[n - 1] = "P";
      setMappingStarted(false);
      s.tokens.push(tok(YT_FLOW_MAP_END, mark));
    }
  };
  const skipExplicitKeyTab = () => {
    if (s.leadingWhitespace && s.mark.col <= s.indent) {
      const tabMark = yrMark(s.mark);
      wsBlanks(true);
      if (peek() !== "#" && !YR_BREAKZ(peek())) yrAt(YR_MSG.tabNotAllowed, tabMark);
    } else skipBlank();
    disallowKey();
  };
  const skipToNextToken = () => {
    const out = { sawComment: false };
    for (;;) {
      const c = peek();
      if (s.explicitKeyTabCheckPending) {
        if (c === "\t") { skipExplicitKeyTab(); continue; }
        if (!(c === " " || c === "\n" || c === "\r" || c === "#")) s.explicitKeyTabCheckPending = false;
      }
      if (c === "\t") {
        if (s.indents.length > 0 && s.leadingWhitespace && s.mark.col < s.indent) {
          wsBlanks(true);
          if (peek() === "#") continue;
          if (!YR_BREAKZ(peek())) scanError(YR_MSG.tabInBlockIndentation);
          if (YR_BREAK(peek())) { skipLinebreak(); if (s.flowLevel === 0) allowKey(); }
        } else skipBlank();
      } else if (c === " ") skipBlank();
      else if (c === "\n" || c === "\r") { skipLinebreak(); if (s.flowLevel === 0) allowKey(); }
      else if (c === "﻿" && s.documentPrefixAllowed && s.flowLevel === 0 && s.mark.col === 0) { s.pos++; s.mark.i++; }
      else if (c === "#") {
        out.sawComment = true;
        skipComment();
        if (YR_BREAK(peek())) { skipLinebreak(); if (s.flowLevel === 0) allowKey(); }
        return out;
      } else break;
    }
    const err = s.interruptedPlainByComment;
    s.interruptedPlainByComment = null;
    if (err && s.flowLevel === 0 && s.mark.line === err.line + 1 && s.mark.col > s.indent
      && !YR_Z(peek()) && !nextIsDocIndicator() && canBePlain(false)) yrAt(YR_MSG.commentInterceptedScalar, err);
    return out;
  };
  const skipYamlWhitespace = () => {
    let need = true;
    for (;;) {
      const c = peek();
      if (c === " ") { skipBlank(); need = false; }
      else if (c === "\t") { skipExplicitKeyTab(); need = false; }
      else if (c === "\n" || c === "\r") { skipLinebreak(); if (s.flowLevel === 0) allowKey(); need = false; }
      else if (c === "#") {
        if (need) skipComment(); else { skipComment(); return true; }
      } else break;
    }
    if (need && !YR_Z(peek())) scanError(YR_MSG.expectedWhitespace);
    return false;
  };

  function fetchStreamEnd() {
    const fm = s.flowMarkers.pop();
    if (fm) yrAt("unclosed bracket '" + fm[1] + "'", fm[0]);
    for (const sk of s.simpleKeys) {
      if (sk.required && sk.possible) yrAt(YR_MSG.simpleKeyExpected, sk.mark);
      sk.possible = false;
    }
    s.firstSimpleKey = null;
    unrollIndent(-1);
    removeKey();
    disallowKey();
    s.tokens.push(tok(YT_STREAM_END, s.mark));
  }
  function directiveWord(budget) {
    let out = "";
    for (;;) {
      const c = peek();
      if (!YR_NON_SPACE(c) || YR_Z(c)) break;
      const len = utf8Size(c);
      if (len > budget.n) return undefined;
      budget.n -= len;
      out += c;
      skipBlank();
    }
    return out;
  }
  function scanDirective() {
    const start = yrMark(s.mark);
    skipNonBlank();
    const budget = { n: 1024 };
    const nameMark = yrMark(s.mark);
    const name = directiveWord(budget);
    if (name === undefined) yrAt(YR_MSG.directiveByteLimit, start);
    if (name === "") yrAt(YR_MSG.missingDirectiveName, nameMark);
    if (!YR_BLANKZ(peek())) yrAt(YR_MSG.invalidDirectiveName, nameMark);
    let t, separated = false;
    if (name === "YAML") {
      while (YR_BLANK(peek())) skipBlank();
      const number = () => {
        let v = 0, len = 0;
        while (YR_DIGIT(peek())) {
          if (len + 1 > 9) yrAt(YR_MSG.yamlVersionTooLong, start);
          len++;
          v = v * 10 + Number(peek());
          skipNonBlank();
        }
        if (!len) yrAt(YR_MSG.missingYamlVersion, start);
        return v;
      };
      const major = number();
      if (peek() !== ".") yrAt(YR_MSG.missingYamlVersionSeparator, start);
      skipNonBlank();
      const minor = number();
      t = tok(YT_VERSION, start, s.mark, { major, minor });
    } else if (name === "TAG") {
      const spend = n => { if (n > budget.n) yrAt(YR_MSG.directiveByteLimit, start); budget.n -= n; };
      let n = 0;
      while (YR_BLANK(peek())) { skipBlank(); n++; }
      spend(n);
      const handle = scanTagHandle(true, start);
      spend(utf8Size(handle));
      n = 0;
      while (YR_BLANK(peek())) { skipBlank(); n++; }
      spend(n);
      let prefix = "";
      while (YR_URI_CHAR(peek()) || (peek() === "!" )) { prefix += peek(); skipNonBlank(); }
      if (!prefix) yrAt(YR_MSG.missingTagUri, start);
      spend(utf8Size(prefix));
      if (!YR_BLANKZ(peek())) yrAt(YR_MSG.invalidTagDirectiveTerminator, start);
      t = tok(YT_TAG_DIRECTIVE, start, s.mark, { handle, prefix });
    } else {
      let params = 0;
      while (YR_BLANK(peek())) {
        let n = 0;
        while (YR_BLANK(peek())) { skipBlank(); n++; }
        if (peek() === "#") { separated = true; break; }
        if (!YR_BLANKZ(peek())) {
          if (n > budget.n) yrAt(YR_MSG.directiveByteLimit, start);
          budget.n -= n;
          if (params >= 16) yrAt(YR_MSG.tooManyReservedDirectiveParams, start);
          if (directiveWord(budget) === undefined) yrAt(YR_MSG.directiveByteLimit, start);
          params++;
        }
      }
      t = tok(YT_RESERVED, start, s.mark);
    }
    if (separated) skipComment(); else skipWsToEol(true);
    if (YR_BREAKZ(peek())) { skipLinebreak(); return t; }
    return yrAt(YR_MSG.invalidDirectiveTerminator, start);
  }
  function scanTagHandle(directive, mark) {
    if (peek() !== "!") yrAt(directive ? YR_MSG.expectedTagDirectiveBang : YR_MSG.expectedTagBang, mark);
    let out = "!";
    skipNonBlank();
    while (YR_ALPHA(peek())) { out += peek(); skipNonBlank(); }
    if (peek() === "!") { out += "!"; skipNonBlank(); }
    else if (directive && out !== "!") yrAt(YR_MSG.expectedTagDirectiveBang, mark);
    return out;
  }
  function scanTagSuffix(mark, head) {
    let out = head;
    for (;;) {
      const c = peek();
      if (c === "%") {
        const bytes = [];
        do {
          if (!YR_HEX(peek(1)) || !YR_HEX(peek(2))) yrAt(YR_MSG.invalidTagEscape, mark);
          bytes.push(parseInt(peek(1) + peek(2), 16));
          skipN(3);
        } while (peek() === "%");
        let decoded;
        try { decoded = new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(bytes)); }
        catch { yrAt(YR_MSG.invalidTagUtf8, mark); }
        out += decoded;
      } else if (YR_TAG_CHAR(c)) { out += c; skipNonBlank(); }
      else break;
    }
    return out;
  }
  function scanTag() {
    const start = yrMark(s.mark);
    let handle = "", suffix;
    if (peek(1) === "<") {
      skipN(2);
      suffix = "";
      while (YR_URI_CHAR(peek()) || peek() === "!") {
        if (peek() === "%") suffix = scanTagSuffix(start, suffix);
        else { suffix += peek(); skipNonBlank(); }
      }
      if (peek() !== ">") yrAt(YR_MSG.unclosedVerbatimTag, start);
      if (!suffix) yrAt(YR_MSG.missingTagUri, start);
      skipNonBlank();
    } else {
      handle = scanTagHandle(false, start);
      if (handle.length >= 2 && handle.endsWith("!")) {
        suffix = scanTagSuffix(start, "");
        if (!suffix && handle === "!!") yrAt(YR_MSG.missingTagUri, start);
      } else {
        suffix = scanTagSuffix(start, handle.slice(1));
        handle = "!";
        if (!suffix) { handle = ""; suffix = "!"; }
      }
    }
    if (YR_BLANKZ(peek()) || (s.flowLevel > 0 && (peek() === "," || peek() === "]" || peek() === "}")))
      return tok(YT_TAG, start, s.mark, { handle, suffix });
    return yrAt(YR_MSG.invalidTagTerminator, start);
  }
  function fetchAnchor(alias) {
    saveKey();
    disallowKey();
    const start = yrMark(s.mark);
    skipNonBlank();
    let name = "";
    while (YR_ANCHOR_CHAR(peek())) { name += peek(); skipNonBlank(); }
    if (!name) yrAt(YR_MSG.missingAnchorOrAliasName, start);
    s.tokens.push(tok(alias ? YT_ALIAS : YT_ANCHOR, start, s.mark, { v: name }));
  }
  function fetchFlowStart(type) {
    saveKey();
    const start = yrMark(s.mark);
    s.flowMarkers.push([start, peek()]);
    rollOneCol();
    if (s.flowLevel >= YR_FLOW_LIMIT) scanError(YR_MSG.recursionLimitExceeded);
    s.simpleKeys.push({ possible: false, required: false, tokenNumber: 0, mark: { i: 0, line: 0, col: 0 } });
    s.flowLevel++;
    allowKey();
    skipNonBlank();
    const end = yrMark(s.mark);
    if (type === YT_FLOW_MAP) s.flowMappingStarted.push(true);
    else { s.flowMappingStarted.push(false); s.implicitStates.push("P"); }
    const index = s.tokens.length;
    skipWsToEol(true);
    insert(index, tok(type, start, end));
  }
  function fetchFlowEnd(type, open, close) {
    if (s.flowLevel === 0) scanError(YR_MSG.misplacedFlowCollectionEnd);
    const fm = s.flowMarkers.pop();
    if (!fm) scanError(YR_MSG.misplacedFlowCollectionEnd);
    if (fm[1] !== open) yrAt("mismatched bracket '" + fm[1] + "' closed by '" + close + "'", fm[0]);
    const level = s.flowLevel;
    removeKey();
    if (type === YT_FLOW_SEQ_END) { endImplicitMapping(s.mark, level); s.implicitStates.pop(); }
    s.flowMappingStarted.pop();
    if (s.flowLevel > 0) { s.flowLevel--; s.simpleKeys.pop(); }
    disallowKey();
    const start = yrMark(s.mark);
    skipNonBlank();
    const end = yrMark(s.mark);
    const index = s.tokens.length;
    skipWsToEol(true);
    if (s.flowLevel > 0) s.adjacentValueAllowedAt = s.mark.i;
    insert(index, tok(type, start, end));
  }
  function fetchFlowEntry() {
    removeKey();
    allowKey();
    endImplicitMapping(s.mark, s.flowLevel);
    if (isSeq()) setMappingStarted(false);
    const start = yrMark(s.mark);
    skipNonBlank();
    const end = yrMark(s.mark);
    const index = s.tokens.length;
    skipWsToEol(true);
    insert(index, tok(YT_FLOW_ENTRY, start, end));
  }
  function fetchBlockEntry() {
    if (s.flowLevel > 0) scanError(YR_MSG.blockEntryInFlowCollection);
    if (!s.simpleKeyAllowed) scanError(YR_MSG.blockSequenceEntryNotAllowed);
    const mark = yrMark(s.mark);
    skipNonBlank();
    rollIndent(mark.col, null, YT_BLOCK_SEQ, mark);
    const index = s.tokens.length;
    const found = skipWsToEol(true).found;
    if (found && peek() === "-" && YR_BLANKZ(peek(1))) scanError(YR_MSG.invalidBlockEntryWhitespace);
    skipWsToEol(false);
    if (YR_BREAK(peek()) || YR_FLOW(peek())) rollOneCol();
    removeKey();
    allowKey();
    insert(index, tok(YT_BLOCK_ENTRY, s.mark));
  }
  function fetchDocumentIndicator(type) {
    const fm = s.flowMarkers.pop();
    if (fm) yrAt("unclosed bracket '" + fm[1] + "'", fm[0]);
    unrollIndent(-1);
    removeKey();
    disallowKey();
    const mark = yrMark(s.mark);
    skipN(3);
    s.documentPrefixAllowed = type === YT_DOC_END;
    s.tokens.push(tok(type, mark, s.mark));
  }
  function scanBlockScalar(literal) {
    const header = yrMark(s.mark);
    let chomping = 0; // -1 strip, 0 clip, 1 keep
    let increment = 0, indent = 0, leadingBlank = false, out = "", leadingBreak = false, trailingBreaks = 0, chompingBreak = false;
    skipNonBlank();
    unrollNonBlock();
    if (peek() === "+" || peek() === "-") {
      chomping = peek() === "+" ? 1 : -1;
      skipNonBlank();
      if (YR_DIGIT(peek())) {
        if (peek() === "0") yrAt(YR_MSG.zeroBlockScalarIndent, header);
        increment = Number(peek());
        skipNonBlank();
      }
    } else if (YR_DIGIT(peek())) {
      if (peek() === "0") yrAt(YR_MSG.zeroBlockScalarIndent, header);
      increment = Number(peek());
      skipNonBlank();
      if (peek() === "+" || peek() === "-") { chomping = peek() === "+" ? 1 : -1; skipNonBlank(); }
    }
    skipWsToEol(true);
    printable();
    if (!YR_BREAKZ(peek())) yrAt(YR_MSG.invalidBlockScalarHeader, header);
    if (YR_BREAK(peek())) { skipBreak(); chompingBreak = true; }
    if (peek() === "\t") scanError(YR_MSG.tabAtBlockScalarStart);
    if (increment > 0) indent = s.indent >= 0 ? s.indent + increment : increment;
    const skipIndent = () => {
      for (;;) {
        while (s.mark.col < indent && peek() === " ") skipBlank();
        if (YR_BREAK(peek())) { skipBreak(); trailingBreaks++; } else break;
      }
    };
    if (indent > 0) skipIndent();
    else if (chompingBreak) {
      let max = 0;
      for (;;) {
        while (peek() === " ") skipBlank();
        if (s.mark.col > max) max = s.mark.col;
        if (YR_BREAK(peek())) { skipBreak(); trailingBreaks++; } else break;
      }
      indent = Math.max(max, s.indent + 1);
    } else indent = s.indent + 1;
    const style = literal ? "literal" : "folded";
    if (YR_Z(peek())) {
      let v = "";
      if (chomping === 1 && s.mark.line !== header.line) {
        if (trailingBreaks === 0 && s.mark.col > 0) v = chompingBreak ? "\n" : "";
        else v = "\n".repeat(trailingBreaks);
      }
      return tok(YT_SCALAR, header, s.mark, { style, v });
    }
    if (s.mark.col < indent && s.mark.col > s.indent) {
      printable();
      if (!(s.indent < 0 && s.mark.col === 0 && (nextIsDocStart() || nextIsDocEnd() || peek() === "#")))
        scanError(YR_MSG.invalidBlockScalarIndent);
    }
    const start = yrMark(s.mark);
    while (s.mark.col === indent && !YR_Z(peek())) {
      printable();
      if (indent === 0 && nextIsDocIndicator()) break;
      const trailingBlank = YR_BLANK(peek());
      if (!literal && leadingBreak && !leadingBlank && !trailingBlank) {
        out += "\n".repeat(trailingBreaks);
        if (trailingBreaks === 0) out += " ";
      } else {
        if (leadingBreak) out += "\n";
        out += "\n".repeat(trailingBreaks);
      }
      leadingBreak = false;
      trailingBreaks = 0;
      leadingBlank = YR_BLANK(peek());
      while (!YR_BREAKZ(peek())) { out += peek(); skipBlank(); }
      if (YR_Z(peek())) break;
      printable();
      skipBreak();
      leadingBreak = true;
      skipIndent();
    }
    printable();
    if (chomping !== -1) {
      if (!leadingBreak && YR_Z(peek()) && s.mark.col >= Math.max(indent, 1)) out += "\n";
      if (leadingBreak) out += "\n";
    }
    if (chomping === 1) out += "\n".repeat(trailingBreaks);
    const bad = yrNonPrintable(out);
    if (bad !== undefined) yrAt(yrUnexpectedChar(bad), start);
    return tok(YT_SCALAR, start, s.mark, { style, v: out });
  }
  function flowEscape(start) {
    let len = 0, ret;
    switch (peek(1)) {
      case "0": ret = "\0"; break;
      case "a": ret = "\x07"; break;
      case "b": ret = "\b"; break;
      case "t": case "\t": ret = "\t"; break;
      case "n": ret = "\n"; break;
      case "v": ret = "\x0b"; break;
      case "f": ret = "\f"; break;
      case "r": ret = "\r"; break;
      case "e": ret = "\x1b"; break;
      case " ": ret = " "; break;
      case "\"": ret = "\""; break;
      case "/": ret = "/"; break;
      case "\\": ret = "\\"; break;
      case "N": ret = "\x85"; break;
      case "_": ret = "\xa0"; break;
      case "L": ret = " "; break;
      case "P": ret = " "; break;
      case "x": len = 2; break;
      case "u": len = 4; break;
      case "U": len = 8; break;
      default: yrAt(YR_MSG.unknownQuotedScalarEscape, start);
    }
    skipN(2);
    if (!len) return ret;
    let value = 0;
    for (let k = 0; k < len; k++) {
      if (!YR_HEX(peek(k))) yrAt(YR_MSG.invalidQuotedScalarHexEscape, start);
      value = value * 16 + parseInt(peek(k), 16);
    }
    skipN(len);
    if (len === 4 && value >= 0xd800 && value <= 0xdbff) {
      if (peek() === "\\" && peek(1) === "u") {
        skipN(2);
        let low = 0;
        for (let k = 0; k < 4; k++) {
          if (!YR_HEX(peek(k))) yrAt(YR_MSG.invalidLowSurrogateHexEscape, start);
          low = low * 16 + parseInt(peek(k), 16);
        }
        if (low < 0xdc00 || low > 0xdfff) yrAt(YR_MSG.invalidLowSurrogate, start);
        value = 0x10000 + (((value - 0xd800) << 10) | (low - 0xdc00));
        skipN(4);
      } else yrAt(YR_MSG.missingLowSurrogate, start);
    } else if (len === 4 && value >= 0xdc00 && value <= 0xdfff) yrAt(YR_MSG.unpairedLowSurrogate, start);
    if (value > 0x10ffff || (value >= 0xd800 && value <= 0xdfff)) yrAt(YR_MSG.invalidUnicodeEscape, start);
    return String.fromCodePoint(value);
  }
  function scanFlowScalar(single) {
    const start = yrMark(s.mark);
    let out = "";
    skipNonBlank();
    for (;;) {
      if (s.mark.col === 0 && nextIsDocIndicator()) yrAt(YR_MSG.documentIndicatorInQuotedScalar, start);
      if (YR_Z(peek())) yrAt(YR_MSG.unclosedQuotedScalar, start);
      printable();
      let leadingBlanks = false;
      for (;;) {
        const c = peek();
        if (YR_BLANKZ(c) || !yrPrintable(c)) break;
        if (c === "'" && single && peek(1) === "'") { out += "'"; skipN(2); }
        else if (c === "'" && single) break;
        else if (c === "\"" && !single) break;
        else if (c === "\\" && !single && YR_BREAK(peek(1))) { skipNonBlank(); skipLinebreak(); leadingBlanks = true; break; }
        else if (c === "\\" && !single) out += flowEscape(start);
        else { out += c; skipNonBlank(); }
      }
      if (!leadingBlanks && peek() === (single ? "'" : "\"")) break;
      let trailingWs = -1, hasLeadingBreak = false, hasTrailingBreaks = false;
      while (YR_BLANK(peek()) || YR_BREAK(peek())) {
        if (YR_BLANK(peek())) {
          if (leadingBlanks) skipBlank();
          else { if (trailingWs < 0) trailingWs = out.length; out += peek(); skipBlank(); }
        } else if (leadingBlanks) { skipBreak(); out += "\n"; hasTrailingBreaks = true; }
        else {
          if (trailingWs >= 0) { out = out.slice(0, trailingWs); trailingWs = -1; }
          skipBreak();
          hasLeadingBreak = true;
          leadingBlanks = true;
        }
      }
      if (leadingBlanks && hasLeadingBreak && !hasTrailingBreaks) out += " ";
    }
    skipNonBlank();
    const end = yrMark(s.mark);
    skipWsToEol(true);
    printable();
    const c = peek();
    if (!((YR_FLOW(c) && c !== "[" && c !== "{" && s.flowLevel > 0) || YR_BREAKZ(c)
      || (c === ":" && s.flowLevel === 0 && start.line === s.mark.line) || (c === ":" && s.flowLevel > 0)))
      scanError(single ? YR_MSG.invalidTrailingSingleQuotedScalar : YR_MSG.invalidTrailingDoubleQuotedScalar);
    return tok(YT_SCALAR, start, end, { style: single ? "single" : "double", v: out });
  }
  function scanPlainScalar() {
    unrollNonBlock();
    const indent = s.indent + 1;
    const start = yrMark(s.mark);
    let out = "", hasContent = false, ws = "", leadingBreak = "", trailingBreaks = "", end = yrMark(s.mark);
    for (;;) {
      if ((s.mark.col === 0 && nextIsDocIndicator()) || peek() === "#") {
        if (peek() === "#" && hasContent && ws && s.flowLevel === 0) s.interruptedPlainByComment = yrMark(s.mark);
        break;
      }
      if (!hasContent && s.flowLevel > 0 && peek() === "-" && YR_FLOW(peek(1))) scanError(YR_MSG.plainScalarStartsWithDash);
      if (!YR_BLANKZ(peek()) && canBePlain(s.flowLevel > 0)) {
        if (s.leadingWhitespace) {
          if (!leadingBreak) { out += leadingBreak + trailingBreaks; trailingBreaks = ""; }
          else {
            if (!trailingBreaks) out += " "; else { out += trailingBreaks; trailingBreaks = ""; }
            leadingBreak = "";
          }
          s.leadingWhitespace = false;
        } else if (ws) { out += ws; ws = ""; }
        hasContent = true;
        out += peek();
        skipNonBlank();
        while (!YR_BLANKZ(peek()) && canBePlain(s.flowLevel > 0)) { out += peek(); skipBlank(); }
        end = yrMark(s.mark);
      }
      if (!(YR_BLANK(peek()) || YR_BREAK(peek()))) break;
      while (YR_BLANK(peek()) || YR_BREAK(peek())) {
        if (YR_BLANK(peek())) {
          if (!s.leadingWhitespace) { ws += peek(); skipBlank(); }
          else if (s.mark.col < indent && peek() === "\t") {
            skipWsToEol(true);
            if (!YR_BREAKZ(peek())) yrAt(YR_MSG.tabInPlainScalar, start);
          } else skipBlank();
        } else if (s.leadingWhitespace) { skipBreak(); trailingBreaks += "\n"; }
        else { ws = ""; skipBreak(); leadingBreak += "\n"; s.leadingWhitespace = true; }
      }
      if (s.flowLevel === 0 && s.mark.col < indent) break;
    }
    if (s.leadingWhitespace) allowKey();
    const bad = yrNonPrintable(out);
    if (bad !== undefined) yrAt(yrUnexpectedChar(bad), start);
    printable();
    if (!hasContent) yrAt(YR_MSG.unexpectedEndOfPlainScalar, start);
    return tok(YT_SCALAR, start, end, { style: "plain", v: out });
  }
  function fetchKey() {
    const start = yrMark(s.mark);
    if (s.flowLevel === 0) {
      if (!s.simpleKeyAllowed) scanError(YR_MSG.mappingKeyNotAllowed);
      rollIndent(start.col, null, YT_BLOCK_MAP, start);
    } else setMappingStarted(true);
    removeKey();
    if (s.flowLevel === 0) allowKey(); else disallowKey();
    skipNonBlank();
    const end = yrMark(s.mark);
    const index = s.tokens.length;
    s.explicitKeyTabCheckPending = false;
    if (s.flowLevel === 0) s.explicitKeyTabCheckPending = skipYamlWhitespace();
    insert(index, tok(YT_KEY, start, end));
  }
  function fetchValue() {
    const sk = lastKey();
    const start = yrMark(s.mark);
    const implicit = isSeq() && !mappingStarted() && s.implicitStates.length > 0;
    if (implicit) s.implicitStates[s.implicitStates.length - 1] = s.flowLevel;
    skipNonBlank();
    let found = false;
    if (peek() === " " || peek() === "\t") found = skipWsToEol(true).found;
    if (sk.possible) {
      const blockIndent = flowBlockIndent();
      if (s.flowLevel > 0 && sk.mark.line < start.line && sk.mark.col <= blockIndent) yrAt(YR_MSG.invalidColonPlacement, start);
      const index = sk.tokenNumber - s.tokensParsed;
      if (index < 0 || index > s.tokens.length) yrAt(YR_MSG.invalidSimpleKey, start);
      if (s.flowLevel > 0 && sk.mark.line !== start.line) {
        let under = sk.mark.col <= blockIndent || start.col <= blockIndent;
        for (let k = index; k < s.tokens.length; k++) {
          const t = s.tokens[k];
          under ||= t.s.col <= blockIndent;
          if (t.t !== YT_ANCHOR && t.t !== YT_TAG) break;
        }
        if (under) yrAt(YR_MSG.invalidColonPlacement, start);
      }
      insert(index, tok(YT_KEY, sk.mark));
      if (implicit) {
        if (sk.mark.line < start.line) yrAt(YR_MSG.invalidColonPlacement, start);
        insert(index, tok(YT_FLOW_MAP, sk.mark));
      }
      rollIndent(sk.mark.col, sk.tokenNumber, YT_BLOCK_MAP, sk.mark);
      rollOneCol();
      clearKey();
      disallowKey();
    } else {
      if (implicit) s.tokens.push(tok(YT_FLOW_MAP, start));
      if (s.flowLevel === 0) {
        if (!s.simpleKeyAllowed) yrAt(YR_MSG.mappingValueNotAllowed, start);
        rollIndent(start.col, null, YT_BLOCK_MAP, start);
      }
      rollOneCol();
      if (s.flowLevel === 0 && !found) allowKey(); else disallowKey();
    }
    s.tokens.push(tok(YT_VALUE, start));
  }
  function fetchNextToken() {
    if (!s.streamStartProduced) {
      s.indent = -1;
      s.streamStartProduced = true;
      allowKey();
      s.tokens.push(tok(YT_STREAM_START, s.mark));
      s.simpleKeys.push({ possible: false, required: false, tokenNumber: 0, mark: { i: 0, line: 0, col: 0 } });
      return;
    }
    for (;;) {
      const out = skipToNextToken();
      if (out.sawComment && s.tokens.length) return;
      if (!out.sawComment) break;
    }
    staleKeys();
    unrollIndent(s.mark.col);
    if (YR_Z(peek())) return fetchStreamEnd();
    printable();
    if (s.mark.col === 0) {
      if (peek() === "%") {
        unrollIndent(-1);
        removeKey();
        disallowKey();
        const index = s.tokens.length;
        insert(index, scanDirective());
        return;
      }
      if (nextIsDocStart()) return fetchDocumentIndicator(YT_DOC_START);
      if (nextIsDocEnd()) {
        fetchDocumentIndicator(YT_DOC_END);
        skipWsToEol(true);
        if (!YR_BREAKZ(peek())) scanError(YR_MSG.invalidDocumentEnd);
        return;
      }
    }
    s.documentPrefixAllowed = false;
    const c = peek(), nc = peek(1);
    switch (c) {
      case "[": return fetchFlowStart(YT_FLOW_SEQ);
      case "{": return fetchFlowStart(YT_FLOW_MAP);
      case "]": return fetchFlowEnd(YT_FLOW_SEQ_END, "[", "]");
      case "}": return fetchFlowEnd(YT_FLOW_MAP_END, "{", "}");
      case ",": return fetchFlowEntry();
    }
    if (c === "-" && YR_BLANKZ(nc)) return fetchBlockEntry();
    if (c === "?" && YR_BLANKZ(nc)) return fetchKey();
    if (c === ":" && YR_BLANKZ(nc)) return fetchValue();
    if (c === ":" && s.flowLevel > 0 && (YR_FLOW(nc) || s.mark.i === s.adjacentValueAllowedAt)) {
      if (s.mark.i !== s.adjacentValueAllowedAt && (nc === "[" || nc === "{")) scanError(YR_MSG.flowMappingValueAdjacentCollection);
      return fetchValue();
    }
    if (c === "*" || c === "&") return fetchAnchor(c === "*");
    if (c === "!") { saveKey(); disallowKey(); s.tokens.push(scanTag()); return; }
    if ((c === "|" || c === ">") && s.flowLevel === 0) {
      saveKey();
      allowKey();
      const index = s.tokens.length;
      insert(index, scanBlockScalar(c === "|"));
      return;
    }
    if (c === "'" || c === "\"") {
      saveKey();
      disallowKey();
      const index = s.tokens.length;
      const t = scanFlowScalar(c === "'");
      s.adjacentValueAllowedAt = skipToNextToken().sawComment ? Infinity : s.mark.i;
      insert(index, t);
      return;
    }
    if (c === "﻿") scanError(YR_MSG.bomInsideDocument);
    if (c === "|" || c === ">" || c === "%" || c === "@" || c === "`") scanError(yrUnexpectedChar(c));
    saveKey();
    disallowKey();
    const index = s.tokens.length;
    insert(index, scanPlainScalar());
  }
  function fetchMoreTokens() {
    for (;;) {
      let needMore;
      if (!s.tokens.length) needMore = true;
      else {
        staleKeys();
        needMore = s.firstSimpleKey !== null && s.simpleKeys[s.firstSimpleKey].tokenNumber === s.tokensParsed;
      }
      const back = s.tokens[s.tokens.length - 1];
      if (back && (back.t === YT_DOC_END || back.t === YT_DOC_START)) break;
      if (!needMore) break;
      fetchNextToken();
    }
    s.tokenAvailable = true;
  }
  return {
    next() {
      if (s.streamEndProduced) return undefined;
      if (!s.tokenAvailable) fetchMoreTokens();
      const t = s.tokens.shift();
      s.tokenAvailable = false;
      s.tokensParsed++;
      if (t.t === YT_STREAM_END) s.streamEndProduced = true;
      return t;
    },
    mark: () => yrMark(s.mark),
  };
}

// The event parser: libyaml's state machine as granit-parser has it.
function yrParser(text) {
  const scanner = yrScanner(text);
  const p = {
    state: "streamStart", states: [], token: undefined, anchors: new Map(), anchorCount: 1,
    tags: new Map(), blockLevel: 0, pendingEmpty: undefined, lastEnd: undefined, ended: false,
  };
  const peekToken = () => (p.token ??= scanner.next());
  const fetch = () => { const t = peekToken(); p.token = undefined; return t; };
  const skip = () => { p.token = undefined; };
  const pop = () => { p.state = p.states.pop(); };
  const ev = (k, s, e, extra) => Object.assign({ k, s, e: e ?? s }, extra);
  const empty = mark => ev("scalar", mark, mark, { v: "~", style: "plain", omitted: true, anchor: 0, tag: null });
  const fail = (msg, mark) => yrAt(msg, mark);
  const startBlock = mark => {
    if (p.blockLevel >= YR_BLOCK_LIMIT) fail(YR_MSG.recursionLimitExceeded, mark);
    p.blockLevel++;
  };
  const isDirective = t => t === YT_VERSION || t === YT_TAG_DIRECTIVE || t === YT_RESERVED;
  function directives() {
    p.tags.clear();
    let version = false;
    const handles = new Set();
    while (isDirective(peekToken().t)) {
      const t = fetch();
      if (t.t === YT_VERSION) {
        if (version) fail(YR_MSG.duplicateVersionDirective, t.s);
        if (t.major !== 1) fail(YR_MSG.unsupportedYamlMajorVersion, t.s);
        version = true;
      } else if (t.t === YT_TAG_DIRECTIVE) {
        if (handles.has(t.handle)) fail(YR_MSG.duplicateTagDirective, t.s);
        handles.add(t.handle);
        p.tags.set(t.handle, t.prefix);
      }
    }
  }
  function explicitStart() {
    directives();
    const t = peekToken();
    if (t.t !== YT_DOC_START) fail(YR_MSG.expectedDocumentStart, t.s);
    p.states.push("documentEnd");
    p.state = "documentContent";
    skip();
    return ev("docStart", t.s, t.e);
  }
  function documentStart(implicit) {
    while (peekToken().t === YT_DOC_END) skip();
    p.anchors.clear();
    const t = peekToken();
    if (t.t === YT_STREAM_END) { p.state = "end"; skip(); return ev("streamEnd", t.s, t.e); }
    if (isDirective(t.t) || t.t === YT_DOC_START || !implicit) return explicitStart();
    directives();
    p.states.push("documentEnd");
    p.state = "blockNode";
    return ev("docStart", t.s, t.e);
  }
  function resolveTag(t) {
    const original = t.handle;
    let handle;
    if (original === "" && t.suffix === "!") handle = "";
    else if (p.tags.has(original)) handle = p.tags.get(original);
    else if (original === "!!") handle = "tag:yaml.org,2002:";
    else {
      if (original.length >= 2 && original.startsWith("!") && original.endsWith("!")) fail(YR_MSG.undeclaredTagHandle, t.s);
      handle = original;
    }
    return { handle, suffix: t.suffix, original };
  }
  function registerAnchor(t) {
    const id = p.anchorCount++;
    p.anchors.set(t.v, id);
    return id;
  }
  function parseNode(block, indentless) {
    let anchor = 0, tag = null, propertyEnd;
    let t = peekToken();
    if (t.t === YT_ALIAS) {
      pop();
      fetch();
      const id = p.anchors.get(t.v);
      if (id === undefined) fail(YR_MSG.unknownAnchor, t.s);
      return ev("alias", t.s, t.e, { anchor: id });
    }
    if (t.t === YT_ANCHOR) {
      fetch();
      anchor = registerAnchor(t);
      propertyEnd = t.e;
      if (peekToken().t === YT_TAG) { const g = fetch(); tag = resolveTag(g); propertyEnd = g.e; }
    } else if (t.t === YT_TAG) {
      fetch();
      tag = resolveTag(t);
      propertyEnd = t.e;
      if (peekToken().t === YT_ANCHOR) { const a = fetch(); anchor = registerAnchor(a); propertyEnd = a.e; }
    }
    t = peekToken();
    if (t.t === YT_BLOCK_ENTRY && indentless) {
      startBlock(t.s);
      skip();
      p.pendingEmpty = t;
      p.state = "indentlessEntryNode";
      return ev("seqStart", t.s, t.e, { anchor, tag });
    }
    if (t.t === YT_SCALAR) {
      pop();
      fetch();
      return ev("scalar", t.s, t.e, { v: t.v, style: t.style, anchor, tag });
    }
    if (t.t === YT_FLOW_SEQ) { p.state = "flowSeqFirst"; skip(); return ev("seqStart", t.s, t.e, { anchor, tag }); }
    if (t.t === YT_FLOW_MAP) { p.state = "flowMapFirst"; skip(); return ev("mapStart", t.s, t.e, { anchor, tag }); }
    if (t.t === YT_BLOCK_SEQ && block) { startBlock(t.s); p.state = "blockSeqFirst"; skip(); return ev("seqStart", t.s, t.e, { anchor, tag }); }
    if (t.t === YT_BLOCK_MAP && block) { startBlock(t.s); p.state = "blockMapFirst"; skip(); return ev("mapStart", t.s, t.e, { anchor, tag }); }
    if (tag || anchor) {
      pop();
      const at = propertyEnd ?? t.s;
      return ev("scalar", at, at, { v: tag ? "" : "~", style: "plain", omitted: true, anchor, tag });
    }
    let msg;
    switch (p.state) {
      case "flowSeqFirst": case "flowSeqEntry": msg = YR_MSG.unexpectedEofFlowSequence; break;
      case "flowMapFirst": case "flowMapKey": case "flowMapValue": case "flowMapEmptyValue": msg = YR_MSG.unexpectedEofFlowMapping; break;
      case "flowSeqMapKey": case "flowSeqMapValue": case "flowSeqMapEnd": case "flowNode": msg = YR_MSG.unexpectedEofImplicitFlowMapping; break;
      case "blockSeqFirst": case "blockSeqEntry": case "blockNode": msg = YR_MSG.unexpectedEofBlockSequence; break;
      case "blockMapFirst": case "blockMapKey": case "blockMapValue": case "blockNodeOrIndentless": msg = YR_MSG.unexpectedEofBlockMapping; break;
      default: msg = YR_MSG.expectedNodeContent;
    }
    return fail(msg, t.s);
  }
  const defer = (node, ret, block, indentless) => { p.states.push(ret); p.state = node; return parseNode(block, indentless); };
  function step() {
    switch (p.state) {
      case "streamStart": {
        const t = peekToken();
        p.state = "implicitDocumentStart";
        skip();
        return ev("streamStart", t.s, t.e);
      }
      case "implicitDocumentStart": return documentStart(true);
      case "documentStart": return documentStart(false);
      case "documentContent": {
        const t = peekToken();
        if (isDirective(t.t) || t.t === YT_DOC_START || t.t === YT_DOC_END || t.t === YT_STREAM_END) {
          pop();
          return empty(p.lastEnd ?? t.s);
        }
        p.state = "blockNode";
        return parseNode(true, false);
      }
      case "documentEnd": {
        const t = peekToken();
        let explicit = false, at;
        if (t.t === YT_DOC_END) { explicit = true; skip(); at = t.s; } else at = p.lastEnd ?? t.s;
        p.tags.clear();
        if (explicit) p.state = "implicitDocumentStart";
        else {
          if (isDirective(peekToken().t)) fail(YR_MSG.missingDocumentEndBeforeDirective, peekToken().s);
          p.state = "documentStart";
        }
        return ev("docEnd", at, explicit ? t.e : at);
      }
      case "blockNode": return parseNode(true, false);
      case "blockNodeOrIndentless": return parseNode(true, true);
      case "flowNode": return parseNode(false, false);
      case "blockMapFirst": case "blockMapKey": {
        const t = peekToken();
        if (t.t === YT_KEY) {
          skip();
          const n = peekToken();
          if (n.t === YT_KEY || n.t === YT_VALUE || n.t === YT_BLOCK_END) { p.state = "blockMapValue"; return empty(n.s); }
          return defer("blockNodeOrIndentless", "blockMapValue", true, true);
        }
        if (t.t === YT_VALUE) { p.state = "blockMapValue"; return empty(t.s); }
        if (t.t === YT_BLOCK_END) { p.blockLevel--; pop(); skip(); return ev("mapEnd", t.s, t.e); }
        return fail(YR_MSG.expectedBlockMappingKey, t.s);
      }
      case "blockMapValue": {
        const t = peekToken();
        if (t.t === YT_VALUE) {
          skip();
          const n = peekToken();
          if (n.t === YT_KEY || n.t === YT_VALUE || n.t === YT_BLOCK_END) { p.state = "blockMapKey"; return empty(t.s); }
          return defer("blockNodeOrIndentless", "blockMapKey", true, true);
        }
        p.state = "blockMapKey";
        return empty(t.s);
      }
      case "blockSeqFirst": case "blockSeqEntry": {
        const t = peekToken();
        if (t.t === YT_BLOCK_END) { p.blockLevel--; pop(); skip(); return ev("seqEnd", t.s, t.e); }
        if (t.t === YT_BLOCK_ENTRY) {
          skip();
          const n = peekToken();
          if (n.t === YT_BLOCK_ENTRY || n.t === YT_BLOCK_END) { p.state = "blockSeqEntry"; return empty(t.s); }
          return defer("blockNode", "blockSeqEntry", true, false);
        }
        return fail(YR_MSG.expectedBlockSequenceEntry, t.s);
      }
      case "indentlessEntry": {
        const t = peekToken();
        if (t.t === YT_BLOCK_ENTRY) { skip(); return indentlessNode(t); }
        p.blockLevel--;
        pop();
        return ev("seqEnd", t.s, t.s);
      }
      case "indentlessEntryNode": { const m = p.pendingEmpty; p.pendingEmpty = undefined; return indentlessNode(m); }
      case "flowSeqFirst": case "flowSeqEntry": {
        const first = p.state === "flowSeqFirst";
        let t = peekToken();
        if (t.t === YT_FLOW_SEQ_END) { pop(); skip(); return ev("seqEnd", t.s, t.e); }
        if (!first) {
          if (t.t !== YT_FLOW_ENTRY) fail(YR_MSG.expectedFlowSequenceSeparator, t.s);
          skip();
        }
        t = peekToken();
        if (t.t === YT_FLOW_SEQ_END) { pop(); skip(); return ev("seqEnd", t.s, t.e); }
        if (t.t === YT_KEY) { p.state = "flowSeqMapKey"; skip(); return ev("mapStart", t.s, t.e, { anchor: 0, tag: null }); }
        return defer("flowNode", "flowSeqEntry", false, false);
      }
      case "flowSeqMapKey": {
        const t = peekToken();
        if (t.t === YT_FLOW_ENTRY || t.t === YT_FLOW_SEQ_END) { p.state = "flowSeqMapValue"; return empty(t.s); }
        return defer("flowNode", "flowSeqMapValue", false, false);
      }
      case "flowSeqMapValue": {
        const t = peekToken();
        if (t.t === YT_VALUE) {
          skip();
          const n = peekToken();
          if (n.t === YT_FLOW_ENTRY || n.t === YT_FLOW_SEQ_END) { p.state = "flowSeqMapEnd"; return empty(n.s); }
          return defer("flowNode", "flowSeqMapEnd", false, false);
        }
        p.state = "flowSeqMapEnd";
        return empty(t.s);
      }
      case "flowSeqMapEnd": {
        p.state = "flowSeqEntry";
        const t = peekToken();
        return ev("mapEnd", t.s, t.s);
      }
      case "flowMapFirst": case "flowMapKey": {
        const first = p.state === "flowMapFirst";
        let t = peekToken();
        if (t.t !== YT_FLOW_MAP_END) {
          if (!first) {
            if (t.t !== YT_FLOW_ENTRY) fail(YR_MSG.expectedFlowMappingSeparator, t.s);
            skip();
          }
          t = peekToken();
          if (t.t === YT_KEY) {
            skip();
            const n = peekToken();
            if (n.t === YT_VALUE || n.t === YT_FLOW_ENTRY || n.t === YT_FLOW_MAP_END) { p.state = "flowMapValue"; return empty(n.s); }
            return defer("flowNode", "flowMapValue", false, false);
          }
          if (t.t === YT_VALUE) { p.state = "flowMapValue"; return empty(t.s); }
          if (t.t !== YT_FLOW_MAP_END) return defer("flowNode", "flowMapEmptyValue", false, false);
        }
        pop();
        skip();
        return ev("mapEnd", t.s, t.e);
      }
      case "flowMapValue": {
        const t = peekToken();
        if (t.t === YT_VALUE) {
          skip();
          const n = peekToken();
          if (n.t === YT_FLOW_ENTRY || n.t === YT_FLOW_MAP_END) { p.state = "flowMapKey"; return empty(t.s); }
          return defer("flowNode", "flowMapKey", false, false);
        }
        p.state = "flowMapKey";
        return empty(t.s);
      }
      case "flowMapEmptyValue": {
        const t = peekToken();
        p.state = "flowMapKey";
        return empty(t.s);
      }
    }
    throw new Error("yaml parser state " + p.state);
  }
  function indentlessNode(mark) {
    const n = peekToken();
    if (n.t === YT_BLOCK_ENTRY || n.t === YT_KEY || n.t === YT_VALUE || n.t === YT_BLOCK_END) {
      p.state = "indentlessEntry";
      return empty(mark.s);
    }
    return defer("blockNode", "indentlessEntry", true, false);
  }
  return {
    next() {
      if (p.ended) return undefined;
      const e = p.state === "end" ? ev("streamEnd", scanner.mark()) : step();
      if (e.k === "streamEnd") p.ended = true;
      p.lastEnd = e.e;
      return e;
    },
  };
}

// serde-saphyr's view of a tag.
function yrTagKind(tag) {
  if (!tag) return "none";
  const full = tag.handle + tag.suffix;
  const core = "tag:yaml.org,2002:";
  if (full === "!include" || full === core + "include" || full === core + "!include"
    || full.startsWith("!include#") || full.startsWith(core + "include#") || full.startsWith(core + "!include#")) return "include";
  if (full.startsWith(core)) {
    const rest = full.slice(core.length);
    const known = { null: "null", bool: "bool", int: "int", float: "float", map: "map", seq: "seq", str: "string",
      merge: "merge", value: "value", timestamp: "timestamp", binary: "binary", time: "robotics", "!time": "robotics",
      degrees: "robotics", "!degrees": "robotics", radians: "robotics", "!radians": "robotics" };
    return known[rest] ?? "other";
  }
  if (full.startsWith("!")) {
    const rest = full.slice(1);
    if (rest === "") return "nonSpecific";
    if (rest === "time" || rest === "degrees" || rest === "radians") return "robotics";
  }
  return "other";
}
const YR_SCALAR_TAGS = new Set(["int", "float", "bool", "null", "timestamp", "robotics", "binary", "string", "merge", "value", "include"]);
const yrCore = k => k === "int" || k === "float" || k === "bool" || k === "null" || k === "seq" || k === "map" || k === "string";
const yrForcesString = k => k === "string" || k === "nonSpecific";
const yrIntoString = k => k === "none" || k === "string" || k === "merge" || k === "value" || k === "other" || k === "include" || k === "nonSpecific";
function yrTagText(tag) {
  if (tag.original === "" && tag.suffix !== "!") return "!<" + tag.suffix + ">";
  return tag.original + tag.suffix;
}
const yrNullSpelling = v => v === "" || v === "~" || v === "null" || v === "Null" || v === "NULL";
function yrIsNull(kind, value, style) {
  return (kind === "null" && yrNullSpelling(value))
    || (!yrCore(kind) && !yrForcesString(kind) && kind !== "binary" && kind !== "timestamp" && kind !== "robotics"
      && style === "plain" && yrNullSpelling(value));
}
const yrTrim = s => s.replace(/^[ \t\r\n]+|[ \t\r\n]+$/g, "");
function yrBool11(s) {
  const t = yrTrim(s).toLowerCase();
  if (t === "yes" || t === "y" || t === "on" || t === "true") return true;
  if (t === "no" || t === "n" || t === "off" || t === "false") return false;
  return undefined;
}
const yrSignedNan = t => /^[+-]\.(nan|NaN|NAN)$/.test(t);
const YR_I128_MAX = 2n ** 127n - 1n, YR_U128_MAX = 2n ** 128n - 1n;
function yrDigits(digits, radix, decimal) {
  let v = 0n, saw = false;
  for (let i = 0; i < digits.length; i++) {
    const c = digits[i];
    if (c === "_") {
      if (i === 0 || digits[i - 1] === "_" || i + 1 >= digits.length || digits[i + 1] === "_") return undefined;
      continue;
    }
    const d = decimal ? (c >= "0" && c <= "9" ? c.charCodeAt(0) - 48 : -1) : parseInt(c, 16);
    if (!(d >= 0) || d >= radix || (!decimal && !/^[0-9A-Fa-f]$/.test(c)) || (radix <= 10 && !(c >= "0" && c <= "9"))) return undefined;
    v = v * BigInt(radix) + BigInt(d);
    saw = true;
  }
  return saw ? v : undefined;
}
function yrRadix(rest) {
  const p = rest.slice(0, 2);
  if (p === "0x" || p === "0X") return [16, rest.slice(2)];
  if (p === "0o" || p === "0O") return [8, rest.slice(2)];
  if (p === "0b" || p === "0B") return [2, rest.slice(2)];
  return [10, rest];
}
// ParsedInteger::parse: a signed i128 for a leading '-', else an unsigned u128.
function yrInteger(text) {
  const t = yrTrim(text);
  let neg = false, rest = t;
  if (t.startsWith("-")) { neg = true; rest = t.slice(1); }
  else if (t.startsWith("+")) rest = t.slice(1);
  const [radix, digits] = yrRadix(rest);
  if (radix === 10 && digits.startsWith("0") && digits !== "0") return undefined;
  const mag = yrDigits(digits, radix, radix === 10);
  if (mag === undefined) return undefined;
  if (neg) return mag > YR_I128_MAX + 1n ? undefined : -mag;
  return mag > YR_U128_MAX ? undefined : mag;
}
const yrBlocksFloat = s => {
  const unsigned = s.replace(/^[+-]/, "");
  return yrRadix(unsigned)[0] !== 10 || (!unsigned.startsWith("0") && unsigned.includes("_") && /^[0-9_]*$/.test(unsigned));
};
// Rust's f64 FromStr.
function yrRustFloat(t) {
  if (/^[+-]?(inf|infinity)$/i.test(t)) return t.startsWith("-") ? -Infinity : Infinity;
  if (/^[+-]?nan$/i.test(t)) return NaN;
  if (/^[+-]?([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?$/.test(t)) return Number(t);
  return undefined;
}
// parse_yaml12_float for f64, then try_parse_float_incl_overflow; undefined when invalid.
function yrFloat(s, kind) {
  const t = yrTrim(s);
  if (kind === "float" && yrSignedNan(t)) return t.startsWith("-") ? -NaN : NaN;
  let m = /^([+-]?)\.(nan|NaN|NAN|inf|Inf|INF)$/.exec(t);
  if (m) {
    if (m[2].toLowerCase() === "nan") return NaN;
    return m[1] === "-" ? -Infinity : Infinity;
  }
  const n = yrInteger(t);
  let v;
  if (n !== undefined) {
    v = n === 0n && t.startsWith("-") ? -0 : Number(n);
    if (Number.isFinite(v)) return v;
  } else {
    v = yrRustFloat(t);
    if (v !== undefined && Number.isFinite(v)) return v;
  }
  const unsigned = t.replace(/^[+-]/, "");
  if (!(unsigned[0] >= "0" && unsigned[0] <= "9")) return undefined;
  const o = yrRustFloat(t);
  return o !== undefined && !Number.isFinite(o) && !Number.isNaN(o) ? o : undefined;
}
class YrRead {
  constructor(text) {
    this.parser = yrParser(text);
    this.look = undefined;
    this.hasLook = false;
    this.last = { line: 1, col: 1 };
    this.produced = false;
    this.synthesized = false;
    this.depth = 0;
    this.nodes = 0;
    this.documents = 0;
  }
  fail(msg, loc) { throw new YrFail(msg, loc?.line, loc?.col); }
  budget(breach, loc) { this.fail("budget breached: " + breach, loc); }
  pull() {
    for (;;) {
      const e = this.parser.next();
      if (!e) break;
      const loc = { line: e.s.line, col: e.s.col + 1 };
      const kind = e.k === "alias" ? "" : yrTagKind(e.tag);
      e.loc = loc;
      e.kind = kind;
      if (e.k === "scalar" || e.k === "seqStart" || e.k === "mapStart") {
        if (++this.nodes > 262144) this.budget("Nodes { nodes: " + this.nodes + " }", loc);
        if (e.k !== "scalar" && ++this.depth > 48) this.budget("Depth { depth: " + this.depth + " }", loc);
        if (e.anchor) this.budget("Anchors { anchors: 1 }", loc);
      } else if (e.k === "seqEnd" || e.k === "mapEnd") this.depth--;
      else if (e.k === "docStart" && ++this.documents > 1) this.budget("Documents { documents: " + this.documents + " }", loc);
      else if (e.k === "alias") this.budget("Aliases { aliases: 1 }", loc);
      if (e.k === "scalar" || e.k === "seqStart" || e.k === "mapStart") {
        const bad = e.k === "scalar" ? kind === "seq" || kind === "map"
          : YR_SCALAR_TAGS.has(kind) || kind === (e.k === "seqStart" ? "map" : "seq");
        if (bad) {
          if (kind === "include") this.fail("!include currently only supports the scalar form: !include <path>", loc);
          this.fail("unsupported tag `" + yrTagText(e.tag) + "`", loc);
        }
        this.last = loc;
        this.produced = true;
        return e;
      }
      if (e.k === "seqEnd" || e.k === "mapEnd") { this.last = loc; this.produced = true; return e; }
      this.last = loc;
    }
    if (!this.produced) {
      this.produced = true;
      this.synthesized = true;
      return { k: "scalar", v: "", style: "plain", kind: "null", tag: null, loc: this.last };
    }
    return undefined;
  }
  peek() {
    if (!this.hasLook) { this.look = this.pull(); this.hasLook = true; }
    if (this.look) this.last = this.look.loc;
    return this.look;
  }
  next() {
    const e = this.peek();
    this.hasLook = false;
    this.look = undefined;
    if (e) this.last = e.loc;
    return e;
  }
  eof() { this.fail("unexpected end of input", this.last); }
  // deserialize_any on a scalar, with serde_json's Value visitor.
  anyScalar(e, visitor) {
    const { kind, style, loc } = e;
    const v = e.v;
    if (yrIsNull(kind, v, style)) return null;
    if (kind === "null") this.fail("unexpected value for unit", loc);
    if (kind === "bool") {
      const b = yrBool11(v);
      if (b === undefined) this.fail("invalid boolean", loc);
      return b;
    }
    if (kind === "int") {
      const n = yrInteger(yrTrim(v));
      if (n === undefined) this.fail(yrTrim(v).startsWith("-") ? "invalid i128" : "invalid u128", loc);
      return this.integer(n, loc, visitor);
    }
    if (kind === "float" || kind === "robotics") {
      if (kind === "robotics") this.fail("invalid floating point", loc);
      const f = yrFloat(v, kind);
      if (f === undefined) this.fail("invalid floating point", loc);
      return this.float(f, v, loc);
    }
    if (style !== "plain" || !yrIntoString(kind) || kind === "binary" || yrForcesString(kind)) {
      if (kind === "binary") return yrBinary(v, loc, this);
      if (!yrIntoString(kind)) this.fail("cannot deserialize tagged scalar into string", loc);
      return v;
    }
    const b = yrBool11(v);
    if (b !== undefined) return b;
    const t = yrTrim(v);
    if (yrSignedNan(t)) return v;
    const n = yrInteger(t);
    if (n !== undefined) return this.integer(n, loc, visitor);
    if (!yrBlocksFloat(t)) {
      const f = yrFloat(v, kind);
      if (f !== undefined) return this.float(f, v, loc);
    }
    return v;
  }
  // serde_json's visitor rejects what fits neither i64 nor u64; the
  // type-guided visitor has no 128-bit methods, so serde reports the type.
  integer(n, loc, visitor) {
    if (n >= -(2n ** 63n) && n < 2n ** 64n) return n;
    if (visitor) this.fail("invalid type: integer `" + n + "` as " + (n < 0n ? "i128" : "u128") + ", expected a YAML value", this.fallback);
    return this.fail("JSON number out of range", loc);
  }
  float(f, text, loc) {
    if (!Number.isFinite(f)) this.fail("non-finite float `" + text + "` rejected by the configured policy", loc);
    return f;
  }
  any() {
    const e = this.peek();
    if (!e) return null;
    if (e.k === "scalar") { this.next(); return this.anyScalar(e); }
    if (e.k === "seqStart") return this.seq(null);
    if (e.k === "mapStart") return this.map(null);
    if (e.k === "seqEnd") this.fail("unexpected sequence end", e.loc);
    return this.fail("unexpected mapping end", e.loc);
  }
  // YamlSeed: the decoded type guides how plain scalars are read (ADR 0144).
  seed(shape) {
    if (shape.k === "ref") shape = codecNamed(shape.name);
    shape = prepared(shape);
    if (shape === "Text" || shape === "Char" || shape.k === "maybe") return this.option(shape);
    if (shape.k === "custom") return this.seed(shape.t);
    if (shape.k === "array" || shape.k === "tuple" || shape.k === "map" || shape.k === "record") {
      const e = this.peek();
      if (e && e.k === "seqStart") return this.seq(shape);
      if (e && e.k === "mapStart") return this.map(shape);
      if (e && e.k === "scalar") { this.next(); return this.anyScalar(e, true); }
    }
    return this.any();
  }
  option(shape) {
    const e = this.peek();
    if (!e || e.k === "mapEnd" || e.k === "seqEnd") return null;
    if (e.k === "scalar" && (e.kind === "none" || e.kind === "null") && yrIsNull(e.kind, e.v, e.style)) {
      this.next();
      return null;
    }
    if (shape.k === "maybe") return this.seed(shape.t);
    if (shape === "Text" || shape === "Char") return this.string();
    return this.seed(shape);
  }
  string(e = this.next()) {
    if (!e) this.eof();
    if (e.k !== "scalar") this.fail("expected string scalar", e.loc);
    const { kind, loc } = e;
    if (!yrForcesString(kind) && (kind === "null" || (e.style === "plain" && yrNullSpelling(e.v))))
      this.fail("cannot deserialize null into string; use Option<String>", loc);
    if (kind === "binary") return yrBinary(e.v, loc, this);
    if (!yrIntoString(kind)) this.fail("cannot deserialize tagged scalar into string", loc);
    return e.v;
  }
  seq(shape) {
    this.next();
    const out = [];
    for (;;) {
      const e = this.peek();
      if (!e) this.eof();
      if (e.k === "seqEnd") { this.next(); return out; }
      const outer = this.fallback;
      this.fallback = e.loc;
      if (shape && shape.k === "array") out.push(this.seed(shape.t));
      else if (shape && shape.k === "tuple" && out.length < shape.ts.length) out.push(this.seed(shape.ts[out.length]));
      else out.push(this.any());
      this.fallback = outer;
    }
  }
  // A key node, read whole: its fingerprint finds duplicates.
  keyNode() {
    const first = this.next();
    if (!first) this.eof();
    if (first.k === "scalar") {
      let print;
      if ((first.kind === "none" || first.kind === "null") && yrIsNull(first.kind, first.v, first.style)) print = "null";
      else {
        const n = first.kind === "int" || (first.kind === "none" && first.style === "plain") ? yrInteger(yrTrim(first.v)) : undefined;
        print = n !== undefined ? "i" + n : "s" + (yrIntoString(first.kind) ? "string" : first.kind) + ":" + first.v;
      }
      return { events: [first], print };
    }
    const events = [first];
    const prints = [];
    for (;;) {
      const e = this.peek();
      if (!e) this.eof();
      if (e.k === "seqEnd" || e.k === "mapEnd") { this.next(); events.push(e); break; }
      const inner = this.keyNode();
      for (const event of inner.events) events.push(event);
      prints.push(inner.print);
    }
    return { events, print: first.k + "(" + (first.kind === "none" ? "" : first.kind) + ")[" + prints.join(",") + "]" };
  }
  map(shape) {
    const outer = this.fallback;
    this.fallback = this.next().loc;
    const out = new Map(), seen = new Set();
    for (;;) {
      const e = this.peek();
      if (!e) this.eof();
      if (e.k === "mapEnd") { this.next(); this.fallback = outer; return out; }
      const key = this.keyNode();
      const head = key.events[0];
      if (key.events.length === 1 && head.v === "<<" && (head.kind === "merge" || (head.kind === "none" && head.style === "plain")))
        this.fail("YAML merge keys are not allowed by configured policy", head.loc);
      if (seen.has(key.print)) {
        const stringy = key.events.length === 1 && yrIntoString(head.kind);
        this.fail(stringy ? "duplicate mapping key: " + (head.v === "" ? "''" : head.v) + ", set DuplicateKeyPolicy in Options if acceptable"
          : "duplicate mapping key, set DuplicateKeyPolicy in Options if acceptable", head.loc);
      }
      seen.add(key.print);
      this.fallback = head.loc;
      const name = this.string(head);
      let field;
      if (shape && shape.k === "map") field = shape.t;
      else if (shape && shape.k === "record") {
        const f = fieldFor(shape, name, "serde");
        if (f !== undefined) field = shape.shapes.get(f);
      }
      out.set(name, field === undefined ? this.any() : this.seed(field));
    }
  }
}
function yrBinary(text, loc, reader) {
  const clean = text.replace(/[ \t\r\n]/g, "");
  const digits = clean.replace(/=+$/, "");
  if (!/^[A-Za-z0-9+/]*={0,2}$/.test(clean) || clean.length % 4 === 1 || digits.length % 4 === 1) reader.fail("invalid !!binary base64", loc);
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(atob(digits), c => c.charCodeAt(0)));
  } catch {
    return reader.fail("!!binary scalar is not valid UTF-8 so cannot be stored into string. If you just use !!binary for documentation/annotation, set ignore_binary_tag_for_string in Options", loc);
  }
}
// The JSON value of a YAML document, read with the decoded type as a guide.
function yamlDocument(text, shape) {
  const reader = new YrRead(text);
  try {
    let value;
    try { value = reader.seed(shape); }
    catch (e) {
      if (e instanceof YrFail && reader.synthesized) reader.eof();
      throw e;
    }
    if (reader.peek()) reader.fail("multiple YAML documents detected; use from_str_multiple or from_str_multiple_with_options", reader.last);
    return value;
  } catch (e) {
    if (!(e instanceof YrFail)) throw e;
    const shown = Array.from(yrRender(text, e)).slice(0, 256).join("");
    return dataError("YAML: " + shown);
  }
}

// Terminal display width, as the snippet renderer measures it.
function yrWidth(c) {
  const n = c.codePointAt(0);
  if (c === "\t") return 4;
  if ((n >= 0x300 && n <= 0x36f) || (n >= 0x200b && n <= 0x200f) || n === 0xfeff || (n >= 0xfe00 && n <= 0xfe0f)) return 0;
  if ((n >= 0x1100 && n <= 0x115f) || (n >= 0x2e80 && n <= 0x303e) || (n >= 0x3041 && n <= 0x33ff)
    || (n >= 0x3400 && n <= 0x4dbf) || (n >= 0x4e00 && n <= 0x9fff) || (n >= 0xa000 && n <= 0xa4cf)
    || (n >= 0xac00 && n <= 0xd7a3) || (n >= 0xf900 && n <= 0xfaff) || (n >= 0xfe30 && n <= 0xfe4f)
    || (n >= 0xff00 && n <= 0xff60) || (n >= 0xffe0 && n <= 0xffe6) || (n >= 0x1f300 && n <= 0x1f64f)
    || (n >= 0x1f900 && n <= 0x1f9ff) || (n >= 0x20000 && n <= 0x3fffd)) return 2;
  return 1;
}
function yrSanitize(s) {
  let out = "";
  for (const c of s) {
    const n = c.codePointAt(0);
    out += (n < 0x20 && c !== "\n" && c !== "\t") || n === 0x7f ? " " : n >= 0x80 && n <= 0x9f ? "\xa0" : c;
  }
  return out;
}
// crop_line_by_cols with 1-based columns.
function yrCrop(chars, left, right) {
  const len = chars.length;
  if (!len || (left <= 1 && right >= len)) return { text: chars, start: 0, prefix: 0 };
  const start = Math.min(left, len + 1) - 1;
  const endExcl = Math.min(right + 1, len + 1) - 1;
  const leftClipped = start > 0;
  const rightClipped = endExcl + 1 <= len && endExcl < len;
  const text = [...(leftClipped ? ["…"] : []), ...chars.slice(start, endExcl), ...(rightClipped ? ["…"] : [])];
  return { text, start, prefix: leftClipped ? 1 : 0 };
}
// serde-saphyr's error display: a title, the location and a window of up to
// two lines around it with a caret under the reported column.
function yrRender(text, e) {
  if (e.line === undefined) return e.msg;
  const plain = () => e.msg + " at line " + e.line + ", column " + e.col;
  const src = text.startsWith("﻿") ? text.slice(1) : text;
  if (!src) return plain();
  const lines = src.split("\n").map(l => Array.from(l));
  const total = lines.length;
  if (e.line < 1 || e.line > total) return plain();
  const row = lines[e.line - 1];
  if (e.col < 1 || e.col > row.length + 1 - (row[row.length - 1] === "\r" ? 1 : 0)) return plain();
  const first = Math.max(e.line - 2, 1), last = Math.min(e.line + 2, total);
  const left = Math.max(e.col - 64, 1), right = e.col + 64;
  const shown = [];
  let caret = 0, caretWidth = 1;
  for (let r = first; r <= last; r++) {
    if (r === last && r === total && lines[r - 1].length === 0 && r !== e.line) break;
    const crop = yrCrop(lines[r - 1], left, right);
    const chars = Array.from(yrSanitize(crop.text.join("")));
    if (r === e.line) {
      const at = Math.min(Math.max(e.col - 1 - crop.start, 0) + crop.prefix, chars.length);
      caret = chars.slice(0, at).reduce((w, c) => w + yrWidth(c), 0);
      caretWidth = at < chars.length ? Math.max(yrWidth(chars[at]), 1) : 1;
    }
    shown.push([r, chars.join("").replace(/\t/g, "    ")]);
  }
  const gutter = String(shown[shown.length - 1][0]).length;
  const pad = " ".repeat(gutter);
  let out = "error: line " + e.line + " column " + e.col + ": " + e.msg + "\n" + pad + "--> <input>:" + e.line + ":" + e.col + "\n" + pad + " |";
  for (const [r, line] of shown) {
    out += "\n" + String(r).padStart(gutter) + " |" + (line ? " " + line : "");
    if (r === e.line) out += "\n" + pad + " | " + " ".repeat(caret) + "^".repeat(caretWidth) + " " + e.msg;
  }
  if (shown[shown.length - 1][0] !== e.line) out += "\n" + pad + " |";
  return out;
}

export { yamlDocument };
import { codecNamed, dataError, fieldFor, prepared, utf8Size } from "../wasmgc/formatvalues.mjs";
