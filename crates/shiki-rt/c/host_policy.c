#ifdef SHIKI_USER_HOST
// Native Core policy. Parse the complete document before opening any root.
// Strings are decoded in place and live until host_start has acquired the root.
#define MIB (1024u * 1024u)
typedef struct {
    const char *root;
    unsigned limit;
    int clock_allowed, read_allowed;
} HostPolicy;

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

static int policy_strings(char **p, HostPolicy *files) {
    unsigned seen = 0;
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return !files;
    do {
        char *s = policy_string(p);
        if (!s || !*s) return 0;
        if (files) {
            unsigned flag = !strcmp(s, "read") ? 1 : !strcmp(s, "create") ? 2 :
                            !strcmp(s, "modify") ? 4 : 0;
            if (!flag || (seen & flag)) return 0;
            seen |= flag;
        } else if (strchr(s, '=')) return 0;
    } while (policy_take(p, ','));
    if (files) files->read_allowed = seen & 1;
    return policy_take(p, ']');
}

static int policy_params(char **p) {
    if (!policy_take(p, '[')) return 0;
    if (policy_take(p, ']')) return 1;
    do {
        if (!policy_string(p)) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, ']');
}

static int policy_grants(char **p) {
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return 1;
    do {
        if (!policy_string(p) || !policy_take(p, ':')) return 0;
        if (!policy_take(p, '{')) return 0;
        unsigned fields = 0;
        if (!policy_take(p, '}')) {
            do {
                char *field = policy_string(p);
                if (!field || !policy_take(p, ':')) return 0;
                unsigned bit = !strcmp(field, "library") ? 1u :
                               !strcmp(field, "params") ? 2u :
                               !strcmp(field, "result") ? 4u : 0u;
                if (!bit || (fields & bit)) return 0;
                fields |= bit;
                if (bit == 2u) {
                    if (!policy_params(p)) return 0;
                } else if (!policy_string(p)) {
                    return 0;
                }
            } while (policy_take(p, ','));
            if (!policy_take(p, '}')) return 0;
        }
        if (fields != 7u) return 0;
    } while (policy_take(p, ','));
    return policy_take(p, '}');
}

static int policy_object(char **p, HostPolicy *policy, int files) {
    enum Field {
        FILES, READ_ROOT, CREATE_ROOT, MODIFY_ROOT, FILE_LIMIT, TIMEOUT_MS,
        CLOCK_GRANT, RANDOM_GRANT, ENVIRONMENT, CF_FUNCTIONS, ROOT_PATH, ALLOW,
        TEMP_PATH, END_FIELDS
    };
    static const char *const keys[END_FIELDS] = {
        "files", "read_root", "create_root", "modify_root", "file_limit",
        "timeout_ms", "clock", "random", "environment", "c_functions",
        "root", "allow", "temp"
    };
    typedef char seen_fits_unsigned[(END_FIELDS <= sizeof(unsigned) * 8) ? 1 : -1];
    unsigned seen = 0;
    if (!policy_take(p, '{')) return 0;
    if (policy_take(p, '}')) return !files;
    do {
        char *key = policy_string(p);
        if (!key || !policy_take(p, ':')) return 0;
        unsigned k = files ? ROOT_PATH : FILES, end = files ? END_FIELDS : ROOT_PATH;
        while (k < end && strcmp(key, keys[k])) ++k;
        if (k == end || (seen & (1u << k))) return 0;
        seen |= 1u << k;
        const unsigned legacy = (1u << READ_ROOT) | (1u << CREATE_ROOT) | (1u << MODIFY_ROOT);
        if ((seen & (1u << FILES)) && (seen & legacy)) return 0;
        if (k == FILES) {
            if (!policy_object(p, policy, 1)) return 0;
        } else if (k == CF_FUNCTIONS) {
            if (!policy_grants(p)) return 0;
        } else if (k == ENVIRONMENT || k == ALLOW) {
            if (!policy_strings(p, files ? policy : NULL)) return 0;
        } else if (k == CLOCK_GRANT || k == RANDOM_GRANT) {
            *p += strspn(*p, " \n\r\t");
            int value = !strncmp(*p, "true", 4);
            if (!value && strncmp(*p, "false", 5)) return 0;
            *p += value ? 4 : 5;
            if (k == CLOCK_GRANT) policy->clock_allowed = value;
        } else if (k == FILE_LIMIT || k == TIMEOUT_MS) {
            *p += strspn(*p, " \n\r\t");
            if (**p < '1' || **p > '9') return 0;
            unsigned n = 0;
            do {
                n = n * 10 + (*(*p)++ - '0');
                if (n > (k == FILE_LIMIT ? 64*MIB : 600000)) return 0;
            } while (**p >= '0' && **p <= '9');
            if (k == FILE_LIMIT) policy->limit = n;
        } else {
            char *path = policy_string(p);
            if (!path || (k == TEMP_PATH && !relative_path(path))) return 0;
            if (k == READ_ROOT || k == ROOT_PATH) policy->root = path;
            if (k == READ_ROOT) policy->read_allowed = 1;
        }
    } while (policy_take(p, ','));
    const unsigned required = (1u << ROOT_PATH) | (1u << ALLOW);
    return policy_take(p, '}') && (!files || (seen & required) == required);
}
#endif
