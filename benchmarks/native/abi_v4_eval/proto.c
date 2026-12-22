// Issue #618 prototype: `check` verifies the invariants of one DESIGN,
// `run WORKLOAD MODE N` prints one JSON record. See README.md.
#define _GNU_SOURCE
#include "structures.h"
#include <time.h>
#ifdef SHIKI_PARALLEL
#include <pthread.h>
#endif

static const char *const design_name =
  DESIGN == 1 ? "v3-separate" : DESIGN == 2 ? "v3-inline" : DESIGN == 3 ? "typed80"
  : DESIGN == 4 ? "typed40" : "slots40";

// The direct forms model CLIF with a statically known constructor. They are
// kept out of line so that run.py can also report their machine code size.
// Forms with owned children return a status like construct(): 5 beyond the
// depth limit, refused before any request, or 7. The operands stay owned.
NOINLINE Header *direct_point(int64_t x, int64_t y) {
  Header *h = new_object(&POINT);
  if (!h) return NULL;
  put_word(h, 0, 0, INTEGER, x);
  put_word(h, 1, 8, INTEGER, y);
  seal(h, &POINT, 0, 1);
  return h;
}
NOINLINE int64_t direct_point_sum(const Header *h) {
  return WORD_AT(h, 0, 0) + WORD_AT(h, 1, 8);
}
NOINLINE int direct_leaf(Header *child, Header **out) {
  U deep = child->depth + 1u;
  if (deep > VALUE_DEPTH) return 5;
  Header *h = new_object(&LEAF);
  if (!h) return 7;
  put_ref(h, 0, 0, child);
  seal(h, &LEAF, 0, deep);
  *out = h;
  return 0;
}
NOINLINE int direct_branch(Header *l, Header *r, Header **out) {
  U deep = (l->depth > r->depth ? l->depth : r->depth) + 1u;
  if (deep > VALUE_DEPTH) return 5;
  Header *h = new_object(&BRANCH);
  if (!h) return 7;
  put_ref(h, 0, 0, l);
  put_ref(h, 1, 8, r);
  seal(h, &BRANCH, 1, deep);
  *out = h;
  return 0;
}
NOINLINE Header *direct_mixed(int flag, int64_t n, double x, Slot name) {
  Header *h = new_object(&MIXED);
  if (!h) return NULL;
  int64_t bits;
  memcpy(&bits, &x, 8);
#if TYPED
  *((uint8_t *)h->fields) = (uint8_t)flag;
#else
  put_word(h, 0, 0, BOOLEAN, flag);
#endif
  put_word(h, 1, 8, INTEGER, n);
  put_word(h, 2, 16, FLOAT64, bits);
#if TYPED
  store_field(h, &(const Field){24, F_VIEW, TEXT}, &name);
#else
  ((Slot *)h->fields)[3] = name;
#endif
  seal(h, &MIXED, 0, 1);
  return h;
}

static Slot integer(int64_t x) { return (Slot){.kind = INTEGER, .word = x}; }
static Slot real(double x) {
  Slot v = {.kind = FLOAT64};
  memcpy(&v.word, &x, 8);
  return v;
}

static int64_t word_of(const Slot *v, size_t i) {
  Slot out;
  project(v, i, &out);
  return out.word;
}

static int64_t now(void) {
  struct timespec t;
  clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &t);
  return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
static long status_kib(const char *key) { // Linux only; -1 elsewhere
  FILE *f = fopen("/proc/self/status", "r");
  char line[256];
  long kib = -1;
  while (f && fgets(line, sizeof line, f))
    if (!strncmp(line, key, strlen(key))) kib = strtol(line + strlen(key), NULL, 10);
  if (f) fclose(f);
  return kib;
}

typedef struct {
  int64_t start, build, use, drop;
  uint64_t sum;
} Run;
static void must(int ok) { if (!ok) { fputs("construction failed\n", stderr); exit(3); } }
static void fold(Run *r, int64_t x) { r->sum = r->sum * 31 + (uint64_t)x; }

// 1. Two integers. `regs` stands for the frame and predates the RSS baseline.
static void run_point(Run *r, Slot *regs, size_t n, int direct) {
  r->start = now();
  for (size_t i = 0; i < n; ++i) {
    if (direct) {
      Header *h = direct_point((int64_t)i, (int64_t)(i % 7));
      must(!!h);
      regs[i] = object_slot(h);
    } else {
      Slot args[] = {integer((int64_t)i), integer((int64_t)(i % 7))};
      must(!construct(&POINT, args, 1, 0, &regs[i]));
    }
  }
  r->build = now();
  for (int pass = 0; pass < 5; ++pass) {
    int64_t sum = 0;
    for (size_t i = 0; i < n; ++i)
      sum += direct ? direct_point_sum(regs[i].owner) : word_of(&regs[i], 0) + word_of(&regs[i], 1);
    fold(r, sum);
  }
  r->use = now();
  for (size_t i = 0; i < n; ++i) release(&regs[i]);
  r->drop = now();
}
// The same record as a temporary: one live object, always a warm block.
static void run_churn(Run *r, Slot *regs, size_t n, int direct) {
  int64_t sum = 0;
  r->start = now();
  for (size_t i = 0; i < n; ++i) {
    if (direct) {
      Header *h = direct_point((int64_t)i, 3);
      must(!!h);
      sum += direct_point_sum(h);
      regs[0] = object_slot(h);
    } else {
      Slot args[] = {integer((int64_t)i), integer(3)};
      must(!construct(&POINT, args, 1, 0, &regs[0]));
      sum += word_of(&regs[0], 0) + word_of(&regs[0], 1);
    }
    release(&regs[0]);
  }
  fold(r, sum);
  r->build = r->use = r->drop = now();
}

// 2. The tree of benchmarks/native/fixed_adt/trees.shiki.
static Slot build_tree(int level, int64_t seed) {
  Slot out, args[2];
  if (!level) {
    args[0] = integer(seed);
    args[1] = integer(seed % 7);
    must(!construct(&POINT, args, 1, 0, &out));
    args[0] = out;
    must(!construct(&LEAF, args, 1, 0, &out));
  } else {
    args[0] = build_tree(level - 1, seed * 2);
    args[1] = build_tree(level - 1, seed * 2 + 1);
    must(!construct(&BRANCH, args, 1, 1, &out));
  }
  return out;
}
static int64_t total(Slot v) {
  Slot l, r;
  project(&v, 0, &l);
  if (!v.word) return word_of(&l, 0) % 1000 + word_of(&l, 1);
  project(&v, 1, &r);
  return total(l) + total(r);
}
static Header *build_tree_direct(int level, int64_t seed) {
  Header *h;
  if (!level) {
    Header *p = direct_point(seed, seed % 7);
    must(!!p);
    must(!direct_leaf(p, &h));
  } else {
    Header *l = build_tree_direct(level - 1, seed * 2);
    must(!direct_branch(l, build_tree_direct(level - 1, seed * 2 + 1), &h));
  }
  return h;
}
static int64_t total_direct(const Header *h) {
  if (h->tag) return total_direct(OWNER_AT(h, 0, 0)) + total_direct(OWNER_AT(h, 1, 8));
  const Header *p = OWNER_AT(h, 0, 0);
  return WORD_AT(p, 0, 0) % 1000 + WORD_AT(p, 1, 8);
}
static void run_tree(Run *r, size_t level, int direct) {
  r->start = now();
  Slot t = direct ? object_slot(build_tree_direct((int)level, 1)) : build_tree((int)level, 1);
  r->build = now();
  for (int pass = 0; pass < 3; ++pass) fold(r, direct ? total_direct(t.owner) : total(t));
  fold(r, t.owner->depth);
  r->use = now();
  release(&t);
  r->drop = now();
}
// A chain at the depth limit: only pending links keep the release flat.
static int chain(size_t n, Slot *out) {
  *out = integer(1);
  for (size_t i = 0; i < n; ++i) {
    Slot next;
    int status = construct(&LEAF, out, 1, 0, &next);
    if (status) return status;
    *out = next;
  }
  return 0;
}
static void run_chain(Run *r, size_t rounds) {
  r->start = now();
  for (size_t i = 0; i < rounds; ++i) {
    Slot v;
    must(!chain(VALUE_DEPTH, &v));
    fold(r, v.owner->depth);
    r->build = now();
    release(&v);
  }
  r->use = r->build;
  r->drop = now();
}

// 3. One growing Int array, then overlapping windows that share its owner.
static void run_view(Run *r, Slot *regs, size_t n) {
  r->start = now();
  Header *h = new_buffer(&INTS, 1);
  must(!!h);
  h->depth = 1;
  Slot a = ints_slot(h, 0);
  for (size_t i = 0; i < n; ++i) must(push(&a, (int64_t)(i ^ (i >> 3))));
  r->build = now();
  size_t windows = n / 64;
  for (int pass = 0; pass < 4; ++pass) {
    for (size_t i = 0; i < windows; ++i) regs[i] = window(a, i * 64, i + 1 == windows ? 64 : 96);
    int64_t sum = 0;
    for (size_t i = 0; i < windows; ++i)
      for (size_t j = 0; j < regs[i].u.len; ++j) sum += at(&regs[i], j);
    fold(r, sum);
    for (size_t i = 0; i < windows; ++i) release(&regs[i]);
  }
  r->use = now();
  release(&a);
  r->drop = now();
}

// 4. Text of 0..24 bytes. One in eight outgrows its block.
static void run_text(Run *r, Slot *regs, size_t n) {
  static const char bytes[] = "abcdefghijklmnopqrstuvwxyz0123456789";
  r->start = now();
  for (size_t i = 0; i < n; ++i) {
    Header *h = new_text(bytes, i % 25);
    must(!!h);
    regs[i] = text_slot(h);
    if (i % 8 == 0) must(append(&regs[i], bytes, 26));
  }
  r->build = now();
  for (int pass = 0; pass < 4; ++pass) {
    int64_t sum = 0;
    for (size_t i = 0; i < n; ++i) {
      const unsigned char *p = regs[i].ptr;
      for (size_t j = 0; j < regs[i].u.len; ++j) sum += p[j];
      sum += char_offset(regs[i], regs[i].u.len / 2);
    }
    fold(r, sum);
  }
  r->use = now();
  for (size_t i = 0; i < n; ++i) release(&regs[i]);
  r->drop = now();
}

// 5. Map[Int, Int]: unique growth, lookups, then updates of a shared version.
static void run_map(Run *r, size_t n) {
  r->start = now();
  Table *t = new_table();
  must(!!t);
  Slot map = table_slot(t);
  for (size_t i = 0; i < n; ++i) must(map_put(&map, (int64_t)(i * 7), (int64_t)i));
  r->build = now();
  for (int pass = 0; pass < 3; ++pass) {
    int64_t sum = 0, value = 0;
    for (size_t i = 0; i < n; ++i) if (map_get(map, (int64_t)(i * 5), &value)) sum += value;
    fold(r, sum);
  }
  Slot old = retain(map);
  for (size_t i = 0; i < n / 10; ++i) must(map_put(&map, (int64_t)(i * 70), -1));
  int64_t a = 0, b = 0;
  must(map_get(old, 70, &a) && map_get(map, 70, &b));
  fold(r, a);
  fold(r, b);
  fold(r, (int64_t)map.u.len);
  r->use = now();
  release(&old);
  release(&map);
  r->drop = now();
}

// 6a. Bool + Int + F64 + String, every eight records sharing one text.
static void run_mixed(Run *r, Slot *regs, size_t n, int direct) {
  Slot name = {0};
  r->start = now();
  for (size_t i = 0; i < n; ++i) {
    if (i % 8 == 0) {
      release(&name);
      Header *h = new_text("shared name", 11);
      must(!!h);
      name = text_slot(h);
    }
    double x = (double)i / 2;
    if (direct) {
      Header *h = direct_mixed(i & 1, (int64_t)i, x, retain(name));
      must(!!h);
      regs[i] = object_slot(h);
    } else {
      Slot args[] = {{.kind = BOOLEAN, .word = i & 1}, integer((int64_t)i), real(x), retain(name)};
      must(!construct(&MIXED, args, 1, 0, &regs[i]));
    }
  }
  release(&name);
  r->build = now();
  for (int pass = 0; pass < 4; ++pass) {
    int64_t sum = 0;
    for (size_t i = 0; i < n; ++i) {
      if (direct) {
        const Header *h = regs[i].owner;
        int flag = TYPED ? *(const uint8_t *)h->fields : (int)WORD_AT(h, 0, 0);
#if TYPED
        size_t len = *(const size_t *)((const char *)h->fields + 40);
#else
        size_t len = ((const Slot *)h->fields)[3].u.len;
#endif
        sum += flag + WORD_AT(h, 1, 8) + (WORD_AT(h, 2, 16) >> 40) + (int64_t)len;
      } else {
        Slot name_slot;
        project(&regs[i], 3, &name_slot);
        sum += word_of(&regs[i], 0) + word_of(&regs[i], 1) + (word_of(&regs[i], 2) >> 40) +
               (int64_t)name_slot.u.len;
      }
    }
    fold(r, sum);
  }
  r->use = now();
  for (size_t i = 0; i < n; ++i) release(&regs[i]);
  r->drop = now();
}
// 6b. Capture-free environments, then retain/release traffic on them.
static void run_shared(Run *r, Slot *regs, size_t n) {
  r->start = now();
  for (size_t i = 0; i < n; ++i) must(!construct(&EMPTY, NULL, 1, 0, &regs[i]));
  r->build = now();
  for (int pass = 0; pass < 20; ++pass)
    for (size_t i = 0; i < n; ++i) {
      Slot v = retain(regs[i]);
      fold(r, v.owner->depth);
      release(&v);
    }
  r->use = now();
  for (size_t i = 0; i < n; ++i) release(&regs[i]);
  r->drop = now();
}

static int run(const char *name, const char *mode, size_t n) {
  Run r = {0};
  int direct = !strcmp(mode, "direct");
  size_t held = !strcmp(name, "churn") ? 1 : !strcmp(name, "view") ? n / 64 + 1 : n;
  int uses_regs = strcmp(name, "tree") && strcmp(name, "chain") && strcmp(name, "map");
  Slot *regs = malloc((uses_regs ? held : 1) * sizeof *regs);
  must(!!regs);
  memset(regs, 0, (uses_regs ? held : 1) * sizeof *regs);
  long before = status_kib("VmRSS:");
  if (!strcmp(name, "point")) run_point(&r, regs, n, direct);
  else if (!strcmp(name, "churn")) run_churn(&r, regs, n, direct);
  else if (!strcmp(name, "tree")) run_tree(&r, n, direct);
  else if (!strcmp(name, "chain")) run_chain(&r, n);
  else if (!strcmp(name, "view")) run_view(&r, regs, n);
  else if (!strcmp(name, "text")) run_text(&r, regs, n);
  else if (!strcmp(name, "map")) run_map(&r, n);
  else if (!strcmp(name, "mixed")) run_mixed(&r, regs, n, direct);
  else if (!strcmp(name, "shared")) run_shared(&r, regs, n);
  else return 2;
  long peak = status_kib("VmHWM:");
  printf("{\"design\":\"%s\",\"workload\":\"%s\",\"mode\":\"%s\",\"n\":%zu,\"sum\":\"%016llx\","
         "\"buildNs\":%lld,\"useNs\":%lld,\"dropNs\":%lld,\"rssBaseKiB\":%ld,\"rssPeakKiB\":%ld",
         design_name, name, mode, n, (unsigned long long)r.sum, (long long)(r.build - r.start),
         (long long)(r.use - r.build), (long long)(r.drop - r.use), before, peak);
#ifdef COUNT
#define OUT(field) printf(",\"" #field "\":%zu", stats.field)
  OUT(objects); OUT(requests); OUT(frees); OUT(requested); OUT(copied); OUT(written);
  OUT(retains); OUT(releases); OUT(live); OUT(peak); OUT(peak_usable);
  if (stats.live || stats.live_usable) return 4; // every object was released
#endif
  puts("}");
  free(regs);
  return 0;
}

#ifdef COUNT
#include "checks.h"
#endif

int main(int argc, char **argv) {
#ifdef COUNT
  if (argc == 2 && !strcmp(argv[1], "check")) return check();
#endif
  if (argc != 5 || strcmp(argv[1], "run")) {
    fprintf(stderr, "usage: %s check | run WORKLOAD dyn|direct N\n", argv[0]);
    return 2;
  }
  return run(argv[2], argv[3], strtoull(argv[4], NULL, 10));
}
