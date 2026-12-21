static size_t offset(Slot v, size_t i) {
  if (v.kind != TEXT)
    return i;
  const unsigned char *p = v.ptr;
  size_t k = 0;
  while (k < v.u.len && i) {
    do {
      ++k;
    } while (k < v.u.len && (p[k] & 192) == 128);
    --i;
  }
  return k;
}
static size_t length(Slot v) {
  if (v.kind != TEXT)
    return v.u.len;
  const unsigned char *p = v.ptr;
  size_t n = 0;
  for (size_t i = 0; i < v.u.len; i++)
    n += (p[i] & 192) != 128;
  return n;
}

// The prefix is immutable even for a ByteBuf: appends can only publish
// new bytes after it. Never scan beyond this view into a concurrent append.
static int64_t char_offset(Slot v, int64_t index) {
  if ((uint64_t)index > v.u.len) return -1;
  Header *h = v.owner;
  const unsigned char *p = v.ptr;
  size_t base = (size_t)(p - (const unsigned char *)h->fields);
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
  size_t prefix = _InterlockedCompareExchange64((volatile __int64 *)&h->ascii_prefix, 0, 0);
#elif defined(SHIKI_PARALLEL)
  size_t prefix = __atomic_load_n(&h->ascii_prefix, __ATOMIC_RELAXED);
#else
  size_t prefix = h->ascii_prefix;
#endif
  size_t k = (size_t)index;
  if (base + k <= prefix) return index;
  size_t at = prefix > base ? prefix - base : 0;
  while (at < k && p[at] < 128) ++at;
  if (base <= prefix && base + at > prefix) {
#if defined(SHIKI_PARALLEL) && defined(_MSC_VER)
    _InterlockedCompareExchange64((volatile __int64 *)&h->ascii_prefix, base + at, prefix);
#elif defined(SHIKI_PARALLEL)
    __atomic_compare_exchange_n(&h->ascii_prefix, &prefix, base + at, 0,
                                __ATOMIC_RELAXED, __ATOMIC_RELAXED);
#else
    h->ascii_prefix = base + at;
#endif
  }
  for (size_t i = at; i < k; ++i) {
    if (at == v.u.len) return -1;
    do { ++at; } while (at < v.u.len && (p[at] & 192) == 128);
  }
  return (int64_t)at;
}
