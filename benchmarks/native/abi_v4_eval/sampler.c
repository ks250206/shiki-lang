// CPU-time sampler for hosts where perf is not permitted (Linux x86-64/arm64).
//   cc -O2 -shared -fPIC sampler.c -o sampler.so -ldl
//   LD_PRELOAD=./sampler.so SAMPLES=out.txt ./program
// Writes one `samples symbol object` row per function. Build the program
// with -rdynamic, or pipe rows without a symbol (`+offset`) through addr2line.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <ucontext.h>
#include <unistd.h>
enum { LIMIT = 1 << 20 };
static uintptr_t *pcs;
static volatile int used;
static void sample(int sig, siginfo_t *info, void *context) {
  (void)sig; (void)info;
  int i = __atomic_fetch_add(&used, 1, __ATOMIC_RELAXED);
  ucontext_t *u = context;
#ifdef __x86_64__
  uintptr_t pc = (uintptr_t)u->uc_mcontext.gregs[REG_RIP];
#else
  uintptr_t pc = (uintptr_t)u->uc_mcontext.pc;
#endif
  if (i < LIMIT) pcs[i] = pc;
}
__attribute__((constructor)) static void start(void) {
  if (!getenv("SAMPLES") || !(pcs = calloc(LIMIT, sizeof *pcs))) return;
  struct sigaction a = {.sa_sigaction = sample, .sa_flags = SA_SIGINFO | SA_RESTART | SA_ONSTACK};
  sigaction(SIGPROF, &a, NULL);
  struct itimerval t = {{0, 1000}, {0, 1000}};
  setitimer(ITIMER_PROF, &t, NULL);
}
__attribute__((destructor)) static void stop(void) {
  if (!pcs) return;
  struct itimerval off = {0};
  setitimer(ITIMER_PROF, &off, NULL);
  FILE *out = fopen(getenv("SAMPLES"), "w");
  if (!out) return;
  int n = used < LIMIT ? used : LIMIT;
  // The vectorized bodies libc picked are not exported; name them by address.
  static const char *const names[] = {"memcpy", "memmove", "memset", "memcmp"};
  uintptr_t bodies[4];
  for (int k = 0; k < 4; ++k) bodies[k] = (uintptr_t)dlsym(RTLD_DEFAULT, names[k]);
  for (int i = 0; i < n; ++i) {
    int k = 0;
    while (k < 4 && pcs[i] - bodies[k] >= 1024) ++k;
    if (k < 4) { fprintf(out, "%s libc\n", names[k]); continue; }
    Dl_info d = {0};
    const char *object = "?";
    if (dladdr((void *)pcs[i], &d) && d.dli_fname) {
      object = strrchr(d.dli_fname, '/');
      object = object ? object + 1 : d.dli_fname;
    }
    if (d.dli_sname) fprintf(out, "%s %s\n", d.dli_sname, object);
    else fprintf(out, "+%#zx %s\n", (size_t)(pcs[i] - (uintptr_t)d.dli_fbase), object);
  }
  fclose(out);
}
