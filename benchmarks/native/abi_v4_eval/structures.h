// Descriptors and the structures with special storage: text, integer arrays
// with shared windows, and the persistent hash trie behind Map.
#include "objects.h"

#define COUNT_OF(a) (sizeof(a) / sizeof *(a))
#define DESC(NAME, TEXT_, SIZE, ALIGN, KIND, LAYOUT, FIELDS, N, REFS) \
  const Desc NAME = {.name = TEXT_, .size = SIZE, .align = ALIGN, .kind = KIND, \
                     .layout = LAYOUT, .nfields = N, .refs = REFS, .fields = FIELDS}

static const Field point_fields[] = {{0, F_INT, INTEGER}, {8, F_INT, INTEGER}};
static const Field ref_fields[] = {{0, F_REF, RECORD}, {8, F_REF, RECORD}};
// Bool + Int + F64 + String, in declaration order with natural alignment.
static const Field mixed_fields[] = {
  {0, F_BOOL, BOOLEAN}, {8, F_INT, INTEGER}, {16, F_F64, FLOAT64}, {24, F_VIEW, TEXT}};
static DESC(POINT, "Point\0000\0x\0001\0y", 16, 8, RECORD, PAYLOAD_INLINE, point_fields, 2, 0);
static DESC(LEAF, "Leaf", 8, 8, VARIANT, PAYLOAD_INLINE, ref_fields, 1, 1);
static DESC(BRANCH, "Branch", 16, 8, VARIANT, PAYLOAD_INLINE, ref_fields, 2, 3);
static DESC(MIXED, "Mixed", 48, 8, RECORD, PAYLOAD_INLINE, mixed_fields, 4, 1u << 3);
static DESC(EMPTY, "", 0, 1, ENV, PAYLOAD_INLINE, NULL, 0, 0);
static DESC(INTS, "@i64", 8, 8, ARRAY, PAYLOAD_SEPARATE, NULL, 0, 0);
DESC(SHORT_TEXT, "@short_text", 1, 1, TEXT, PAYLOAD_INLINE, NULL, 0, 0);
DESC(LONG_TEXT, NULL, 1, 1, TEXT, PAYLOAD_SEPARATE, NULL, 0, 0);
static DESC(PAIR_NODE, "@hash_leaf", 16, 8, NODE, PAYLOAD_INLINE, point_fields, 2, 0);
DESC(BRANCH_NODE, "@hash_branch", 8, 8, NODE, PAYLOAD_INLINE, ref_fields, 1, 1);
DESC(TABLE, "@hash_tree", 8, 8, VARIANT, PAYLOAD_TABLE, ref_fields, 1, 1);

// Text. At most 24 bytes share the header's block in every design.
static Header *new_text(const void *p, size_t n) {
  Header *h;
  if (n > 24) {
    h = new_buffer(&LONG_TEXT, n);
    if (!h) return NULL;
  } else {
    h = request(sizeof *h + 24);
    if (!h) return NULL;
    RC(h) = 1;
    h->layout = PAYLOAD_INLINE;
    h->descriptor = &SHORT_TEXT;
    h->fields = h + 1;
#if !COMPACT
    h->capacity = 24;
    h->stride = 1;
#endif
    TALLY(objects, 1);
  }
  publish(h, n);
  if (n) memcpy(h->fields, p, n);
  TALLY(copied, n);
  return h;
}
static Slot text_slot(Header *h) {
  return (Slot){.kind = TEXT, .owner = h, .ptr = h->fields, .u.len = published(h)};
}
// Append in place only through the unique, complete view, else copy.
static int append(Slot *a, const void *p, size_t n) {
  Header *h = a->owner;
  size_t left = a->u.len, total = left + n;
  if (!a->borrowed && unique(h) && a->ptr == h->fields && left == published(h)) {
    size_t cap = buffer_capacity(h);
    if (total > cap) {
      cap = 2 * cap > total ? 2 * cap : total;
      if (h->layout == PAYLOAD_INLINE) {
        // The bytes leave the header's block exactly once.
#if COMPACT
        Growable *g = request(sizeof *g + cap);
        if (!g) return 0;
        g->capacity = cap;
        void *q = g + 1;
#else
        void *q = request(cap);
        if (!q) return 0;
        h->capacity = cap;
#endif
        memcpy(q, h->fields, left);
        TALLY(copied, left);
        h->fields = q;
        h->descriptor = &LONG_TEXT;
        h->layout = PAYLOAD_SEPARATE;
        h->tag = 1; // accounting only: see object_bytes
      } else if (!grow_buffer(h, cap)) return 0;
    }
  } else {
    Header *fresh = new_text(NULL, 0);
    if (!fresh) return 0;
    Slot out = text_slot(fresh);
    if (!append(&out, a->ptr, left) || !append(&out, p, n)) { release(&out); return 0; }
    release(a);
    *a = out;
    return 1;
  }
  memcpy((char *)h->fields + left, p, n);
  TALLY(copied, n);
  publish(h, total);
  a->ptr = h->fields;
  a->u.len = total;
  return 1;
}
// Byte offset of a scalar index with the shared ASCII memo of utf8.c. A
// short inline text has no memo in the 40 B header: it rescans 24 bytes.
static int64_t char_offset(Slot v, size_t index) {
  Header *h = v.owner;
  const unsigned char *p = v.ptr;
  size_t base = (size_t)(p - (const unsigned char *)h->fields), at = 0;
#if COMPACT
  size_t *memo = h->layout == PAYLOAD_INLINE ? NULL : &((Growable *)h->fields)[-1].ascii_prefix;
#else
  size_t *memo = &h->ascii_prefix;
#endif
  if (index > v.u.len) return -1;
  if (memo) {
    if (base + index <= *memo) return (int64_t)index;
    if (*memo > base) at = *memo - base;
  }
  while (at < index && p[at] < 128) ++at;
  if (memo && base <= *memo && base + at > *memo) *memo = base + at;
  for (size_t i = at; i < index; ++i) {
    if (at == v.u.len) return -1;
    do ++at; while (at < v.u.len && (p[at] & 192) == 128);
  }
  return (int64_t)at;
}

// Integer arrays. A window is the same owner with another ptr and len.
static Slot ints_slot(Header *h, size_t n) {
  return (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
}
static int push(Slot *a, int64_t x) {
  Header *h = a->owner;
  size_t n = a->u.len + 1;
  if (h->layout == PAYLOAD_SEPARATE && unique(h) && a->ptr == h->fields) {
    if (n > buffer_capacity(h) && !grow_buffer(h, n + n / 2)) return 0;
  } else {
    Header *copy = new_buffer(&INTS, n);
    if (!copy) return 0;
    copy->depth = 1;
    if (n > 1) memcpy(copy->fields, a->ptr, (n - 1) * 8);
    TALLY(copied, (n - 1) * 8);
    release(a);
    h = copy;
  }
  ((int64_t *)h->fields)[n - 1] = x;
  TALLY(written, 8);
  *a = ints_slot(h, n);
  return 1;
}
static Slot window(Slot a, size_t start, size_t n) {
  assert(start <= a.u.len && n <= a.u.len - start);
  Slot v = retain(a);
  v.ptr = (const char *)a.ptr + start * lane_width(a.owner);
  v.u.len = n;
  return v;
}
// As CLIF does today: bounds check, ptr from the Slot, stride via the owner.
static int64_t at(const Slot *a, size_t i) {
  assert(i < a->u.len);
  return *(const int64_t *)((const char *)a->ptr + i * lane_width(a->owner));
}

// Persistent hash trie, five bits per level, following maps.c. Slot designs
// keep 48 B Slots in nodes; typed designs 8 B links and packed pairs.
static uint64_t mix(uint64_t x) { // bijective, so one pair per full hash
  x = (x ^ (x >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
  x = (x ^ (x >> 27)) * UINT64_C(0x94d049bb133111eb);
  return x ^ (x >> 31);
}
static Node *new_node(const Desc *d, uint32_t capacity) {
  Node *n = request(sizeof *n + capacity * node_stride(d));
  if (!n) return NULL;
  RC(&n->h) = 1;
  n->h.layout = PAYLOAD_INLINE;
  n->h.descriptor = d;
  n->h.fields = n + 1;
  n->capacity = capacity;
#if !COMPACT
  n->h.capacity = capacity;
#endif
  TALLY(objects, 1);
  return n;
}
static Header **link_at(Node *n, size_t i) {
  return TYPED ? (Header **)(n + 1) + i : &((Slot *)(n + 1))[i].owner;
}
static int64_t *pair_word(Node *n, size_t which) {
  return TYPED ? (int64_t *)(n + 1) + which : &((Slot *)(n + 1))[which].word;
}
// Every store of a link or a value goes through these, so all are counted.
static void set_link(Header **link, Header *child) {
  *link = child;
  TALLY(written, node_stride(&BRANCH_NODE));
}
static void set_value(Node *n, int64_t value) {
  *pair_word(n, 1) = value;
  TALLY(written, node_stride(&PAIR_NODE) / 2);
}
static Node *new_leaf(uint64_t hash, int64_t key, int64_t value) {
  Node *n = new_node(&PAIR_NODE, 1);
  if (!n) return NULL;
  n->hash = hash;
  *pair_word(n, 0) = key;
  *pair_word(n, 1) = value;
#if !TYPED
  ((Slot *)(n + 1))[0].kind = ((Slot *)(n + 1))[1].kind = INTEGER;
#endif
  n->h.len = TYPED ? 1 : 2;
  TALLY(written, node_stride(&PAIR_NODE));
  return n;
}
static void drop_node(Header **link) {
  Slot v = {.owner = *link};
  *link = NULL;
  release(&v);
}
static void drop_leaf(Node *leaf) {
  Header *h = &leaf->h;
  drop_node(&h);
}
static Node *writable(Header **link, uint32_t extra) {
  Node *old = (Node *)*link;
  const Desc *d = old->h.descriptor;
  uint32_t used = d == &BRANCH_NODE ? (uint32_t)old->h.len : 1;
  int reuse = unique(&old->h);
  if (reuse && used + extra <= old->capacity) return old;
  Node *n = new_node(d, used + extra > old->capacity ? 2 * old->capacity : old->capacity);
  if (!n) return NULL;
  n->bitmap = old->bitmap;
  n->hash = old->hash;
  n->h.len = old->h.len;
  memcpy(n + 1, old + 1, used * node_stride(d));
  TALLY(copied, used * node_stride(d));
  if (reuse) old->h.len = 0;
  else if (d == &BRANCH_NODE)
    for (uint32_t i = 0; i < used; ++i) { inc_ref(*link_at(n, i)); TALLY(retains, 1); }
  drop_node(link);
  set_link(link, &n->h);
  return n;
}
// A failure leaves a valid trie without `leaf`, which the caller still owns.
static int split(Header **link, Node *leaf, unsigned shift) {
  Node *old = (Node *)*link, *n = new_node(&BRANCH_NODE, 2);
  if (!n) return 0;
  uint32_t a = UINT32_C(1) << (old->hash >> shift & 31), b = UINT32_C(1) << (leaf->hash >> shift & 31);
  n->bitmap = a | b;
  set_link(link_at(n, a > b), &old->h);
  n->h.len = 1;
  set_link(link, &n->h);
  if (a == b) return split(link_at(n, 0), leaf, shift + 5);
  set_link(link_at(n, b > a), &leaf->h);
  n->h.len = 2;
  return 1;
}
// Returns -1 on failure, else the number of added entries.
static int put(Header **link, unsigned shift, uint64_t hash, int64_t key, int64_t value) {
  Node *n = (Node *)*link;
  if (!n || (!n->bitmap && n->hash != hash)) {
    Node *leaf = new_leaf(hash, key, value);
    if (!leaf) return -1;
    if (!n) set_link(link, &leaf->h);
    else if (!split(link, leaf, shift)) { drop_leaf(leaf); return -1; }
    return 1;
  }
  if (!n->bitmap) {
    n = writable(link, 0);
    if (!n) return -1;
    set_value(n, value);
    return 0;
  }
  uint32_t bit = UINT32_C(1) << (hash >> shift & 31);
  unsigned i = (unsigned)__builtin_popcount(n->bitmap & (bit - 1));
  if (n->bitmap & bit) {
    n = writable(link, 0);
    return n ? put(link_at(n, i), shift + 5, hash, key, value) : -1;
  }
  Node *leaf = new_leaf(hash, key, value);
  if (!leaf) return -1;
  n = writable(link, 1);
  if (!n) { drop_leaf(leaf); return -1; }
  char *p = (char *)(n + 1) + i * node_stride(&BRANCH_NODE);
  size_t tail = (n->h.len - i) * node_stride(&BRANCH_NODE);
  memmove(p + node_stride(&BRANCH_NODE), p, tail);
  TALLY(copied, tail);
#if !TYPED
  memset(p, 0, sizeof(Slot));
#endif
  set_link(link_at(n, i), &leaf->h);
  ++n->h.len;
  n->bitmap |= bit;
  return 1;
}

#if TYPED
typedef TypedTable Table;
#define TRIE(t) (&(t)->trie)
#else
typedef SlotTable Table;
#define TRIE(t) (&(t)->trie.owner)
#endif
static Table *new_table(void) {
  Table *t = request(sizeof *t);
  if (!t) return NULL;
  RC(&t->h) = 1;
  t->h.descriptor = &TABLE;
  t->h.layout = PAYLOAD_TABLE;
  t->h.fields = &t->trie;
  t->h.len = 1;
  TALLY(objects, 1);
  return t;
}
static Slot table_slot(Table *t) {
  return (Slot){.kind = VARIANT, .word = t->count != 0, .owner = &t->h, .u.len = t->count};
}
static int map_put(Slot *map, int64_t key, int64_t value) {
  Table *t = (Table *)map->owner;
  if (!unique(&t->h)) {
    Table *copy = new_table();
    if (!copy) return 0;
    copy->count = t->count;
    set_link(TRIE(copy), *TRIE(t));
    if (*TRIE(t)) { inc_ref(*TRIE(t)); TALLY(retains, 1); }
    release(map);
    t = copy;
    *map = table_slot(t);
  }
  int added = put(TRIE(t), 0, mix((uint64_t)key), key, value);
  if (added < 0) return 0;
  free(t->order); // a rank index would be stale
  t->order = NULL;
  t->count += (size_t)added;
  *map = table_slot(t);
  return 1;
}
static int map_get(Slot map, int64_t key, int64_t *value) {
  uint64_t hash = mix((uint64_t)key);
  Node *n = (Node *)*TRIE((Table *)map.owner);
  for (unsigned shift = 0; n && n->bitmap; shift += 5) {
    uint32_t bit = UINT32_C(1) << (hash >> shift & 31);
    if (!(n->bitmap & bit)) return 0;
    n = (Node *)*link_at(n, (size_t)__builtin_popcount(n->bitmap & (bit - 1)));
  }
  if (!n || *pair_word(n, 0) != key) return 0;
  *value = *pair_word(n, 1);
  return 1;
}
