// Invariants of the selected DESIGN. Built with -DCOUNT, also under ASan and
// UBSan (crates/shiki-rt/tests/abi_v4_eval.rs), so assert stays enabled.
#ifdef NDEBUG
#error "the checks need assert"
#endif
#include <limits.h>
#include <pthread.h>

static void clean_at(int line) {
  if (stats.live || stats.live_usable)
    fprintf(stderr, "checks.h:%d: %zu B live, %zu B usable\n", line, stats.live, stats.live_usable);
  assert(!stats.live && !stats.live_usable && stats.frees <= stats.requests);
  assert(fail_at == SIZE_MAX);
  stats = (Stats){0};
  memset(resource_drops, 0, sizeof resource_drops);
}
#define clean() clean_at(__LINE__)
static Slot must_construct(const Desc *d, Slot *args, U tag) {
  Slot out;
  assert(!construct(d, args, 1, tag, &out));
  assert((uintptr_t)out.owner->fields % d->align == 0);
  // Two blocks may happen to be adjacent, so DESIGN 1 is checked by its layout
  // word here and by the number of requests in layouts().
#if DESIGN == 1
  assert(out.owner->layout == PAYLOAD_SEPARATE);
#else
  assert((uintptr_t)out.owner->fields - (uintptr_t)out.owner == fixed_base(d));
#endif
  return out;
}

// A host resource: its release is visible in resource_drops.
static const Desc HANDLE = {.name = "<FileReader>", .size = 8, .align = 8, .kind = RECORD,
                            .layout = PAYLOAD_INLINE, .finalize = 1, .nfields = 1,
                            .fields = point_fields};

// Header words overlap in the 40 B form without losing a value.
static void layouts(void) {
#if COMPACT
  assert(offsetof(Header, rc) == 0 && offsetof(Header, descriptor) == 8);
  assert(offsetof(Header, tag) == 16 && offsetof(Header, len) == 24);
  assert(offsetof(Header, fields) == 32 && sizeof(Growable) == 16);
#endif
  static const struct { const Desc *d; size_t bytes[5]; } rows[] = {
    // separate (both blocks), inline, typed80, typed40, slots40
    {&EMPTY, {128, 80, 80, 40, 40}},
    {&LEAF, {128, 128, 88, 48, 88}},
    {&POINT, {176, 176, 96, 56, 136}},
    {&BRANCH, {176, 176, 96, 56, 136}},
    {&MIXED, {272, 272, 128, 88, 232}},
  };
  for (size_t i = 0; i < COUNT_OF(rows); ++i) {
    Header *h = new_object(rows[i].d);
    assert(h && stats.live == rows[i].bytes[DESIGN - 1]);
    assert(stats.requests == (DESIGN == 1 ? 2u : 1u) && stats.live_usable >= stats.live);
    Slot v = {.owner = h};
    release(&v);
    clean();
  }
  // Natural alignment of every field and of the whole payload.
  for (size_t i = 0; i < COUNT_OF(mixed_fields); ++i)
    assert(mixed_fields[i].offset % (mixed_fields[i].code == F_BOOL ? 1 : 8) == 0);
  assert(sizeof(Node) == (COMPACT ? 56 : 96));
}

// A 16-byte aligned payload pads the 40 B header to 48, never misaligns.
static void over_aligned(void) {
#if TYPED // Slots never need more than 8
  static const Desc wide = {.name = "V128", .size = 32, .align = 16, .kind = RECORD,
                            .layout = PAYLOAD_INLINE, .nfields = 2, .fields = point_fields};
  Slot args[] = {integer(1), integer(2)};
  Slot v = must_construct(&wide, args, 0);
  assert(fixed_base(&wide) == (COMPACT ? 48u : 80u));
  assert(word_of(&v, 0) == 1 && word_of(&v, 1) == 2);
  release(&v);
  clean();
#endif
}

static void empty_payload(void) {
  Slot v = must_construct(&EMPTY, NULL, 0), w = retain(v);
  assert(v.owner->depth == 1 && v.u.len == 0);
  release(&v);
  assert(stats.live);
  release(&w);
  clean();
}

// All bit patterns survive the packed form, including interior views.
static void mixed_alignment(void) {
  static const int64_t bits[] = {0, INT64_MIN, INT64_C(0x7ff8000000000001), -1, INT64_MIN + 1};
  for (size_t i = 0; i < COUNT_OF(bits); ++i) {
    Header *h = new_text("0123456789 a longer text", i % 2 ? 24 : 5);
    assert(h);
    Slot name = text_slot(h);
    name.ptr = (const char *)name.ptr + 2; // a sub-view, as Octets.slice makes
    name.u.len -= 3;
    Slot args[] = {{.kind = BOOLEAN, .word = i & 1}, integer(~bits[i]),
                   {.kind = FLOAT64, .word = bits[i]}, name};
    Slot v = must_construct(&MIXED, args, 0), out;
    assert(!args[3].owner && v.owner->depth == 1);
    project(&v, 0, &out);
    assert(out.kind == BOOLEAN && out.word == (int64_t)(i & 1) && !out.owner);
    project(&v, 1, &out);
    assert(out.kind == INTEGER && out.word == ~bits[i]);
    project(&v, 2, &out);
    assert(out.kind == FLOAT64 && out.word == bits[i]);
    project(&v, 3, &out);
    assert(out.kind == TEXT && out.owner == h && out.ptr == name.ptr && out.u.len == name.u.len);
    assert(!memcmp(out.ptr, "234", out.u.len < 3 ? out.u.len : 3));
    out = retain(out); // outlives the record
    release(&v);
    assert(RC(h) == 1);
    release(&out);
    clean();
  }
  // The direct constructor and the dynamic reader agree on every byte.
  Slot name = text_slot(new_text("n", 1));
  Slot v = object_slot(direct_mixed(1, -5, -0.0, name)), out;
  assert(word_of(&v, 0) == 1 && word_of(&v, 1) == -5 && word_of(&v, 2) == INT64_MIN);
  project(&v, 3, &out);
  assert(out.owner == name.owner && out.u.len == 1);
  release(&v);
  clean();
}

// Null is a legal owner field (niche None).
static void null_owner(void) {
  Slot args[] = {{.kind = RECORD}, {.kind = RECORD}};
  Slot v = must_construct(&BRANCH, args, 1), out;
  project(&v, 1, &out);
  assert(!out.owner && v.owner->depth == 1);
  release(&v);
  clean();
}

// Run the release of a full-depth value on a stack that recursion exceeds.
static void *deep_release(void *arg) {
  Slot *v = arg;
  release(v);
  return NULL;
}
static void depth_limit(void) {
  Slot v, over;
  assert(!chain(VALUE_DEPTH, &v));
  assert(v.owner->depth == VALUE_DEPTH && stats.objects == VALUE_DEPTH);
  // One level more is refused before any request. The operand survives.
  size_t before = stats.requests;
  assert(construct(&LEAF, &v, 1, 0, &over) == 5);
  assert(stats.requests == before && v.owner && RC(v.owner) == 1);
  // So do the direct constructors, on either side of a branch.
  Slot id[] = {integer(1)};
  Slot low = must_construct(&HANDLE, id, 0);
  Header *none = NULL;
  before = stats.requests;
  assert(direct_leaf(v.owner, &none) == 5 && direct_branch(v.owner, low.owner, &none) == 5);
  assert(direct_branch(low.owner, v.owner, &none) == 5 && !none && stats.requests == before);
  assert(RC(v.owner) == 1 && RC(low.owner) == 1);
  // At exactly the limit both still succeed.
  Slot under;
  project(&v, 0, &under);
  assert(under.owner->depth == VALUE_DEPTH - 1);
  under = retain(under);
  Header *leaf, *branch;
  assert(!direct_leaf(retain(under).owner, &leaf) && leaf->depth == VALUE_DEPTH);
  assert(!direct_branch(under.owner, low.owner, &branch) && branch->depth == VALUE_DEPTH);
  Slot top[] = {object_slot(leaf), object_slot(branch)};
  release(&top[0]);
  release(&top[1]);
  assert(stats.drops == 1);
  size_t released = stats.releases;
  pthread_attr_t attr;
  pthread_t thread;
  size_t stack = 256 * 1024 > PTHREAD_STACK_MIN ? 256 * 1024 : PTHREAD_STACK_MIN;
  assert(!pthread_attr_init(&attr) && !pthread_attr_setstacksize(&attr, stack));
  assert(!pthread_create(&thread, &attr, deep_release, &v) && !pthread_join(thread, NULL));
  pthread_attr_destroy(&attr);
  assert(stats.releases - released == VALUE_DEPTH);
  clean();
}

static void shared_children(void) {
  Slot args[] = {integer(1), integer(2)};
  Slot point = must_construct(&POINT, args, 0);
  Slot twice[] = {retain(point), retain(point)};
  Slot pair = must_construct(&BRANCH, twice, 1);
  assert(RC(point.owner) == 3 && pair.owner->depth == 2);
  release(&pair);
  assert(RC(point.owner) == 1 && word_of(&point, 1) == 2);
  Slot borrowed = point;
  borrowed.borrowed = 1;
  release(&borrowed); // a borrow never touches the count
  assert(RC(point.owner) == 1);
  // Operands that stay live are retained, not taken.
  Slot kept[] = {point, point}, both;
  assert(!construct(&BRANCH, kept, 0, 1, &both));
  assert(RC(point.owner) == 3 && kept[0].owner == point.owner);
  release(&both);
  assert(RC(point.owner) == 1);
  release(&point);
  clean();
}

// The last alias closes a resource once.
static void resources(void) {
  Slot id[] = {integer(1)};
  Slot a = must_construct(&HANDLE, id, 0);
  id[0] = integer(2);
  Slot b = must_construct(&HANDLE, id, 0);
  Slot both[] = {a, retain(b)};
  Slot box = must_construct(&BRANCH, both, 1), alias = retain(box);
  release(&box);
  assert(!resource_drops[1] && !resource_drops[2]);
  release(&alias);
  assert(resource_drops[1] == 1 && !resource_drops[2]);
  release(&b);
  assert(resource_drops[2] == 1 && stats.drops == 2);
  clean();
  // Elements of one node close from the first one, like fields.
  Node *n = new_node(&BRANCH_NODE, 2);
  assert(n);
  for (int i = 0; i < 2; ++i) {
    id[0] = integer(5 + i);
    *link_at(n, (size_t)i) = must_construct(&HANDLE, id, 0).owner;
  }
  n->h.len = 2;
  Header *link = &n->h;
  drop_node(&link);
  assert(stats.drops == 2 && drop_order[0] == 5 && drop_order[1] == 6);
  clean();
}

// A record wider than one 64-word bitmap group, closed from the first field.
static void wide_record(void) {
  enum { N = 70 };
  static Field fields[N];
  static uint64_t more[1];
  for (U i = 0; i < N; ++i) fields[i] = (Field){(uint16_t)(8 * i), F_REF, RECORD};
  more[0] = (UINT64_C(1) << (N - 64)) - 1;
  const Desc wide = {.name = "Wide", .size = 8 * N, .align = 8, .kind = RECORD,
                     .layout = PAYLOAD_INLINE, .nfields = N, .refs = UINT64_MAX,
                     .more = more, .fields = fields};
  Slot args[N];
  for (U i = 0; i < N; ++i) {
    Slot id[] = {integer(i % 64)};
    args[i] = must_construct(&HANDLE, id, 0);
  }
  Slot v = must_construct(&wide, args, 0), out;
  project(&v, N - 1, &out);
  assert(word_of(&out, 0) == (N - 1) % 64);
  release(&v);
  assert(stats.drops == N);
  for (U i = 0; i < N; ++i) assert(drop_order[i] == i % 64);
  clean();
}

static void failures(void) {
  // Every request of a two-field construction, with the operands intact.
  for (size_t k = 0; k < (DESIGN == 1 ? 2u : 1u); ++k) {
    Header *t = new_text("owned", 5);
    assert(t);
    Slot args[] = {{.kind = BOOLEAN}, integer(1), real(1), text_slot(t)}, out;
    fail_at = request_seen + k;
    assert(construct(&MIXED, args, 1, 0, &out) == 7);
    fail_at = SIZE_MAX;
    assert(args[3].owner == t && RC(t) == 1);
    release(&args[3]);
    clean();
  }
  // Reserved but unpublished fields are never read by release.
  Header *h = new_object(&BRANCH);
  assert(h && !h->len);
  memset(h->fields, 0xa5, fixed_payload(&BRANCH));
  Slot v = {.owner = h};
  release(&v);
  clean();
}

// Growth in place, by realloc or out of the inline block, and by copying a
// shared value: a failure of any request leaves the old value intact.
static void growth_failures(void) {
  for (int text = 0; text < 2; ++text)
    for (int shared = 0; shared < 2; ++shared)
      for (size_t k = 0;; ++k) {
        Slot v = text ? text_slot(new_text("abc", 3)) : ints_slot(new_buffer(&INTS, 1), 0), old = {0};
        if (!text) assert(push(&v, 7));
        if (shared) old = retain(v);
        fail_at = request_seen + k;
        int done = 1;
        size_t n = v.u.len;
        for (int i = 0; done && i < 60; ++i) {
          done = text ? append(&v, "z", 1) : push(&v, i);
          n += (size_t)done;
        }
        int finished = request_seen <= fail_at;
        fail_at = SIZE_MAX;
        assert(done == finished && v.u.len == n && v.ptr == v.owner->fields);
        if (text) assert(!memcmp(v.ptr, "abc", 3) && (n == 3 || ((const char *)v.ptr)[n - 1] == 'z'));
        else assert(at(&v, 0) == 7 && (n == 1 || at(&v, n - 1) == (int64_t)n - 2));
        if (shared) assert(old.u.len == (text ? 3 : 1) && old.ptr == old.owner->fields);
        release(&v);
        release(&old);
        clean();
        if (finished) { assert(k >= 2); break; } // at least two growths each
      }
}

static void views(void) {
  Slot a = ints_slot(new_buffer(&INTS, 1), 0);
  a.owner->depth = 1;
  size_t moved = 0;
  uintptr_t last = (uintptr_t)a.ptr; // realloc may free what it pointed to
  for (int i = 0; i < 1000; ++i) {
    assert(push(&a, i));
    moved += (uintptr_t)a.ptr != last;
    last = (uintptr_t)a.ptr;
    assert(buffer_capacity(a.owner) >= a.u.len && lane_width(a.owner) == 8);
    assert(a.ptr == a.owner->fields && (uintptr_t)a.ptr % 8 == 0);
  }
  assert(moved < 20 && stats.objects == 1 && stats.written == 8000 && !stats.copied);
  Slot w = window(a, 500, 100), inner = window(w, 50, 10), none = window(a, 1000, 0);
  assert(RC(a.owner) == 4 && at(&w, 0) == 500 && at(&inner, 9) == 559 && !none.u.len);
  // A shared array is never grown in place: the windows stay valid.
  Header *before = a.owner;
  assert(push(&a, -1) && a.owner != before && at(&a, 1000) == -1);
  release(&a);
  release(&none);
  release(&w);
  assert(at(&inner, 0) == 550 && RC(before) == 1);
  // Unique, but not the start of the owner: still a copy, which frees the old
  // owner. Its address must not be used again, so count instead.
  size_t objects = stats.objects, frees = stats.frees, copied = stats.copied;
  assert(push(&inner, 7) && inner.u.len == 11 && at(&inner, 0) == 550 && at(&inner, 10) == 7);
  assert(stats.objects == objects + 1 && stats.frees == frees + 2 && stats.copied == copied + 80);
  assert(inner.ptr == inner.owner->fields && RC(inner.owner) == 1);
  release(&inner);
  clean();
}

static void texts(void) {
  for (size_t n = 0; n <= 30; ++n) {
    Slot t = text_slot(new_text("0123456789abcdefghijklmnopqrst", n));
    assert(t.u.len == n && t.owner->layout == (n > 24 ? PAYLOAD_SEPARATE : PAYLOAD_INLINE));
    assert(!t.owner->depth && buffer_capacity(t.owner) == (n > 24 ? n : 24));
    Slot old = retain(t);
    assert(append(&t, "XY", 2) && t.owner != old.owner && old.u.len == n);
    release(&old);
    for (int i = 0; i < 40; ++i) assert(append(&t, "z", 1));
    assert(t.u.len == n + 42 && t.owner->layout == PAYLOAD_SEPARATE);
    assert(!memcmp(t.ptr, "0123456789abcdefghijklmnopqrst", n));
    assert(!memcmp((const char *)t.ptr + n, "XYz", 3));
    release(&t);
    clean();
  }
  // Scalar offsets with and without a memo, over whole texts and views.
  static const char utf8[] = "ascii prefix \xe5\xbc\x8f and \xf0\x9f\x99\x82 then a long tail of bytes";
  for (int inline_text = 0; inline_text < 2; ++inline_text) {
    size_t n = inline_text ? 21 : sizeof utf8 - 1;
    Slot t = text_slot(new_text(utf8, n)), v = retain(t);
    v.ptr = (const char *)t.ptr + 6;
    v.u.len = n - 6;
    for (int pass = 0; pass < 2; ++pass) {
      assert(char_offset(t, 13) == 13 && char_offset(t, 14) == 16 && char_offset(v, 8) == 10);
      assert(char_offset(t, 5) == 5 && char_offset(v, 0) == 0 && char_offset(t, n + 1) == -1);
      assert(char_offset(t, n) == -1);
    }
    release(&t);
    release(&v);
    clean();
  }
}

// The first insertions and an update, store by store.
static void map_writes(void) {
  const size_t link = TYPED ? 8 : 48, pair = 2 * link;
  assert((mix(0) & 31) != (mix(1) & 31)); // they part at the root
  Slot map = table_slot(new_table()), old;
  assert(map_put(&map, 0, 10) && stats.written == pair + link);
  assert(map_put(&map, 1, 11) && stats.written == 2 * pair + 4 * link); // two links, one replaced
  assert(map_put(&map, 1, 12) && stats.written == 2 * pair + 5 * link && !stats.copied);
  old = retain(map);
  // New root, branch and leaf links, then the value. The nodes are copies.
  assert(map_put(&map, 1, 13) && stats.written == 2 * pair + 9 * link);
  assert(stats.copied == 2 * link + pair);
  release(&map);
  release(&old);
  clean();
}

static void maps(void) {
  enum { N = 3000 };
  static int64_t model[N];
  Slot map = table_slot(new_table()), old = {0};
  uint64_t x = 1;
  for (int i = 0; i < 2 * N; ++i) {
    x = x * UINT64_C(6364136223846793005) + 1442695040888963407u;
    size_t key = (size_t)(x >> 33) % N;
    if (i == N) old = retain(map);
    model[key] = i + 1;
    assert(map_put(&map, (int64_t)key, i + 1));
  }
  size_t present = 0;
  int64_t value;
  for (int64_t k = 0; k < N; ++k) {
    int found = map_get(map, k, &value);
    assert(found == !!model[k] && (!found || value == model[k]));
    present += found;
    // The snapshot never sees a later write.
    if (map_get(old, k, &value)) assert(value <= N);
  }
  assert(map.u.len == present && !map_get(map, N, &value) && old.u.len < present);
  ((Table *)map.owner)->order = malloc(16); // released with the table
  release(&map);
  release(&old);
  clean();
  // Every request of a copying insertion can fail without leaking a node or
  // changing the shared version.
  for (size_t k = 0;; ++k) {
    map = table_slot(new_table());
    for (int64_t i = 0; i < 40; ++i) assert(map_put(&map, i, i));
    old = retain(map);
    fail_at = request_seen + k;
    int done = 1;
    for (int64_t i = 40; done && i < 60; ++i) done = map_put(&map, i, i);
    int finished = request_seen <= fail_at;
    fail_at = SIZE_MAX;
    assert(old.u.len == 40);
    for (int64_t i = 0; i < 40; ++i)
      assert(map_get(old, i, &value) && value == i && map_get(map, i, &value) && value == i);
    release(&map);
    release(&old);
    clean();
    // Twenty leaves, one table and a copied branch at the least.
    if (finished) { assert(k > 21); break; }
  }
}

#ifdef SHIKI_PARALLEL
// Several owners race for the last release. Whichever wins reuses the count
// word as the pending link; the others must not touch the header again.
static void *hammer(void *arg) {
  Slot mine = *(Slot *)arg;
  for (int i = 0; i < 2000; ++i) {
    Slot v = retain(mine);
    release(&v);
  }
  release(&mine);
  return NULL;
}
static void threads(void) {
  for (int round = 0; round < 50; ++round) {
    Slot id[] = {integer(3)};
    Slot v = must_construct(&HANDLE, id, 0);
    Slot child[] = {v, build_tree(3, 1)};
    v = must_construct(&BRANCH, child, 1);
    Slot part[4];
    pthread_t thread[4];
    for (int i = 0; i < 4; ++i) part[i] = retain(v);
    release(&v);
    for (int i = 0; i < 4; ++i) assert(!pthread_create(&thread[i], NULL, hammer, &part[i]));
    for (int i = 0; i < 4; ++i) assert(!pthread_join(thread[i], NULL));
    assert(resource_drops[3] == 1);
    clean();
  }
}
#endif

static int check(void) {
  layouts();
  over_aligned();
  empty_payload();
  mixed_alignment();
  null_owner();
  depth_limit();
  shared_children();
  resources();
  wide_record();
  failures();
  growth_failures();
  views();
  texts();
  map_writes();
  maps();
#ifdef SHIKI_PARALLEL
  threads();
#endif
  printf("%s ok\n", design_name);
  return 0;
}
