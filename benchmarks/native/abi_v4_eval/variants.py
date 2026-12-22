"""Issue #618: private object-layout variants of the generated C runtime.

`patch(source, variant)` rewrites a *copy* of the runtime.c that a native build
stages next to its program.o. Nothing in crates/ is changed. Every rewrite must
match exactly once, so a drift of the shipped runtime fails loudly.

Headers (the same program.o links against each of them):
  h80   unchanged control
  h72   pending and ascii_prefix share a word. Every offset that CLIF loads
        (0, 24, 56, 64) is unchanged, so any program may run on it.
  h48   32-bit lengths and an overlaid pending link. Moves the offsets CLIF
        loads: only for programs without direct array loads (trees.shiki).
  h96, h112, h144   trailing padding, to measure the cost of one more byte.
Payload (prefix `packed-`): records, variants and environments of user types
  store packed fields: 8 B scalars and boxed ADTs, 24 B views, 16 B inline
  options. Kinds go to the unused capacity and text_len words of the header,
  standing in for a static Descriptor; decoding them costs slightly more.
  Needs a program.o from the scratch code generator (typed_codegen.patch):
  shipped CLIF loads scalar fields at 48 * k from the payload.
"""
import re

HEADERS = ["h80", "h72", "h48", "h96", "h112", "h144"]
_CHECK = re.compile(r"typedef char check_(payload_layout|hybrid_slots)\[.*?\];", re.S)


def _once(text, old, new):
    if text.count(old) != 1:
        raise SystemExit(f"runtime drifted: {text.count(old)} matches for {old[:60]!r}")
    return text.replace(old, new)


def _header(text, name):
    text, n = _CHECK.subn("", text)
    if n != 2:
        raise SystemExit("runtime drifted: layout checks")
    size = int(name[1:])
    if size > 80:
        text = _once(text, "  size_t ascii_prefix; //", f"  size_t padding[{(size - 80) // 8}], ascii_prefix; //")
    elif size == 72:
        text = _once(text, "  Header *pending;\n", "  union { Header *pending; size_t ascii_prefix; };\n")
        text = re.sub(r"  size_t ascii_prefix; //.*\n", "", text, count=1)
        # The word may hold a text prefix until the object is dead.
        text = _once(text, "  if (!h || dec_ref(h))\n    return;\n",
                     "  if (!h || dec_ref(h))\n    return;\n  h->pending = NULL;\n")
    elif size == 48:
        start = text.index("struct Header {\n")
        end = text.index("};\n", start) + 3
        text = text[:start] + """struct Header {
  union { size_t strong; Header *pending; }; // a dead count reads as null
  unsigned tag : 24, stride : 8;
  unsigned depth : 24, layout : 8;
  uint32_t len, capacity, text_len, ascii_prefix;
  const char *descriptor;
  Slot *fields;
};
""" + text[end:]
    return text + f"\ntypedef char check_variant[sizeof(Header) == {size} ? 1 : -1];\n"


_PACKED = r"""
// ---- packed payload emulation (issue #618) ----
// Word k is field k itself, or its owner. The remaining words of wide fields
// follow in field order. So generated code can load a scalar at 8 * k, and
// release finds every owner without decoding the wide part.
enum { PAYLOAD_PACKED = 3 };
enum { PK_WORD, PK_OWNER, PK_VIEW, PK_RAW };
#define PK_MAX ((sizeof(((Header *)0)->capacity) + sizeof(((Header *)0)->text_len)) / 2)
static const unsigned char pk_kinds[] = {
  0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, CHARACTER, FLOAT64, FLOAT32, TENSOR
};
static int pk_code(U kind) {
  switch (kind) {
  case CHARACTER: return 17;
  case FLOAT64: return 18;
  case FLOAT32: return 19;
  case TENSOR: return 20;
  default: return kind <= 16 ? (int)kind : -1;
  }
}
static size_t pk_extra(uint16_t m) { // words beyond the first
  switch (m & 3) {
  case PK_VIEW: return (m >> 2 & 31) == INLINE ? 1 : 2;
  case PK_RAW: return 3;
  default: return 0;
  }
}
static uint16_t *pk_meta(Header *h) { return (uint16_t *)&h->capacity; }
typedef char check_pk_meta[offsetof(Header, text_len) ==
    offsetof(Header, capacity) + sizeof(((Header *)0)->capacity) ? 1 : -1];
static int pk_field(const Slot *v) { // form, kind and inner kind, or -1
  int kind = pk_code(v->kind), inner = pk_code(v->inner), form = PK_RAW;
  Header *h = v->owner;
  uint64_t name = (uint64_t)(uintptr_t)v->ptr;
  if (kind < 0 || inner < 0) return -1;
  if (v->kind == INTEGER || v->kind == BOOLEAN || v->kind == UNIT || v->kind == CHARACTER ||
      v->kind == FLOAT64 || v->kind == FLOAT32) form = PK_WORD; // ptr is not part of the value
  else if (!h && !v->ptr && !v->u.len) form = PK_WORD;
  else if (!h && v->kind == TAG && (uint64_t)v->word < 65536 && !(name >> 48)) form = PK_WORD;
  else if (!h && v->kind == INLINE && (uint64_t)v->word < 65536 && !(name >> 48)) form = PK_VIEW;
  else if (h && v->ptr == h->fields && v->u.len == h->len && v->word == (int64_t)h->tag &&
           (h->layout == PAYLOAD_INLINE || h->layout == PAYLOAD_PACKED) && h->len) form = PK_OWNER;
  else if (h && !v->word) form = PK_VIEW;
  return form | kind << 2 | inner << 7;
}
static void pk_store(int64_t *q, int64_t *x, uint16_t m, const Slot *v) {
  switch (m & 3) {
  case PK_WORD:
    *q = v->kind == TAG ? v->word << 48 | (int64_t)(intptr_t)v->ptr : v->word;
    return;
  case PK_OWNER: *q = (int64_t)(intptr_t)v->owner; return;
  case PK_VIEW:
    if (v->kind == INLINE) {
      *q = v->word << 48 | (int64_t)(intptr_t)v->ptr;
      x[0] = v->u.payload;
      return;
    }
    break;
  default: x[2] = v->word;
  }
  *q = (int64_t)(intptr_t)v->owner;
  x[0] = (int64_t)(intptr_t)v->ptr;
  x[1] = v->u.payload;
}
static Slot pk_load(Header *h, size_t i) {
  const uint16_t *meta = pk_meta(h);
  uint16_t m = meta[i];
  const int64_t *q = (const int64_t *)h->fields + i, *x = (const int64_t *)h->fields + h->len;
  Slot v = {.kind = pk_kinds[m >> 2 & 31], .inner = pk_kinds[m >> 7 & 31]};
  switch (m & 3) {
  case PK_WORD:
    v.word = *q;
    if (v.kind == TAG) {
      v.word = (int64_t)((uint64_t)*q >> 48);
      v.ptr = (const void *)(intptr_t)(*q & INT64_C(0xffffffffffff));
    }
    return v;
  case PK_OWNER:
    v.owner = (Header *)(intptr_t)*q;
    v.ptr = v.owner->fields;
    v.u.len = v.owner->len;
    v.word = (int64_t)v.owner->tag;
    return v;
  }
  for (size_t k = 0; k < i; ++k) x += pk_extra(meta[k]);
  if ((m & 3) == PK_VIEW && v.kind == INLINE) {
    v.word = (int64_t)((uint64_t)*q >> 48);
    v.ptr = (const void *)(intptr_t)(*q & INT64_C(0xffffffffffff));
    v.u.payload = x[0];
    return v;
  }
  v.owner = (Header *)(intptr_t)*q;
  v.ptr = (const void *)(intptr_t)x[0];
  v.u.payload = x[1];
  if ((m & 3) == PK_RAW) v.word = x[2];
  return v;
}
static Header *pk_child(Header *h, size_t i) {
  uint16_t m = pk_meta(h)[i];
  if (!(m & 3) || ((m & 3) == PK_VIEW && (m >> 2 & 31) == INLINE)) return NULL;
  return ((Header **)h->fields)[i];
}
// ---- end of emulation helpers ----
"""

_BUILD = r"""    // Issue #618: a user type whose fields all have a packed form. Built-in
    // descriptors ('@', '$', '<', quantities) are read as Slots elsewhere.
    if ((op == RECORD || op == VARIANT || op == ENV) && n && n <= PK_MAX && !f->chunk->tape &&
        !strchr("@$<", data[0] ? data[0] : ' ') && strncmp(data, "quantity:", 9)) {
      uint16_t meta[PK_MAX];
      size_t bytes = 0, k = 0;
      for (; k < n; ++k) {
        int m = pk_field(&r[s->ids[k]]);
        if (m < 0) break;
        meta[k] = (uint16_t)m;
        bytes += 8 + 8 * pk_extra(meta[k]);
      }
      if (k == n) {
        h = allocate_inline(f, sizeof(Header), bytes, 1);
        if (!h) goto oom;
        h->layout = PAYLOAD_PACKED;
        h->capacity = 0;
        memcpy(pk_meta(h), meta, n * sizeof *meta);
        h->depth = d;
        h->descriptor = data;
        h->tag = (U)s->imm;
        h->stride = 8; // generated field loads scale by the stride
        int64_t *q = (int64_t *)h->fields, *x = q + n;
        for (k = 0; k < n; ++k) {
          Slot *v = &r[s->ids[k]];
          pk_store(q + k, x, meta[k], v);
          x += pk_extra(meta[k]);
          if (moves && moves[k]) memset(v, 0, sizeof *v);
          else if (v->owner) { inc_ref(v->owner); if (f->counts) ++f->counts->retain_count; }
        }
        h->len = n;
        *out = (Slot){.kind = op, .word = s->imm, .owner = h, .ptr = h->fields, .u.len = n};
        return 0;
      }
    }
"""


def _payload(text):
    text = _once(text, "static void release(Frame *f, Slot *v) {\n",
                 _PACKED + "static void release(Frame *f, Slot *v) {\n")
    text = _once(text, "    for (size_t i = h->len; i; --i) {\n      Header *child = h->fields[i - 1].owner;\n",
                 "    for (size_t i = h->len; i; --i) {\n"
                 "      Header *child = h->layout == PAYLOAD_PACKED ? pk_child(h, i - 1)\n"
                 "                                                 : h->fields[i - 1].owner;\n")
    text = _once(text, "  return v.owner->fields[i];\n}\nstatic U report",
                 "  if (v.owner->layout == PAYLOAD_PACKED) return pk_load(v.owner, i);\n"
                 "  return v.owner->fields[i];\n}\nstatic U report")
    text = _once(text, "static Slot array_item(Slot a, size_t i) {\n",
                 "static Slot array_item(Slot a, size_t i) {\n"
                 "  if (a.owner && a.owner->layout == PAYLOAD_PACKED) return pk_load(a.owner, i);\n")
    return _once(text, "    // Keep mutable cells and growable arrays separate from fixed owners (#606).\n",
                 _BUILD + "    // Keep mutable cells and growable arrays separate from fixed owners (#606).\n")


def patch(source, variant):
    packed = variant.startswith("packed-")
    header = variant.removeprefix("packed-").removeprefix("codegen-")
    if header not in HEADERS:
        raise SystemExit(f"unknown variant {variant}")
    return _header(_payload(source) if packed else source, header)
