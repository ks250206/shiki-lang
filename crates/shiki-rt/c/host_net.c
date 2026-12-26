// Protocol, database and device operations (ADR 0349). Only a program that performs
// one compiles this file and links the host provider archive. It turns the
// Slots of a call into borrowed views, starts the operation, and copies its
// reply into values. The provider checks every grant before any I/O.
//
// SHIKI_NET_TABLE and SHIKI_NET_POLICIES come from native_codegen::net. They
// name only the entry points this program uses, so the linker drops the
// others with their libraries.
#ifdef SHIKI_NET
// The order of net_types.
#define NET_HANDLES "TCUKVXWMDSAL"

typedef struct {
    const char *name;
    const char *args; // letters as in native_codegen/net.rs
    char result;
    int waits;        // it runs on the I/O runtime and needs the executor
    ShikiHostV2Begin *begin;
} NetRow;

static const NetRow net_table[] = { SHIKI_NET_TABLE };

static const char *net_policy(const char *json, size_t n, const char *path) {
    static ShikiHostV2Policy *const load[] = { SHIKI_NET_POLICIES };
    // Paths of the policy refer to the directory that holds it.
    size_t dir = strlen(path);
#ifdef _WIN32
    while (dir && path[dir-1] != '/' && path[dir-1] != '\\') --dir;
#else
    while (dir && path[dir-1] != '/') --dir;
#endif
    ShikiHostV2Text text = {(const uint8_t *)json, n}, error = {NULL, 0};
    ShikiHostV2Text base = {(const uint8_t *)(dir ? path : "."), dir ? dir : 1};
    for (size_t i = 0; i < sizeof load / sizeof *load; ++i)
        if (load[i](text, base, &error))
            return host_error("%.*s", (int)error.len, error.data ? (const char *)error.data : "");
    return NULL;
}

static void net_finish(int counted) {
    uint64_t resources, operations;
    if (counted && !shiki_host_v2_resource_counters(&resources, &operations))
        fprintf(stderr, "live_resources=%" PRIu64 " live_operations=%" PRIu64 "\n", resources, operations);
}

// ---- arguments -----------------------------------------------------------

// Views of one call. What they cannot borrow lies in `blocks` until the
// operation has started.
typedef union NetBlock { union NetBlock *next; int64_t word; double real; } NetBlock;
typedef struct {
    Counts *counts;
    ShikiHostV2Arg args[8]; // Ai.chat with its schema
    size_t count;
    NetBlock *blocks;
    ShikiHostV2Cell *cells;
    size_t n, capacity;
    int failed;
} NetCall;

static void *net_block(NetCall *c, size_t n, size_t width) {
    NetBlock *p = n <= (SIZE_MAX - sizeof *p) / width
        ? rt_malloc(c->counts, sizeof *p + n * width) : NULL;
    if (!p) { c->failed = 1; return NULL; }
    p->next = c->blocks;
    c->blocks = p;
    return p + 1;
}
static void net_free(NetCall *c) {
    while (c->blocks) {
        NetBlock *next = c->blocks->next;
        free(c->blocks);
        c->blocks = next;
    }
    free(c->cells);
}

// Bytes are borrowed when the array already stores them as such. An element
// outside 0..255 leaves no data but the length.
static ShikiHostV2Text net_view(NetCall *c, Slot v) {
    ShikiHostV2Text text = {v.ptr, v.u.len};
    if (v.kind == TEXT || v.kind == BYTE_ARRAY || !v.u.len) return text;
    // More than any operation takes: the length alone is refused.
    uint8_t *p = v.u.len > 64 * (size_t)MIB ? NULL : net_block(c, v.u.len, 1);
    text.data = p;
    for (size_t i = 0; p && i < v.u.len; ++i) {
        int64_t word = array_item(v, i).word;
        if (word < 0 || word > 255) { text.data = NULL; break; }
        p[i] = (uint8_t)word;
    }
    if (p && c->counts) c->counts->copy_bytes += v.u.len;
    return text;
}

// A tuple displays no name. Every other variant here is an Option.
static int net_tuple(Slot v) {
    return v.kind == VARIANT && v.owner && display_name(v.owner) && !*display_name(v.owner);
}
static int net_optional(Slot v) {
    return v.kind == TAG || v.kind == INLINE || v.kind == NICHE_OPT || (v.kind == VARIANT && !net_tuple(v));
}
static void net_cell(NetCall *c, Slot v) {
    if (c->n == c->capacity) {
        size_t more = c->capacity ? 2 * c->capacity : 8;
        ShikiHostV2Cell *cells = rt_realloc(c->counts, c->cells, more * sizeof *cells);
        if (!cells) { c->failed = 1; return; }
        c->cells = cells;
        c->capacity = more;
    }
    ShikiHostV2Cell cell = {.kind = SHIKI_CELL_NULL};
    if (net_optional(v) && (v.kind == NICHE_OPT ? !v.inner : !v.word)) v.kind = UNIT;
    else if (net_optional(v)) v = project(v, 0);
    switch (v.kind) {
    case UNIT: break;
    case INTEGER: cell.kind = SHIKI_CELL_INT; cell.number = v.word; break;
    case BOOLEAN: cell.kind = SHIKI_CELL_BOOL; cell.number = v.word; break;
    case FLOAT64:
    case FLOAT32:
        cell.kind = SHIKI_CELL_REAL;
        memcpy(&cell.real, &v.word, sizeof cell.real);
        break;
    case TEXT: cell.kind = SHIKI_CELL_TEXT; cell.text = net_view(c, v); break;
    case RECORD: // std.time.Timestamp
        cell.kind = SHIKI_CELL_TIME;
        cell.number = v.owner->fields[0].word;
        break;
    default: cell.kind = SHIKI_CELL_BYTES; cell.text = net_view(c, v); break;
    }
    c->cells[c->n++] = cell;
}
static void net_end(NetCall *c) {
    net_cell(c, (Slot){0});
    if (!c->failed) c->cells[c->n-1].kind = SHIKI_CELL_END;
}
// (), one value or a tuple of them. A statement takes at most 256: the
// provider refuses one more without looking at the rest.
static void net_values(NetCall *c, Slot v) {
    if (v.kind == UNIT) return;
    if (!net_tuple(v)) { net_cell(c, v); return; }
    for (size_t i = 0; i < v.u.len && i < 257; ++i) net_cell(c, project(v, i));
}
static void net_integers(NetCall *c, Slot v) {
    for (size_t i = 0; i < v.u.len && i < 257 && !c->failed; ++i) net_cell(c, array_item(v, i));
}

static int net_accepts(char letter, Slot v) {
    const char *handle = strchr(NET_HANDLES, letter);
    if (handle)
        return v.kind == RECORD && v.owner && net_kind(v.owner) == (int)(handle - NET_HANDLES);
    int array = v.kind == ARRAY || v.kind == BYTE_ARRAY;
    switch (letter) {
    case 's': return v.kind == TEXT;
    case 'i': return v.kind == INTEGER;
#ifdef SHIKI_NET_LISTS
    case 'f': return is_real(v);
#endif
    case 'd': return array || v.kind == TEXT;
    case 'p': case 'q': return 1;
    default: return array; // b, h, l, v, P and Q
    }
}

static void net_argument(NetCall *c, char letter, Slot v) {
    ShikiHostV2Arg *arg = &c->args[c->count++];
    *arg = (ShikiHostV2Arg){0};
    switch (letter) {
#ifdef SHIKI_NET_LISTS
    case 'f':
#endif
    case 'i': arg->number = v.word; return;
    case 's': case 'b': case 'd': arg->text = net_view(c, v); return;
    case 'h': {
        ShikiHostV2Text *items = net_block(c, v.u.len, 2 * sizeof *items);
        for (size_t i = 0; items && i < v.u.len; ++i) {
            Slot pair = array_item(v, i);
            for (int j = 0; j < 2; ++j) items[2*i+j] = net_view(c, project(pair, j));
        }
        arg->items = items;
        arg->count = 2 * v.u.len;
        return;
    }
#ifdef SHIKI_NET_LISTS
    case 'l': case 'v': {
        ShikiHostV2Text *items = net_block(c, v.u.len, sizeof *items);
        for (size_t i = 0; items && i < v.u.len; ++i) items[i] = net_view(c, array_item(v, i));
        arg->items = items;
        arg->count = v.u.len;
        return;
    }
#endif
    case 'P': net_integers(c, v); break;
    case 'Q':
        for (size_t i = 0; i < v.u.len && i < 33; ++i) {
            net_integers(c, array_item(v, i));
            net_end(c);
        }
        break;
    case 'p': net_values(c, v); break;
    case 'q':
        arg->number = 1;
        if (net_tuple(v))
            for (size_t i = 0; i < v.u.len && i < 257; ++i) {
                Slot part = project(v, i);
                if (net_tuple(part) || part.kind == UNIT) arg->number = 0;
                net_values(c, part);
                net_end(c);
            }
        else {
            net_values(c, v);
            net_end(c);
        }
        break;
    default: arg->handle = (uint64_t)v.owner->fields[0].word; return;
    }
    // One call has one parameter argument, so the cells no longer move.
    arg->cells = c->cells;
    arg->count = c->n;
}

// ---- results -------------------------------------------------------------

static int net_copy(Frame *f, Slot *v, U kind, ShikiHostV2Text text) {
    if (!host_bytes(f, v, kind, text.data, text.len)) return 0;
    if (f->counts) f->counts->copy_bytes += text.len;
    return 1;
}
static void net_some(Slot *v) {
    v->inner = v->kind;
    v->kind = NICHE_OPT;
}
// A tuple of owned slots. Frees them on failure.
static int net_pack(Frame *f, Slot *fields, size_t n, Slot *v) {
    U deepest = 0;
    for (size_t i = 0; i < n; ++i) if (depth(fields[i]) > deepest) deepest = depth(fields[i]);
    if (host_record(f, "", fields, n, v)) return 0;
    v->owner->depth = deepest + 1;
    v->kind = VARIANT;
    return 1;
}
static int net_array(Frame *f, size_t n, U deep, Slot *v) {
    Header *h = allocate(f, n, sizeof(Slot));
    if (!h) return 0;
    h->depth = deep;
    h->len = n; // zeroed slots own nothing yet
    *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
}
static int net_handle(Frame *f, uint64_t handle, char letter, Slot *v) {
    Header *h = allocate(f, 1, sizeof(Slot));
    if (!h) { shiki_host_v2_resource_release(handle); return 0; }
    h->desc->name = net_types[strchr(NET_HANDLES, letter) - NET_HANDLES];
    h->desc->finalizer = FINAL_NET;
    h->tag = (U)(strchr(NET_HANDLES, letter) - NET_HANDLES);
    h->depth = 1;
    h->fields[0].word = (int64_t)handle; // no child slot
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    return 1;
}

// The texts of a reply share one allocation.
typedef struct { Header *h; size_t used; } NetTexts;
static int net_texts(Frame *f, NetTexts *t, size_t total) {
    t->used = 0;
    t->h = allocate(f, total, 1);
    return t->h != NULL;
}
static Slot net_text(Frame *f, NetTexts *t, ShikiHostV2Text text) {
    uint8_t *p = (uint8_t *)t->h->fields + t->used;
    if (text.len) rt_copy(f->counts, p, text.data, text.len);
    t->used += text.len;
    return retain(f, (Slot){.kind = TEXT, .owner = t->h, .ptr = p, .u.len = text.len});
}
static void net_texts_end(Frame *f, NetTexts *t) {
    Slot own = {.kind = TEXT, .owner = t->h};
    release(f, &own);
}
static size_t net_size(const ShikiHostV2Text *parts, size_t n) {
    size_t total = 0;
    for (size_t i = 0; i < n; ++i) total += parts[i].len;
    return total;
}
static int net_headers(Frame *f, NetTexts *t, const ShikiHostV2Text *parts, size_t n, Slot *v) {
    if (!net_array(f, n / 2, n ? 2 : 1, v)) return 0;
    for (size_t i = 0; i < n / 2; ++i) {
        Slot pair[2] = {net_text(f, t, parts[2*i]), net_text(f, t, parts[2*i+1])};
        if (!net_pack(f, pair, 2, &v->owner->fields[i])) return 0;
    }
    return 1;
}

// One cell of a row, for the type letter of its field.
static int net_value(Frame *f, const ShikiHostV2Cell *cell, char letter, NetTexts *t, const char *time, Slot *v) {
    switch (cell->kind) {
    case SHIKI_CELL_TEXT: *v = net_text(f, t, cell->text); return 1;
    case SHIKI_CELL_BYTES: return net_copy(f, v, BYTE_ARRAY, cell->text);
    case SHIKI_CELL_TIME: {
        Slot millis = {.kind = INTEGER, .word = cell->number};
        return !host_record(f, time, &millis, 1, v);
    }
    case SHIKI_CELL_REAL:
        v->kind = FLOAT64;
        memcpy(&v->word, &cell->real, sizeof cell->real);
        return 1;
    default:
        v->kind = letter == 'c' ? CHARACTER : cell->kind == SHIKI_CELL_BOOL ? BOOLEAN : INTEGER;
        v->word = cell->number;
        return 1;
    }
}
// `schema` names the fields in the order the record stores them. A record
// descriptor and the one of a Timestamp follow it in the site.
static int net_rows(Frame *f, const ShikiHostV2Op *op, const char *schema, Slot *out) {
    const ShikiHostV2Cell *cells;
    uint64_t rows;
    if (shiki_host_v2_op_rows(op, &cells, &rows)) return 0;
    const char *record = schema + strlen(schema) + 1, *time = record;
    while (*time) time += strlen(time) + 1;
    ++time;
    size_t width = 0, total = 0;
    for (const char *p = strchr(schema, '\n'); p; p = strchr(p + 1, '\n')) ++width;
    for (size_t i = 0; i < rows * width; ++i)
        if (cells[i].kind == SHIKI_CELL_TEXT) total += cells[i].text.len;
    if (!net_array(f, rows, 1, out)) return 0;
    NetTexts texts;
    if (!net_texts(f, &texts, total)) return 0;
    Header *h = out->owner;
    int done = 1;
    for (size_t row = 0; done && row < rows; ++row) {
        Header *r = allocate_fixed_zeroed(f, width);
        if (!r) { done = 0; break; }
        r->desc->name = record;
        r->len = width;
        r->depth = 1;
        h->fields[row] = (Slot){.kind = RECORD, .owner = r, .ptr = r->fields, .u.len = width};
        const char *p = schema;
        for (size_t i = 0; done && i < width; ++i) {
            p = strchr(p, '\n') + 1;
            int nullable = *p == '?';
            Slot *v = &r->fields[i];
            const ShikiHostV2Cell *cell = cells++;
            char letter = p[nullable];
            if (cell->kind == SHIKI_CELL_NULL)
                *v = strchr("syt", letter) ? (Slot){.kind = NICHE_OPT} : (Slot){.kind = TAG, .ptr = "None"};
            else {
                done = net_value(f, cell, letter, &texts, time, v);
                if (done && nullable && v->owner) net_some(v);
                else if (done && nullable)
                    *v = (Slot){.word = 1, .kind = INLINE, .ptr = "Some", .inner = v->kind, .u.payload = v->word};
            }
            if (done && depth(*v) >= r->depth) r->depth = depth(*v) + 1;
        }
        if (r->depth >= h->depth) h->depth = r->depth + 1;
    }
    net_texts_end(f, &texts);
    return done;
}

#ifdef SHIKI_NET_LISTS
// Tuples of numbers and texts: one of them, an Option or an array.
static int net_tuples(Frame *f, const ShikiHostV2Op *op, char kind, Slot *v) {
    const ShikiHostV2Cell *cells;
    uint64_t rows;
    if (shiki_host_v2_op_rows(op, &cells, &rows)) return 0;
    int array = kind == 'e' || kind == 'k';
    if (array && !net_array(f, rows, rows ? 2 : 1, v)) return 0;
    if (!array && !rows) { host_none(v); return kind == 'a'; }
    for (size_t row = 0; row < (array ? rows : 1); ++row) {
        Slot fields[4] = {{0}, {0}, {0}, {0}};
        size_t n = kind == 'e' ? 4 : 2;
        int done = 1;
        for (size_t i = 0; done && i < n; ++i, ++cells)
            done = cells->kind == SHIKI_CELL_TEXT ? net_copy(f, &fields[i], TEXT, cells->text)
                                                  : net_value(f, cells, 'i', NULL, NULL, &fields[i]);
        if (!done) {
            for (size_t i = 0; i < n; ++i) release(f, &fields[i]);
            return 0;
        }
        if (!net_pack(f, fields, n, array ? &v->owner->fields[row] : v)) return 0;
    }
    if (kind == 'a') net_some(v);
    return 1;
}
// Numbers in the storage of an Array[F64].
static int net_reals(Frame *f, const uint8_t *data, size_t n, Slot *v) {
    Header *h = allocate(f, n, sizeof(double));
    if (!h) return 0;
    h->desc->storage = wide_lanes;
    h->depth = 1;
    if (n) rt_copy(f->counts, h->fields, data, n * sizeof(double));
    *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
    return 1;
}

#endif

// 0 when memory is exhausted: the caller releases what `v` holds.
static int net_result(Frame *f, ShikiHostV2Op *op, char kind, const char *schema, const ShikiHostV2Reply *r, Slot *v) {
    NetTexts texts;
    Slot fields[5] = {{0}, {0}, {0}, {0}, {0}};
    const ShikiHostV2Text *parts = r->parts;
    size_t n = 0;
    int done;
    switch (kind) {
    case 'u': return 1;
    case 'i': *v = (Slot){.kind = INTEGER, .word = r->number}; return 1;
    case 'b': *v = (Slot){.kind = BOOLEAN, .word = r->some}; return 1;
    case 's': return net_copy(f, v, TEXT, r->body);
    case 'y': return net_copy(f, v, BYTE_ARRAY, r->body);
    case 'o':
    case 'O':
        if (!r->some) { host_none(v); return 1; }
        if (!net_copy(f, v, kind == 'o' ? TEXT : BYTE_ARRAY, r->body)) return 0;
        net_some(v);
        return 1;
    case 'l':
        if (!net_array(f, r->count, 1, v)) return 0;
        for (size_t i = 0; i < r->count; ++i)
            if (!net_copy(f, &v->owner->fields[i], TEXT, parts[i])) return 0;
        return 1;
#ifdef SHIKI_NET_LISTS
    case 'v':
        if (!net_array(f, r->count, r->count ? 2 : 1, v)) return 0;
        for (size_t i = 0; i < r->count; ++i)
            if (!net_copy(f, &v->owner->fields[i], BYTE_ARRAY, parts[i])) return 0;
        return 1;
    case 'f': return net_reals(f, r->body.data, r->body.len / sizeof(double), v);
    case 'm': {
        size_t width = (size_t)r->number * sizeof(double);
        size_t rows = width ? r->body.len / width : 0;
        if (!net_array(f, rows, rows ? 2 : 1, v)) return 0;
        for (size_t i = 0; i < rows; ++i)
            if (!net_reals(f, r->body.data + i * width, (size_t)r->number, &v->owner->fields[i])) return 0;
        return 1;
    }
    case 'n': case 'x': case 'a': case 'e': case 'k': return net_tuples(f, op, kind, v);
#endif
    case 't': return net_rows(f, op, schema, v);
    case 'G':
        if (!r->some) { host_none(v); return 1; }
        // fall through
    case 'g':
        if (!net_copy(f, &fields[0], TEXT, parts[0])) return 0;
        n = 2;
        break;
    case 'r':
        fields[0] = (Slot){.kind = INTEGER, .word = r->number};
        n = 3;
        break;
    case 'z':
        fields[0] = (Slot){.kind = INTEGER, .word = r->number};
        n = 3;
        break;
    case 'R': case 'Z':
        if (!r->some) { host_none(v); return 1; }
        n = 5;
        break;
    default: return net_handle(f, r->handle, kind, v);
    }
    done = 1;
    if (n > 2) {
        done = net_texts(f, &texts, net_size(parts, r->count));
        if (n == 5) {
            done = net_handle(f, r->handle, 'X', &fields[0]) && done;
            for (int i = 0; done && i < 2; ++i) fields[1+i] = net_text(f, &texts, parts[i]);
        }
        size_t skip = n == 5 ? 2 : 0;
        done = done && net_headers(f, &texts, parts + skip, r->count - skip, &fields[n-2]);
        if (texts.h) net_texts_end(f, &texts);
    }
    // A streamed body is a handle, and the second one of a request.
    if (kind == 'z' || kind == 'Z')
        done = net_handle(f, kind == 'z' ? r->handle : (uint64_t)r->number, 'T', &fields[n-1]) && done;
    else done = done && net_copy(f, &fields[n-1], BYTE_ARRAY, r->body);
    if (!done) {
        for (size_t i = 0; i < n; ++i) release(f, &fields[i]);
        return 0;
    }
    if (!net_pack(f, fields, n, v)) return 0;
    if (kind == 'R' || kind == 'Z' || kind == 'G') net_some(v);
    return 1;
}

#ifdef SHIKI_NET_UNTIL
static uint32_t net_until(uint64_t id, Slot v) {
    ShikiHostV2Arg server = {.handle = (uint64_t)v.owner->fields[0].word};
    ShikiHostV2Op *op;
    ShikiHostV2Reply reply;
    ShikiHostV2Text error;
    uint32_t status = shiki_host_v2_http_scope(id, NULL, &server, 1, &op);
    if (status) return status;
    status = shiki_host_v2_op_reply(op, &reply, &error);
    shiki_host_v2_op_drop(op);
    return status ? status : shiki_host_v2_task_group(id, SHIKI_GROUP_UNTIL, 1, 0, (uint64_t)reply.number);
}
#endif

// ---- operations ----------------------------------------------------------

static const NetRow *net_find(const char *name, const Slot *args, U count) {
    int known = 0;
    for (size_t i = 0; i < sizeof net_table / sizeof *net_table; ++i) {
        const NetRow *row = &net_table[i];
        if (*name != *row->name || strcmp(name, row->name)) continue;
        if (*name == 'I' && !net_accepts('T', args[0])) return NULL;
        const char *p = row->args;
        int optional = 0, valid = 1;
        U n = 0;
        for (; *p && valid && n < count; ++p) {
            if (*p == '?') { optional = 1; continue; }
            valid = net_accepts(*p, args[n++]);
        }
        if (valid && n == count && (!*p || optional || *p == '?')) return row;
        known = 1;
    }
    static const NetRow invalid = {NULL, NULL, 0, 0, NULL};
    return known ? &invalid : NULL;
}

// Returns -1 for an operation of another module, 0 with a value or an error,
// 1 after a trap or a cancellation, and 2 when the task has to wait.
static int net_call(Context *ctx, Frame *f, const Site *s, const char *name, const Slot *args,
                    U count, int resumable, Slot *v, const char **error) {
    const NetRow *row = net_find(name, args, count);
    *error = NULL;
    if (!row) return -1;
    if (!row->begin) return (int)report(ctx, s, 9, "invalid native host call");
    ShikiHostV2Op *op = NULL;
    uint64_t task = 0;
    U *cancel = NULL;
    // Only a site with a schema has a row of that result.
    const char *schema = name + strlen(name) + 1;
#ifdef SHIKI_TASKS
    if (row->waits && !current && !task_open(ctx))
        return (int)report(ctx, s, 7, "cannot start the task executor");
    Task *t = current;
    int suspend = 0;
    if (t) {
        task = t->id;
        cancel = &t->cancel;
        suspend = resumable && t->suspend && !t->cancelling;
        t->suspend = 0;
        // Only the await that suspended continues its operation. A call of a
        // cleanup starts its own, whatever the task was waiting for.
        if (suspend) {
            op = t->op;
            t->op = NULL;
        }
    }
#endif
    if (!op) {
        NetCall call = {.counts = f->counts};
        U n = 0;
        for (const char *p = row->args; *p && n < count; ++p)
            if (*p != '?') net_argument(&call, *p, args[n++]);
        if (row->result == 't')
            call.args[call.count++] = (ShikiHostV2Arg){.text = {(const uint8_t *)schema, strlen(schema)}};
        uint32_t status = call.failed ? 0 : row->begin(task, cancel, call.args, call.count, &op);
        net_free(&call);
        if (call.failed) return (int)report(ctx, s, 7, "allocation failed");
        if (status) return (int)report(ctx, s, 9, "invalid native host call");
    }
#ifdef SHIKI_NETWORK
    if (row->waits) {
        uint32_t status = shiki_host_v2_op_wait(op, task, (uint32_t)suspend);
        if (status == SHIKI_HOST_V2_BUSY) {
            // The coroutine suspends and performs the operation again.
            t->op = op;
            t->blocked = 1;
            return 2;
        }
        if (status == SHIKI_HOST_V2_CLOSED) {
            shiki_host_v2_op_drop(op);
            if (shiki_rt_poll(ctx)) return 1;
            *error = "timeout or cancellation";
            return 0;
        }
        if (status) {
            shiki_host_v2_op_drop(op);
            return (int)report(ctx, s, 9, "invalid native host call");
        }
    }
#endif
    ShikiHostV2Reply reply;
    ShikiHostV2Text text = {0};
    uint32_t status = shiki_host_v2_op_reply(op, &reply, &text);
    if (status == SHIKI_HOST_V2_FAILED)
        *error = host_error("%.*s", (int)text.len, (const char *)text.data);
    else if (status || !net_result(f, op, row->result, schema, &reply, v)) *error = "allocation failed";
    shiki_host_v2_op_drop(op);
    return 0;
}

static int net_perform(Context *ctx, Frame *f, const Site *s, const char *name) {
    Slot args[8] = {{0}}, v = {0};
    for (U i = 0; i < s->n && i < 8; ++i) args[i] = f->slots[s->ids[i]];
    const char *error;
    int status = net_call(ctx, f, s, name, args, s->n, 1, &v, &error);
    if (status == 2) f->slots[s->dst] = (Slot){0};
    if (status) return status == 2 ? 0 : status;
    return (int)host_answer(ctx, f, s, v, error);
}
#endif
