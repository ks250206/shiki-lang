// Private adapter, compiled in the runtime translation unit only when a
// verified call survives. Foreign functions receive only C scalars, typed
// contiguous copies of input arrays, and the zeroed lanes of new output
// arrays that nothing else can name yet (ADR 0375). No Slot address crosses
// the call boundary.
typedef void (*UserAddress)(void);
extern const char *shiki_user_c_resolve(const char *, const char *, const char *,
                                        const char *, size_t, UserAddress *);
enum { USER_C_PARAMS = 8 };
static const char user_c_bool[] = "invalid C Bool result";

static const char *user_c_lanes(U kind) {
  return kind == FLOAT64 ? wide_lanes : kind == FLOAT32 ? f32_lanes : integer_lanes(kind);
}
static size_t user_c_width(U kind) {
  return kind == BOOLEAN ? sizeof(uint8_t)
       : kind == FLOAT32 ? sizeof(float) : sizeof(int64_t);
}

static void *user_c_array(Slot v, U kind) {
  size_t n = v.u.len;
  size_t width = user_c_width(kind);
  void *copy = malloc((n ? n : 1) * width);
  if (!copy) return NULL;
  if (n && v.kind == ARRAY && v.owner && v.owner->descriptor == user_c_lanes(kind)) {
    memcpy(copy, v.ptr, n * width);
    return copy;
  }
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

// The first bad argument decides the message, as in the interpreter.
static inline void user_c_int(Slot v, const char **invalid) {
  int64_t n = project(v, 0).word;
  if (!*invalid && (n < INT32_MIN || n > INT32_MAX)) *invalid = "C int argument out of range";
}
static inline void user_c_length(Slot v, size_t *longest, const char **invalid) {
  int64_t n = project(v, 0).word;
  if (n < 0) {
    if (!*invalid) *invalid = "C output length cannot be negative";
  } else if ((uint64_t)n > *longest) *longest = (size_t)n;
}

// The array that the program receives. C writes its lanes directly.
static inline int user_c_output(Frame *f, Slot v, U kind, Slot *out) {
  size_t n = (size_t)project(v, 0).word;
  Header *h = allocate(f, n, user_c_width(kind));
  if (!h) return 0;
  h->descriptor = user_c_lanes(kind);
  h->depth = 1;
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}
static inline const char *user_c_check(const Slot *out, size_t n) {
  for (size_t i = 0; i < n; ++i) {
    if (out[i].owner->descriptor != bool_lanes) continue;
    const uint8_t *lanes = out[i].ptr;
    for (size_t j = 0; j < out[i].u.len; ++j) if (lanes[j] > 1) return user_c_bool;
  }
  return NULL;
}

// Move `n` fields into a record, which replaces the first of them. A record
// with positional fields, such as a tuple, has the kind of a variant.
static inline int user_c_record(Frame *f, Slot *fields, size_t n, U kind,
                                const char *descriptor) {
  Header *h = allocate_fixed(f, n);
  if (!h) return 0;
  h->len = n;
  h->descriptor = descriptor;
  for (size_t i = 0; i < n; ++i) {
    U below = depth(fields[i]);
    if (below >= h->depth) h->depth = below + 1;
    h->fields[i] = take(&fields[i]);
  }
  fields[0] = (Slot){.kind = kind, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static U user_c_result(Context *ctx, Frame *f, const Site *s, Slot payload,
                       const char *error) {
  if (error) {
    release(f, &payload);
    size_t len = strlen(error);
    Header *h = allocate_text(f, len);
    if (!h) return report(ctx, s, 7, "allocation failed");
    memcpy(h->fields, error, len);
    payload = (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = len};
  }
  // Only bit 0 selects the Result representation. Higher bits identify the import.
  if (!(s->imm & 1)) return boxed_result(ctx, f, s, payload, error != NULL);
  if (payload.owner) {
    payload.inner = payload.kind;
    payload.kind = error ? NICHE_ERR : NICHE_OK;
    payload.word = error != NULL;
  } else {
    payload = (Slot){.kind = INLINE, .inner = payload.kind, .ptr = "Ok",
                     .u.payload = payload.word};
  }
  f->slots[s->dst] = payload;
  return 0;
}

static U user_c_call(Context *ctx, Frame *f, const Site *s) {
  Slot args[USER_C_PARAMS] = {{0}}, out[USER_C_PARAMS + 1] = {{0}}, result = {0};
  void *copy[USER_C_PARAMS] = {NULL};
  UserAddress address = NULL;
  const char *error, *invalid = NULL;
  size_t longest = 0;
  int failed = 0;
  if (s->n > USER_C_PARAMS) return report(ctx, s, 8, "invalid C operation");
  for (U i = 0; i < s->n; ++i) args[i] = f->slots[s->ids[i]];
  switch ((s->imm - 4) / 2) {
    /* GENERATED CALLS */
  default: return report(ctx, s, 8, "invalid C operation");
  }
  goto done;
oom:
  failed = 1;
done:
  for (U i = 0; i < USER_C_PARAMS; ++i) free(copy[i]);
  for (U i = 0; i <= USER_C_PARAMS; ++i) release(f, &out[i]);
  if (failed) {
    release(f, &result);
    return report(ctx, s, 7, "allocation failed");
  }
  return user_c_result(ctx, f, s, result, error);
}
