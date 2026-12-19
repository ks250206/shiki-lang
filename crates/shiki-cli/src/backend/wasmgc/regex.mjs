// Portable WasmGC adapter over Shiki's Rust-`regex`-parity engine
// (`javascript/regex.mjs`, ADR 0179 & ADR 0290). Zero Node-only APIs.

import {
  RegexError, RX_LIMIT, RX_MATCHES, rxIsMeta, rxCompile, RegexCursor,
  rxCheckTemplate, rxExpand,
} from "../javascript/regex.mjs";

function utf8Length(s, start, end) {
  let bytes = 0;
  for (let i = start; i < end; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) bytes += 1;
    else if (c < 0x800) bytes += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < end) {
      const next = s.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else bytes += 3;
  }
  return bytes;
}

export function createRegexHost(bridge) {
  let ints = [], strs = [];
  let ii = 0, si = 0;

  function pushGroups(groups) {
    ints.push(BigInt(groups.length));
    for (const g of groups) {
      if (g === undefined) {
        ints.push(0n);
      } else {
        ints.push(1n);
        strs.push(g);
      }
    }
  }

  function runOp(op, a, b, c, n) {
    const inputLimit = () => { throw new RegexError("regex input limit exceeded"); };
    const outputLimit = () => { throw new RegexError("regex output limit exceeded"); };
    const matchLimit = () => { throw new RegexError("regex match limit exceeded"); };

    if (op === 0) {
      // Regex.escape
      if (utf8Length(a, 0, a.length) > RX_LIMIT) inputLimit();
      let escaped = "";
      for (const ch of a) escaped += rxIsMeta(ch.codePointAt(0)) ? "\\" + ch : ch;
      if (utf8Length(escaped, 0, escaped.length) > RX_LIMIT) outputLimit();
      strs.push(escaped);
      return 1;
    }

    const pattern = a, subject = b;
    const replacing = op === 6 || op === 7 || op === 8 || op === 9;
    const replacement = replacing ? c : "";
    if (utf8Length(pattern, 0, pattern.length) > 1024
      || utf8Length(subject, 0, subject.length) > RX_LIMIT
      || utf8Length(replacement, 0, replacement.length) > RX_LIMIT) inputLimit();

    const rx = rxCompile(pattern);
    const subjectBytes = utf8Length(subject, 0, subject.length);

    switch (op) {
      case 1: // is_match
        return rx.find(subject, 0, false) !== null ? 2 : 1;
      case 2: { // find
        const m = rx.find(subject, 0, false);
        if (!m) return 1;
        strs.push(subject.slice(m.start, m.end));
        return 2;
      }
      case 3: { // find_all
        const found = [];
        let i = 0;
        for (const m of rx.matches(subject, false)) {
          if (i++ >= RX_MATCHES) matchLimit();
          found.push(subject.slice(m.start, m.end));
        }
        ints.push(BigInt(found.length));
        for (const s of found) strs.push(s);
        return 1;
      }
      case 4: { // find_span
        const m = rx.find(subject, 0, false);
        if (!m) return 1;
        const cursor = new RegexCursor(subject);
        const s0 = cursor.move(m.start).scalar, b0 = cursor.byte;
        const s1 = cursor.move(m.end).scalar, b1 = cursor.byte;
        strs.push(subject.slice(m.start, m.end));
        ints.push(BigInt(s0), BigInt(s1), BigInt(b0), BigInt(b1));
        return 2;
      }
      case 5: { // find_all_spans
        const cursor = new RegexCursor(subject);
        const spans = [];
        let i = 0;
        for (const m of rx.matches(subject, false)) {
          if (i++ >= RX_MATCHES) matchLimit();
          const s0 = cursor.move(m.start).scalar, b0 = cursor.byte;
          const s1 = cursor.move(m.end).scalar, b1 = cursor.byte;
          spans.push([subject.slice(m.start, m.end), s0, s1, b0, b1]);
        }
        ints.push(BigInt(spans.length));
        for (const [text, s0, s1, b0, b1] of spans) {
          strs.push(text);
          ints.push(BigInt(s0), BigInt(s1), BigInt(b0), BigInt(b1));
        }
        return 1;
      }
      case 6: { // replace
        const m = rx.find(subject, 0, false);
        if (!m) { strs.push(subject); return 1; }
        const matched = subject.slice(m.start, m.end);
        if (subjectBytes - utf8Length(matched, 0, matched.length) + utf8Length(replacement, 0, replacement.length) > RX_LIMIT) outputLimit();
        strs.push(subject.slice(0, m.start) + replacement + subject.slice(m.end));
        return 1;
      }
      case 7: { // replace_all
        const cursor = new RegexCursor(subject);
        const repBytes = utf8Length(replacement, 0, replacement.length);
        let out = "", bytes = 0, start = 0, i = 0;
        for (const m of rx.matches(subject, false)) {
          if (i++ >= RX_MATCHES) matchLimit();
          const from = cursor.move(start).byte, to = cursor.move(m.start).byte;
          if (bytes + (to - from) + repBytes > RX_LIMIT) outputLimit();
          out += subject.slice(start, m.start) + replacement;
          bytes += to - from + repBytes;
          start = m.end;
        }
        if (bytes + subjectBytes - cursor.move(start).byte > RX_LIMIT) outputLimit();
        strs.push(out + subject.slice(start));
        return 1;
      }
      case 8:
      case 9: { // replace_expand / replace_all_expand
        rxCheckTemplate(rx, replacement);
        const all = op === 9;
        const cursor = new RegexCursor(subject);
        let out = "", bytes = 0, start = 0, i = 0;
        for (const m of rx.matches(subject, true)) {
          if (!all && i === 1) break;
          if (i++ >= RX_MATCHES) matchLimit();
          const piece = subject.slice(start, m.start) + rxExpand(rx, replacement, m.groups);
          out += piece;
          bytes += utf8Length(piece, 0, piece.length);
          if (bytes > RX_LIMIT) outputLimit();
          start = m.end;
        }
        if (bytes + subjectBytes - cursor.move(start).byte > RX_LIMIT) outputLimit();
        strs.push(out + subject.slice(start));
        return 1;
      }
      case 10: { // segments
        const items = [];
        let start = 0, i = 0;
        for (const m of rx.matches(subject, true)) {
          if (i++ >= RX_MATCHES) matchLimit();
          items.push([subject.slice(start, m.start), m.groups]);
          start = m.end;
        }
        ints.push(BigInt(items.length));
        for (const [gap, groups] of items) {
          strs.push(gap);
          pushGroups(groups);
        }
        strs.push(subject.slice(start));
        return 1;
      }
      case 11:
      case 12: { // capture / capture_named
        let index = 0;
        if (op === 11) {
          if (n < 0n || n >= BigInt(rx.groupCount)) throw new RegexError("invalid capture group number");
          index = Number(n);
        } else {
          index = rx.names.indexOf(c);
          if (index < 0) throw new RegexError("unknown capture group name");
        }
        const m = rx.find(subject, 0, index > 0);
        if (!m) return 1;
        const text = index === 0 ? subject.slice(m.start, m.end) : m.groups[index];
        if (text === undefined) return 1;
        strs.push(text);
        return 2;
      }
      case 13: { // captures
        const m = rx.find(subject, 0, true);
        if (!m) return 1;
        pushGroups(m.groups);
        return 2;
      }
      case 14: { // captures_all
        const all = [];
        let i = 0;
        for (const m of rx.matches(subject, true)) {
          if (i++ >= RX_MATCHES) matchLimit();
          all.push(m.groups);
        }
        ints.push(BigInt(all.length));
        for (const groups of all) pushGroups(groups);
        return 1;
      }
      case 15: { // split
        const parts = [];
        let last = 0;
        for (const m of rx.matches(subject, false)) {
          parts.push(subject.slice(last, m.start));
          last = m.end;
          if (parts.length > RX_MATCHES + 1) matchLimit();
        }
        parts.push(subject.slice(last));
        if (parts.length > RX_MATCHES + 1) matchLimit();
        ints.push(BigInt(parts.length));
        for (const p of parts) strs.push(p);
        return 1;
      }
      default:
        throw new Error("unknown regex op " + op);
    }
  }

  return {
    exec(...rawArgs) {
      let op, a, b, c, n;
      if (bridge.useJsStrings) {
        [op, a, b, c, n] = rawArgs;
      } else {
        [op, n] = rawArgs;
        c = bridge.capture();
        b = bridge.capture();
        a = bridge.capture();
      }
      ints = []; strs = []; ii = 0; si = 0;
      try {
        return runOp(op, a, b, c, n);
      } catch (e) {
        if (e instanceof RegexError) {
          ints = []; strs = [e.message]; ii = 0; si = 0;
          return 0;
        }
        throw e;
      }
    },
    next_int() { return ints[ii++]; },
    next_str() {
      const s = strs[si++];
      if (bridge.useJsStrings) return s;
      bridge.stage(s);
    },
  };
}
