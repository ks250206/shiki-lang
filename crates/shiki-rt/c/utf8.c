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
