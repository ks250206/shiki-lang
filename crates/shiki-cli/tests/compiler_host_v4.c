// Exercise the bootstrap adapter without rebuilding the compiler.
#define main runtime_main
#include "compiler_host.c"
#undef main
int64_t shiki_host_v1_number(U op, int64_t a, int64_t b, int64_t c, const void *p, size_t n) {
  (void)op; (void)a; (void)b; (void)c; (void)p; (void)n; abort();
}
size_t shiki_host_v1_float_text(int64_t x, unsigned char *p, size_t n) {
  (void)x; (void)p; (void)n; abort();
}
int64_t shiki_emit_v1(const int64_t *p, size_t n) { (void)p; (void)n; abort(); }
U shiki_program_main(Context *ctx, int64_t *out) { (void)ctx; (void)out; abort(); }
U shiki_host_v1_invoke(HostText name, const HostText *args, size_t n, void *state,
                       U (*write_result)(void *, U, const HostText *, size_t)) {
  (void)state; (void)write_result;
  assert(name.len == 13 && !memcmp(name.ptr, "Process.spawn", 13));
  assert(n == 4 && args[0].len == 6 && !memcmp(args[0].ptr, "\0cache", 6));
  assert(!args[1].len && args[2].len == 3 && !memcmp(args[2].ptr, "get", 3));
  assert(args[3].len == 3 && !memcmp(args[3].ptr, "key", 3));
  return 0;
}
int main(void) {
  Context ctx = {0};
  Site params = {.imm = 6};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, NULL, &params);
  Site *s = calloc(1, sizeof(Site) + 5 * sizeof(U));
  assert(f && s);
  for (U i = 0; i < 5; ++i) s->ids[i] = i;
  Slot *r = f->slots;
  r[0] = (Slot){.kind = TEXT, .ptr = "\0cache", .u.len = 6};
  r[1] = (Slot){.kind = TEXT, .ptr = "get", .u.len = 3};
  r[2] = (Slot){.kind = TEXT, .ptr = "key", .u.len = 3};
  s->n = 3;
  s->dst = 3;
  assert(!shiki_rt_value(&ctx, f, s, ARRAY | TYPED_VALUE));
  assert(storage(r[3].owner) == STRINGS);
  r[1] = take(&r[3]);
  r[1].ptr = (const View *)r[1].ptr + 1;
  r[1].u.len = 2;
  r[4] = (Slot){.kind = TEXT, .ptr = ""};
  s->n = 5;
  s->dst = 5;
  assert(!shiki_host_v1_perform(&ctx, f, s, 12));
  shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0);
  free(s);
}
const U shiki_program_abi_version = SHIKI_RT_ABI_VERSION;
