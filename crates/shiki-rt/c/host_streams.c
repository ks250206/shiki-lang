// Streams that wrap another stream (ADR 0382). Only a program that opens one
// compiles this file and links the codecs of the provider archive, which keep
// the state. They call `stream_io` for every read or write of the stream
// inside, so the bytes of a file, a socket or another wrapped stream pass
// through in pieces of at most 64 KiB.
//
// The value is a record like any other handle. fields[0].word is the codec
// handle and fields[1] the wrapped value, which `release` treats as a child.
#ifdef SHIKI_STREAMS
typedef struct {
    Context *ctx;
    Frame *f;
    const Site *s;
    Slot inner;  // borrowed from the argument of the operation
    Slot reply;  // the last result, whose bytes the codec reads
    int stopped; // the task was cancelled or the runtime reported a trap
} StreamIo;

static uint32_t stream_io(void *context, uint32_t op, int64_t a, size_t n,
                          ShikiProviderInput data, ShikiProviderInput *reply);

// One operation on a wrapped stream. Returns a SHIKI_STREAM_* reply kind.
static uint32_t stream_request(StreamIo *io, Slot stream, const char *name, int64_t a, int64_t b,
                               ShikiProviderInput data, ShikiProviderInts ints, ProviderBuffer *out) {
    io->inner = stream.owner->fields[1];
    ShikiProviderStreamRequest request = {
        .name = {(const uint8_t *)name, strlen(name)}, .data = data, .ints = ints,
        .a = a, .b = b, .chunk = chunk_limit(), .line = grants.limit};
    ShikiProviderStreamInner inner = {io, stream_io};
    return shiki_provider_v1_stream_call(
        (const ShikiProviderStream *)(uintptr_t)stream.owner->fields[0].word, &request, &inner,
        out);
}

// The bytes of an Option[Array[Int]] or Array[Int] result.
static uint32_t stream_reply(StreamIo *io, Slot v, ShikiProviderInput *reply) {
    release(io->f, &io->reply);
    io->reply = v;
    if (v.kind == NICHE_OPT) {
        if (!v.inner) return 1;
        v = project(v, 0);
    }
    if (v.kind == BYTE_ARRAY) *reply = (ShikiProviderInput){v.ptr, v.u.len};
    return 0;
}

static uint32_t stream_io(void *context, uint32_t op, int64_t a, size_t n,
                          ShikiProviderInput data, ShikiProviderInput *reply) {
    static const char *const names[] = {
        "Io.read", "Fs.read_at", "Compress.window", "Io.write", "Compress.window", "Io.flush"
    };
    StreamIo *io = context;
    Slot h = io->inner, out = {0};
    const char *name = names[op], *error;
    if (shiki_rt_poll(io->ctx)) { io->stopped = 1; return 2; }
    if (stream_wrapped(h)) {
        StreamIo nested = {.ctx = io->ctx, .f = io->f, .s = io->s};
        ProviderBuffer bytes = {0};
        int window = op == SHIKI_STREAM_READ_WINDOW || op == SHIKI_STREAM_WRITE_WINDOW;
        uint32_t kind = stream_request(&nested, h, name, window ? a : (int64_t)n, (int64_t)n,
                                       data, (ShikiProviderInts){0}, &bytes);
        release(io->f, &nested.reply);
        io->stopped = nested.stopped;
        // The codec copies the text or bytes before the next call.
        int stored = !bytes.len || host_bytes(io->f, &out, BYTE_ARRAY, bytes.data, bytes.len);
        shiki_provider_v1_free(&bytes);
        (void)stream_reply(io, out, reply);
        if (stored) return kind == SHIKI_STREAM_NONE ? 1 : kind == SHIKI_STREAM_ERROR ? 2 : 0;
        error = "allocation failed";
    } else {
        Slot args[3] = {h, {.kind = INTEGER, .word = op == SHIKI_STREAM_READ_AT ? a : (int64_t)n},
                        {.kind = INTEGER, .word = (int64_t)n}};
        if (op == SHIKI_STREAM_WRITE)
            args[1] = (Slot){.kind = BYTE_ARRAY, .borrowed = 1, .ptr = data.data, .u.len = data.len};
        int answered = -1;
#ifdef SHIKI_NET
        U count = op == SHIKI_STREAM_READ_AT ? 3 : op == SHIKI_STREAM_FLUSH ? 1 : 2;
        answered = net_call(io->ctx, io->f, io->s, name, args, count, 0, &out, &error);
#endif
        if (answered > 0) io->stopped = 1;
        if (answered < 0) {
            HostCall call = {.ctx = io->ctx, .f = io->f, .name = name, .a = {args[0], args[1], args[2]}};
            int kind = host_kind(h.owner);
            error = op == SHIKI_STREAM_READ_AT
                ? kind == FILE_READER ? op_random_access(&call) : "operation unavailable on a wrapped stream"
                : kind >= FILE_READER && kind <= STDERR_STREAM ? op_stream(&call) : "stream closed";
            out = call.out;
        }
        if (io->stopped) { release(io->f, &out); return 2; }
        if (!error) return stream_reply(io, out, reply);
        release(io->f, &out);
    }
    *reply = (ShikiProviderInput){(const uint8_t *)error, strlen(error)};
    return 2;
}

// Array[Int] as numbers of the host.
static int stream_ints(Slot v, int64_t **out, ShikiProviderInts *view) {
    *out = v.u.len ? malloc(v.u.len * sizeof **out) : NULL;
    if (v.u.len && !*out) return 0;
    for (size_t i = 0; i < v.u.len; ++i) (*out)[i] = array_item(v, i).word;
    *view = (ShikiProviderInts){*out, v.u.len};
    return 1;
}

// The new handle displays like the one inside it and has its type.
static const char *stream_open(Frame *f, const char *name, Slot *args, Slot *v) {
    static const char tcp[] = "<TcpStream>";
    const char *type = display_name(args[0].owner);
    size_t kind = 0;
    if (!strcmp(type, tcp)) kind = STREAM_TYPES - 1;
    else while (kind < STREAM_TYPES && strcmp(type, stream_types[kind])) ++kind;
    if (kind == STREAM_TYPES) return "expected a Reader or Writer";
    int64_t *numbers;
    ShikiProviderInts params;
    if (!stream_ints(args[2], &numbers, &params)) return "allocation failed";
    ShikiProviderStream *stream;
    ProviderBuffer message = {0};
    uint32_t status = shiki_provider_v1_stream_open(
        (ShikiProviderInput){(const uint8_t *)name, strlen(name)},
        (ShikiProviderInput){args[1].ptr, args[1].u.len}, params, &stream,
        &message);
    free(numbers);
    const char *error = status == SHIKI_STREAM_ERROR
        ? host_error("%.*s", (int)message.len, (const char *)message.data) : NULL;
    shiki_provider_v1_free(&message);
    if (error) return error;
    Header *h = allocate(f, 2, sizeof(Slot));
    if (!h) { shiki_provider_v1_stream_drop(stream); return "allocation failed"; }
    h->desc->name = stream_types[kind];
    h->desc->finalizer = FINAL_STREAM;
    h->tag = (U)(kind);
    h->depth = depth(args[0]) + 1;
    h->fields[0] = (Slot){.kind = INTEGER, .word = (int64_t)(uintptr_t)stream};
    h->fields[1] = retain(f, args[0]);
    h->len = 2;
    *v = (Slot){.kind = RECORD, .owner = h, .ptr = h->fields};
    return NULL;
}

// The value of an operation, from the reply of its codec.
static const char *stream_value(Frame *f, const char *name, uint32_t kind, const ProviderBuffer *b, Slot *v) {
    int plain = !strncmp(name, "Compress.", 9);
    switch (kind) {
    case SHIKI_STREAM_UNIT: return NULL;
    case SHIKI_STREAM_NONE: return host_none(v);
    case SHIKI_STREAM_TEXT: return host_some(f, v, TEXT, b->data, b->len);
    case SHIKI_STREAM_BYTES:
        if (!plain) return host_some(f, v, BYTE_ARRAY, b->data, b->len);
        return host_bytes(f, v, BYTE_ARRAY, b->data, b->len) ? NULL : "allocation failed";
    case SHIKI_STREAM_INTS: {
        size_t n = b->len / sizeof(int64_t);
        Header *h = allocate(f, n, sizeof(Slot));
        if (!h) return "allocation failed";
        for (size_t i = 0; i < n; ++i) {
            h->fields[i].kind = INTEGER;
            memcpy(&h->fields[i].word, b->data + i * sizeof(int64_t), sizeof(int64_t));
        }
        h->len = n;
        h->depth = 1;
        *v = (Slot){.kind = ARRAY, .owner = h, .ptr = h->fields, .u.len = n};
        return NULL;
    }
    default: return host_error("%.*s", (int)b->len, (const char *)b->data);
    }
}

// Returns -1 for an operation that involves no wrapped stream.
static int stream_perform(Context *ctx, Frame *f, const Site *s, const char *name) {
    Slot args[4] = {{0}, {0}, {0}, {0}}, v = {0};
    for (U i = 0; i < s->n && i < 4; ++i) args[i] = f->slots[s->ids[i]];
    int wrapped = stream_wrapped(args[0]), codec = !strncmp(name, "Compress.", 9);
    if (wrapped && s->n == 1 && (!strcmp(name, "Http.stream_finish") || !strcmp(name, "Http.stream_abort")))
        return (int)host_answer(ctx, f, s, v, "expected an HTTP stream");
    // Other operations, such as `Mutex.new`, only carry the handle.
    int stream = codec || !strncmp(name, "Io.", 3) || !strncmp(name, "Fs.", 3) ||
        !strncmp(name, "Tcp.", 4);
    if (!codec && !(wrapped && stream)) return -1;
    int opens = !strncmp(name, "Compress.open_", 14), frame = codec && strstr(name, "_frame") != NULL;
    int numbers = args[2].kind == ARRAY || args[2].kind == BYTE_ARRAY;
    if (args[0].kind != RECORD || !args[0].owner || s->n > 4 ||
        (codec && s->n != (opens || frame ? 3u : 1u)) ||
        ((opens || frame) && (args[1].kind != TEXT || !numbers)))
        return (int)report(ctx, s, 9, "invalid native host call");
    if (opens) {
        // `v` is an argument by value, so it has to be complete before the call.
        const char *error = stream_open(f, name, args, &v);
        return (int)host_answer(ctx, f, s, v, error);
    }
    if (!wrapped)
        return (int)host_answer(ctx, f, s, v, "expected a stream from std.compress or std.archive");
    const char *error = NULL;
    unsigned char *owned = NULL;
    int64_t *ints = NULL;
    ShikiProviderInput data = {0};
    ShikiProviderInts view = {0};
    if (frame) {
        data = (ShikiProviderInput){args[1].ptr, args[1].u.len};
        if (!stream_ints(args[2], &ints, &view)) error = "allocation failed";
    } else if (!strcmp(name, "Io.write"))
        error = host_data(args[1], &data.data, &data.len, &owned);
    StreamIo io = {.ctx = ctx, .f = f, .s = s};
    if (!error) {
        ProviderBuffer out = {0};
        uint32_t kind = stream_request(&io, args[0], name, args[1].word, args[2].word, data, view, &out);
        if (!io.stopped) error = stream_value(f, name, kind, &out, &v);
        shiki_provider_v1_free(&out);
    }
    release(f, &io.reply);
    free(owned);
    free(ints);
    if (io.stopped) {
        free(host_message);
        host_message = NULL;
        release(f, &v);
        return 1;
    }
    return (int)host_answer(ctx, f, s, v, error);
}
#endif
