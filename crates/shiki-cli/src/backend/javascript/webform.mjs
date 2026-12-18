// Bounded, portable HTTP value adapters matching standard/webform.rs (#280).
const WEB_BYTE_LIMIT = 16 << 20;
const WEB_HEX = "0123456789ABCDEF";
const webEnc = new TextEncoder();
const webDec = new TextDecoder("utf-8", { fatal: true });
const webAsciiLower = s => s.replace(/[A-Z]/g, c => String.fromCharCode(c.charCodeAt(0) + 32));

class WebFormatError extends Error {}
function webFail(msg) { throw new WebFormatError(msg); }

function webToken(s) {
  if (!s.length) return false;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    const ok = (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)
      || "!#$%&'*+-.^_`|~".includes(s[i]);
    if (!ok) return false;
  }
  return true;
}

function webEncode(s) {
  const raw = webEnc.encode(s);
  if (raw.length > WEB_BYTE_LIMIT) webFail("encoded text too large");
  let out = "";
  for (let i = 0; i < raw.length; i++) {
    const c = raw[i];
    if ((c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)
      || c === 45 || c === 46 || c === 95 || c === 126) {
      if (out.length + 1 > WEB_BYTE_LIMIT) webFail("encoded text too large");
      out += String.fromCharCode(c);
    } else {
      if (out.length + 3 > WEB_BYTE_LIMIT) webFail("encoded text too large");
      out += "%" + WEB_HEX[c >> 4] + WEB_HEX[c & 15];
    }
  }
  return out;
}

function webHexVal(c) {
  if (c >= 48 && c <= 57) return c - 48;
  if (c >= 65 && c <= 70) return c - 55;
  if (c >= 97 && c <= 102) return c - 87;
  return -1;
}

function webDecode(s, form) {
  const raw = webEnc.encode(s);
  if (raw.length > WEB_BYTE_LIMIT) webFail("encoded text too large");
  let hasSpecial = false;
  for (let i = 0; i < raw.length; i++) {
    if (raw[i] === 37 || (form && raw[i] === 43)) { hasSpecial = true; break; }
  }
  if (!hasSpecial) return s;
  const out = [];
  for (let i = 0; i < raw.length; i++) {
    const c = raw[i];
    if (c === 37) {
      if (i + 2 >= raw.length) webFail("invalid percent encoding");
      const hi = webHexVal(raw[i + 1]), lo = webHexVal(raw[i + 2]);
      if (hi < 0 || lo < 0) webFail("invalid percent encoding");
      out.push((hi << 4) | lo);
      i += 2;
    } else if (form && c === 43) {
      out.push(32);
    } else {
      out.push(c);
    }
  }
  try { return webDec.decode(Uint8Array.from(out)); }
  catch { webFail("invalid UTF-8"); }
}

function webPairs(s, asParts, span) {
  if (webEnc.encode(s).length > WEB_BYTE_LIMIT) webFail("form too large");
  const out = [];
  for (const item of s.split("&")) {
    if (!item.length) continue;
    if (out.length >= 256) webFail("too many query parameters");
    const eq = item.indexOf("=");
    const k = eq >= 0 ? item.slice(0, eq) : item;
    const v = eq >= 0 ? item.slice(eq + 1) : "";
    const name = webDecode(k, true);
    const val = webDecode(v, true);
    if (asParts) {
      const vb = webEnc.encode(val);
      out.push(variant("@tuple", [name, "", "text/plain", array(Array.from(vb, BigInt), span)], span));
    } else {
      out.push(variant("@tuple", [name, val], span));
    }
  }
  return array(out, span);
}

function webParameters(s) {
  if (webEnc.encode(s).length > 8192) webFail("invalid form header");
  for (const ch of s) {
    const cp = ch.codePointAt(0);
    if ((cp < 32 && cp !== 9) || (cp >= 127 && cp <= 159)) webFail("invalid form header");
  }
  const semi = s.indexOf(";");
  const kind = (semi >= 0 ? s.slice(0, semi) : s).trim();
  let tail = semi >= 0 ? s.slice(semi + 1) : "";
  const fields = [];
  while (tail.trim().length > 0) {
    const eq = tail.indexOf("=");
    if (eq < 0) webFail("invalid form parameter");
    const key = webAsciiLower(tail.slice(0, eq).trim());
    const rest = tail.slice(eq + 1);
    if (fields.length >= 32 || !webToken(key) || fields.some(([k]) => k === key))
      webFail("invalid or duplicate form parameter");
    const trimmed = rest.trimStart();
    let value;
    if (trimmed.startsWith("\"")) {
      let field = "", i = 1, closed = false;
      while (i < trimmed.length) {
        const ch = trimmed[i++];
        if (ch === "\"") { closed = true; break; }
        if (ch === "\\") {
          if (i >= trimmed.length) webFail("invalid escaped parameter");
          field += trimmed[i++];
        } else {
          field += ch;
        }
      }
      if (!closed) webFail("unterminated quoted parameter");
      value = field;
      const after = trimmed.slice(i).trimStart();
      if (!after.length) tail = "";
      else if (after.startsWith(";")) tail = after.slice(1);
      else webFail("invalid form parameter");
    } else {
      const nextSemi = rest.indexOf(";");
      const unquoted = (nextSemi >= 0 ? rest.slice(0, nextSemi) : rest).trim();
      if (!webToken(unquoted)) webFail("invalid form token");
      value = unquoted;
      tail = nextSemi >= 0 ? rest.slice(nextSemi + 1) : "";
    }
    fields.push([key, value]);
  }
  return [kind, fields];
}

function webBytesEq(buf, off, target) {
  if (off + target.length > buf.length) return false;
  for (let i = 0; i < target.length; i++) if (buf[off + i] !== target[i]) return false;
  return true;
}

function webFindBoundary(body, off, mark) {
  const m = mark.length;
  for (let i = off; i + m + 2 <= body.length; i++) {
    if (webBytesEq(body, i, mark)) {
      const a = body[i + m], b = body[i + m + 1];
      if ((a === 13 && b === 10) || (a === 45 && b === 45)) return i;
    }
  }
  return -1;
}

function webMultipart(boundary, data, span) {
  if (boundary.length < 1 || boundary.length > 70 || boundary.endsWith(" "))
    webFail("invalid multipart boundary");
  for (let i = 0; i < boundary.length; i++) {
    const c = boundary.charCodeAt(i);
    const ok = (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)
      || "'()+_,-./:=? ".includes(boundary[i]);
    if (!ok) webFail("invalid multipart boundary");
  }
  const mark = webEnc.encode("\r\n--" + boundary);
  const startMark = mark.subarray(2);
  if (!webBytesEq(data, 0, startMark)) webFail("missing multipart start");
  let pos = startMark.length;
  const out = [];
  while (true) {
    const rem = data.length - pos;
    if ((rem === 2 && data[pos] === 45 && data[pos + 1] === 45)
      || (rem === 4 && data[pos] === 45 && data[pos + 1] === 45 && data[pos + 2] === 13 && data[pos + 3] === 10))
      return array(out, span);
    if (out.length >= 256) webFail("too many form parts");
    if (pos + 2 > data.length || data[pos] !== 13 || data[pos + 1] !== 10)
      webFail("malformed multipart boundary");
    pos += 2;
    let headEnd = -1;
    const headLim = Math.min(data.length - 4, pos + 8192);
    for (let i = pos; i <= headLim; i++) {
      if (data[i] === 13 && data[i + 1] === 10 && data[i + 2] === 13 && data[i + 3] === 10) {
        headEnd = i; break;
      }
    }
    if (headEnd < 0) webFail("invalid form headers");
    let head;
    try { head = webDec.decode(data.subarray(pos, headEnd)); }
    catch { webFail("invalid form header encoding"); }
    let disposition = null, kind = null;
    for (const hdr of head.split("\r\n")) {
      const colon = hdr.indexOf(":");
      if (colon < 0) webFail("malformed form header");
      const k = hdr.slice(0, colon), v = hdr.slice(colon + 1);
      if (!webToken(k) || /[\r\n\0]/.test(v)) webFail("invalid form header");
      const kl = webAsciiLower(k);
      if (kl === "content-disposition") {
        if (disposition !== null) webFail("unsupported or repeated form header");
        disposition = v.trim();
      } else if (kl === "content-type") {
        if (kind !== null) webFail("unsupported or repeated form header");
        kind = v.trim();
      } else if (kl === "content-transfer-encoding") {
        webFail("unsupported or repeated form header");
      }
    }
    if (disposition === null) webFail("missing content disposition");
    const [mode, fields] = webParameters(disposition);
    if (webAsciiLower(mode) !== "form-data") webFail("expected form-data");
    const namePair = fields.find(([k]) => k === "name");
    if (!namePair) webFail("missing field name");
    const filePair = fields.find(([k]) => k === "filename");
    const bodyStart = headEnd + 4;
    const end = webFindBoundary(data, bodyStart, mark);
    if (end < 0) webFail("missing closing boundary");
    const partBytes = Array.from(data.subarray(bodyStart, end), BigInt);
    out.push(variant("@tuple", [
      namePair[1],
      filePair ? filePair[1] : "",
      kind ?? "text/plain",
      array(partBytes, span),
    ], span));
    pos = end + mark.length;
  }
}

function webReadBytes(arr) {
  if (arr.length > WEB_BYTE_LIMIT) webFail("byte limit exceeded");
  const out = new Uint8Array(arr.length);
  for (let i = 0; i < arr.length; i++) {
    const x = arr[i];
    if (x < 0n || x > 255n) webFail("byte outside 0..255");
    out[i] = Number(x);
  }
  return out;
}

function webFormatOp(name, args, span) {
  try {
    let res;
    switch (name) {
      case "WebFormat.encode": res = webEncode(args[0]); break;
      case "WebFormat.decode": res = webDecode(args[0], false); break;
      case "WebFormat.query": res = webPairs(args[0], false, span); break;
      case "WebFormat.form": {
        const limit = args[2];
        if (limit < 0n) webFail("invalid form limit");
        const cap = limit > BigInt(WEB_BYTE_LIMIT) ? WEB_BYTE_LIMIT : Number(limit);
        if (args[1].length > cap) webFail("form too large");
        const data = webReadBytes(args[1]);
        const [kind, fields] = webParameters(args[0]);
        const kl = webAsciiLower(kind);
        if (kl === "application/x-www-form-urlencoded") {
          let txt;
          try { txt = webDec.decode(data); } catch { webFail("invalid form encoding"); }
          res = webPairs(txt, true, span);
        } else if (kl === "multipart/form-data") {
          const b = fields.find(([k]) => k === "boundary");
          if (!b) webFail("missing multipart boundary");
          res = webMultipart(b[1], data, span);
        } else {
          webFail("unsupported form type");
        }
        break;
      }
      case "WebFormat.cookie": {
        const k = args[0], v = args[1];
        if (!webToken(k) || k.length + v.length > 4000) webFail("invalid cookie");
        for (let i = 0; i < v.length; i++) {
          const c = v.charCodeAt(i);
          if (c < 0x21 || c > 0x7e || c === 34 || c === 44 || c === 59 || c === 92)
            webFail("invalid cookie");
        }
        res = k + "=" + v;
        break;
      }
      default: throw new Error("unknown WebFormat primitive " + name);
    }
    return variant("Ok", [res], span);
  } catch (e) {
    if (e instanceof WebFormatError) return variant("Err", [e.message], span);
    throw e;
  }
}
