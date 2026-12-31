// ADR 0440. Within a facade the representation is canonical, so equality
// and hashing still use the stored fields. Native bigint-le uses ASCII for
// the entire Int range and a sign byte (0 positive, 1 negative) followed
// by whole little-endian magnitude words only outside that range.
static int bigint_order(Slot a, Slot b) {
  if (a.kind == INTEGER) return (a.word > b.word) - (a.word < b.word);
  if (a.kind == RECORD) { // Bytes
    a = project(a, 0);
    b = project(b, 0);
  }
  const unsigned char *x = a.ptr, *y = b.ptr;
  size_t n = a.u.len, m = b.u.len;
  int packed_x = n && x[0] <= 1, packed_y = m && y[0] <= 1;
  int negative_x = n && (x[0] == 1 || x[0] == '-');
  int negative_y = m && (y[0] == 1 || y[0] == '-');
  if (negative_x != negative_y) return negative_y - negative_x;
  int sign = negative_x ? -1 : 1;
  if (packed_x != packed_y) return sign * (packed_x - packed_y);
  if (n != m) return sign * (n > m ? 1 : -1);
  if (packed_x) {
    while (n > 1) {
      --n;
      if (x[n] != y[n]) return sign * (x[n] > y[n] ? 1 : -1);
    }
    return 0;
  }
  int digits = n ? memcmp(x, y, n) : 0;
  return sign * ((digits > 0) - (digits < 0));
}

// These operations see only values of the same verified, closed Core type.
// Traverse aggregates iteratively, including the optimized Option/Result slots.
static int value_compare(Counts *counts, Slot a, Slot b, int ordering, int64_t *answer) {
  typedef struct { Slot a, b; size_t at, count; } Pair;
  // Comparing (or preparing the hash of) a flat row key needs just one
  // cursor. Keep it local so a borrowed probe makes no allocator request.
  size_t top = 0, cap = 1;
  Pair first, *stack = &first, *heap = NULL;
  int cmp = 0;
  for (;;) {
    // Some(tracked F64) needs a child Slot. A captured constant of
    // the same type can be inline on either side of the comparison.
    int wrapped = a.kind == INLINE || b.kind == INLINE ||
                  is_niche(a.kind) || a.kind == NICHE_OPT;
    if (a.kind == NICHE_OPT || b.kind == NICHE_OPT) {
      cmp = (a.inner != 0) - (b.inner != 0);
    } else if (is_real(a) && is_real(b)) {
      double x, y;
      memcpy(&x, &a.word, sizeof x);
      memcpy(&y, &b.word, sizeof y);
      // Sorting follows cmp_f64. Equality keeps IEEE NaN and zero semantics.
      if (ordering && (isnan(x) || isnan(y)))
        cmp = !!isnan(x) - !!isnan(y);
      else if (ordering && x == 0 && y == 0)
        cmp = !!signbit(y) - !!signbit(x);
      else
        cmp = x == y ? 0 : x < y ? -1 : 1;
    } else if (a.kind == TENSOR) {
      cmp = 0; // descriptor addresses are not part of the value
    } else if (a.kind == TEXT || a.kind == OCTETS) {
      size_t n = a.u.len < b.u.len ? a.u.len : b.u.len;
      cmp = n ? memcmp(a.ptr, b.ptr, n) : 0;
      if (!cmp) cmp = (a.u.len > b.u.len) - (a.u.len < b.u.len);
    } else {
      cmp = (a.word > b.word) - (a.word < b.word);
    }
    if (cmp) break;
    if (wrapped && (a.kind != NICHE_OPT || a.inner)) {
      a = project(a, 0);
      b = project(b, 0);
      continue;
    }
    if (ordering && a.kind == RECORD && a.u.len == 1 && a.owner &&
        display_name(a.owner) && !strcmp(display_name(a.owner), "@bigint")) {
      cmp = bigint_order(project(a, 0), project(b, 0));
      if (cmp) break;
    } else if (a.kind == TENSOR || a.kind == ARRAY || a.kind == BYTE_ARRAY || a.kind == RECORD || a.kind == VARIANT) {
      if (!prepare_collection(counts, a) || !prepare_collection(counts, b)) { free(heap); return 0; }
      if (top == cap) {
        cap = top == 1 ? 8 : 2 * cap;
        Pair *next = rt_realloc(counts, heap, cap * sizeof(Pair));
        if (!next) { free(heap); return 0; }
        if (top == 1) next[0] = first;
        heap = stack = next;
      }
      stack[top++] = (Pair){a, b, 0, logical_len(a) < logical_len(b) ? logical_len(a) : logical_len(b)};
    }
    while (top && stack[top-1].at == stack[top-1].count) {
      Pair p = stack[--top];
      cmp = (logical_len(p.a) > logical_len(p.b)) - (logical_len(p.a) < logical_len(p.b));
      if (cmp) break;
    }
    if (!top || cmp) break;
    Pair *p = &stack[top-1];
    a = logical_field(p->a, p->at);
    b = logical_field(p->b, p->at++);
  }
  free(heap);
  *answer = (cmp > 0) - (cmp < 0);
  return 1;
}

// 1 for a cased character, 2 for one that case rules skip, 0 for others.
static int casing(U c) {
  size_t lo = 0, hi = sizeof case_kinds / sizeof *case_kinds;
  while (lo < hi) {
    size_t m = lo + (hi-lo)/2;
    if (case_kinds[m].last < c) lo = m+1;
    else hi = m;
  }
  if (lo == sizeof case_kinds / sizeof *case_kinds || case_kinds[lo].first > c) return 0;
  return case_kinds[lo].kind;
}
static U decoded(const unsigned char *p) {
  U c = p[0];
  size_t rest = c < 128 ? 0 : c < 224 ? 1 : c < 240 ? 2 : 3;
  if (rest) c &= 63u >> rest;
  for (size_t i = 1; i <= rest; ++i) c = (c << 6) | (p[i] & 63);
  return c;
}
// Unicode Final_Sigma: a cased character before the sigma at `start`, and
// none after it, which ends at `end`.
static int final_sigma(const unsigned char *p, size_t start, size_t end, size_t len) {
  int kind = 2;
  while (kind == 2) {
    if (!start) return 0;
    do --start; while (start && (p[start] & 192) == 128);
    kind = casing(decoded(p + start));
  }
  if (kind != 1) return 0;
  while (end < len) {
    kind = casing(decoded(p + end));
    if (kind != 2) return kind == 0;
    do ++end; while (end < len && (p[end] & 192) == 128);
  }
  return 1;
}
/* The case of an ASCII run changes only its letters, one byte each. Without a
   branch per byte the loop vectorizes. */
static void ascii_case(unsigned char *out, const unsigned char *p, size_t n, int upper) {
  const unsigned char first = upper ? 'a' : 'A';
  for (size_t i = 0; i < n; ++i)
    out[i] = (unsigned char)(p[i] ^ (((unsigned char)(p[i] - first) < 26) << 5));
}
static size_t ascii_run(const unsigned char *p, size_t n) {
  size_t i = 0;
  for (uint64_t word; n - i >= sizeof word; i += sizeof word) {
    memcpy(&word, p + i, sizeof word);
    if (word & UINT64_C(0x8080808080808080)) break;
  }
  while (i < n && p[i] < 128) ++i;
  return i;
}
/* Write at most `limit` bytes, but count the whole result in `size`: an
   oversized conversion reports it without the memory for it. */
static int change_case(Sink *sink, Slot a, int upper, size_t limit, size_t *size) {
  const unsigned char *p = a.ptr;
  *size = 0;
  for (size_t i = 0; i < a.u.len;) {
    size_t start = i, run = ascii_run(p + i, a.u.len - i);
    if (run) {
      i += run;
      *size += run;
      if (*size > limit) continue;
      unsigned char *out = sink_space(sink, run);
      if (!out) return 1; // The caller reports the failed sink.
      ascii_case(out, p + start, run, upper);
      continue;
    }
    U c = p[i++];
    size_t rest = c < 224 ? 1 : c < 240 ? 2 : 3;
    c &= 63u >> rest;
    if (rest > a.u.len - i) return 0;
    while (rest--) c = (c << 6) | (p[i++] & 63);
    size_t lo = 0, hi = sizeof case_map / sizeof *case_map;
    while (lo < hi) {
      size_t m = lo + (hi-lo)/2;
      if (case_map[m].code < c) lo = m+1;
      else hi = m;
    }
    const void *part = p + start;
    size_t len = i - start;
    if (c == 0x3a3 && !upper) {
      part = final_sigma(p, start, i, a.u.len) ? "\xcf\x82" : "\xcf\x83";
      len = strlen(part);
    } else if (lo < sizeof case_map / sizeof *case_map && case_map[lo].code == c) {
      part = upper ? case_map[lo].upper : case_map[lo].lower;
      len = strlen(part);
    }
    *size += len;
    if (*size <= limit) write_bytes(sink, part, len);
  }
  return 1;
}
