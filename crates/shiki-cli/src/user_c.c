
// Private adapter, compiled in the runtime translation unit only when a
// verified call survives. Foreign functions receive only C scalars and
// typed, contiguous copies. No Slot address crosses the call boundary.
typedef void (*UserAddress)(void);
extern const char *shiki_user_c_resolve(const char *, const char *, const char *,
                                        U, UserAddress *);

static void *user_c_array(Slot v, U kind) {
  size_t n = v.u.len;
  size_t width = kind == BOOLEAN ? sizeof(uint8_t)
               : kind == FLOAT32 ? sizeof(float) : sizeof(int64_t);
  void *copy = malloc((n ? n : 1) * width);
  if (!copy) return NULL;
  for (size_t j = 0; j < n; ++j) {
    Slot item = logical_field(v, j);
    switch (kind) {
    case INTEGER: ((int64_t *)copy)[j] = item.word; break;
    case BOOLEAN: ((uint8_t *)copy)[j] = (uint8_t)item.word; break;
    case FLOAT32: ((float *)copy)[j] = (float)ad_float(item); break;
    case FLOAT64: ((double *)copy)[j] = ad_float(item); break;
    }
  }
  return copy;
}

static U user_c_result(Context *ctx, Frame *f, const Site *s, Slot payload,
                       const char *error) {
  if (error) {
    size_t len = strlen(error);
    Header *h = allocate_text(f, len);
    if (!h) return report(ctx, s, 7, "allocation failed");
    memcpy(h->fields, error, len);
    payload = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = len};
  }
  if (!(s->imm & 1)) return ad_result(ctx, f, s, payload, error != NULL);
  if (error) {
    payload.kind = NICHE_ERR;
    payload.inner = TEXT;
    payload.word = 1;
  } else {
    payload = (Slot){.kind = INLINE, .inner = payload.kind, .ptr = "Ok",
                     .u.payload = payload.word};
  }
  f->slots[s->dst] = payload;
  return 0;
}

static U user_c_call(Context *ctx, Frame *f, const Site *s) {
  Slot args[2] = {{0}}, result = {0};
  void *copy[2] = {NULL, NULL};
  UserAddress address = NULL;
  const char *error;
  for (U i = 0; i < s->n; ++i) args[i] = f->slots[s->ids[i]];
  switch ((s->imm - 4) / 2) {
    /* GENERATED CALLS */
  default: return report(ctx, s, 8, "invalid C operation");
  }
  free(copy[0]);
  free(copy[1]);
  return user_c_result(ctx, f, s, result, error);
oom:
  free(copy[0]);
  free(copy[1]);
  return report(ctx, s, 7, "allocation failed");
}
