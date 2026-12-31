#ifdef SHIKI_USER_HOST
// Native Core policy. Parse the complete document before opening any root.
// Strings are decoded in place, so the document and the lists built from it
// live until host_finish.
#ifndef _WIN32
#include <unistd.h>
#endif
#define MIB (1024u * 1024u)
#define HOST_LIMIT 65536u
enum { READ_ROOT, CREATE_ROOT, MODIFY_ROOT, ROOTS };

// Policy lists are short and are compared as a whole. A name with a value is
// one environment variable of a spawn grant.
typedef struct HostName {
    struct HostName *next;
    const char *text, *value;
    struct HostScope *scope; // an argument of `starts` below a directory
} HostName;
// A directory below which one value of a `starts` grant may vary (ADR 0376).
typedef struct HostScope {
    struct HostScope *next;
    const char *path; // as written, relative to the policy
    char *full;       // absolute and without symbolic links
    int fd;
} HostScope;
typedef struct HostCommand {
    struct HostCommand *next;
    HostName *argv, *env;
    const char *cwd;
    int input; // whether the program may send standard input
    HostScope *below, *output; // of a `starts` grant
    U deadline_ms; // 0 stands for timeout_ms
} HostCommand;
typedef union HostBlock {
    union HostBlock *next;
    double align;
} HostBlock;
typedef struct {
    const char *root[ROOTS], *temp;
    int unified, clock_allowed, random_allowed;
    U limit, timeout_ms, receive_limit;
    U facts, signals; // one bit per name of host_facts and host_signals
    HostName *environment;
    HostCommand *processes, *spawns, *starts;
    HostScope *scopes;
    char *text;
    HostBlock *blocks;
} HostPolicy;

#ifdef SHIKI_NET
// The grants of host_net.c belong to the host provider. It reads the
// whole document again, with the interpreter's rules for these fields.
// The reason, or NULL.
static const char *net_policy(const char *json, size_t n, const char *path);
#endif

static const char *const host_facts[] = {
    "platform", "hostname", "pid", "cwd", "home_dir", "temp_dir", NULL
};
// Delivery order when several signals are pending.
static const char *const host_signals[] = {"terminate", "interrupt", "hangup", NULL};

static void *policy_alloc(HostPolicy *policy, size_t n) {
    HostBlock *b = calloc(1, sizeof(HostBlock) + n);
    if (!b) return NULL;
    b->next = policy->blocks;
    policy->blocks = b;
    return b+1;
}

static void policy_free(HostPolicy *policy) {
#ifndef _WIN32
    for (HostScope *s = policy->scopes; s; s = s->next) {
        if (s->fd >= 0) close(s->fd);
        free(s->full);
    }
#endif
    while (policy->blocks) {
        HostBlock *next = policy->blocks->next;
        free(policy->blocks);
        policy->blocks = next;
    }
    free(policy->text);
    memset(policy, 0, sizeof *policy);
}

// Consume one scalar, or the invalid prefix to replace with U+FFFD in argv.
// File contents and policies require strict UTF-8.
static int host_scalar(const unsigned char *p, size_t n, size_t *i) {
    unsigned c = p[(*i)++];
    if (c < 128) return 1;
    if (c < 194 || c > 244 || *i == n) return 0;
    unsigned count = c < 224 ? 1 : c < 240 ? 2 : 3;
    if ((c == 224 && p[*i] < 160) || (c == 237 && p[*i] >= 160) ||
        (c == 240 && p[*i] < 144) || (c == 244 && p[*i] >= 144)) return 0;
    while (count--) {
        if (*i == n || (p[*i] & 192) != 128) return 0;
        ++*i;
    }
    return 1;
}

static int host_utf8(const unsigned char *p, size_t n) {
    for (size_t i = 0; i < n;) if (!host_scalar(p, n, &i)) return 0;
    return 1;
}

static int relative_path(const char *path) {
    if (!*path || *path == '/' || strpbrk(path, "\\:")) return 0;
    for (const char *p = path; p; ) {
        if (p[0] == '.' && p[1] == '.' && (!p[2] || p[2] == '/')) return 0;
        p = strchr(p, '/');
        if (p) ++p;
    }
    return 1;
}

static int policy_take(char **p, char c) {
    *p += strspn(*p, " \n\r\t");
    if (**p != c) return 0;
    ++*p;
    return 1;
}

static int policy_hex(char **p) {
    int value = 0;
    for (int i = 0; i < 4; ++i) {
        int c = *(*p)++;
        if (c >= '0' && c <= '9') c -= '0';
        else if (c >= 'a' && c <= 'f') c -= 'a'-10;
        else if (c >= 'A' && c <= 'F') c -= 'A'-10;
        else return -1;
        value = value * 16 + c;
    }
    return value;
}

static char *policy_string(char **p) {
    if (!policy_take(p, '"')) return NULL;
    char *start = *p, *out = start;
    while (**p != '"') {
        unsigned char c = (unsigned char)*(*p)++;
        if (c < 32) return NULL;
        if (c != '\\') { *out++ = (char)c; continue; }
        c = (unsigned char)*(*p)++;
        if (c == 'u') {
            int u = policy_hex(p);
            if (u <= 0 || (u >= 0xdc00 && u <= 0xdfff)) return NULL;
            if (u >= 0xd800 && u <= 0xdbff) {
                if (strncmp(*p, "\\u", 2)) return NULL;
                *p += 2;
                int low = policy_hex(p);
                if (low < 0xdc00 || low > 0xdfff) return NULL;
                u = 0x10000 + ((u - 0xd800) << 10) + low - 0xdc00;
            }
            if (u < 128) *out++ = (char)u;
            else {
                if (u >= 65536) *out++ = (char)(240 | (u >> 18));
                if (u >= 2048) *out++ = (char)((u >= 65536 ? 128 : 224) | ((u >> 12) & 63));
                *out++ = (char)((u >= 2048 ? 128 : 192) | ((u >> 6) & 63));
                *out++ = (char)(128 | (u & 63));
            }
        } else {
            const char *escapes = "\"\\/bfnrt";
            const char *e = c ? strchr(escapes, c) : NULL;
            if (!e) return NULL;
            *out++ = "\"\\/\b\f\n\r\t"[e-escapes];
        }
    }
    ++*p;
    *out = 0;
    return start;
}

// Every field names its reader, so a new grant is one more table row. A
// reader consumes one JSON value and rejects everything it does not know.
typedef struct {
    HostPolicy *policy;
    HostCommand *command; // the spawn grant being read, if any
} PolicyScope;
typedef struct {
    const char *key;
    int (*read)(char **, PolicyScope *, U);
    U arg;
} PolicyField;

static int policy_fields(char **p, PolicyScope *scope, const PolicyField *fields, uint64_t *seen) {
    *seen = 0;
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        char *key = policy_string(p);
        if (!key || !policy_take(p, ':')) return 0;
        U k = 0;
        while (fields[k].key && strcmp(key, fields[k].key)) ++k;
        if (!fields[k].key || (*seen & (UINT64_C(1) << k))) return 0;
        *seen |= UINT64_C(1) << k;
        if (!fields[k].read(p, scope, fields[k].arg)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}

static int policy_bool(char **p, int *out) {
    *p += strspn(*p, " \n\r\t");
    *out = !strncmp(*p, "true", 4);
    if (!*out && strncmp(*p, "false", 5)) return 0;
    *p += *out ? 4 : 5;
    return 1;
}

static int policy_grant(char **p, PolicyScope *scope, U random) {
    return policy_bool(p, random ? &scope->policy->random_allowed : &scope->policy->clock_allowed);
}

static int policy_number(char **p, U max, U *out) {
    *p += strspn(*p, " \n\r\t");
    if (**p < '1' || **p > '9') return 0;
    *out = 0;
    do {
        U d = (U)(*(*p)++ - '0');
        if (d > max || *out > (max - d) / 10) return 0;
        *out = *out * 10 + d;
    } while (**p >= '0' && **p <= '9');
    return 1;
}

static int policy_file_limit(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->policy->limit);
}
static int policy_timeout(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->policy->timeout_ms);
}
static int policy_receive_limit(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->policy->receive_limit);
}
static int policy_bound(char **p, PolicyScope *scope, U max) {
    U value;
    (void)scope;
    return policy_number(p, max, &value);
}
static int policy_optional_bound(char **p, PolicyScope *scope, U max) {
    *p += strspn(*p, " \n\r\t");
    if (!strncmp(*p, "null", 4)) { *p += 4; return 1; }
    return policy_bound(p, scope, max);
}

// A closed set of names, as one bit per position in `known`.
static int policy_set(char **p, const char *const *known, U *out) {
    *out = 0;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        char *s = policy_string(p);
        U i = 0;
        if (!s) return 0;
        while (known[i] && strcmp(s, known[i])) ++i;
        if (!known[i] || (*out & (1u << i))) return 0;
        *out |= 1u << i;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

static int policy_facts(char **p, PolicyScope *scope, U signals) {
    return policy_set(p, signals ? host_signals : host_facts,
                      signals ? &scope->policy->signals : &scope->policy->facts);
}

static int policy_names(char **p, HostPolicy *policy, HostName **out) {
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        HostName *n = policy_alloc(policy, sizeof *n);
        if (!n || !(n->text = policy_string(p))) return 0;
        *out = n;
        out = &n->next;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

static int policy_environment(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    if (!policy_names(p, scope->policy, &scope->policy->environment)) return 0;
    for (HostName *n = scope->policy->environment; n; n = n->next)
        if (!*n->text || strchr(n->text, '=')) return 0;
    return 1;
}

static int policy_root_path(char **p, PolicyScope *scope, U root) {
    return (scope->policy->root[root] = policy_string(p)) != NULL;
}
static int policy_unified_root(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    char *path = policy_string(p);
    for (int i = 0; i < ROOTS; ++i) scope->policy->root[i] = path;
    return path != NULL;
}
static int policy_temp(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    scope->policy->temp = policy_string(p);
    return scope->policy->temp && relative_path(scope->policy->temp);
}
static int policy_allow(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const char *const known[] = {"read", "create", "modify", NULL};
    U allowed;
    if (!policy_set(p, known, &allowed) || !allowed) return 0;
    scope->policy->unified = (int)allowed; // resolved after the last field
    return 1;
}

static int policy_files(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"root", policy_unified_root, 0}, {"allow", policy_allow, 0},
        {"temp", policy_temp, 0}, {NULL, NULL, 0}
    };
    uint64_t seen;
    if (!policy_fields(p, scope, fields, &seen) || (seen & 3) != 3) return 0;
    for (int i = 0; i < ROOTS; ++i)
        if (!(scope->policy->unified & (1 << i))) scope->policy->root[i] = NULL;
    return 1;
}

static HostCommand *policy_command(PolicyScope *scope, HostCommand ***end) {
    HostCommand *c = policy_alloc(scope->policy, sizeof *c);
    if (!c) return NULL;
    c->cwd = "";
    **end = c;
    *end = &c->next;
    return c;
}

static int policy_processes(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    HostCommand **end = &scope->policy->processes;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        HostCommand *c = policy_command(scope, &end);
        if (!c || !policy_names(p, scope->policy, &c->argv)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

static int policy_argv(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return policy_names(p, scope->policy, &scope->command->argv);
}
static int policy_input(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return policy_bool(p, &scope->command->input);
}
static int policy_cwd(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return (scope->command->cwd = policy_string(p)) != NULL;
}
static int policy_env(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        HostName *n = policy_alloc(scope->policy, sizeof *n);
        if (!n || !(n->text = policy_string(p)) || !policy_take(p, ':') ||
            !(n->value = policy_string(p))) return 0;
        for (HostName *e = scope->command->env; e; e = e->next)
            if (!strcmp(e->text, n->text)) return 0;
        n->next = scope->command->env;
        scope->command->env = n;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}

static int policy_spawns(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"argv", policy_argv, 0}, {"stdin", policy_input, 0},
        {"env", policy_env, 0}, {"cwd", policy_cwd, 0}, {NULL, NULL, 0}
    };
    HostCommand **end = &scope->policy->spawns;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        uint64_t seen;
        scope->command = policy_command(scope, &end);
        if (!scope->command || !policy_fields(p, scope, fields, &seen) || !(seen & 1)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

// {"within": DIRECTORY}: any path strictly below the directory. The program
// passes it relative to the directory.
static int policy_within(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return (scope->policy->scopes->path = policy_string(p)) != NULL;
}
static HostScope *policy_scope(char **p, PolicyScope *scope) {
    static const PolicyField fields[] = {{"within", policy_within, 0}, {NULL, NULL, 0}};
    HostScope *s = policy_alloc(scope->policy, sizeof *s);
    uint64_t seen;
    if (!s) return NULL;
    s->fd = -1;
    s->next = scope->policy->scopes;
    scope->policy->scopes = s;
    return policy_fields(p, scope, fields, &seen) && seen ? s : NULL;
}
static int policy_scoped(char **p) {
    *p += strspn(*p, " \n\r\t");
    return **p == '{';
}
static int policy_start_argv(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    HostName **end = &scope->command->argv;
    if (!policy_take(p, '[')) return 0;
    do {
        HostName *n = policy_alloc(scope->policy, sizeof *n);
        if (!n) return 0;
        // The program itself is one absolute path.
        if (policy_scoped(p) && end != &scope->command->argv) n->scope = policy_scope(p, scope);
        else n->text = policy_string(p);
        if (!n->scope && (!n->text || (end == &scope->command->argv && *n->text != '/'))) return 0;
        *end = n;
        end = &n->next;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}
static int policy_start_cwd(char **p, PolicyScope *scope, U arg) {
    if (!policy_scoped(p))
        return policy_cwd(p, scope, arg) && (!*scope->command->cwd || *scope->command->cwd == '/');
    return (scope->command->below = policy_scope(p, scope)) != NULL;
}
static int policy_start_output(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    return (scope->command->output = policy_scope(p, scope)) != NULL;
}
static int policy_start_deadline(char **p, PolicyScope *scope, U max) {
    return policy_number(p, max, &scope->command->deadline_ms);
}
static int policy_starts(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"argv", policy_start_argv, 0}, {"env", policy_env, 0},
        {"cwd", policy_start_cwd, 0}, {"output", policy_start_output, 0},
        {"timeout_ms", policy_start_deadline, 604800000}, {NULL, NULL, 0}
    };
    HostCommand **end = &scope->policy->starts;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        uint64_t seen;
        scope->command = policy_command(scope, &end);
        if (!scope->command || !policy_fields(p, scope, fields, &seen) || !(seen & 1)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

// Check the shape of the C imports only. shiki_user_c_policy keeps the grants
// and compares them with each call (#601).
static int policy_params(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        if (!policy_string(p)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}
static int policy_text(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    return policy_string(p) != NULL;
}
static int policy_array_limit(char **p, PolicyScope *scope, U max) {
    U limit;
    (void)scope;
    return policy_number(p, max, &limit);
}
static int policy_grants(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"library", policy_text, 0}, {"params", policy_params, 0},
        {"result", policy_text, 0},
        {"array_limit", policy_array_limit, 1u << 24}, // optional, ADR 0375
        {NULL, NULL, 0}
    };
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        uint64_t seen;
        if (!policy_string(p) || !policy_take(p, ':') ||
            !policy_fields(p, scope, fields, &seen) || (seen & 7) != 7) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}

static size_t policy_digits(char **p) {
    size_t digits = strspn(*p, "0123456789");
    *p += digits;
    return digits;
}
// Any JSON value, for a grant that this module does not use itself.
// Every number is a count without a sign, except in an argument of ai_tools.
static int policy_value(char **p, U depth, int real) {
    *p += strspn(*p, " \n\r\t");
    char c = **p;
    if (c == '"') return policy_string(p) != NULL;
    if (c == '{' || c == '[') {
        char end = c == '{' ? '}' : ']';
        if (!depth) return 0;
        ++*p;
        if (policy_take(p, end)) return 1;
        do {
            if (c == '{' && (!policy_string(p) || !policy_take(p, ':'))) return 0;
            if (!policy_value(p, depth-1, real)) return 0;
        } while (policy_take(p, ','));
        return policy_take(p, end);
    }
    static const char *const words[] = {"true", "false", "null"};
    for (int i = 0; i < 3; ++i)
        if (!strncmp(*p, words[i], strlen(words[i]))) { *p += strlen(words[i]); return 1; }
    *p += real && c == '-';
    c = **p;
    size_t digits = policy_digits(p);
    if (!digits || (digits > 1 && c == '0')) return 0;
    if (!real) return 1;
    if (**p == '.' && (++*p, !policy_digits(p))) return 0;
    if (**p != 'e' && **p != 'E') return 1;
    ++*p;
    *p += **p == '-' || **p == '+';
    return policy_digits(p) != 0;
}
// The outer type of the grant is a list, an object, a number, a flag or a text.
// null is the absent grant where the interpreter has an optional field.
enum { GRANT_LIST, GRANT_OBJECT, GRANT_COUNT, GRANT_FLAG, GRANT_TEXT, GRANT_OPTIONAL = 8, GRANT_REAL = 16 };
static int policy_provider(char **p, PolicyScope *scope, U arg) {
    static const char *const first[] = {"[", "{", "0123456789", "tf", "\""};
    (void)scope;
    *p += strspn(*p, " \n\r\t");
    if (!**p || !(strchr(first[arg & 7], **p) || ((arg & GRANT_OPTIONAL) && **p == 'n'))) return 0;
    return policy_value(p, 8, arg & GRANT_REAL);
}

#ifdef SHIKI_WIT
// The bytes of arguments that decide every call, by the highest transfer_limit
// of the policy. raw_bytes in data.rs of shiki-wit is the same.
static size_t wit_raw = 1 << 20;
// Check the shape of the WIT grants only. The component provider reads them
// from the document again and also checks what depends on the engine
// (ADR 0365).
static int policy_null(char **p) {
    *p += strspn(*p, " \n\r\t");
    if (strncmp(*p, "null", 4)) return 0;
    *p += 4;
    return 1;
}
static int policy_helper(char **p, PolicyScope *scope, U arg) {
    return policy_null(p) || policy_text(p, scope, arg);
}
static int policy_fuel(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    if (policy_null(p)) return 1;
    // At most 100,000,000,000, which has 12 digits and exceeds a U.
    if (**p < '1' || **p > '9') return 0;
    uint64_t fuel = 0;
    for (int i = 0; i < 12 && **p >= '0' && **p <= '9'; ++i) fuel = fuel*10 + (uint64_t)(*(*p)++ - '0');
    return fuel <= UINT64_C(100000000000);
}
static int policy_wit_bytes(char **p, PolicyScope *scope, U arg) {
    (void)scope;
    U n;
    return policy_null(p) || policy_number(p, arg, &n);
}
static int policy_wit_transfer(char **p, PolicyScope *scope, U arg) {
    (void)scope;
    U n;
    if (policy_null(p)) return 1;
    if (!policy_number(p, arg, &n)) return 0;
    size_t raw = 4*(size_t)n + 768*1024;
    if (raw > wit_raw) wit_raw = raw;
    return 1;
}
static int policy_wit_limit(char **p, PolicyScope *scope, U arg) {
    (void)scope;
    U limit;
    if (policy_null(p)) return 1;
    return policy_take(p, '0') || policy_number(p, arg, &limit);
}
static int policy_engine(char **p, PolicyScope *scope, U arg) {
    (void)scope; (void)arg;
    char *s = policy_string(p);
    return s && (!strcmp(s, "wasmi") || !strcmp(s, "wasmtime"));
}
static int policy_wit_modules(char **p, PolicyScope *scope, U arg) {
    (void)arg;
    static const PolicyField fields[] = {
        {"interface", policy_text, 0}, {"module", policy_text, 0},
        {"exports", policy_params, 0}, {"engine", policy_engine, 0},
        {"helper", policy_helper, 0}, {"fuel", policy_fuel, 0},
        {"memory_limit", policy_wit_bytes, 256*MIB},
        {"transfer_limit", policy_wit_transfer, 8*MIB},
        {"module_limit", policy_wit_bytes, 16*MIB},
        {"max_sessions", policy_wit_limit, 32}, {"max_resources", policy_wit_limit, 65535},
        {NULL, NULL, 0}
    };
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        uint64_t seen;
        if (!policy_string(p) || !policy_take(p, ':') ||
            !policy_fields(p, scope, fields, &seen) || (seen & 7) != 7) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}
#endif

static int policy_document(char **p, HostPolicy *policy) {
    static const PolicyField fields[] = {
        {"files", policy_files, 0},
        {"read_root", policy_root_path, READ_ROOT},
        {"create_root", policy_root_path, CREATE_ROOT},
        {"modify_root", policy_root_path, MODIFY_ROOT},
        {"file_limit", policy_file_limit, 64*MIB},
        {"timeout_ms", policy_timeout, 600000},
        {"receive_limit", policy_receive_limit, 524288},
        {"clock", policy_grant, 0},
        {"random", policy_grant, 1},
        {"environment", policy_environment, 0},
        {"system", policy_facts, 0},
        {"signals", policy_facts, 1},
        {"processes", policy_processes, 0},
        {"spawns", policy_spawns, 0},
        {"starts", policy_starts, 0},
        {"c_functions", policy_grants, 0},
        {"network", policy_provider, GRANT_LIST},
        {"https_hosts", policy_provider, GRANT_LIST},
        {"listen", policy_provider, GRANT_LIST},
        {"http_clients", policy_provider, GRANT_LIST},
        {"tcp_listen", policy_provider, GRANT_LIST},
        {"tls", policy_provider, GRANT_LIST},
        {"tls_listen", policy_provider, GRANT_LIST},
        {"dns", policy_provider, GRANT_LIST},
        {"udp", policy_provider, GRANT_LIST},
        {"body_limit", policy_provider, GRANT_COUNT | GRANT_OPTIONAL},
        {"stream_limit", policy_provider, GRANT_COUNT},
        {"idle_timeout_ms", policy_provider, GRANT_COUNT},
        {"http_max_connections", policy_bound, 1024},
        {"http_max_h2_streams", policy_bound, 256},
        {"http_max_handlers", policy_bound, 256},
        {"http_response_timeout_ms", policy_optional_bound, 600000},
        {"sqlite", policy_provider, GRANT_FLAG},
        {"database", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"databases", policy_provider, GRANT_OBJECT},
        {"http3", policy_provider, GRANT_LIST},
        {"webrtc", policy_provider, GRANT_LIST},
        {"smtp", policy_provider, GRANT_LIST},
        {"serial_ports", policy_provider, GRANT_LIST},
        {"event_store", policy_provider, GRANT_TEXT | GRANT_OPTIONAL},
        {"ai", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_embed", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_rerank", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_stream", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL},
        {"ai_tools", policy_provider, GRANT_OBJECT | GRANT_OPTIONAL | GRANT_REAL},
#ifdef SHIKI_WIT
        {"wit_modules", policy_wit_modules, 0},
#endif
        {NULL, NULL, 0}
    };
    PolicyScope scope = {policy, NULL};
    uint64_t seen;
    // `files` names one root for every operation. It cannot be combined
    // with the separate roots, in either order.
    return policy_fields(p, &scope, fields, &seen) && policy_take(p, 0) &&
           !((seen & 1) && (seen & 14));
}
#endif
