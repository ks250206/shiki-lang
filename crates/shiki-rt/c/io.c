#ifdef SHIKI_STREAMS
typedef ShikiProviderBuffer ProviderBuffer;
#elif defined(SHIKI_PROVIDERS) || defined(SHIKI_JIT)
typedef struct { unsigned char *data; size_t len; } ProviderBuffer;
#ifdef SHIKI_JIT
extern U shiki_jit_format_bigint(const void *, size_t, ProviderBuffer *);
#endif
extern void shiki_provider_v1_free(ProviderBuffer *);
#endif
typedef struct {
  Context *ctx;
  Counts *counts;
  FILE *stream;
  unsigned char *buffer;
  size_t used, capacity;
  int failed;
  size_t limit; // `show` stops once `used` is over it, unless it is 0.
} Sink;
#ifdef SHIKI_JIT
extern int shiki_jit_write(Context *, const void *, size_t);
extern int shiki_jit_write_err(const void *, size_t);
#endif
/* Room for `len` more bytes of a memory sink, which count as written. NULL,
   with the sink failed, if there is no memory for them. */
static unsigned char *sink_space(Sink *sink, size_t len) {
  if (sink->failed) return NULL;
  if (len > SIZE_MAX - sink->used) { sink->failed = 1; return NULL; }
  size_t n = sink->used + len;
  if (n > sink->capacity) {
    sink->capacity = n < SIZE_MAX / 2 ? 2 * n : n;
    unsigned char *bytes = rt_realloc(sink->counts, sink->buffer, sink->capacity);
    if (!bytes) { sink->failed = 1; return NULL; }
    sink->buffer = bytes;
  }
  unsigned char *out = sink->buffer + sink->used;
  sink->used = n;
  return out;
}
static void write_bytes(Sink *sink, const void *p, size_t len) {
  if (!sink->stream) {
    unsigned char *out = len ? sink_space(sink, len) : NULL;
    if (out) rt_copy(sink->counts, out, p, len);
    return;
  }
#ifdef SHIKI_JIT
  if (sink->stream == stdout) {
    if (len && shiki_jit_write(sink->ctx, p, len)) sink->failed = 1;
    return;
  }
  // Rust's stderr, like its stdout, writes raw bytes: the CRT's text-mode
  // stream would turn "\n" into "\r\n" on Windows.
  if (sink->stream == stderr) {
    if (len && shiki_jit_write_err(p, len)) sink->failed = 1;
    return;
  }
#endif
  if (len && fwrite(p, 1, len, sink->stream) != len)
    sink->failed = 1;
}
#ifdef SHIKI_TASKS
// Standard output of a running task goes through its executor.
static int task_running(void);
static int task_relay(const void *, size_t);
static int task_print(const Sink *);
// Cells that several tasks can reach.
static void cell_lock(void);
static void cell_unlock(void);
#else
#define cell_lock() ((void)0)
#define cell_unlock() ((void)0)
#endif
static void put_byte(int c, Sink *sink) {
  unsigned char b = (unsigned char)c;
  write_bytes(sink, &b, 1);
}
static void put_string(const char *s, Sink *sink) {
  write_bytes(sink, s, strlen(s));
}
static void put_control(Sink *sink, unsigned c) {
  char text[16];
  snprintf(text, sizeof text, "\\u{%x}", c);
  put_string(text, sink);
}
static void put_int(Sink *sink, int64_t i) {
  char text[32];
  snprintf(text, sizeof text, "%" PRId64, i);
  put_string(text, sink);
}
static void print_text(Sink *file, Slot v, int nested) {
  unsigned quote = v.kind == CHARACTER ? 39 : 34;
  unsigned char bytes[4];
  if (v.kind == CHARACTER) {
    v.ptr = bytes;
    v.u.len = encode_char((U)v.word, bytes);
  }
  const unsigned char *p = v.ptr;
  if (!nested) {
    write_bytes(file, p, v.u.len);
    return;
  }
  put_byte((int)quote, file);
  for (size_t i = 0; i < v.u.len; i++) {
    unsigned c = p[i];
    switch (c) {
    case '\\':
    case '"':
    case 39:
      if (c == quote || c == '\\')
        put_byte('\\', file);
      put_byte((int)c, file);
      break;
    case '\n':
      put_string("\\n", file);
      break;
    case '\r':
      put_string("\\r", file);
      break;
    case '\t':
      put_string("\\t", file);
      break;
    case 0:
      put_string("\\0", file);
      break;
    default:
      if (c == 194 && i + 1 < v.u.len && p[i + 1] < 160)
        c = p[++i];
      if (c < 32 || c == 127 || (c >= 128 && c < 160 && i && p[i - 1] == 194))
        put_control(file, c);
      else
        put_byte((int)c, file);
    }
  }
  put_byte((int)quote, file);
}
// Public sequence of a prelude collection, independent of AVL shape.
// Map compares alternating keys and values, Set only keys.
static int is_heap(Slot v) {
  return v.kind == RECORD && v.u.len == 5 && display_name(v.owner) && !strcmp(display_name(v.owner), "@WgKeyHeap");
}
// A heap whose `direction` is not 0 keeps its items in a binary heap, not in
// the tree at field 0 (prelude.shiki). Its order there is no part of the value.
static int flat_heap(Slot v) { return is_heap(v) && project(v, 3).word; }
static int value_compare(Counts *, Slot, Slot, int, int64_t *);
static Slot logical_field(Slot v, size_t i);
// The sign chooses the key order only. Equal keys leave in insertion order
// for both directions, independently of the current physical heap shape.
typedef struct { uint64_t key, seq; } HeapRank;
typedef struct { uint64_t next; HeapRank at[]; } HeapRanks;
static int keyed_heap(int64_t direction) { return direction > 2 || direction < -2; }
static int rank_after(HeapRank a, HeapRank b, int64_t direction) {
  if (a.key == b.key) return a.seq > b.seq;
  return direction > 0 ? a.key > b.key : a.key < b.key;
}
// The order in which the items of a flat heap leave it, for display. Never
// sort the heap itself, which snapshots can share. NULL if out of memory.
static size_t *heap_order(Counts *counts, Slot items, int64_t direction) {
  size_t n = items.u.len;
  const HeapRanks *ranks = n && keyed_heap(direction) ? (HeapRanks *)buffer(items.owner)->index : NULL;
  if (n > SIZE_MAX / 2 / sizeof(size_t) - 1) return NULL;
  size_t *order = rt_malloc(counts, (2 * n + 1) * sizeof *order);
  if (!order) return NULL;
  size_t *src = order, *tmp = order + n;
  for (size_t i = 0; i < n; ++i) src[i] = i;
  for (size_t step = 1; step < n; step *= 2) {
    for (size_t start = 0; start < n; start += 2 * step) {
      size_t mid = step < n - start ? start + step : n, end = step < n - mid ? mid + step : n;
      for (size_t l = start, r = mid, j = start; j < end; ++j) {
        int64_t cmp = r == end ? -1 : l == mid ? 1 : 0;
        if (!cmp && ranks) {
          cmp = rank_after(ranks->at[src[l]], ranks->at[src[r]], direction) ? 1 : -1;
        } else if (!cmp) {
          if (!value_compare(counts, logical_field(items, src[l]), logical_field(items, src[r]), 1, &cmp)) {
            free(order);
            return NULL;
          }
          if (direction < 0) cmp = -cmp;
        }
        tmp[j] = cmp <= 0 ? src[l++] : src[r++];
      }
    }
    size_t *swap = src;
    src = tmp;
    tmp = swap;
  }
  if (src != order) memcpy(order, src, n * sizeof *order);
  return order;
}
static int tree_width(Slot v) {
  if (is_heap(v)) return 1;
  if (v.kind != RECORD || v.u.len != 1) return 0;
  const char *name = display_name(v.owner);
  if (!strcmp(name, "@WgMap")) return 2;
  return !strcmp(name, "@WgSet") || !strcmp(name, "@WgEnumSet");
}
// ADR 0452. WgBranch(item, size, left, right) is private storage.
// Comparison, hashing, message measurement and display see only the items.
static int is_deque(Slot v) {
  return v.kind == RECORD && v.u.len == 1 && !strcmp(display_name(v.owner), "@WgDeque");
}
static Slot deque_at(Slot t, size_t i) {
#ifndef SHIKI_NO_DEQUE
  if (t.kind == ARRAY) return t.owner->fields[((size_t)t.word + i) & (t.owner->len - 2)];
#endif
  while (i) {
    t = project(t, i % 2 ? 2 : 3);
    i = (i - 1) / 2;
  }
  return project(t, 0);
}
static int prepare_order(Counts *counts, Slot t);
static int prepare_collection(Counts *counts, Slot v) {
  return !tree_width(v) || prepare_order(counts, v.owner->fields[0]);
}
static size_t tree_size(Slot t) {
  if (hashed(t)) return t.u.len;
  return t.word ? (size_t)t.owner->fields[1].word : 0;
}
static size_t logical_len(Slot v) {
  if (flat_heap(v)) return project(v, 4).u.len;
  if (is_deque(v)) {
    Slot t = project(v, 0);
#ifndef SHIKI_NO_DEQUE
    if (t.kind == ARRAY) return t.u.len;
#endif
    return t.word ? (size_t)project(t, 1).word : 0;
  }
  int width = tree_width(v);
  return width ? width * tree_size(v.owner->fields[0]) : v.u.len;
}
static Slot logical_field(Slot v, size_t i) {
  if (real_storage(v)) return real_at(v, i);
  if (pair_storage(v) && v.kind == ARRAY) return pair_at(v, i);
  if (pair_storage(v) && v.kind == VARIANT) return pair_part(v, i);
  int width = tree_width(v);
  if (is_deque(v)) return deque_at(project(v, 0), i);
  if (flat_heap(v)) return logical_field(project(v, 4), i);
  if (!width && (v.kind == RECORD || v.kind == VARIANT)) return project(v, i);
  if (!width) return array_item(v, i);
  Slot t = v.owner->fields[0];
  size_t rank = i / width;
  for (;;) {
    if (hashed(t)) return ordered_field(t, tree_order(t)[rank], i % width);
    Slot *fields = t.owner->fields;
    size_t left = tree_size(fields[4]);
    if (rank == left) return fields[is_heap(v) ? 3 : 2 + i % width];
    t = fields[rank < left ? 4 : 5];
    if (rank > left) rank -= left + 1;
  }
}

// Reverse the order bias on unsigned words. Divide the magnitude in
// base 2^32 so printing (including inside aggregates) needs no __int128.
static void put_wide(Slot v, int is_signed, Sink *file) {
  uint64_t hi = logical_field(v, 0).word, lo = logical_field(v, 1).word;
  lo ^= UINT64_C(1) << 63;
  if (!is_signed) hi ^= UINT64_C(1) << 63;
  else if (hi >> 63) {
    put_byte('-', file);
    lo = ~lo + 1;
    hi = ~hi + (lo == 0);
  }
  uint32_t limbs[] = {(uint32_t)(hi >> 32), (uint32_t)hi, (uint32_t)(lo >> 32), (uint32_t)lo};
  char buf[39];
  size_t start = sizeof buf;
  uint32_t more;
  do {
    uint64_t rem = 0;
    more = 0;
    for (size_t i = 0; i < 4; ++i) {
      uint64_t n = (rem << 32) | limbs[i];
      limbs[i] = (uint32_t)(n / 10);
      more |= limbs[i];
      rem = n % 10;
    }
    buf[--start] = (char)('0' + rem);
  } while (more);
  write_bytes(file, buf + start, sizeof buf - start);
}

// The facade stores decimal text, or a Bytes field for BigInt. Int-sized
// BigInts are ASCII and need no linked provider just to print a value.
static int show_exact(Sink *file, Slot field) {
  if (field.kind == TEXT) {
    print_text(file, field, 0);
    return 1;
  }
  if (field.kind != RECORD || field.u.len != 1) return 0;
  Slot raw = project(field, 0);
  if (raw.kind != OCTETS || !raw.u.len) return 0;
  if (*(const unsigned char *)raw.ptr > 1) {
    write_bytes(file, raw.ptr, raw.u.len);
    return 1;
  }
#if defined(SHIKI_JIT) || defined(SHIKI_EXACT)
  ProviderBuffer out = {0};
#ifdef SHIKI_JIT
  if (shiki_jit_format_bigint(raw.ptr, raw.u.len, &out)) return 0;
#else
#ifdef SHIKI_STREAMS
  typedef ShikiProviderInput Input;
#else
  typedef struct { const void *data; size_t len; } Input;
#endif
  extern U shiki_provider_v1_exact(const Input *, size_t, ProviderBuffer *);
  Input args[] = {{(const void *)"format", 6}, {(const void *)"bigint-le", 9}, {raw.ptr, raw.u.len}};
  if (shiki_provider_v1_exact(args, 3, &out)) return 0;
#endif
  write_bytes(file, out.data, out.len);
  shiki_provider_v1_free(&out);
  return 1;
#else
  return 0;
#endif
}

// Iterative traversal also handles a value near the depth limit.
// Keep the formatting dispatcher compact when linking the full runtime.
// Otherwise GCC duplicates conversion and traversal code at each arm.
#if defined(__GNUC__) && !defined(__clang__) && defined(NDEBUG)
__attribute__((optimize("Os")))
#endif
static int show(Sink *file, Slot root) {
  typedef struct {
    Slot v;
    size_t i;
    const char *name; // the next field name, or the order of a flat heap
  } Cursor;
  size_t cap = (size_t)depth(root) + 2;
  Cursor *stack = rt_calloc(file->counts, cap, sizeof(Cursor));
  if (!stack)
    return 0;
  size_t top = 0;
  stack[0].v = root;
  for (;;) {
    if (file->limit && file->used > file->limit) break;
    // Logical collection depth excludes keys. Leave room for a child
    // before taking any pointer into the possibly relocated stack.
    if (top + 1 >= cap) {
      Cursor *next = cap <= SIZE_MAX / sizeof(Cursor) / 2
                         ? rt_realloc(file->counts, stack, 2 * cap * sizeof(Cursor)) : NULL;
      if (!next) goto failed;
      stack = next;
      cap *= 2;
    }
    Cursor *c = &stack[top];
    Slot v = c->v;
    // A flat named variant has the same sorted field descriptor as a
    // record. Keep its variant kind for projections and ownership.
    int named = v.kind == VARIANT && display_name(v.owner) && *display_name(v.owner) == ':';
    // Legacy Core wraps the named payload in a synthetic record (ADR 0120).
    if (v.kind == VARIANT && v.u.len == 1 && display_name(v.owner) &&
        !strcmp(display_name(v.owner), "@record")) {
      c->v = logical_field(v, 0);
      continue;
    }
    if (v.kind == RECORD && v.u.len && display_name(v.owner) &&
        (!strcmp(display_name(v.owner), "@exact") || !strcmp(display_name(v.owner), "@bigint"))) {
      if (!show_exact(file, project(v, 0))) goto failed;
      if (!top) break;
      --top;
      continue;
    }
    if (v.kind == RECORD && display_name(v.owner) && !strcmp(display_name(v.owner), "$Cell")) {
      put_string("<Cell>", file);
      if (!top) break;
      --top;
      continue;
    }
    // A generator's state and the thunks of a pipeline are not data.
    if (v.kind == RECORD && display_name(v.owner) && !strcmp(display_name(v.owner), "@WgIter")) {
      put_string("<iterator>", file);
      if (!top) break;
      --top;
      continue;
    }
    if (v.kind == RECORD && display_name(v.owner)) {
      const char *name = display_name(v.owner);
      if (v.u.len == 2 && (!strcmp(name, "@WgU128") || !strcmp(name, "@WgI128"))) {
        put_wide(v, !strcmp(name, "@WgI128"), file);
        if (!top) break;
        --top;
        continue;
      }
      // The word of a U64 is stored with its top bit flipped.
      if (!strcmp(display_name(v.owner), "@WgU64")) {
        char text[24];
        snprintf(text, sizeof text, "%llu",
                 (unsigned long long)logical_field(v, 0).word ^ (1ull << 63));
        put_string(text, file);
        if (!top) break;
        --top;
        continue;
      }
    }
    // The two arrays share declaration order. Visit their elements as
    // alternating keys and values so nested values use the ordinary printer.
    if (v.kind == RECORD && v.u.len == 2 && display_name(v.owner) && !strcmp(display_name(v.owner), "@WgEnumMap")) {
      if (!c->i) put_string("EnumMap{", file);
      if (c->i / 2 < project(v, 0).u.len) {
        if (c->i) put_string(c->i % 2 ? ": " : ", ", file);
        Slot item = logical_field(project(v, c->i % 2), c->i / 2);
        ++c->i;
        stack[++top] = (Cursor){item, 0, NULL};
        continue;
      }
      put_byte('}', file);
      if (!top) break;
      --top;
      continue;
    }
    if (!c->i && flat_heap(v)) {
      c->name = (void *)heap_order(file->counts, project(v, 4), project(v, 3).word);
      if (!c->name) goto failed;
    }
    int deque = is_deque(v);
    int width = deque ? 1 : tree_width(v);
    if (width) {
      if (!c->i && !prepare_collection(file->counts, v)) goto failed;
      if (!c->i) put_string(deque ? "Deque[" : is_heap(v) ? "BinaryHeap[" : width == 2 ? "Map{" :
          !strcmp(display_name(v.owner), "@WgEnumSet") ? "EnumSet{" : "Set{", file);
      if (c->i < logical_len(v)) {
        if (c->i) put_string(c->i % width ? ": " : ", ", file);
        size_t at = flat_heap(v) ? ((const size_t *)(const void *)c->name)[c->i] : c->i;
        ++c->i;
        stack[++top] = (Cursor){logical_field(v, at), 0, NULL};
        continue;
      }
      if (flat_heap(v)) free((void *)c->name);
      put_byte(deque || is_heap(v) ? ']' : '}', file);
      if (!top) break;
      --top;
      continue;
    }
    if (!c->i)
      switch (v.kind) {
      case UNIT:
        put_string("()", file);
        break;
#ifdef SHIKI_BOOTSTRAP_TEXT
      case FLOAT32:
      case FLOAT64: {
        unsigned char text[384];
        size_t n = v.kind == FLOAT32 ? decimal_text(v.word, text, sizeof text, 1, 0)
                                     : SHIKI_BOOTSTRAP_TEXT(v.word, text, sizeof text);
        write_bytes(file, text, n);
        break;
      }
#endif
      case INTEGER:
        put_int(file, v.word);
        break;
      case BOOLEAN:
        put_string(v.word ? "true" : "false", file);
        break;
      case BYTE_ARRAY:
      case OCTETS:
        put_byte('[', file);
        for (size_t i = 0; i < v.u.len; i++) {
          if (i) put_string(", ", file);
          put_int(file, ((const unsigned char *)v.ptr)[i]);
        }
        put_byte(']', file);
        break;
      case CHARACTER:
      case TEXT:
        print_text(file, v, top != 0);
        break;
      case CLOSURE:
        put_string("<function>", file);
        break;
      case TAG:
        put_string(v.ptr, file);
        break;
      case INLINE:
        put_string(v.ptr, file);
        put_byte('(', file);
        break;
      case NICHE_OPT:
        put_string(v.inner ? "Some(" : "None", file);
        break;
      case NICHE_OK:
        put_string("Ok(", file);
        break;
      case NICHE_ERR:
        put_string("Err(", file);
        break;
      case TENSOR: {
        const char *name = (const char *)(intptr_t)v.word;
        int format = tensor_format(name);
        put_string(name, file);
        put_string(" [", file);
        for (size_t i = 0; i < v.u.len; ++i) {
          if (i) put_string(", ", file);
          unsigned char text[384];
          size_t n = decimal_text(logical_field(v, i).word, text, sizeof text, format, 1);
          write_bytes(file, text, n);
        }
        put_byte(']', file);
        break;
      }
      case ARRAY:
        put_byte('[', file);
        break;
      case VARIANT:
      case RECORD:
        c->name = enum_rows(v.owner->desc)
            ? enum_case(v.owner->desc->name, (size_t)v.word) + 8
            : display_name(v.owner) + named;
        if (v.kind == RECORD && v.u.len == 1 &&
            (!strncmp(c->name, "quantity:", 9) || !strncmp(c->name, "@quantity:", 10) ||
             !strncmp(c->name, "quantity_f32:", 13) || !strncmp(c->name, "@quantity_f32:", 14))) {
#ifdef SHIKI_BOOTSTRAP_TEXT
          const char *qdim = !strncmp(c->name, "@quantity_f32:", 14) ? c->name + 14
                             : !strncmp(c->name, "quantity_f32:", 13) ? c->name + 13
                             : c->name[0] == '@' ? c->name + 10 : c->name + 9;
          Slot mag = project(v, 0);
          unsigned char text[384];
          size_t n = decimal_text(mag.word, text, sizeof text, mag.kind == FLOAT32, 2);
          write_bytes(file, text, n);
          if (qdim[0]) {
            put_byte(' ', file);
            put_string(qdim, file);
          }
#endif
          if (!top) {
            free(stack);
            return 1;
          }
          --top;
          continue;
        }
#ifdef SHIKI_BOOTSTRAP_TEXT
        // One unit follows both parts: Complex(3, -4) Ohm.
        if (v.kind == VARIANT && v.u.len == 2 &&
            !strcmp(c->name + (*c->name == '@'), "ComplexQuantity")) {
          Slot part = logical_field(v, 0);
          for (size_t i = 0; i < 2; ++i) {
            unsigned char text[384];
            put_string(i ? ", " : "Complex(", file);
            write_bytes(file, text,
                        decimal_text(logical_field(logical_field(v, i), 0).word,
                                     text, sizeof text, 0, 0));
          }
          const char *qdim = strchr(display_name(part.owner), ':') + 1;
          put_byte(')', file);
          if (qdim[0]) {
            put_byte(' ', file);
            put_string(qdim, file);
          }
          if (!top) {
            free(stack);
            return 1;
          }
          --top;
          continue;
        }
#endif
        put_string(c->name, file);
        c->name += strlen(c->name) + 1;
        if (v.kind == RECORD && *display_name(v.owner) == '<') break; // a handle
        if (v.kind == RECORD || named)
          put_string(v.u.len ? " { " : " {}", file);
        else if (v.u.len)
          put_byte('(', file);
        break;
      default:
        break;
      }
    if (v.kind == DYN) {
      c->v = v.owner->fields[0];
      continue;
    }
    if ((v.kind == INLINE || is_niche(v.kind) || niche_some(v)) && !c->i) {
      c->i = 1;
      Cursor child = {project(v, 0), 0, NULL};
      stack[++top] = child;
      continue;
    }
    if ((v.kind == ARRAY || v.kind == RECORD || v.kind == VARIANT) &&
        c->i < v.u.len) {
      size_t k = c->i++;
      if (k)
        put_string(", ", file);
      if (v.kind == RECORD || named) {
        k = strtoul(c->name, NULL, 10);
        c->name += strlen(c->name) + 1;
        put_string(c->name, file);
        put_string(": ", file);
        c->name += strlen(c->name) + 1;
      }
      Cursor child = {logical_field(v, k), 0, NULL};
      stack[++top] = child;
      continue;
    }
    if (v.kind == ARRAY)
      put_byte(']', file);
    if ((v.kind == VARIANT && !named && v.u.len) || v.kind == INLINE || is_niche(v.kind) ||
        niche_some(v))
      put_byte(')', file);
    if ((v.kind == RECORD || named) && v.u.len)
      put_string(" }", file);
    if (!top)
      break;
    --top;
  }
  free(stack);
  return 1;
failed:
  for (size_t i = 0; i <= top; ++i) if (flat_heap(stack[i].v)) free((void *)stack[i].name);
  free(stack);
  return 0;
}
