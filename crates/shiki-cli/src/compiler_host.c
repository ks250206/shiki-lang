// Compiled only for the explicit compiler-bootstrap profile. The private
// frame layout is defined in the staged runtime of the same compiler.
// Match c_runtime_source before the first system header.
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#include <stddef.h>
extern int64_t shiki_host_v1_number(uint32_t, int64_t, int64_t, int64_t, const void *, size_t);
extern size_t shiki_host_v1_float_text(int64_t, unsigned char *, size_t);
#define SHIKI_BOOTSTRAP_TEXT shiki_host_v1_float_text
#define SHIKI_BOOTSTRAP_NUMBERS shiki_host_v1_number
#include "runtime.c"

typedef struct { const char *ptr; size_t len; } HostText;
typedef struct { Frame *frame; Slot *result; U op; } HostCall;
extern U shiki_host_v1_invoke(HostText, const HostText *, size_t, void *,
                             U (*)(void *, U, const HostText *, size_t));
extern int64_t shiki_emit_v1(const int64_t *, size_t);

static int host_text(Frame *f, Slot *v, HostText text) {
  Header *h = allocate(f, text.len, 1);
  if (!h) return 0;
  if (text.len) rt_copy(f->counts, h->fields, text.ptr, text.len);
  v->kind = TEXT;
  v->owner = h;
  v->ptr = h->fields;
  v->u.len = text.len;
  return 1;
}

static Slot host_number(U kind, int64_t word) {
  return (Slot){.kind = kind, .word = word};
}

// Default option-repr uses an immediate payload or a non-null heap owner
// for every Result[T, String] returned by this host.
static void host_result(Slot *out, Slot v, U failed) {
  *out = v;
  out->inner = v.kind;
  if (v.owner) {
    out->kind = failed ? NICHE_ERR : NICHE_OK;
  } else {
    out->kind = INLINE;
    out->u.len = (size_t)v.word;
    out->ptr = "Ok";
  }
  out->word = failed;
}

static U host_write(void *state, U failed, const HostText *fields, size_t n) {
  HostCall *call = state;
  Frame *f = call->frame;
  Slot value = {0};
  U op = call->op;
  if (failed || op == 1 || op == 4 || op == 9 || op == 14) {
    if (n != 1 || !host_text(f, &value, fields[0])) return 1;
  } else if (op == 16) {
    char number[32] = {0};
    if (n != 1 || fields[0].len >= sizeof number) return 1;
    memcpy(number, fields[0].ptr, fields[0].len);
    value = host_number(INTEGER, strtoll(number, NULL, 10));
  } else if (op == 6) {
    if (n != 1) return 1;
    value = host_number(BOOLEAN, fields[0].len == 4);
  } else if (op == 0 || op == 11 || op == 15 || op == 7 || op == 12) {
    int record = op == 7 || op == 12;
    if (record && n != 3) return 1;
    Header *h = allocate(f, n, sizeof(Slot));
    if (!h) return 1;
    h->len = n;
    h->depth = 1;
    if (record) {
      h->desc->name = op == 7 ? "FileMetadata\0000\0kind\0002\0modified_ms\0001\0size\0"
                              : "ProcessOutput\0000\0code\0002\0stderr\0001\0stdout\0";
    }
    value.kind = record ? RECORD : ARRAY;
    value.ptr = h->fields;
    value.owner = h;
    value.u.len = n;
    for (size_t i = 0; i < n; ++i) {
      if ((op == 7 && i != 0) || (op == 12 && i == 0)) {
        char number[32] = {0};
        if (fields[i].len >= sizeof number) goto fail;
        memcpy(number, fields[i].ptr, fields[i].len);
        h->fields[i] = host_number(INTEGER, strtoll(number, NULL, 10));
      } else if (!host_text(f, &h->fields[i], fields[i])) goto fail;
    }
  }
  host_result(call->result, value, failed);
  return 0;
fail:
  release(f, &value);
  return 1;
}

U shiki_host_v1_perform(Context *ctx, Frame *f, const Site *s, U op) {
  static const char *names[] = {
    "Cli.args", "Cli.stdin", "Cli.stderr", "Cli.exit", "Fs.read_text",
    "Fs.write_text", "Fs.exists", "Fs.metadata", "Fs.rename",
    "Fs.create_temp_dir", "Fs.remove_temp", "Env.list", "Process.spawn",
    "shiki_emit_v1", "Cli.read_frame", "Fs.list", "Clock.monotonic_nanos"
  };
  static const U arity[] = {0,0,1,1,1,2,1,1,2,1,1,0,5,1,0,1,0};
  if (op >= sizeof arity / sizeof *arity || s->n != arity[op]) goto invalid;
  HostCall call = {f, &f->slots[s->dst], op};
  Slot *r = f->slots;
  Slot first = s->n ? r[s->ids[0]] : (Slot){0};
  if (op == 13) {
    if (first.kind != ARRAY || first.u.len >= 4096) goto invalid;
    int64_t path[4096];
    for (size_t i = 0; i < first.u.len; ++i)
      path[i] = logical_field(first, i).word;
    int64_t status = shiki_emit_v1(path, first.u.len);
    host_result(call.result, host_number(INTEGER, status), 0);
    return 0;
  }
  size_t n = s->n;
  Slot flags = {0};
  if (op == 12) {
    flags = r[s->ids[1]];
    if (flags.kind != ARRAY || flags.u.len > SIZE_MAX - 2) goto invalid;
    n = 2 + flags.u.len;
  }
  HostText *args = rt_calloc(f->counts, n ? n : 1, sizeof(HostText));
  if (!args) return report(ctx, s, 7, "compiler host allocation failed");
  char status[32];
  for (size_t i = 0; i < n; ++i) {
    Slot v = op == 12 && i >= 2 ? logical_field(flags, i - 2)
                                : r[s->ids[op == 12 && i == 1 ? 4 : i]];
    if (op == 3 && v.kind == INTEGER) {
      int len = snprintf(status, sizeof status, "%" PRId64, v.word);
      args[i] = (HostText){status, (size_t)len};
    } else if (v.kind == TEXT) {
      args[i] = (HostText){v.ptr, v.u.len};
    } else {
      free(args);
      goto invalid;
    }
  }
  U code = shiki_host_v1_invoke((HostText){names[op], strlen(names[op])},
                                args, n, &call, host_write);
  free(args);
  if (!code) return 0;
invalid:
  return report(ctx, s, 9, "invalid compiler host call");
}

// Compiler prelude insert_at(xs, i, x). The input may be a shared array.
// Copy once, retaining each element, and leave all input slots to finish.
U shiki_host_v1_insert(Context *ctx, Frame *f, const Site *s) {
  Slot xs = f->slots[s->ids[0]], index = f->slots[s->ids[1]];
  Slot item = f->slots[s->ids[2]];
  if (xs.kind != ARRAY || index.kind != INTEGER || (uint64_t)index.word > xs.u.len)
    return report(ctx, s, 7, "invalid compiler array insertion");
  size_t at = (size_t)index.word, n = xs.u.len + 1;
  U d = depth(item) + 1;
  if (!n || d > SHIKI_VALUE_DEPTH)
    return report(ctx, s, 7, "compiler array limit");
  Header *h = allocate(f, n, sizeof(Slot));
  if (!h) return report(ctx, s, 7, "compiler array allocation failed");
  if (f->counts) f->counts->copy_bytes += xs.u.len * sizeof(Slot);
  for (size_t i = 0; i < at; ++i) h->fields[i] = retain(f, logical_field(xs, i));
  h->fields[at] = retain(f, item);
  for (size_t i = at; i < xs.u.len; ++i) h->fields[i+1] = retain(f, logical_field(xs, i));
  h->len = n;
  h->depth = d > depth(xs) ? d : depth(xs);
  f->slots[s->dst] = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  return 0;
}
