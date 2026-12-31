// std.time primitives (ADR 0178): a port of the interpreter's calendar.rs
// and of the parts of its date library that it reaches (RFC 3339 text,
// strftime/strptime, TZif and POSIX time zone rules), so that results and
// error texts match. Times are milliseconds; local ("naive") date-times are
// milliseconds since 1970-01-01T00:00 on the proleptic Gregorian calendar.
class CalendarError extends Error {}
function calFail(message) { throw new CalendarError(message); }
const CAL_DAY_MS = 86400000;
const CAL_RFC_MIN_MS = -62167219200000;
const CAL_RFC_MAX_MS = 253402207200999;
const CAL_TS_MIN_MS = -377705023201000n;
const CAL_TS_MAX_MS = 253402207200999n;
const CAL_RANGE = "timestamp outside the supported range: years -9999 to 9999 (milliseconds -377705023201000..=253402207200999)";
const CAL_TEXT_RANGE = "date and time outside the supported range 0000-01-01T00:00:00Z..=9999-12-30T22:00:00.999Z";
const CAL_SHAPE = "expected YYYY-MM-DDTHH:MM:SS with an optional fraction of 1 to 9 digits and appropriate offset";
const CAL_WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const CAL_MONTHS = ["January", "February", "March", "April", "May", "June", "July",
  "August", "September", "October", "November", "December"];

function calDays(y, m, d) {
  y -= m <= 2 ? 1 : 0;
  const era = Math.floor(y / 400), yoe = y - era * 400;
  const doy = Math.floor((153 * ((m + 9) % 12) + 2) / 5) + d - 1;
  return era * 146097 + yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy - 719468;
}
function calCivil(days) {
  const z = days + 719468, era = Math.floor(z / 146097), doe = z - era * 146097;
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365);
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153), m = mp < 10 ? mp + 3 : mp - 9;
  return [yoe + era * 400 + (m <= 2 ? 1 : 0), m, doy - Math.floor((153 * mp + 2) / 5) + 1];
}
function calLeap(y) { return y % 4 === 0 && (y % 100 !== 0 || y % 400 === 0); }
function calMonthDays(y, m) { return m === 2 ? (calLeap(y) ? 29 : 28) : [31, 0, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][m - 1]; }
// Rust's `{:0N}` for a possibly negative integer.
function calPad(n, width) {
  return n < 0 ? "-" + String(-n).padStart(width - 1, "0") : String(n).padStart(width, "0");
}
// A naive time broken into its civil fields.
function calFields(naive) {
  const days = Math.floor(naive / CAL_DAY_MS), ms = naive - days * CAL_DAY_MS;
  const [y, m, d] = calCivil(days);
  return { y, m, d, hh: Math.floor(ms / 3600000), mm: Math.floor(ms / 60000) % 60,
    ss: Math.floor(ms / 1000) % 60, ms: ms % 1000, weekday: ((days % 7) + 11) % 7,
    doy: days - calDays(y, 1, 1) + 1 };
}
function calYearOf(naive) { return calCivil(Math.floor(naive / CAL_DAY_MS))[0]; }
// jiff's Display for dates: four digits in 0..=9999, else a sign and six.
function calDateText(y, m, d) {
  const year = y >= 0 && y <= 9999 ? calPad(y, 4) : (y < 0 ? "-" : "+") + String(Math.abs(y)).padStart(6, "0");
  return `${year}-${calPad(m, 2)}-${calPad(d, 2)}`;
}
// Fraction digits of a nanosecond count, trimmed or to `width` digits.
function calFraction(ns, width) {
  const digits = String(ns).padStart(9, "0");
  return width === undefined ? digits.replace(/0+$/u, "") : digits.slice(0, Math.min(width, 9));
}
function calCivilText(f, fixed) {
  let out = `${calDateText(f.y, f.m, f.d)}T${calPad(f.hh, 2)}:${calPad(f.mm, 2)}:${calPad(f.ss, 2)}`;
  if (fixed) out += "." + calPad(f.ms, 3);
  else if (f.ms) out += "." + calFraction(f.ms * 1000000);
  return out;
}

// Rust's escapes for bytes in error messages.
const calEncoder = new TextEncoder();
function calByte(b) {
  const named = { 9: "\\t", 10: "\\n", 13: "\\r", 0x22: "\\\"", 0x27: "\\'", 0x5c: "\\\\" }[b];
  if (named) return named;
  if (b >= 0x20 && b < 0x7f) return String.fromCharCode(b);
  return "\\x" + b.toString(16).toUpperCase().padStart(2, "0");
}
function calUtf8Len(bytes, i) {
  const b = bytes[i];
  const [n, lo, hi] = b < 0x80 ? [1, 0, 0] : b >= 0xc2 && b <= 0xdf ? [2, 0x80, 0xbf]
    : b === 0xe0 ? [3, 0xa0, 0xbf] : b === 0xed ? [3, 0x80, 0x9f] : b >= 0xe1 && b <= 0xef ? [3, 0x80, 0xbf]
    : b === 0xf0 ? [4, 0x90, 0xbf] : b === 0xf4 ? [4, 0x80, 0x8f] : b >= 0xf1 && b <= 0xf3 ? [4, 0x80, 0xbf] : [0, 0, 0];
  if (n <= 1) return n;
  for (let k = 1; k < n; k++) {
    const c = bytes[i + k];
    if (c === undefined || c < (k === 1 ? lo : 0x80) || c > (k === 1 ? hi : 0xbf)) return 0;
  }
  return n;
}
// `escape::Bytes`: ASCII through `escape_ascii`, other characters through
// `char::escape_debug`, invalid bytes as `\xNN`.
function calBytesText(bytes) {
  let out = "";
  for (let i = 0; i < bytes.length;) {
    const n = calUtf8Len(bytes, i);
    if (n === 0) { out += "\\x" + bytes[i].toString(16).padStart(2, "0"); i++; continue; }
    const ch = new TextDecoder().decode(bytes.subarray(i, i + n));
    i += n;
    const c = ch.codePointAt(0);
    if (c === 0) out += "\\0";
    else if (c < 0x80) {
      const named = { 9: "\\t", 10: "\\n", 13: "\\r", 0x22: "\\\"", 0x27: "\\'", 0x5c: "\\\\" }[c];
      out += named ?? (c >= 0x20 && c < 0x7f ? ch : "\\x" + c.toString(16).padStart(2, "0"));
    } else if (/[\p{C}\p{Z}\p{Grapheme_Extend}]/u.test(ch)) out += `\\u{${c.toString(16)}}`;
    else out += ch;
  }
  return out;
}

// ---- RFC 3339 and Temporal text ----------------------------------------
function calDigits(b, i, n, what, lo, hi, context) {
  let v = 0;
  for (let k = i; k < i + n; k++) {
    if (b[k] < 48 || b[k] > 57) calFail(`${context}: invalid digit, expected 0-9 but got ${calByte(b[k])}`);
    v = v * 10 + b[k] - 48;
  }
  if (v < lo || v > hi) calFail(`${context}: parameter '${what}' is not in the required range of ${lo}..=${hi}`);
  return v;
}
function calCheckDay(y, m, d, context) {
  const max = calMonthDays(y, m);
  if (d > max) calFail(`${context}parameter 'day' for \`${calPad(y, 4)}-${calPad(m, 2)}\` is invalid, must be in range \`1..=${max}\``);
}
function calDateSeparator(b, i, extended, context) {
  if (!extended) {
    if (b[i] === 0x2d) calFail(`${context}: expected no separator since none was found after the year, but found a \`-\` separator`);
    return i;
  }
  if (i >= b.length) calFail(`${context}: expected \`-\` separator, but found end of input`);
  if (b[i] !== 0x2d) calFail(`${context}: expected \`-\` separator, but found \`${calByte(b[i])}\``);
  return i + 1;
}
// jiff's Temporal date grammar (four-digit or signed six-digit years,
// extended or basic form).
function calDateSpec(b) {
  let i = 0, y;
  if (b[0] === 0x2b || b[0] === 0x2d) {
    if (b.length < 7) calFail("expected six digit year (because of a leading sign), but found end of input");
    y = calDigits(b, 1, 6, "year", -9999, 9999, "failed to parse six digit integer as year");
    if (y === 0 && b[0] === 0x2d) calFail("year zero must be written without a sign or a positive sign, but not a negative sign");
    if (b[0] === 0x2d) y = -y;
    i = 7;
  } else {
    if (b.length < 4) calFail("expected four digit year (or leading sign for six digit year), but found end of input");
    y = calDigits(b, 0, 4, "year", -9999, 9999, "failed to parse four digit integer as year");
    i = 4;
  }
  const extended = b[i] === 0x2d;
  i = calDateSeparator(b, i, extended, "failed to parse separator after year");
  if (b.length - i < 2) calFail("expected two digit month, but found end of input");
  const m = calDigits(b, i, 2, "month", 1, 12, "failed to parse two digit integer as month");
  i = calDateSeparator(b, i + 2, extended, "failed to parse separator after month");
  if (b.length - i < 2) calFail("expected two digit day, but found end of input");
  const d = calDigits(b, i, 2, "day", 1, 31, "failed to parse two digit integer as day");
  calCheckDay(y, m, d, "parsed date is not valid: ");
  return [y, m, d, i + 2];
}
function calDate(s) {
  const b = calEncoder.encode(s);
  if (b.length !== 10) calFail("expected YYYY-MM-DD");
  const [y, m, d, i] = calDateSpec(b);
  if (i < b.length) {
    const first = b[i];
    if (first === 0x20 || first === 0x54 || first === 0x74) {
      if (b.length - i - 1 < 2) calFail("expected two digit hour, but found end of input");
    } else if (first === 0x5b) calAnnotation(b.subarray(i));
    calFail(`parsed value '${calDateText(y, m, d)}', but unparsed input "${calBytesText(b.subarray(i))}" remains (expected no unparsed input)`);
  }
  const rendered = calDateText(y, m, d);
  if (rendered !== s) calFail("expected YYYY-MM-DD");
  return rendered;
}
// The RFC 9557 annotation grammar, reached only by `YYYYMMDD[` and one
// more byte: everything after the bracket fails.
function calAnnotation(b) {
  const rest = b.subarray(1);
  if (rest.length === 0) calFail("expected the start of an RFC 9557 annotation or IANA time zone component name, but found end of input instead");
  const c = rest[0];
  if (c === 0x21) calFail("expected the start of an RFC 9557 annotation or IANA time zone component name, but found end of input instead");
  if (c === 0x2b || c === 0x2d) calFail("failed to parse hours in UTC numeric offset: expected two digit hour after sign, but found end of input");
  if (c === 0x5f || c === 0x2e || (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a))
    calFail("expected an `]` after parsing an RFC 9557 time zone annotation, but found end of input instead");
  calFail(`expected ASCII alphabetic byte (or underscore or period) at the start of an RFC 9557 annotation or time zone component name, but found \`${calByte(c)}\` instead`);
}
// calendar.rs `datetime`: the documented RFC 3339 profile.
function calShape(s, instant) {
  if (!/^[\x00-\x7f]*$/u.test(s) || s.length < 19 || s.length > 35 || s[10] !== "T") calFail(CAL_SHAPE);
  for (let i = 0; i < 19; i++) {
    const c = s[i];
    const ok = i === 4 || i === 7 ? c === "-" : i === 10 ? c === "T" : i === 13 || i === 16 ? c === ":" : c >= "0" && c <= "9";
    if (!ok) calFail(CAL_SHAPE);
  }
  if (s.slice(17, 19) >= "60") calFail(CAL_SHAPE);
  let tail = s.slice(19);
  if (tail.startsWith(".")) {
    const digits = /^[0-9]*/u.exec(tail.slice(1))[0].length;
    if (digits < 1 || digits > 9) calFail(CAL_SHAPE);
    tail = tail.slice(1 + digits);
  }
  if (!instant && tail === "") return;
  if (instant && (tail === "Z" || tail === "z" || (/^[+-][0-9]{2}:[0-9]{2}$/u.test(tail)
    && tail.slice(1, 3) < "24" && tail.slice(4, 6) < "60"))) return;
  calFail(CAL_SHAPE);
}
// A civil date-time of the validated shape, as naive milliseconds (the
// fraction rounded toward negative infinity).
function calCivilOf(s) {
  const b = calEncoder.encode(s);
  const [y, m, d] = calDateSpec(b.subarray(0, 10));
  const hh = calDigits(b, 11, 2, "hour", 0, 23, "failed to parse two digit integer as hour");
  const mm = calDigits(b, 14, 2, "minute", 0, 59, "failed to parse two digit integer as minute");
  const ss = Number(s.slice(17, 19));
  const ms = s.length > 20 ? Number(s.slice(20, 23).padEnd(3, "0")) : 0;
  return calDays(y, m, d) * CAL_DAY_MS + ((hh * 60 + mm) * 60 + ss) * 1000 + ms;
}
function calInstant(ms) {
  if (ms < CAL_RFC_MIN_MS || ms > CAL_RFC_MAX_MS) calFail(CAL_TEXT_RANGE);
  return ms;
}
function calMillis(value) {
  if (value < CAL_TS_MIN_MS || value > CAL_TS_MAX_MS) calFail(CAL_RANGE);
  return Number(value);
}

// ---- time zones ----------------------------------------------------------
const CAL_UTC = { info: () => ({ off: 0, abbr: "UTC" }), resolve: () => ({ kind: "unique", off: 0 }) };
const calZoneCache = new Map();
let calDatabaseCache = null;
function calZone(name) {
  const ascii = /^[\x00-\x7f]*$/u.test(name), lower = ascii ? name.toLowerCase() : null;
  if (lower === "utc" || lower === "etc/unknown") return CAL_UTC;
  let zone = lower === null ? undefined : calZoneCache.get(lower);
  if (zone) return zone;
  calDatabaseCache ??= calDatabase();
  const rules = calDatabaseCache.get(lower);
  if (rules === undefined) calFail(`failed to find time zone \`${name}\` in time zone database`);
  zone = calTransitions(rules);
  calZoneCache.set(lower, zone);
  return zone;
}
// The packed database (tzdata.rs): what TZif files say, by zone name in
// lower case.
function calDatabase() {
  const packed = Uint8Array.from(atob(TZ_DATA_BLOB), c => c.charCodeAt(0));
  const b = compInflateRaw(packed, 0, COMP_BYTE_LIMIT).data, decoder = new TextDecoder();
  let p = 0;
  const number = () => {
    let n = 0, place = 1;
    for (; b[p] > 127; place *= 128) n += (b[p++] & 127) * place;
    return n + b[p++] * place;
  };
  const signed = n => n % 2 ? -(n + 1) / 2 : n / 2;
  const text = () => {
    const start = p;
    p = b.indexOf(10, p) + 1;
    return decoder.decode(b.subarray(start, p - 1));
  };
  const zones = Array.from({ length: number() }, () => ({ times: number(), types: number() }));
  for (const zone of zones)
    zone.types = Array.from({ length: zone.types }, () => ({ off: signed(number()), dst: b[p++] === 1, at: b[p++] }));
  for (const zone of zones) zone.from = b.subarray(p, p += zone.times);
  for (const zone of zones) {
    const names = text();
    for (const t of zone.types) t.abbr = names.slice(t.at, names.indexOf("\0", t.at));
    zone.footer = text();
  }
  for (const zone of zones) {
    let last = 0;
    zone.times = Array.from({ length: zone.times }, () => {
      const n = number(), delta = signed(Math.floor(n / 2));
      return last += n % 2 ? delta : delta * 900;
    });
  }
  const found = new Map();
  let name = "";
  for (let n = number(); n > 0; n--) {
    name = name.slice(0, number()) + text();
    found.set(name.toLowerCase(), zones[number()]);
  }
  return found;
}
// The last index whose value is at most `x` (sorted values, x >= values[0]).
function calFloorIndex(values, x) {
  let lo = 0, hi = values.length;
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1;
    if (values[mid] <= x) lo = mid; else hi = mid;
  }
  return lo;
}
// jiff's reading of a TZif file: transition 0 stands for the earliest
// instant, and the footer's POSIX rule takes over after the last transition.
function calTransitions({ times, from, types, footer }) {
  const stamps = [-Infinity, ...times.map(t => t * 1000)], index = [0, ...from];
  const posix = footer ? calPosix(footer) : null;
  const starts = [-Infinity], ends = [-Infinity], kinds = ["unique"];
  for (let k = 1; k < stamps.length; k++) {
    const before = types[index[k - 1]].off, after = types[index[k]].off;
    starts.push(stamps[k] + Math.min(before, after) * 1000);
    ends.push(stamps[k] + Math.max(before, after) * 1000);
    kinds.push(before === after ? "unique" : before < after ? "gap" : "fold");
  }
  const last = stamps.length - 1;
  return {
    info(ms) {
      const k = calFloorIndex(stamps, ms);
      if (k === last && posix) return posix.info(ms);
      const t = types[index[k]];
      return { off: t.off, abbr: t.abbr };
    },
    resolve(naive) {
      const k = calFloorIndex(starts, naive);
      const off = types[index[k]].off;
      if ((kinds[k] === "gap" || kinds[k] === "fold") && naive < ends[k])
        return { kind: kinds[k], before: types[index[k - 1]].off, after: off };
      if (k === last && posix) return posix.resolve(naive);
      return { kind: "unique", off };
    },
  };
}
// A POSIX TZ string from a TZif footer (IANA v3+ extensions).
function calPosix(s) {
  let i = 0;
  const num = max => {
    let v = 0, n = 0;
    while (n < max && s[i] >= "0" && s[i] <= "9") { v = v * 10 + Number(s[i++]); n++; }
    return v;
  };
  const hms = hourDigits => {
    let sign = 1;
    if (s[i] === "+" || s[i] === "-") sign = s[i++] === "-" ? -1 : 1;
    let v = num(hourDigits) * 3600;
    if (s[i] === ":") { i++; v += num(2) * 60; if (s[i] === ":") { i++; v += num(2); } }
    return sign * v;
  };
  const abbr = () => {
    if (s[i] === "<") { const end = s.indexOf(">", i); const a = s.slice(i + 1, end); i = end + 1; return a; }
    const start = i;
    while (/[A-Za-z]/u.test(s[i] ?? "")) i++;
    return s.slice(start, i);
  };
  const day = () => {
    let date;
    if (s[i] === "J") { i++; date = { kind: "J", day: num(3) }; }
    else if (s[i] === "M") {
      i++;
      const month = num(2); i++;
      const week = num(1); i++;
      date = { kind: "M", month, week, weekday: num(1) };
    } else date = { kind: "Z", day: num(3) };
    let time = 7200;
    if (s[i] === "/") { i++; time = hms(3); }
    return { date, time };
  };
  const stdAbbr = abbr(), stdOff = -hms(2);
  if (i >= s.length) return calPosixZone(stdAbbr, stdOff, null);
  const dstAbbr = abbr();
  const dstOff = s[i] === "," ? stdOff + 3600 : -hms(2);
  i++;
  const start = day();
  i++;
  return calPosixZone(stdAbbr, stdOff, { abbr: dstAbbr, off: dstOff, start, end: day() });
}
function calPosixDate(date, year) {
  if (date.kind === "J") return calDays(year, 1, 1) + date.day - 1 + (calLeap(year) && date.day >= 60 ? 1 : 0);
  if (date.kind === "Z") return date.day === 365 && !calLeap(year) ? null : calDays(year, 1, 1) + date.day;
  const first = calDays(year, date.month, 1);
  const firstWeekday = ((first % 7) + 11) % 7;
  const nth = first + ((date.weekday - firstWeekday + 7) % 7);
  if (date.week !== 5) return nth + (date.week - 1) * 7;
  let lastDay = nth;
  while (lastDay + 7 < first + calMonthDays(year, date.month)) lastDay += 7;
  return lastDay;
}
// The naive UTC time of a rule's transition in a year.
function calPosixAt(rule, year, offset) {
  const date = calPosixDate(rule.date, year);
  const yearEnd = calDays(year, 12, 31) * CAL_DAY_MS + 86399999.999999;
  if (date === null) return yearEnd;
  const naive = date * CAL_DAY_MS + (rule.time - offset) * 1000;
  const shifted = calYearOf(naive);
  if (shifted > 9999) return yearEnd;
  if (shifted < -9999) return calDays(year, 1, 1) * CAL_DAY_MS;
  return naive;
}
function calPosixZone(stdAbbr, stdOff, dst) {
  const julian = rule => rule.date.kind !== "M";
  const julianSeconds = (rule, leap, offset) => {
    const d = rule.date.kind === "J" ? rule.date.day - 1 + (leap && rule.date.day - 1 >= 59 ? 1 : 0) : rule.date.day;
    return d * 86400 + rule.time - offset;
  };
  const allYear = dst !== null && julian(dst.start) && julian(dst.end) && [false, true].every(leap =>
    julianSeconds(dst.end, leap, dst.off) - julianSeconds(dst.start, leap, stdOff) >= (leap ? 366 : 365) * 86400);
  const infoOf = year => {
    const start = calPosixAt(dst.start, year, stdOff), end = calPosixAt(dst.end, year, dst.off);
    const months = [start, end].map(x => calFields(Math.floor(x)).m);
    return { start, end, neighbors: months.some(m => m === 1 || m === 12), monthsApart: Math.abs(months[0] - months[1]) };
  };
  const inDst = (x, info) => allYear ? true : info.start <= info.end ? info.start <= x && x < info.end
    : !(info.end <= x && x < info.start);
  const inDstUtc = (x, info) => {
    if (allYear) return true;
    const year = calYearOf(x);
    if (!info.neighbors) {
      if (info.monthsApart > 1 || x >= Math.min(info.start, info.end)) return inDst(x, info);
      let prev = year - 1;
      if (prev < -9999) prev += 400;
      const previous = infoOf(prev);
      return previous.end < previous.start;
    }
    let best = null;
    for (let y = Math.max(year - 2, -9999); y <= Math.min(year + 2, 9999); y++) {
      const info2 = infoOf(y);
      for (const [when, on] of [[info2.start, true], [info2.end, false]])
        if (when <= x && (best === null || when >= best[0])) best = [when, on];
    }
    return best === null ? inDst(x, info) : best[1];
  };
  return {
    info(ms) {
      if (dst === null || !inDstUtc(ms, infoOf(calYearOf(ms)))) return { off: stdOff, abbr: stdAbbr };
      return { off: dst.off, abbr: dst.abbr };
    },
    resolve(naive) {
      if (dst === null || dst.off === stdOff) return { kind: "unique", off: stdOff };
      const stdUtc = naive - stdOff * 1000, dstUtc = naive - dst.off * 1000;
      const stdInfo = infoOf(calYearOf(stdUtc));
      const stdValid = !inDstUtc(stdUtc, stdInfo);
      const dstYear = calYearOf(dstUtc);
      const dstValid = inDstUtc(dstUtc, dstYear === calYearOf(stdUtc) ? stdInfo : infoOf(dstYear));
      const low = Math.min(stdOff, dst.off), high = Math.max(stdOff, dst.off);
      if (stdValid && !dstValid) return { kind: "unique", off: stdOff };
      if (!stdValid && dstValid) return { kind: "unique", off: dst.off };
      return stdValid ? { kind: "fold", before: high, after: low } : { kind: "gap", before: low, after: high };
    },
  };
}
// The instants of a local time: none in a gap, two in a fold.
function calInstants(naive, zone, span) {
  const r = zone.resolve(naive);
  const offs = r.kind === "gap" ? [] : r.kind === "fold" ? [r.before, r.after] : [r.off];
  return array(offs.map(off => BigInt(calInstant(Math.floor(naive) - off * 1000))), span);
}
function calZoned(ms, zone) {
  const { off, abbr } = zone.info(ms);
  return Object.assign(calFields(ms + off * 1000), { off, abbr, epoch: ms });
}
function calOffsetText(off, colon, second) {
  const a = Math.abs(off), h = Math.floor(a / 3600), m = Math.floor(a / 60) % 60, s = a % 60;
  const sep = colon ? ":" : "";
  let out = (off < 0 ? "-" : "+") + calPad(h, 2) + sep + calPad(m, 2);
  if (second || s !== 0) out += sep + calPad(s, 2);
  return out;
}

// ---- strftime / strptime -------------------------------------------------
// The numbers that "-" prints without padding, as in "%-m".
const CAL_PADDED = "YymdeHIMSj";
function calPattern(pattern, parse) {
  if (calEncoder.encode(pattern).length > 256) calFail("time pattern longer than 256 bytes");
  let rest = pattern;
  for (let i = rest.indexOf("%"); i >= 0; i = rest.indexOf("%")) {
    rest = rest.slice(i + 1);
    let n = ["%", ".3f", ".f", "3f", ":z"].find(p => rest.startsWith(p))?.length;
    if (n === undefined && rest.length > 0) {
      const c = String.fromCodePoint(rest.codePointAt(0));
      if ("YymdeHIMSpPjaAbBFTRzfs".includes(c) || (c === "Z" && !parse)) n = c.length;
      else if (c === "-" && !parse && rest.length > 1 && CAL_PADDED.includes(rest[1])) n = 2;
    }
    if (n === undefined) {
      const shown = Array.from(rest).slice(0, rest.startsWith("-") ? 2 : 3).join("");
      if (shown.length === 2 && shown[0] === "-" && CAL_PADDED.includes(shown[1]))
        calFail(`%${shown} (without padding) can only be formatted, not parsed; %${shown[1]} also reads numbers without padding`);
      calFail(shown.startsWith("Z") ? "%Z (zone abbreviation) can only be formatted, not parsed; use %z or %:z"
        : `unsupported time pattern directive '%${shown}'`);
    }
    rest = rest.slice(n);
  }
}
function calStrftime(z, pattern) {
  let out = "";
  const ns = z.ms * 1000000;
  for (let i = 0; i < pattern.length; i++) {
    if (pattern[i] !== "%") { out += pattern[i]; continue; }
    let c = pattern[++i], width;
    if (c === "3") { width = 3; c = pattern[++i]; }
    else if (c === ":") { out += calOffsetText(z.off, true, false); i++; continue; }
    else if (c === ".") {
      if (pattern[i + 1] === "3") { width = 3; i++; }
      i++;
      if (ns !== 0 || width !== undefined) out += "." + calFraction(ns, width);
      continue;
    }
    const hour12 = z.hh % 12 === 0 ? 12 : z.hh % 12;
    if (c === "-") {
      out += String({ Y: z.y, y: z.y % 100, m: z.m, d: z.d, e: z.d, H: z.hh, I: hour12, M: z.mm, S: z.ss, j: z.doy }[pattern[++i]]);
      continue;
    }
    out += c === "%" ? "%" : c === "A" ? CAL_WEEKDAYS[z.weekday] : c === "a" ? CAL_WEEKDAYS[z.weekday].slice(0, 3)
      : c === "B" ? CAL_MONTHS[z.m - 1] : c === "b" ? CAL_MONTHS[z.m - 1].slice(0, 3)
      : c === "d" ? calPad(z.d, 2) : c === "e" ? String(z.d).padStart(2, " ")
      : c === "F" ? `${calPad(z.y, 4)}-${calPad(z.m, 2)}-${calPad(z.d, 2)}`
      : c === "f" ? (ns === 0 && width === undefined ? "0" : calFraction(ns, width))
      : c === "H" ? calPad(z.hh, 2) : c === "I" ? calPad(hour12, 2) : c === "j" ? calPad(z.doy, 3)
      : c === "M" ? calPad(z.mm, 2) : c === "m" ? calPad(z.m, 2)
      : c === "P" ? (z.hh < 12 ? "am" : "pm") : c === "p" ? (z.hh < 12 ? "AM" : "PM")
      : c === "R" ? `${calPad(z.hh, 2)}:${calPad(z.mm, 2)}`
      : c === "T" ? `${calPad(z.hh, 2)}:${calPad(z.mm, 2)}:${calPad(z.ss, 2)}`
      : c === "S" ? calPad(z.ss, 2) : c === "s" ? String(Math.trunc(z.epoch / 1000))
      : c === "Y" ? calPad(z.y, 4) : c === "y" ? calPad(z.y % 100, 2)
      : c === "Z" ? z.abbr.replace(/[a-z]/gu, x => x.toUpperCase())
      : calOffsetText(z.off, false, false);
  }
  return out;
}
const CAL_SPACE = new Set([0x20, 0x09, 0x0a, 0x0c, 0x0d]);
class CalendarParser {
  constructor(fmt, inp, tm) { this.fmt = fmt; this.f = 0; this.inp = inp; this.i = 0; this.tm = tm; }
  fail(directive, colons, message) {
    calFail(`%${":".repeat(colons)}${calByte(directive)} failed: ${message}`);
  }
  run() {
    const { fmt, tm } = this;
    while (this.f < fmt.length) {
      if (fmt[this.f] !== 0x25) { this.literal(); continue; }
      this.f++;
      if (this.f >= fmt.length) calFail("invalid format string, expected byte after `%`, but found end of format string");
      if (this.i >= this.inp.length && fmt[this.f] !== 0x2e)
        calFail(`expected non-empty input for directive \`%${calByte(fmt[this.f])}\`, but found end of input`);
      let colons = 0;
      if (fmt[this.f] === 0x33) this.f++;
      while (fmt[this.f] === 0x3a) { colons++; this.f++; }
      const c = fmt[this.f];
      const guard = (message, run) => {
        try { run(); } catch (e) {
          if (e instanceof CalendarError) this.fail(c, colons, message === null ? e.message : `${message}: ${e.message}`);
          throw e;
        }
      };
      const field = (width, what, lo, hi, message) => {
        let v;
        guard(message, () => {
          v = this.number(width, false);
          if (what === "second" && v === 60) v = 59;
          if (v < lo || v > hi) calFail(`parameter '${what}' is not in the required range of ${lo}..=${hi}`);
        });
        return v;
      };
      const sub = format => guard(null, () => {
        const p = new CalendarParser(calEncoder.encode(format), this.inp, tm);
        p.i = this.i;
        p.run();
        this.i = p.i;
      });
      const setHour = h => { tm.hour = tm.meridiem === undefined ? h : h % 12 + (tm.meridiem ? 12 : 0); };
      switch (c) {
        case 0x25:
          if (this.inp[this.i] !== 0x25) this.fail(c, 0, `expected to match literal byte \`%\` from format string, but found byte \`${calByte(this.inp[this.i])}\` in input`);
          this.i++;
          break;
        case 0x41: guard("unrecognized weekday abbreviation", () => { tm.weekday = this.choice(CAL_WEEKDAYS); }); break;
        case 0x61: guard(null, () => { tm.weekday = this.abbrev(CAL_WEEKDAYS, "weekday"); }); break;
        case 0x42: guard("unrecognized month name", () => { tm.month = this.choice(CAL_MONTHS) + 1; }); break;
        case 0x62: guard(null, () => { tm.month = this.abbrev(CAL_MONTHS, "month") + 1; }); break;
        case 0x64: case 0x65: tm.day = field(2, "day", 1, 31, "failed to parse day number"); break;
        case 0x46: sub("%Y-%m-%d"); break;
        case 0x66: guard(null, () => this.fraction()); break;
        case 0x48: setHour(field(2, "hour", 0, 23, "failed to parse hour number")); break;
        case 0x49: setHour(field(2, "hour (12 hour clock)", 1, 12, "failed to parse hour number")); break;
        case 0x6a: tm.doy = field(3, "day-of-year", 1, 366, "failed to parse day of year number"); break;
        case 0x4d: tm.minute = field(2, "minute", 0, 59, "failed to parse minute number"); break;
        case 0x6d: tm.month = field(2, "month", 1, 12, "failed to parse month number"); break;
        case 0x50: case 0x70: guard(null, () => {
          const rest = this.inp.length - this.i;
          if (rest < 2) calFail("expected to find `AM` or `PM`, but the remaining input is too short to contain one");
          const text = String.fromCharCode(this.inp[this.i], this.inp[this.i + 1]).toLowerCase();
          this.i += 2;
          if (text !== "am" && text !== "pm") calFail("expected to find `AM` or `PM`");
          tm.meridiem = text === "pm";
          if (tm.hour !== undefined) tm.hour = tm.hour % 12 + (tm.meridiem ? 12 : 0);
        }); break;
        case 0x52: sub("%H:%M"); break;
        case 0x53: tm.second = field(2, "second", 0, 59, "failed to parse second number"); break;
        case 0x73: guard("failed to parse Unix timestamp (in seconds)", () => {
          let sign = 1n;
          if (this.inp[this.i] === 0x2d) { sign = -1n; this.i++; } else if (this.inp[this.i] === 0x2b) this.i++;
          const seconds = sign * this.number(19, true);
          if (seconds < -377705023201n || seconds > 253402207200n)
            calFail("parameter 'Unix timestamp seconds' is not in the required range of -377705023201..=253402207200");
          tm.timestamp = Number(seconds) * 1000;
        }); break;
        case 0x54: sub("%H:%M:%S"); break;
        case 0x59: guard("failed to parse year", () => {
          let sign = 1;
          if (this.inp[this.i] === 0x2d) { sign = -1; this.i++; } else if (this.inp[this.i] === 0x2b) this.i++;
          const y = sign * this.number(4, false);
          if (y < -9999 || y > 9999) calFail("parameter 'year' is not in the required range of -9999..=9999");
          tm.year = y;
        }); break;
        case 0x79: {
          const y = field(2, "year (2 digits)", 0, 99, "failed to parse 2-digit year");
          tm.year = y <= 68 ? y + 2000 : y + 1900;
          break;
        }
        case 0x7a: guard(null, () => this.offset(colons === 1)); break;
        case 0x2e: {
          this.f++;
          if (fmt[this.f] === 0x33) this.f++;
          try {
            if (this.inp[this.i] === 0x2e) { this.i++; this.fraction(); }
          } catch (e) {
            if (e instanceof CalendarError) calFail(`%.f failed: ${e.message}`);
            throw e;
          }
          break;
        }
      }
      this.f++;
    }
  }
  literal() {
    const { fmt, inp } = this;
    const f = fmt[this.f];
    if (CAL_SPACE.has(f)) {
      while (this.i < inp.length && CAL_SPACE.has(inp[this.i])) this.i++;
    } else if (this.i >= inp.length) {
      calFail(`expected to match literal byte \`${calByte(f)}\` from format string, but found end of input`);
    } else if (f !== inp[this.i]) {
      calFail(`expected to match literal byte \`${calByte(f)}\` from format string, but found byte \`${calByte(inp[this.i])}\` in input`);
    } else this.i++;
    this.f++;
  }
  // Extension::parse_number with no flag: leading blanks, up to `width`
  // digits, leading zeros counted against the width.
  number(width, space) {
    const inp = this.inp;
    while (this.i < inp.length && CAL_SPACE.has(inp[this.i])) this.i++;
    const pad = space ? 0 : width;
    let digits = 0, n = 0n;
    while (this.i + digits < inp.length && digits < pad && inp[this.i + digits] === 0x30) digits++;
    while (this.i + digits < inp.length && digits < width && inp[this.i + digits] >= 0x30 && inp[this.i + digits] <= 0x39) {
      n = n * 10n + BigInt(inp[this.i + digits] - 0x30);
      digits++;
      if (n > 9223372036854775807n) calFail("number too big to parse into 64-bit integer");
    }
    if (digits === 0) calFail("invalid number, no digits found");
    this.i += digits;
    return space ? n : Number(n);
  }
  fraction() {
    const start = this.i;
    while (this.i - start < 9 && this.inp[this.i] >= 0x30 && this.inp[this.i] <= 0x39) this.i++;
    if (this.i === start) calFail("expected at least one fractional decimal digit, but did not find any");
    this.tm.subsec = Number(new TextDecoder().decode(this.inp.subarray(start, this.i)).padEnd(9, "0"));
  }
  choice(names) {
    for (let k = 0; k < names.length; k++) {
      const name = names[k];
      if (this.inp.length - this.i < name.length) continue;
      const got = String.fromCharCode(...this.inp.subarray(this.i, this.i + name.length));
      if (got.toLowerCase() === name.toLowerCase() && /^[\x00-\x7f]*$/u.test(got)) { this.i += name.length; return k; }
    }
    calFail("failed to find expected value, available choices are: " + names.join(", "));
  }
  abbrev(names, what) {
    if (this.inp.length - this.i < 3)
      calFail(`expected to find ${what === "month" ? "month name" : "weekday"} abbreviation, but the remaining input is too short to contain one`);
    const got = String.fromCharCode(...this.inp.subarray(this.i, this.i + 3));
    this.i += 3;
    const k = /^[\x00-\x7f]*$/u.test(got) ? names.findIndex(n => n.slice(0, 3).toLowerCase() === got.toLowerCase()) : -1;
    if (k < 0) calFail(`expected to find ${what === "month" ? "month name" : "weekday"} abbreviation`);
    return k;
  }
  // `%z` (no colon) and `%:z` (colon required): hours and minutes,
  // optional seconds, no fraction.
  offset(colon) {
    const inp = this.inp;
    const two = (what, unit, end, max) => {
      const context = `failed to parse ${what} in UTC numeric offset`;
      if (inp.length - this.i < 2) calFail(`${context}: expected two digit ${end}, but found end of input`);
      const detail = `${context}: failed to parse ${what} (requires a two digit integer)`;
      let v = 0;
      for (let k = 0; k < 2; k++) {
        const b = inp[this.i + k];
        if (b < 0x30 || b > 0x39) calFail(`${detail}: invalid digit, expected 0-9 but got ${calByte(b)}`);
        v = v * 10 + b - 0x30;
      }
      if (v > max) calFail(`${detail}: parameter 'time zone offset ${unit}' is not in the required range of -${max}..=${max}`);
      this.i += 2;
      return v;
    };
    if (this.i >= inp.length) calFail("expected UTC offset, but found end of input");
    const first = inp[this.i];
    if (first === 0x5a || first === 0x7a)
      calFail(`found \`${calByte(first)}\` where a numeric UTC offset was expected (this context does not permit the Zulu offset)`);
    if (first !== 0x2b && first !== 0x2d) calFail("failed to parse sign in UTC numeric offset: expected `+` or `-` sign at start of UTC numeric offset");
    this.i++;
    const hours = two("hours", "hours", "hour after sign", 25);
    if (colon) {
      if (this.i < inp.length && inp[this.i] !== 0x3a)
        calFail("parsed hour component of time zone offset, but could not find required colon separator");
    } else if (inp[this.i] === 0x3a) calFail("parsed hour component of time zone offset, but found colon after hours which is not allowed");
    const separator = () => {
      if (!colon) return inp.length - this.i >= 2 && inp[this.i] >= 0x30 && inp[this.i] <= 0x39 && inp[this.i + 1] >= 0x30 && inp[this.i + 1] <= 0x39;
      if (inp[this.i] === 0x3a) { this.i++; return true; }
      return false;
    };
    if (!separator()) calFail("parsed hour component of time zone offset, but could not find required minute component");
    const minutes = two("minutes", "minutes", "minute after hours", 59);
    let seconds = 0;
    if (separator()) {
      seconds = two("seconds", "seconds", "second after minutes", 59);
      if (inp[this.i] === 0x2e || inp[this.i] === 0x2c)
        calFail("subsecond precision for UTC numeric offset is not enabled in this context (must provide only integral minutes or seconds)");
    }
    const total = hours * 3600 + minutes * 60 + seconds;
    this.tm.offset = first === 0x2d ? -total : total;
  }
}
// BrokenDownTime::to_date / to_time / to_datetime, as naive milliseconds.
function calBrokenDate(tm) {
  if (tm.year === undefined) calFail("year required to parse date");
  let days;
  if (tm.month !== undefined && tm.day !== undefined) {
    calCheckDay(tm.year, tm.month, tm.day, "invalid date: ");
    days = calDays(tm.year, tm.month, tm.day);
  } else if (tm.doy !== undefined) {
    const max = calLeap(tm.year) ? 366 : 365;
    if (tm.doy > max) calFail(`invalid date: number of days for \`${calPad(tm.year, 4)}\` is invalid, must be in range \`1..=${max}\``);
    days = calDays(tm.year, 1, 1) + tm.doy - 1;
  } else calFail("a month/day, day-of-year or week date must be present to create a date, but none were found");
  const weekday = ((days % 7) + 11) % 7;
  if (tm.weekday !== undefined && tm.weekday !== weekday)
    calFail(`parsed weekday \`${CAL_WEEKDAYS[tm.weekday]}\` does not match weekday \`${CAL_WEEKDAYS[weekday]}\` from parsed date`);
  return days;
}
function calBrokenTime(tm) {
  const missing = (big, small) => calFail(`parsing format did not include ${big} directive, but did include ${small} directive (cannot have smaller time units with bigger time units missing)`);
  if (tm.hour === undefined) {
    if (tm.minute !== undefined) missing("hour", "minute");
    if (tm.second !== undefined) missing("hour", "second");
    if (tm.subsec !== undefined) missing("hour", "fractional second");
    return 0;
  }
  if (tm.minute === undefined) {
    if (tm.second !== undefined) missing("minute", "second");
    if (tm.subsec !== undefined) missing("minute", "fractional second");
    return tm.hour * 3600000;
  }
  if (tm.second === undefined) {
    if (tm.subsec !== undefined) missing("second", "fractional second");
    return (tm.hour * 60 + tm.minute) * 60000;
  }
  return ((tm.hour * 60 + tm.minute) * 60 + tm.second) * 1000 + Math.floor((tm.subsec ?? 0) / 1000000);
}
function calBrokenCivil(tm) {
  let days, time;
  try { days = calBrokenDate(tm); } catch (e) {
    if (e instanceof CalendarError) calFail(`date required to parse datetime: ${e.message}`);
    throw e;
  }
  try { time = calBrokenTime(tm); } catch (e) {
    if (e instanceof CalendarError) calFail(`time required to parse datetime: ${e.message}`);
    throw e;
  }
  return days * CAL_DAY_MS + time;
}
function calStrptime(text, pattern, zoneName, span) {
  calPattern(pattern, true);
  const input = calEncoder.encode(text);
  if (input.length > 1024) calFail("date and time text longer than 1024 bytes");
  const zone = calZone(zoneName);
  const tm = {};
  const parser = new CalendarParser(calEncoder.encode(pattern), input, tm);
  try { parser.run(); } catch (e) {
    if (e instanceof CalendarError) calFail(`strptime parsing failed: ${e.message}`);
    throw e;
  }
  if (parser.i < input.length)
    calFail(`strptime expects to consume the entire input, but \`${calBytesText(input.subarray(parser.i))}\` remains unparsed`);
  if (tm.timestamp !== undefined) return array([BigInt(calInstant(tm.timestamp))], span);
  if (tm.offset !== undefined) {
    let naive;
    try { naive = calBrokenCivil(tm); } catch (e) {
      if (e instanceof CalendarError) calFail(`datetime required to parse timestamp: ${e.message}`);
      throw e;
    }
    return array([BigInt(calInstant(naive - tm.offset * 1000))], span);
  }
  const naive = calBrokenCivil(tm);
  const year = calYearOf(naive);
  if (year < 0 || year > 9999) calFail(CAL_TEXT_RANGE);
  return calInstants(naive, zone, span);
}

function calendarRun(name, a, span) {
  switch (name) {
    case "Calendar.date": return calDate(a[0]);
    case "Calendar.parse": {
      const s = a[0];
      calShape(s, true);
      const isZ = s.endsWith("Z") || s.endsWith("z");
      const civil = s.length - (isZ ? 1 : 6);
      const naive = calCivilOf(s.slice(0, civil));
      const off = isZ ? 0 : (s[civil] === "-" ? -1 : 1) * (Number(s.slice(civil + 1, civil + 3)) * 3600 + Number(s.slice(civil + 4)) * 60);
      return BigInt(calInstant(naive - off * 1000));
    }
    case "Calendar.strftime": {
      calPattern(a[2], false);
      const ms = calMillis(a[0]);
      if (ms < CAL_RFC_MIN_MS || ms > CAL_RFC_MAX_MS) calFail("outside RFC 3339 year range");
      const z = calZoned(ms, calZone(a[1]));
      if (z.y < 0 || z.y > 9999) calFail("local date outside years 0000..=9999");
      return calStrftime(z, a[2]);
    }
    case "Calendar.strptime": return calStrptime(a[0], a[1], a[2], span);
    case "Calendar.format": case "Calendar.format_millis": {
      const fixed = name === "Calendar.format_millis";
      const ms = calMillis(a[0]);
      if (ms < CAL_RFC_MIN_MS || ms > CAL_RFC_MAX_MS) calFail("outside RFC 3339 year range");
      if (a[1] === "UTC") return calCivilText(calFields(ms), fixed) + "Z";
      const z = calZoned(ms, calZone(a[1]));
      if (z.y < 0 || z.y > 9999 || z.off % 60 !== 0) calFail("local date or offset outside RFC 3339 profile");
      return calCivilText(z, fixed) + calOffsetText(z.off, true, false);
    }
    case "Calendar.resolve": {
      calShape(a[0], false);
      const naive = calCivilOf(a[0]);
      return calInstants(naive, calZone(a[1]), span);
    }
    case "Calendar.parts": {
      const ms = calMillis(a[0]);
      const z = calZoned(ms, calZone(a[1]));
      if (z.y < 0 || z.y > 9999) calFail("outside RFC 3339 year range");
      return variant("@tuple", [z.y, z.m, z.d, z.hh, z.mm, z.ss, z.ms].map(BigInt), span);
    }
  }
  throw new Error(`unknown calendar primitive ${name}`);
}
function calendarOp(name, args, span) {
  try {
    return variant("Ok", [calendarRun(name, args, span)], span);
  } catch (e) {
    if (e instanceof CalendarError) return variant("Err", [e.message], span);
    throw e;
  }
}

export { calendarOp };
import { array, variant } from "../wasmgc/values.mjs";
import { TZ_DATA_BLOB } from "../wasmgc/tzdata.mjs";
import { COMP_BYTE_LIMIT, compInflateRaw } from "./compress.mjs";
