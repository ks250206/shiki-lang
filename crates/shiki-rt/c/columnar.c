// ADR 0329. Called with the ordinary callee frame, before its first block.
// Only the caller creates, retains or releases Shiki objects. Workers read
// pinned inputs and write private tables or disjoint ranges of raw words.
#ifdef SHIKI_PARALLEL
#ifndef _WIN32
#include <pthread.h>
#include <unistd.h>
#endif
#ifdef _MSC_VER
#define data_load(p) ((size_t)_InterlockedCompareExchange64((volatile __int64 *)(p), 0, 0))
#define data_store(p, v) ((void)_InterlockedExchange64((volatile __int64 *)(p), (__int64)(v)))
#define data_acquire data_load // Interlocked operations are full barriers.
#define data_publish data_store
#define data_add(p, v) ((size_t)_InterlockedExchangeAdd64((volatile __int64 *)(p), (__int64)(v)))
#define data_leave(p) ((void)data_add(p, -1))
#define data_swap(p, old, v) \
  (_InterlockedCompareExchange64((volatile __int64 *)(p), (__int64)(v), (__int64)(old)) == (__int64)(old))
#else
#define data_load(p) __atomic_load_n(p, __ATOMIC_RELAXED)
#define data_acquire(p) __atomic_load_n(p, __ATOMIC_ACQUIRE)
#define data_publish(p, v) __atomic_store_n(p, v, __ATOMIC_RELEASE)
#define data_store(p, v) __atomic_store_n(p, v, __ATOMIC_RELAXED)
#define data_add(p, v) __atomic_fetch_add(p, v, __ATOMIC_RELAXED)
// Who then reads zero with data_acquire sees all that the leavers wrote.
#define data_leave(p) ((void)__atomic_fetch_sub(p, 1, __ATOMIC_RELEASE))
#define data_swap(p, old, v) \
  __atomic_compare_exchange_n(p, &(size_t){old}, v, 0, __ATOMIC_RELAXED, __ATOMIC_RELAXED)
#endif
// Issue #614. One budget for every helper thread of par_map and Columnar in
// the process. A caller computes on its own thread and leases the others.
// A lease never waits: without a free CPU the caller does the work itself,
// so nested and concurrent sections always make progress.
enum { DATA_THREADS = 64 };
static size_t data_leased;   // helper threads now
static size_t data_polling;  // tasks that now compute (ADR 0352)
static size_t data_cpus;     // 0 until first read
static size_t data_limit;    // SHIKI_DATA_THREADS, at most data_cpus. Set after
                             // data_cpus: who sees a limit sees the CPUs too.
static size_t data_online(void);

static size_t data_width(void) {
  size_t limit = data_acquire(&data_limit);
  if (limit) return limit;
  size_t cpus = data_online();
  if (cpus < 1) cpus = 1;
  if (cpus > DATA_THREADS) cpus = DATA_THREADS;
  const char *text = getenv("SHIKI_DATA_THREADS");
  unsigned long n = text ? strtoul(text, NULL, 10) : 0;
  limit = n && n < cpus ? n : cpus;
  data_store(&data_cpus, cpus);
  data_publish(&data_limit, limit);
  return limit;
}

// How many more helpers a section that already has `mine` may start while
// `helpers` run: its share of the CPUs among the computing tasks, within
// what is free. Without tasks a section may use every free CPU. Next to
// tasks it leaves 2/5 of them idle: a task that wakes up for I/O would
// otherwise wait for a CPU (p99 2.6 ms instead of 0.4 ms on 14 CPUs).
static size_t data_share(size_t mine, size_t helpers) {
  size_t limit = data_width(), cpus = data_load(&data_cpus);
  size_t tasks = data_load(&data_polling);
  if (tasks) cpus = cpus * 3 / 5;
  else tasks = 1;
  if (helpers + 1 >= limit || tasks + helpers >= cpus) return 0;
  size_t share = cpus / tasks, more = share > mine + 1 ? share - mine - 1 : 0;
  if (more > limit - 1 - helpers) more = limit - 1 - helpers;
  if (more > cpus - tasks - helpers) more = cpus - tasks - helpers;
  return more;
}

static int data_lease(size_t mine) {
  for (;;) {
    size_t helpers = data_load(&data_leased);
    if (!data_share(mine, helpers)) return 0;
    if (data_swap(&data_leased, helpers, helpers + 1)) return 1;
  }
}
static void data_return(size_t n) { (void)data_add(&data_leased, (size_t)0 - n); }

#ifndef _WIN32
static size_t data_online(void) {
  long n = sysconf(_SC_NPROCESSORS_ONLN);
  return n > 0 ? (size_t)n : 1;
}
#endif
#endif

enum { DF_INT = 1, DF_FLOAT, DF_BOOL, DF_TEXT };
enum { DF_ALL = 1, DF_ANY, DF_MISSING, DF_FINITE, DF_PRESENT, DF_TAKE,
       DF_OUTER, DF_MASK, DF_FIRST, DF_SPLIT, DF_GROUP, DF_ROWS, DF_COUNT,
       DF_MEANS, DF_INTS, DF_FLOATS, DF_JOIN, DF_PACK, DF_CSV_RECORD, DF_CSV_STREAM };
enum { DF_SUM, DF_COUNT_OP, DF_MIN, DF_MAX, DF_MEAN };
enum { DF_WORKERS = 4, DF_GRAIN = 65536 };

static int df_array(Frame *f, Slot *out, size_t n, Storage desc) {
  int packed = desc == opt_int || desc == opt_float || desc == opt_bool;
  size_t extra = packed ? n / 64 + !!(n % 64) : 0;
  size_t width = !desc ? sizeof(Slot) : desc == bool_lanes ? 1 : 8;
  if (n > SIZE_MAX / width - extra) return 0;
  Header *h = allocate(f, n + extra, width);
  if (!h) return 0;
  h->desc->storage = desc;
  buffer(h)->capacity = n;
  h->depth = n && (packed || !desc) ? 2 : 1;
  if (!desc) h->len = n;
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static int64_t *df_data(Slot v) { return (int64_t *)v.owner->fields; }

static int df_tuple(Frame *f, Slot *out, Slot *a, Slot *b, int aligned) {
  size_t n = aligned < 0 ? 2 : 3;
  Header *h = allocate(f, n, sizeof(Slot));
  if (!h) return 0;
  h->len = n;
  h->depth = 1 + (depth(*a) > depth(*b) ? depth(*a) : depth(*b));
  h->desc->name = "";
  h->fields[0] = take(a);
  h->fields[1] = take(b);
  if (n == 3) h->fields[2] = (Slot){.kind = BOOLEAN, .word = aligned};
  *out = (Slot){.kind = VARIANT, .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static void df_ok(Slot *out) {
  out->inner = out->kind;
  out->kind = NICHE_OK;
}

static int df_error(Frame *f, Slot *out, const char *message) {
  size_t n = strlen(message);
  Header *h = allocate(f, n, 1);
  if (!h) return 0;
  rt_copy(f->counts, h->fields, message, n);
  *out = (Slot){.kind = NICHE_ERR, .word = 1, .inner = TEXT,
                .owner = h, .ptr = h->fields, .u.len = n};
  return 1;
}

static Storage df_desc(U lane) {
  return lane == DF_INT ? opt_int : lane == DF_FLOAT ? opt_float :
         lane == DF_BOOL ? opt_bool : SLOT_STORAGE;
}

static int df_present(Slot v, size_t i) {
  if (nullable_words(v)) return valid_word(v, i);
  if (text_selection(v)) return array_item(v, i).inner != 0;
  Slot item = array_item(v, i);
  const Slot *x = &item;
  return text_options(v) || (x->kind == NICHE_OPT ? x->inner != 0 : x->word != 0);
}

static int64_t df_word(Slot v, size_t i) {
  if (nullable_words(v)) return ((const int64_t *)v.ptr)[i];
  return project(array_item(v, i), 0).word;
}

static void df_put(Slot out, size_t j, int64_t word) {
  df_data(out)[j] = word;
  validity(out.owner)[j / 64] |= UINT64_C(1) << (j % 64);
}

static int64_t df_index(Slot ids, size_t i) {
  return storage(ids.owner) == int_lanes ? ((const int64_t *)ids.ptr)[i]
                                           : array_item(ids, i).word;
}

static double df_double(int64_t word) {
  double x;
  memcpy(&x, &word, sizeof x);
  return x;
}

static int64_t df_bits(double x) {
  int64_t word;
  memcpy(&word, &x, sizeof x);
  return word;
}

// A required string column is a view. Mutations and gathers materialize
// ordinary niche options, so updates never mutate the pinned source.
static int df_wrap_text(Frame *f, Slot *out, Slot a) {
  Header *h = allocate(f, 1, sizeof(Slot));
  if (!h) return 0;
  h->fields[0] = retain(f, a);
  h->len = 1;
  h->depth = a.u.len ? 2 : 1;
  h->desc->storage = opt_text;
  h->desc->stride = (uint16_t)lane_width(a);
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = a.ptr, .u.len = a.u.len};
  return 1;
}

// Large, dense gathers share the selection vector across text columns.
// Never chain selections, or pin a large source for a tiny head/slice.
static int df_select_text(Frame *f, Slot *out, Slot a, Slot ids, int outer) {
  for (size_t i = 0; i < ids.u.len; ++i) {
    int64_t j = df_index(ids, i);
    if (j < 0 ? !outer : (size_t)j >= a.u.len) return -1;
  }
  Header *h = allocate(f, 2, sizeof(Slot));
  if (!h) return 0;
  h->fields[0] = retain(f, a);
  h->fields[1] = retain(f, ids);
  h->len = h->depth = 2;
  h->desc->stride = sizeof(int64_t);
  h->desc->storage = selected_text;
  *out = (Slot){.kind = ARRAY, .owner = h, .ptr = ids.ptr, .u.len = ids.u.len};
  return 1;
}

static void df_copy(Frame *f, Slot out, size_t j, Slot a, int64_t i, U lane) {
  if (lane == DF_TEXT) {
    out.owner->fields[j] = i < 0 ? (Slot){.kind = NICHE_OPT} :
                                   retain(f, array_item(a, (size_t)i));
  } else if (i >= 0 && df_present(a, (size_t)i)) {
    df_put(out, j, df_word(a, (size_t)i));
  }
}

// Buckets store the first row and a dense insertion-order id, never a
// borrowed Slot. Small nonnegative integer keys need no probe at all.
typedef struct {
  size_t row, id, count;
  uint64_t hash;
} DfEntry;
typedef struct {
  Slot source;
  U lane;
  size_t size, used, capacity;
  Counts *counts;
  DfEntry direct[256], *entries;
} DfMap;

// Hash/compare only present keys. Required strings and niche options
// have the same text pointer and length. Selection views use row offsets.
static Slot df_key(Slot a, size_t i) {
  if (text_selection(a)) {
    i = (size_t)((const int64_t *)a.ptr)[i];
    a = a.owner->fields[0];
  }
  return array_item(a, i);
}

static uint64_t df_hash(Slot a, size_t i, U lane, int *exact) {
  uint64_t h;
  *exact = 1;
  if (lane == DF_TEXT) {
    Slot key = df_key(a, i);
    const Slot *v = &key;
    const unsigned char *s = v->ptr;
    if (v->u.len <= 7) {
      // Encode all bytes including embedded zeroes, with a leading 1 to
      // distinguish lengths. The high bit is reserved for long keys.
      h = 1;
      for (size_t j = 0; j < v->u.len; ++j) h = (h << 8) | s[j];
    } else {
      *exact = 0;
      h = UINT64_C(14695981039346656037);
      for (size_t j = 0; j < v->u.len; ++j)
        h = (h ^ s[j]) * UINT64_C(1099511628211);
      h |= UINT64_C(1) << 63;
    }
  } else {
    h = (uint64_t)df_word(a, i);
  }
  // Both xor-shifts and multiplication by an odd number are bijections.
  // Exact keys therefore need no second random access to the source.
  h = (h ^ (h >> 33)) * UINT64_C(0xff51afd7ed558ccd);
  return h ^ (h >> 33);
}

static int df_equal_text(Slot a, size_t i, Slot b, size_t j) {
  Slot x = df_key(a, i), y = df_key(b, j);
  return x.u.len == y.u.len && !memcmp(x.ptr, y.ptr, x.u.len);
}

static int df_grow(DfMap *m) {
  if (m->capacity > SIZE_MAX / 2 / sizeof(DfEntry)) return 0;
  size_t n = m->capacity ? 2 * m->capacity : 256;
  DfEntry *next = rt_calloc(m->counts, n, sizeof(*next));
  if (!next) return 0;
  for (size_t i = 0; i < m->capacity; ++i) {
    DfEntry e = m->entries[i];
    if (!e.count) continue;
    size_t j = e.hash & (n - 1);
    while (next[j].count) j = (j + 1) & (n - 1);
    next[j] = e;
  }
  free(m->entries);
  m->entries = next;
  m->capacity = n;
  return 1;
}

static DfEntry *df_lookup(DfMap *m, Slot a, size_t i, int insert) {
  DfEntry *e;
  uint64_t hash = 0;
  if (m->lane == DF_INT && (uint64_t)df_word(a, i) < 256) {
    e = &m->direct[df_word(a, i)];
  } else {
    if (insert && 3 * m->used >= 2 * m->capacity && !df_grow(m)) return NULL;
    if (!m->capacity) return NULL;
    int exact;
    hash = df_hash(a, i, m->lane, &exact);
    size_t j = hash & (m->capacity - 1);
    while ((e = m->entries + j)->count) {
      if (hash == e->hash && (exact || df_equal_text(a, i, m->source, e->row))) return e;
      j = (j + 1) & (m->capacity - 1);
    }
    if (insert) ++m->used;
  }
  if (!e->count && insert) *e = (DfEntry){i, m->size++, 1, hash};
  return e->count ? e : NULL;
}

typedef struct {
  Slot a, ids;
  size_t start, end, size;
  int64_t *words;
  DfMap *map;
  size_t *first;
  U op;
  int failed;
} DfTask;

static void *df_run(void *arg) {
  DfTask *t = arg;
  for (size_t i = t->start; i < t->end; ++i) {
    if (t->op == DF_GROUP || t->op == DF_JOIN) {
      int add = t->op == DF_GROUP;
      t->words[i] = -1;
      if (!df_present(t->a, i)) continue;
      DfEntry *e = df_lookup(t->map, t->a, i, add);
      if (add) {
        if (!e) { t->failed = 1; break; }
        if (e->row == i) t->first[e->id] = i;
        t->words[i] = (int64_t)e->id;
      } else if (e) t->words[i] = (int64_t)e->row;
    } else {
      int64_t j = df_index(t->ids, i);
      if (j < 0 || (t->op == DF_COUNT && !df_present(t->a, i))) continue;
      if ((size_t)j >= t->size) { t->failed = 1; break; }
      ++t->words[j];
    }
  }
  return NULL;
}

static size_t df_width(size_t n, size_t grain) {
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
  if (n >= 2 * grain) {
    size_t width = n / grain, cpus = data_share(0, data_load(&data_leased)) + 1;
    if (width > DF_WORKERS) width = DF_WORKERS;
    return width < cpus ? width : cpus;
  }
#else
  (void)n;
  (void)grain;
#endif
  return 1;
}

static int df_execute(DfTask *tasks, size_t width, size_t n) {
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
  pthread_t threads[DF_WORKERS];
  int started[DF_WORKERS] = {0};
  size_t helpers = 0;
#endif
  for (size_t k = 0; k < width; ++k) {
    tasks[k].start = k * n / width;
    tasks[k].end = (k + 1) * n / width;
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
    if (k + 1 < width && data_lease(helpers)) {
      start_workers();
      started[k] = !pthread_create(&threads[k], NULL, df_run, &tasks[k]);
      if (started[k]) { ++helpers; continue; }
      stop_workers();
      data_return(1);
    }
#endif
    df_run(&tasks[k]);
  }
  if (getenv("SHIKI_DATA_TRACE"))
    fprintf(stderr, "columnar partitions=%zu rows=%zu\n", width, n);
  int ok = 1;
  for (size_t k = 0; k < width; ++k) {
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
    if (started[k]) {
      pthread_join(threads[k], NULL);
      stop_workers();
    }
#endif
    if (tasks[k].failed) ok = 0;
  }
#if defined(SHIKI_PARALLEL) && !defined(_WIN32)
  data_return(helpers);
#endif
  return ok;
}

static int df_groups(Frame *f, Slot *out, Slot a, U lane) {
  // Hash insertion and probing are heavier than counting. Use smaller
  // partitions here, keeping the cheaper operations serial for longer.
  size_t n = a.u.len, width = df_width(n, DF_GRAIN / 4);
  Counts local[DF_WORKERS];
  DfMap *maps = rt_calloc(f->counts, width, sizeof(*maps));
  size_t *first = rt_calloc(f->counts, n ? n : 1, sizeof(size_t));
  Slot keys = {0}, ids = {0};
  DfTask tasks[DF_WORKERS];
  int ok = 0;
  if (!maps || !first || !df_array(f, &ids, n, int_lanes)) goto done;
  for (size_t k = 0; k < width; ++k) {
    if (f->counts) {
      local[k] = (Counts){0};
      maps[k].counts = &local[k];
    }
    maps[k].source = a;
    maps[k].lane = lane;
    tasks[k] = (DfTask){.op = DF_GROUP, .a = a, .map = maps + k,
                        .words = df_data(ids), .first = first + k * n / width};
  }
  if (!df_execute(tasks, width, n)) goto done;
  // Merge local dictionaries in partition order. Reuse the first-row
  // workspace for the global list only after reading each local entry.
  for (size_t k = 1; k < width; ++k) {
    DfTask *t = tasks + k;
    size_t count = maps[k].size;
    size_t *remap = rt_calloc(f->counts, count ? count : 1, sizeof(size_t));
    if (!remap) goto done;
    for (size_t j = 0; j < count; ++j) {
      size_t row = t->first[j];
      DfEntry *e = df_lookup(maps, a, row, 1);
      if (!e) { free(remap); goto done; }
      if (e->row == row) first[e->id] = row;
      remap[j] = e->id;
    }
    for (size_t i = t->start; i < t->end; ++i)
      if (t->words[i] >= 0) t->words[i] = (int64_t)remap[t->words[i]];
    free(remap);
  }
  if (!df_array(f, &keys, maps->size, df_desc(lane))) goto done;
  for (size_t i = 0; i < maps->size; ++i)
    df_copy(f, keys, i, a, (int64_t)first[i], lane);
  ok = df_tuple(f, out, &keys, &ids, -1);
done:
  if (maps) for (size_t k = 0; k < width; ++k) {
    if (maps[k].counts) merge_counts(f->counts, maps[k].counts);
    free(maps[k].entries);
  }
  free(maps);
  free(first);
  release(f, &keys);
  release(f, &ids);
  return ok;
}

static int df_join(Frame *f, Slot *out, Slot a, Slot b, int outer, size_t cap, U lane) {
  // Probing costs about as much per row as inserting into a group table.
  size_t n = a.u.len, m = b.u.len, width = df_width(n, DF_GRAIN / 4);
  DfMap map = {.source = b, .lane = lane, .counts = f->counts};
  DfTask tasks[DF_WORKERS];
  Slot left = {0}, right = {0};
  int64_t *heads = rt_calloc(f->counts, n ? n : 1, sizeof(int64_t));
  int64_t *next = rt_calloc(f->counts, m ? m : 1, sizeof(int64_t));
  size_t *counts = rt_calloc(f->counts, m ? m : 1, sizeof(size_t));
  int ok = 0, aligned = 1;
  size_t rows = 0;
  if (!heads || !next || !counts) goto done;
  for (size_t i = m; i-- > 0;) {
    if (!df_present(b, i)) continue;
    DfEntry *e = df_lookup(&map, b, i, 1);
    if (!e) goto done;
    next[i] = e->row == i ? -1 : (int64_t)e->row;
    if (e->row != i) ++e->count;
    e->row = i;
    counts[i] = e->count;
  }
  for (size_t k = 0; k < width; ++k)
    tasks[k] = (DfTask){.op = DF_JOIN, .a = a, .map = &map, .words = heads};
  if (!df_execute(tasks, width, n)) goto done;
  for (size_t i = 0; i < n; ++i) {
    size_t count = heads[i] < 0 ? (size_t)outer : counts[heads[i]];
    if (count > cap - rows) {
      char msg[80];
      snprintf(msg, sizeof msg, "join exceeds %zu rows", cap);
      ok = df_error(f, out, msg);
      goto done;
    }
    if (count != 1) aligned = 0;
    rows += count;
  }
  if (!df_array(f, &left, rows, int_lanes) || !df_array(f, &right, rows, int_lanes))
    goto done;
  size_t at = 0;
  for (size_t i = 0; i < n; ++i) {
    int64_t j = heads[i];
    if (j < 0 && !outer) continue;
    do {
      df_data(left)[at] = (int64_t)i;
      df_data(right)[at++] = j;
      if (j < 0) break;
      j = next[j];
    } while (j >= 0);
  }
  ok = df_tuple(f, out, &left, &right, aligned);
  if (ok) df_ok(out);
done:
  free(map.entries);
  free(counts);
  free(next);
  free(heads);
  release(f, &left);
  release(f, &right);
  return ok;
}

static int df_counts(Frame *f, Slot *out, U op, Slot a, Slot ids, size_t size) {
  size_t n = ids.u.len;
  // Bound partial tables, including when each row has its own group.
  size_t width = size <= n / 8 ? df_width(n, DF_GRAIN) : 1;
  DfTask tasks[DF_WORKERS] = {0};
  if (!df_array(f, out, size, int_lanes)) return 0;
  int64_t *extra = width > 1 ? rt_calloc(f->counts, (width - 1) * size + 1, sizeof(int64_t)) : NULL;
  if (!extra) width = 1;
  for (size_t k = 0; k < width; ++k)
    tasks[k] = (DfTask){.op = op, .a = a, .ids = ids, .size = size,
                        .words = k ? extra + (k - 1) * size : df_data(*out)};
  int ok = df_execute(tasks, width, n);
  for (size_t k = 1; k < width; ++k)
    for (size_t i = 0; i < size; ++i) df_data(*out)[i] += tasks[k].words[i];
  free(extra);
  return ok ? 1 : -1;
}

// Left-to-right, including intermediate overflow and signed zero. Reducing
// partial sums or means across ranges would change the observable answer.
static int df_totals(Frame *f, Slot *out, U op, Slot a, Slot ids, size_t size, U agg) {
  int integers = op == DF_INTS;
  if (!df_array(f, out, size, integers ? opt_int : opt_float)) return 0;
  int64_t *data = df_data(*out);
  size_t *counts = agg == DF_MEAN ? rt_calloc(f->counts, size ? size : 1, sizeof(size_t)) : NULL;
  if (agg == DF_MEAN && !counts) return 0;
  for (size_t i = 0; i < ids.u.len; ++i) {
    int64_t j = df_index(ids, i);
    if (j < 0 || !df_present(a, i)) continue;
    if ((size_t)j >= size) { free(counts); return -1; }
    int64_t v = df_word(a, i);
    int seen = valid_word(*out, j);
    if (integers) {
      if (agg == DF_SUM) {
        if (simd_add_overflow(data[j], v, &v)) {
          release(f, out);
          free(counts);
          return df_error(f, out, "integer sum overflow");
        }
      } else if (seen && !(agg == DF_MIN ? v < data[j] : v > data[j])) continue;
      df_put(*out, j, v);
    } else {
      double x = op == DF_MEANS ? (double)v : df_double(v);
      double old = seen ? df_double(data[j]) : x;
      if (agg == DF_SUM) x = df_double(data[j]) + x;
      else if (agg == DF_MEAN) {
        double n = (double)++counts[j];
        x = (x < 0.0) != (old < 0.0) ? old * (1.0 - 1.0 / n) + x / n
                                      : old + (x - old) / n;
      } else if (seen && !(agg == DF_MIN ? x < old : x > old)) continue;
      df_put(*out, j, df_bits(x));
    }
  }
  free(counts);
  if (integers) df_ok(out);
  return 1;
}

static int df_kernel(Frame *f, Slot *out, U op, U lane, Slot a, Slot b, Slot c, Slot d) {
  size_t n = a.u.len;
  switch (op) {
  case DF_ALL:
  case DF_PACK:
    if (op == DF_PACK && (lane == DF_TEXT || nullable_words(a))) {
      *out = retain(f, a);
      return 1;
    }
    if (lane == DF_TEXT) return df_wrap_text(f, out, a);
    if (!df_array(f, out, n, df_desc(lane))) return 0;
    for (size_t i = 0; i < n; ++i) {
      if (op == DF_ALL) df_put(*out, i, logical_field(a, i).word);
      else if (df_present(a, i)) df_put(*out, i, df_word(a, i));
    }
    return 1;
  case DF_ANY:
  case DF_MISSING:
  case DF_FINITE: {
    int64_t value = op == DF_FINITE;
    if (!text_options(a)) for (size_t i = 0; i < n; ++i) {
      if (!df_present(a, i)) {
        if (op == DF_ANY) { value = 1; break; }
        if (op == DF_MISSING) ++value;
      } else if (op == DF_FINITE && !isfinite(df_double(df_word(a, i)))) {
        value = 0;
        break;
      }
    }
    *out = (Slot){.kind = op == DF_MISSING ? INTEGER : BOOLEAN, .word = value};
    return 1;
  }
  case DF_PRESENT: {
    for (size_t i = 0; i < n; ++i)
      if (!df_present(a, i)) { *out = (Slot){.kind = NICHE_OPT}; return 1; }
    Storage desc = lane == DF_INT ? int_lanes : lane == DF_BOOL ? bool_lanes :
                       lane == DF_FLOAT ? wide_lanes : SLOT_STORAGE;
    if (!df_array(f, out, n, desc)) return 0;
    out->owner->depth = 1;
    for (size_t i = 0; i < n; ++i) {
      if (lane == DF_TEXT) out->owner->fields[i] = retain(f, project(array_item(a, i), 0));
      else if (lane == DF_BOOL) write_integer(out->owner, i, df_word(a, i));
      else if (lane == DF_FLOAT) write_real(out->owner, i, df_word(a, i));
      else df_data(*out)[i] = df_word(a, i);
    }
    out->kind = NICHE_OPT;
    out->inner = ARRAY;
    return 1;
  }
  case DF_TAKE:
  case DF_OUTER:
    if (lane == DF_TEXT && b.u.len >= 4096 && b.u.len >= n / 4 &&
        storage(b.owner) == int_lanes && !text_selection(a))
      return df_select_text(f, out, a, b, op == DF_OUTER);
    if (!df_array(f, out, b.u.len, df_desc(lane))) return 0;
    for (size_t i = 0; i < b.u.len; ++i) {
      int64_t j = df_index(b, i);
      if (j < 0 ? op != DF_OUTER : (size_t)j >= n) return -1;
      df_copy(f, *out, i, a, j, lane);
    }
    return 1;
  case DF_FIRST:
  case DF_MASK:
  case DF_SPLIT: {
    Slot yes = {0}, no = {0};
    if (op == DF_FIRST) n = a.word > 0 ? (size_t)a.word : 0;
    if (!df_array(f, &yes, n, int_lanes)) return 0;
    if (op == DF_SPLIT && !df_array(f, &no, n, int_lanes)) {
      release(f, &yes);
      return 0;
    }
    size_t y = 0, z = 0;
    for (size_t i = 0; i < n; ++i) {
      if (op == DF_FIRST || (op == DF_MASK ? array_item(a, i).word : df_present(a, i)))
        df_data(yes)[y++] = (int64_t)i;
      else if (op == DF_SPLIT) df_data(no)[z++] = (int64_t)i;
    }
    yes.u.len = y;
    no.u.len = z;
    if (op != DF_SPLIT) { *out = yes; return 1; }
    if (df_tuple(f, out, &yes, &no, -1)) return 1;
    release(f, &yes);
    release(f, &no);
    return 0;
  }
  case DF_GROUP: return df_groups(f, out, a, lane);
  case DF_JOIN:
    if (d.word < 0) return -1;
    return df_join(f, out, a, b, !!c.word, (size_t)d.word, lane);
  case DF_ROWS: case DF_COUNT: case DF_MEANS: case DF_INTS: case DF_FLOATS: {
    Slot ids = op == DF_ROWS ? a : b;
    size_t size = (size_t)(op == DF_ROWS ? b.word : c.word);
    if ((op != DF_ROWS && ids.u.len > n) ||
        (size > ids.u.len && size > (1u << 24))) return -1;
    if (op <= DF_COUNT) return df_counts(f, out, op, a, ids, size);
    return df_totals(f, out, op, a, ids, size, op == DF_MEANS ? DF_MEAN : (U)d.word);
  }
  default: return -1;
  }
}

#ifndef SHIKI_NO_CSV_READER
#ifndef SHIKI_COMPILER_NUMBERS
// Input is a view of valid UTF-8. Keep the ordinary text slice retention
// bound. Only doubled quotes require a second pass over the field.
static int csv_text_cell(Frame *f, Slot bytes, size_t start, size_t end,
                         unsigned char quote, size_t doubles, int quoted, Slot *out) {
  if (!quoted && start == end) {
    *out = (Slot){.kind = NICHE_OPT};
    return 1;
  }
  if (!doubles) {
    if (!text_part(f, bytes, start, end, out)) return 0;
  } else {
    size_t n = end - start - doubles;
    Header *h = allocate_text(f, n);
    if (!h) return 0;
    const unsigned char *p = bytes.ptr;
    unsigned char *dst = (unsigned char *)h->fields;
    for (size_t i = start; i < end; ++i) {
      *dst++ = p[i];
      if (p[i] == quote) ++i;
    }
    record_copy(f->counts, n);
    *out = (Slot){.owner = h, .ptr = h->fields, .u.len = n};
  }
  out->kind = NICHE_OPT;
  out->inner = TEXT;
  return 1;
}

// See providers/csv.shiki. Fall back before consuming any arguments on
// malformed input or exhausted budgets, so the same body owns diagnostics.
static U csv_text_record(Context *ctx, Frame *f, const Site *s, int stream) {
  if (s->n != (stream ? 1u : 6u)) return SIMD_FALLBACK;
  Slot *r = f->slots, input = r[s->ids[0]];
  Slot source = stream ? project(input, 0) : input;
  Slot bytes = project(source, 0);
  size_t i = (size_t)(stream ? project(input, 1) : r[s->ids[1]]).word, n = bytes.u.len;
  const unsigned char *p = bytes.ptr;
  if (bytes.kind != OCTETS || i >= n) return SIMD_FALLBACK;
  unsigned char delimiter, quote;
  const unsigned char *sep;
  size_t width, limit;
  int64_t left;
  if (stream) {
    // The reader caches the start of the trailing CR/LF suffix.
    // Other dialects still use the inner kernel after those checks.
    Slot dialect = project(input, 5);
    if (project(input, 2).word == INT64_MAX ||
        project(dialect, 0).word != ',' || project(dialect, 1).word != '"' ||
        project(dialect, 2).word != '.' || i >= (size_t)project(input, 3).word)
      return SIMD_FALLBACK;
    delimiter = ',';
    sep = &delimiter;
    width = 1;
    quote = '"';
    limit = left = 65536;
  } else {
    Slot delim = project(r[s->ids[2]], 0);
    if (delim.kind != OCTETS || !delim.u.len || delim.u.len > 4) return SIMD_FALLBACK;
    sep = delim.ptr;
    delimiter = sep[0];
    width = delim.u.len;
    quote = (unsigned char)r[s->ids[3]].word;
    limit = (size_t)r[s->ids[4]].word;
    left = r[s->ids[5]].word;
    if (limit > 65536) return SIMD_FALLBACK;
  }

  Header *h = allocate_fields(f, 4, sizeof(Slot), 0);
  if (!h) return report(ctx, s, 7, "allocation failed");
  h->depth = 2;
  Slot row = {.kind = ARRAY, .owner = h};
  for (;;) {
    if (h->len == limit || left <= 0) goto fallback;
    --left;
    int quoted = i < n && p[i] == quote;
    size_t start = i + quoted, doubles = 0;
    if (quoted) {
      ++i;
      for (;;) {
        const unsigned char *q = memchr(p + i, quote, n - i);
        if (!q) goto fallback;
        i = (size_t)(q - p);
        if (i + 1 == n || p[i + 1] != quote) break;
        ++doubles;
        i += 2;
      }
    } else {
      while (i < n && p[i] != quote && p[i] != '\r' && p[i] != '\n' &&
             !(p[i] == delimiter && (width == 1 || (n - i >= width && !memcmp(p + i, sep, width)))))
        ++i;
    }
    // h->len counts exactly the initialized children, even on failure.
    if (h->len == buffer(h)->capacity) {
      size_t cap = h->len * 2; // bounded by the column limit
      Slot *next = rt_realloc(f->counts, h->fields, cap * sizeof(Slot));
      if (!next) goto oom;
      if (f->counts) f->counts->payload_bytes += h->len * sizeof(Slot);
      h->fields = next;
      buffer(h)->capacity = cap;
    }
    if (!csv_text_cell(f, bytes, start, i, quote, doubles, quoted, &h->fields[h->len])) goto oom;
    ++h->len;
    i += quoted;
    if (i == n) break;
    if (p[i] == delimiter && n - i >= width && !memcmp(p + i, sep, width)) {
      i += width;
      continue;
    }
    if (p[i] == '\r') ++i;
    if (i == n || p[i] != '\n') goto fallback;
    ++i;
    break;
  }

  row.ptr = h->fields;
  row.u.len = h->len;
  Slot next = {.kind = INTEGER, .word = (int64_t)i};
  if (stream) {
    // The old cursor may be used again. Only the offset and record
    // number change, so the new reader has the same descriptor and depth.
    Header *reader = allocate_fixed(f, 6);
    if (!reader) goto oom;
    reader->len = 6;
    reader->depth = depth(input);
    reader->desc->name = display_name(input.owner);
    reader->fields[0] = retain(f, source);
    reader->fields[1] = next;
    reader->fields[2] = (Slot){.kind = INTEGER, .word = project(input, 2).word + 1};
    reader->fields[3] = project(input, 3);
    reader->fields[4] = retain(f, project(input, 4));
    reader->fields[5] = retain(f, project(input, 5));
    next = (Slot){.kind = RECORD, .owner = reader, .ptr = reader->fields, .u.len = 6};
  }
  Header *tuple = allocate_fixed(f, stream ? 2 : 3);
  if (!tuple) {
    release(f, &next);
    goto oom;
  }
  tuple->len = stream ? 2 : 3;
  tuple->depth = 1 + (depth(next) > h->depth ? depth(next) : h->depth);
  tuple->desc->name = "";
  tuple->fields[0] = row;
  tuple->fields[1] = next;
  if (!stream) tuple->fields[2] = (Slot){.kind = INTEGER, .word = left};
  Slot result = {.kind = stream ? NICHE_OPT : NICHE_OK, .inner = VARIANT,
                 .owner = tuple, .ptr = tuple->fields, .u.len = tuple->len};
  if (stream) return boxed_result(ctx, f, s, result, 0);
  r[s->dst] = result;
  return 0;
fallback:
  release(f, &row);
  return SIMD_FALLBACK;
oom:
  release(f, &row);
  return report(ctx, s, 7, "allocation failed");
}
#endif
#endif

static U columnar(Context *ctx, Frame *f, const Site *s, U code) {
#if !defined(SHIKI_NO_CSV_READER) && !defined(SHIKI_COMPILER_NUMBERS)
  if (code / 8 == DF_CSV_RECORD || code / 8 == DF_CSV_STREAM)
    return csv_text_record(ctx, f, s, code / 8 == DF_CSV_STREAM);
#endif
  Slot args[4] = {0}, *out = &f->slots[s->dst];
  if (!s->n || s->n > 4) return SIMD_FALLBACK;
  for (U i = 0; i < s->n; ++i) args[i] = f->slots[s->ids[i]];
  int ok = df_kernel(f, out, code / 8, code % 8, args[0], args[1], args[2], args[3]);
  if (getenv("SHIKI_DATA_TRACE"))
    fprintf(stderr, "columnar op=%u lane=%u rows=%zu status=%d\n",
            code / 8, code % 8, args[0].u.len, ok);
  if (ok > 0) return 0;
  release(f, out);
  return ok < 0 ? SIMD_FALLBACK : report(ctx, s, 7, "allocation failed");
}
