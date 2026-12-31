// #617: storage of dead unique records and variants. Run under ASan, UBSan
// and, with SHIKI_PARALLEL, TSan as well. Encodings as in emit/slots.rs.
// Generated programs build the runtime with NDEBUG, so the checks here do not
// use assert: both kinds of build run every one of them.
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
#define THREADED
#include <pthread.h>
#endif
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../c/shiki_rt.h"
#include "../c/memory.c"
#include "../c/utf8.c"
#include "../c/math.c"
#include "../c/numbers.c"
#include "../c/io.c"
typedef struct { U code; const char *upper, *lower; } CaseMapping;
#include "case.inc"
#include "../c/values.c"
#include "../c/maps.c"
#include "../c/dense.c"
#include "../c/collections.c"

#define CHECK(x) ((x) ? (void)0 : failed(#x, __LINE__))
static void failed(const char *what, int line) {
  fprintf(stderr, "reuse.c:%d: %s\n", line, what);
  abort();
}
static U last_trap;
U shiki_rt_trap(Context *ctx, const Trap *t) {
  (void)ctx;
  last_trap = t->code;
  return 1;
}
static Context ctx;
static Frame *root(Counts *counts, int64_t slots) {
  Site params = {.imm = slots};
  Frame *f = shiki_rt_frame(&ctx, NULL, NULL, counts, &params);
  CHECK(f);
  return f;
}
// Descriptors point into Sites, so all of them live until the end of main.
static Site *sites[512];
static size_t site_count;
static Site *site(U dst, int64_t imm, U n, const U *ids, const void *tail, size_t bytes) {
  Site *s = calloc(1, sizeof(Site) + n * sizeof(U) + bytes + 1);
  CHECK(s && site_count < sizeof sites / sizeof *sites);
  sites[site_count++] = s;
  s->dst = dst;
  s->n = n;
  s->imm = imm;
  for (U i = 0; i < n; ++i) s->ids[i] = ids[i];
  if (bytes) memcpy(s->ids + n, tail, bytes);
  return s;
}
static void text(Frame *f, U dst, const char *bytes) {
  CHECK(!shiki_rt_value(&ctx, f, site(dst, (int64_t)strlen(bytes), 0, NULL, bytes, strlen(bytes)), TEXT));
}
static U make(Frame *f, U dst, U n, const U *ids, U tag) {
  return shiki_rt_value(&ctx, f, site(dst, tag, n, ids, "N", 1), VARIANT);
}
// Move every operand and take the token in slot `token`.
static U rebuild(Frame *f, U dst, U n, const U *ids, U tag, U token) {
  unsigned char tail[16] = {0};
  size_t mask = ((size_t)n + 3) & ~(size_t)3;
  for (U i = 0; i < n; ++i) {
    int last = 1;
    for (U j = i + 1; j < n; ++j) last &= ids[j] != ids[i];
    tail[i] = (unsigned char)last;
  }
  memcpy(tail + mask, &token, sizeof token);
  tail[mask + 4] = 'M';
  return shiki_rt_value(&ctx, f, site(dst, tag, n, ids, tail, mask + 5), VARIANT | 128 | 512);
}
// Switch edge: project `n` fields of slot v into dst... and acquire v.
static void open_node(Frame *f, U v, U n, const U *dst) {
  U ids[16];
  U k = 0;
  for (U i = 0; i < n; ++i) ids[k++] = v;
  for (U i = 0; i < n; ++i) ids[k++] = dst[i];
  ids[k++] = v;
  ids[k++] = n;
  ids[k++] = 1;
  unsigned char moves[8] = {0};
  CHECK(!shiki_rt_edge(f, site(0x80000000u | n, n, k, ids, moves, n)));
}
static void balanced(const Counts *c) {
  CHECK(c->alloc_count == c->free_count);
  CHECK(c->alloc_count + c->retain_count == c->release_count);
  CHECK(c->reuse_candidate_count == c->reuse_hit_count + c->reuse_shared_count +
         c->reuse_incompatible_count + c->reuse_abandoned_count);
}
static void finish(Frame *f) { shiki_rt_finish(f, NULL, NULL, NULL, UINT32_MAX, 0); }

// Slots 0-1 children, 2 node, 3-4 projections, 5 result.
static const U kids[] = {0, 1}, parts[] = {3, 4}, twice[] = {3, 3}, one[] = {3};

static Frame *node(Counts *c) {
  Frame *f = root(c, 12);
  text(f, 0, "left");
  text(f, 1, "right");
  CHECK(!make(f, 2, 2, kids, 7));
  return f;
}

// Sparse projection indices follow the move bytes at an unaligned address.
// Overwrite the selector and swap two other owners on the same edge.
static void sparse_edge(void) {
  for (U n = 1; n <= 3; n += 2) {
    Counts c = {0};
    Frame *f = node(&c);
    Header *left = f->slots[0].owner, *right = f->slots[1].owner;
    U single[] = {2, 2, 2}, swap[] = {2, 0, 1, 2, 1, 0, 2};
    unsigned char tail[3 + sizeof(U)] = {4, 1, 1};
    U field = 1;
    memcpy(tail + n, &field, sizeof field);
    size_t before = c.retain_count;
    CHECK(!shiki_rt_edge(f, site(1, n, 2 * n + 1, n == 1 ? single : swap,
                                 tail, n + sizeof field)));
    CHECK(c.retain_count == before + 1 && f->slots[2].owner == right);
    CHECK(f->slots[0].owner == (n == 1 ? left : right));
    CHECK(f->slots[1].owner == (n == 1 ? right : left));
    finish(f);
    balanced(&c);
  }
}

static void unique_node(void) {
  Counts c = {0};
  Frame *f = node(&c);
  Header *h = f->slots[2].owner;
  size_t retains = c.retain_count;
  open_node(f, 2, 2, parts);
  CHECK(f->slots[2].kind == SPENT && f->slots[2].owner == h && !h->len);
  CHECK(!h->fields[0].owner && !h->fields[1].owner);
  CHECK(c.retain_count == retains && f->slots[3].owner->strong == 2);
  size_t requests = c.calloc_count + c.malloc_count;
  CHECK(!rebuild(f, 5, 2, parts, 9, 2));
  Slot v = f->slots[5];
  CHECK(v.owner == h && c.calloc_count + c.malloc_count == requests && !f->slots[2].owner);
  CHECK(h->strong == 1 && h->tag == 9 && h->len == 2 && h->depth == 1);
  CHECK(h->layout == PAYLOAD_INLINE && h->len == 2 && description(h)->stride == sizeof(Slot));
  CHECK(!strcmp(display_name(h), "M") && v.ptr == h->fields && v.u.len == 2);
  CHECK(!f->slots[3].owner && !f->slots[4].owner);
  CHECK(h->fields[0].owner == f->slots[0].owner && c.reuse_hit_count == 1);
  finish(f);
  balanced(&c);
}

// The old node stays readable, and the new one has its own storage.
static void shared_node(void) {
  Counts c = {0};
  Frame *f = node(&c);
  f->slots[6] = retain(f, f->slots[2]);
  Header *h = f->slots[2].owner;
  open_node(f, 2, 2, parts);
  CHECK(!f->slots[2].owner && h->strong == 1 && h->len == 2 && h->tag == 7);
  CHECK(!rebuild(f, 5, 2, parts, 9, 2));
  CHECK(f->slots[5].owner != h && h->fields[1].owner == f->slots[1].owner);
  CHECK(c.reuse_shared_count == 1 && !c.reuse_hit_count);
  finish(f);
  balanced(&c);
}

// A borrowed slot and another physical size are not candidates for storage.
static void incompatible(void) {
  Counts c = {0};
  Frame *f = node(&c);
  Slot v = f->slots[2];
  v.borrowed = 1;
  CHECK(!claim(f, &v, 2) && !claim(f, &f->slots[2], 3) && !claim(f, &f->slots[0], 2));
  CHECK(claim(f, &f->slots[2], 2));
  // Growable, map and pair storage has the right count but another block.
  Header *h = allocate(f, 1, sizeof(Slot));
  h->len = 1;
  f->slots[6] = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields, .u.len = 1};
  CHECK(!claim(f, &f->slots[6], 1));
  Hamt *hamt = new_node(f, 1);
  hamt->h.len = 1;
  hamt->slots[0] = (Slot){0};
  f->slots[7] = (Slot){.kind = VARIANT, .owner = &hamt->h};
  CHECK(!claim(f, &f->slots[7], 1));
  h = allocate_pair(f);
  h->desc->storage = complex_lanes;
  f->slots[8] = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = 2};
  CHECK(!claim(f, &f->slots[8], 1) && !claim(f, &f->slots[8], 0));
  CHECK(c.reuse_incompatible_count == 7);
  c.reuse_candidate_count = c.reuse_incompatible_count = 0;
  finish(f);
  balanced(&c);
}

// A token of another size, which only a broken plan can offer, is freed and
// the constructor allocates. This must hold without the runtime's asserts.
static void mismatched_token(void) {
  static const U fields[] = {0, 1, 0, 1};
  for (U from = 0; from <= 4; ++from)
    for (U to = 0; to <= 4; ++to) {
      Counts c = {0};
      Frame *f = node(&c);
      CHECK(!make(f, 6, from, fields, 3));
      detach(f, &f->slots[6], from);
      Header *old = f->slots[6].owner;
      CHECK(f->slots[6].kind == SPENT && old->tag == from);
      CHECK(!rebuild(f, 5, to, fields, 4, 6));
      Header *h = f->slots[5].owner;
      CHECK(h->len == to && h->len == to && h->strong == 1);
      CHECK(h->fields == ((FixedObject *)h)->slots && !f->slots[6].owner);
      CHECK(c.reuse_hit_count == (from == to) && c.reuse_abandoned_count == (from != to));
      if (from == to) CHECK(h == old);
      finish(f);
      balanced(&c);
    }
  // A slot that holds a live owner instead of a token keeps it.
  Counts c = {0};
  Frame *f = node(&c);
  f->slots[6] = retain(f, f->slots[2]);
  CHECK(!rebuild(f, 5, 2, kids, 4, 6));
  CHECK(f->slots[5].owner != f->slots[2].owner && f->slots[2].owner->strong == 2);
  CHECK(f->slots[6].owner == f->slots[2].owner && f->slots[2].owner->len == 2);
  CHECK(f->slots[2].owner->tag == 7 && !c.reuse_hit_count && !c.reuse_abandoned_count);
  finish(f);
  balanced(&c);
  // An edge whose token size differs from its payload keeps no storage.
  c = (Counts){0};
  f = node(&c);
  U ids[] = {2, 2, 3, 4, 2, 3, 1};
  CHECK(!shiki_rt_edge(f, site(0x80000002u, 2, 7, ids, "\0\0", 2)));
  CHECK(!f->slots[2].owner && c.reuse_incompatible_count == 1);
  CHECK(f->slots[3].owner == f->slots[0].owner && f->slots[4].owner == f->slots[1].owner);
  finish(f);
  balanced(&c);
}

// Node(x, x), from a node whose own children are one object.
static void duplicates(void) {
  Counts c = {0};
  Frame *f = node(&c);
  static const U same[] = {0, 0};
  CHECK(!make(f, 6, 2, same, 1));
  open_node(f, 6, 2, parts);
  release(f, &f->slots[4]);
  CHECK(!rebuild(f, 5, 2, twice, 2, 6));
  Header *h = f->slots[5].owner, *x = f->slots[0].owner;
  CHECK(h->fields[0].owner == x && h->fields[1].owner == x);
  CHECK(x->strong == 4 && c.reuse_hit_count == 1); // slot 0, node 2, twice here
  finish(f);
  balanced(&c);
}

// The token is still whole after the constructor's depth check fails. Frame
// teardown frees it, as do an edge and a second acquire of an empty slot.
static void failures(void) {
  Counts c = {0};
  Frame *f = node(&c);
  Header *h = f->slots[2].owner;
  open_node(f, 2, 2, parts);
  f->slots[1].owner->depth = SHIKI_VALUE_DEPTH;
  last_trap = 0;
  CHECK(rebuild(f, 5, 2, parts, 9, 2) && last_trap == 4);
  CHECK(f->slots[2].kind == SPENT && f->slots[2].owner == h && h->strong == 1);
  CHECK(f->slots[3].owner && f->slots[4].owner && !f->slots[5].owner);
  f->slots[1].owner->depth = 0;
  finish(f);
  CHECK(c.reuse_abandoned_count == 1);
  balanced(&c);

  c = (Counts){0};
  f = node(&c);
  open_node(f, 2, 2, parts);
  static const U dead[] = {2};
  CHECK(!shiki_rt_edge(f, site(0, 0, 1, dead, NULL, 0)));
  CHECK(!f->slots[2].owner && c.reuse_abandoned_count == 1);
  // An empty token allocates, and dropping it again does nothing.
  CHECK(!shiki_rt_edge(f, site(0, 0, 1, dead, NULL, 0)));
  CHECK(!rebuild(f, 5, 1, one, 3, 2) && f->slots[5].owner->len == 1);
  finish(f);
  balanced(&c);
}

// Outer node first: only then is its projected child unique.
static void nested_edge(void) {
  Counts c = {0};
  Frame *f = node(&c);
  static const U inner[] = {2, 1}, outer[] = {6};
  CHECK(!make(f, 6, 2, inner, 1));
  release(f, &f->slots[2]);
  CHECK(!shiki_rt_value(&ctx, f, site(7, 0, 1, outer, NULL, 0), 11));
  U ids[] = {7, 7, 3, 4, 6, 2, 7, 2, 2};
  CHECK(!shiki_rt_edge(f, site(0x80000002u, 2, 9, ids, "\0\0", 2)));
  CHECK(f->slots[6].kind == SPENT && f->slots[7].kind == SPENT);
  CHECK(!c.reuse_shared_count && f->slots[3].owner == f->slots[0].owner);
  CHECK(!rebuild(f, 5, 2, parts, 1, 7));
  finish(f);
  CHECK(c.reuse_hit_count == 1 && c.reuse_abandoned_count == 1);
  balanced(&c);
}

// Last field read, by the runtime (11) and by inline code (259).
static void field_reads(void) {
  Counts c = {0};
  Frame *f = node(&c);
  U n = 2, id[] = {2};
  unsigned char tail[8] = {1};
  memcpy(tail + 4, &n, 4);
  CHECK(!shiki_rt_value(&ctx, f, site(3, 1, 1, id, tail, 8), 11 | 128 | 512));
  CHECK(f->slots[3].owner == f->slots[1].owner && f->slots[2].kind == SPENT);
  CHECK(f->slots[0].owner->strong == 1 && f->slots[1].owner->strong == 2);
  CHECK(!rebuild(f, 5, 2, twice, 1, 2));
  id[0] = 5;
  CHECK(!shiki_rt_value(&ctx, f, site(0, 2, 1, id, NULL, 0), 259));
  CHECK(f->slots[5].kind == SPENT && f->slots[1].owner->strong == 1);
  finish(f);
  CHECK(c.reuse_hit_count == 1 && c.reuse_abandoned_count == 1);
  balanced(&c);
}

// A long chain is rebuilt with one live block and without recursion.
static void deep_chain(void) {
  Counts c = {0};
  Frame *f = root(&c, 12);
  static const U link[] = {0};
  static const U step[] = {1};
  Site *grow = site(1, 0, 1, link, "\1\0\0\0N", 5);
  CHECK(!make(f, 0, 0, NULL, 0));
  for (int i = 0; i < 50000; ++i) {
    CHECK(!shiki_rt_value(&ctx, f, grow, VARIANT | 128));
    f->slots[0] = take(&f->slots[1]);
  }
  size_t allocs = c.alloc_count;
  size_t mark = site_count;
  for (int i = 0; i < 1000; ++i) {
    open_node(f, 0, 1, step);
    CHECK(!rebuild(f, 2, 1, step, 1, 0));
    f->slots[0] = take(&f->slots[2]);
    // The rebuilt header names the last Site: keep it, drop the others.
    f->slots[0].owner->desc->name = "N";
    while (site_count > mark) free(sites[--site_count]);
  }
  CHECK(c.alloc_count == allocs && c.reuse_hit_count == 1000);
  finish(f);
  balanced(&c);
}

// Threads drop shared references and rebuild. Exactly one of them can see
// the node as unique, after every other has stopped reading it.
#define THREADS 4
typedef struct {
  Frame *f;
  Counts c;
  size_t text;
#ifdef THREADED
  pthread_t id;
#endif
} Job;
static Site *edge_site, *build_site;
static void *drop_and_rebuild(void *arg) {
  Job *j = arg;
  Frame *f = j->f;
  j->text = project(f->slots[2], 1).u.len;
  shiki_rt_edge(f, edge_site);
  Context local = {0};
  if (shiki_rt_value(&local, f, build_site, VARIANT | 128 | 512)) abort();
  return NULL;
}
static void contended(void) {
  U ids[] = {2, 2, 3, 4, 2, 2, 1};
  edge_site = site(0x80000002u, 2, 7, ids, "\0\0", 2);
  unsigned char tail[9] = {1, 1};
  U token = 2;
  memcpy(tail + 4, &token, 4);
  build_site = site(5, 1, 2, parts, tail, 9);
  size_t hits = 0;
  size_t mark = site_count;
  for (int round = 0; round < 200; ++round) {
    Counts c = {0};
    Frame *f = node(&c);
    Job jobs[THREADS] = {{0}};
    for (int i = 0; i < THREADS; ++i) {
      jobs[i].f = root(&jobs[i].c, 12);
      jobs[i].f->slots[2] = retain(f, f->slots[2]);
    }
    release(f, &f->slots[2]);
#ifdef THREADED
    start_workers();
    for (int i = 0; i < THREADS; ++i)
      CHECK(!pthread_create(&jobs[i].id, NULL, drop_and_rebuild, &jobs[i]));
    for (int i = 0; i < THREADS; ++i) pthread_join(jobs[i].id, NULL);
#else
    for (int i = 0; i < THREADS; ++i) drop_and_rebuild(&jobs[i]);
#endif
    Counts total = {0};
    for (int i = 0; i < THREADS; ++i) {
      CHECK(jobs[i].text == 5 && jobs[i].f->slots[5].owner->strong == 1);
      for (int k = 0; k < i; ++k)
        CHECK(jobs[i].f->slots[5].owner != jobs[k].f->slots[5].owner);
    }
    for (int i = 0; i < THREADS; ++i) {
      finish(jobs[i].f);
      merge_counts(&total, &jobs[i].c);
    }
    CHECK(total.reuse_hit_count <= 1);
    hits += total.reuse_hit_count;
    finish(f);
    merge_counts(&total, &c);
    balanced(&total);
    while (site_count > mark) free(sites[--site_count]);
  }
#ifdef SHIKI_PARALLEL
  CHECK(hits <= 200);
#else
  CHECK(hits == 200);
#endif
}

int main(void) {
  sparse_edge();
  unique_node();
  shared_node();
  incompatible();
  mismatched_token();
  duplicates();
  failures();
  nested_edge();
  field_reads();
  deep_chain();
  contended();
  while (site_count) free(sites[--site_count]);
  return 0;
}
