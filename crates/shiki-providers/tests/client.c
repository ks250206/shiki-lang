#include "shiki_providers.h"
#include <assert.h>
#include <string.h>

typedef ShikiProviderInput Input;
typedef ShikiProviderBuffer Buffer;
#define S(x) ((Input){(const uint8_t *)(x), sizeof(x)-1})
#define B(x) ((Input){(x).data, (x).len})
#define CALL(domain, ...) call(shiki_provider_v1_##domain, (Input[]){__VA_ARGS__}, sizeof((Input[]){__VA_ARGS__}) / sizeof(Input))
#define ERROR(domain, ...) error(shiki_provider_v1_##domain, (Input[]){__VA_ARGS__}, sizeof((Input[]){__VA_ARGS__}) / sizeof(Input))

static Buffer call(ShikiProviderCall *fn, Input *args, size_t n) {
    Buffer out;
    assert(fn(args, n, &out) == SHIKI_PROVIDER_OK);
    return out;
}
static void error(ShikiProviderCall *fn, Input *args, size_t n) {
    Buffer out;
    assert(fn(args, n, &out) == SHIKI_PROVIDER_ERROR);
    assert(!out.data && !out.len);
}
static void expect(Buffer out, Input expected) {
    assert(expected.len == out.len);
    assert(!out.len || !memcmp(out.data, expected.data, out.len));
    shiki_provider_v1_free(&out);
    assert(!out.data && !out.len);
    shiki_provider_v1_free(&out);
}

static void crypto(void) {
    expect(CALL(crypto,S("sha256"),S("abc")),
           S("\xba\x78\x16\xbf\x8f\x01\xcf\xea\x41\x41\x40\xde\x5d\xae\x22\x23"
             "\xb0\x03\x61\xa3\x96\x17\x7a\x9c\xb4\x10\xff\x61\xf2\x00\x15\xad"));
    Input seed=S("01234567890123456789012345678901"), nonce=S("123456789012");
    Buffer pk=CALL(crypto,S("ed25519_public"),seed);
    Buffer pair=CALL(crypto,S("ed25519_keypair"),seed);
    assert(pair.len==64 && pk.len==32 && !memcmp(pair.data,seed.data,32) && !memcmp(pair.data+32,pk.data,32));
    shiki_provider_v1_free(&pair);
    Buffer sig=CALL(crypto,S("ed25519_sign"),seed,S("abc"));
    expect(CALL(crypto,S("ed25519_verify"),B(pk),S("abc"),B(sig)),S("\1"));
    expect(CALL(crypto,S("ed25519_verify"),B(pk),S("bad"),B(sig)),S("\0"));
    shiki_provider_v1_free(&sig);
    shiki_provider_v1_free(&pk);
    Buffer sealed=CALL(crypto,S("aes256gcm_seal"),seed,nonce,S("aad"),S("a\0b"));
    expect(CALL(crypto,S("aes256gcm_open"),seed,nonce,S("aad"),B(sealed)),S("a\0b"));
    ERROR(crypto,S("aes256gcm_open"),seed,nonce,S("wrong"),B(sealed));
    shiki_provider_v1_free(&sealed);
}

static void bigint_binary(void) {
    const char min[] = "-9223372036854775808";
    uint8_t out[32] = {0};
    size_t len = shiki_bigint_binary("add", 3, min, 20, min, 20, out, sizeof out);
    assert(len == 17 && out[0] == 1 && out[9] == 1);
    expect(CALL(exact, S("format"), S("bigint-le"), ((Input){out, len})), S("-18446744073709551616"));
    assert(!shiki_bigint_binary("add", 3, min, 20, min, 20, out, 16));
    assert(!shiki_bigint_binary("div", 3, min, 20, "0", 1, out, sizeof out));
    assert(!shiki_bigint_binary("rem", 3, NULL, 0, min, 20, out, sizeof out));
}

static void compression(Input encode, Input decode) {
    Buffer compressed=CALL(compress,encode,S("abc"));
    ERROR(compress,decode,B(compressed),S("2"));
    expect(CALL(compress,decode,B(compressed),S("3")),S("abc"));
    shiki_provider_v1_free(&compressed);
}

static void format(Input kind) {
    Input json=S("{\"a\":1,\"b\":true}");
    Buffer encoded=CALL(formats,S("serialize"),kind,json);
    expect(CALL(formats,S("parse"),kind,B(encoded)),json);
    shiki_provider_v1_free(&encoded);
}

/* A pipe in memory for the wrapped streams of ADR 0382. */
typedef struct { uint8_t data[4096]; size_t from, to; } Pipe;
static uint32_t pipe_io(void *context, uint32_t op, int64_t a, size_t n, Input data, Input *reply) {
    Pipe *p=context;
    (void)a;
    if(op==SHIKI_STREAM_READ) {
        if(p->from==p->to) return 1;
        if(n>7) n=7;
        if(n>p->to-p->from) n=p->to-p->from;
        *reply=(Input){p->data+p->from,n};
        p->from+=n;
        return 0;
    }
    if(op==SHIKI_STREAM_WRITE) {
        if(data.len>sizeof p->data-p->to) { *reply=S("pipe is full"); return 2; }
        memcpy(p->data+p->to,data.data,data.len);
        p->to+=data.len;
        return 0;
    }
    return op!=SHIKI_STREAM_FLUSH;
}
static uint32_t stream_call(ShikiProviderStream *s, Pipe *p, Input name, int64_t a, Input data, Buffer *out) {
    ShikiProviderStreamRequest request={.name=name,.data=data,.a=a,.chunk=65536,.line=65536};
    ShikiProviderStreamInner inner={p,pipe_io};
    return shiki_provider_v1_stream_call(s,&request,&inner,out);
}
static void streams(void) {
    static Pipe pipe;
    ShikiProviderStream *w,*r;
    Buffer out;
    int64_t limit=9;
    assert(shiki_provider_v1_stream_open(S("Compress.open_writer"),S("gzip"),(ShikiProviderInts){0},&w,&out)==SHIKI_STREAM_UNIT);
    assert(stream_call(w,&pipe,S("Io.write"),0,S("one\ntwo\n!"),&out)==SHIKI_STREAM_UNIT);
    assert(stream_call(w,&pipe,S("Compress.finish"),0,S(""),&out)==SHIKI_STREAM_UNIT);
    assert(stream_call(w,&pipe,S("Io.write"),0,S("x"),&out)==SHIKI_STREAM_ERROR);
    expect(out,S("stream closed"));
    shiki_provider_v1_stream_drop(w);
    assert(shiki_provider_v1_stream_open(S("Compress.open_reader"),S("gzip"),(ShikiProviderInts){&limit,1},&r,&out)==SHIKI_STREAM_UNIT);
    assert(stream_call(r,&pipe,S("Io.read_line"),0,S(""),&out)==SHIKI_STREAM_TEXT);
    expect(out,S("one"));
    assert(stream_call(r,&pipe,S("Io.read"),100,S(""),&out)==SHIKI_STREAM_BYTES);
    expect(out,S("two\n!"));
    assert(stream_call(r,&pipe,S("Io.read"),100,S(""),&out)==SHIKI_STREAM_NONE);
    shiki_provider_v1_free(&out);
    shiki_provider_v1_stream_drop(r);
    assert(shiki_provider_v1_stream_open(S("Compress.open_reader"),S("bzip"),(ShikiProviderInts){&limit,1},&r,&out)==SHIKI_STREAM_ERROR);
    expect(out,S("unknown stream format"));
}
int main(void) {
    assert(shiki_provider_v1_abi_version()==SHIKI_PROVIDER_ABI_VERSION);
    error(shiki_provider_v1_crypto,NULL,1);
    assert(shiki_provider_v1_crypto(NULL,0,NULL)==SHIKI_PROVIDER_ERROR);
    ERROR(binary,S("decode"),S("utf-8"),((Input){NULL,1}));
    Input too_many[SHIKI_PROVIDER_MAX_INPUTS+1] = {{0}};
    error(shiki_provider_v1_exact,too_many,SHIKI_PROVIDER_MAX_INPUTS+1);
    bigint_binary();
    crypto();
    Input named=S("{{(?P<key>[a-z]+)}}");
    expect(CALL(pattern,S("capture_names"),named),S("[null,\"key\"]"));
    expect(CALL(pattern,S("captures"),named,S("{{a}}"),S("key")),S("[2,3]"));
    expect(CALL(pattern,S("captures_all"),named,S("{{a}}{{b}}"),S("key")),S("[[2,3],[7,8]]"));
    expect(CALL(pattern,S("captures_all"),S("^a|\\bb"),S("aab b")),S("[[[0,1]],[[4,5]]]"));
    expect(CALL(pattern,S("segments"),S("^a"),S("aab")),S("[[[\"\",[[0,1]]]],\"ab\"]"));
    expect(CALL(pattern,S("replace_all_expand"),named,S("{{a}}{{b}}"),S("$key!")),S("a!b!"));
    ERROR(pattern,S("replace_expand"),named,S("no match"),S("$bad"));
    ERROR(pattern,S("compile"),S("["));
    expect(CALL(pattern,S("compile"),S("a")),S("a"));
    expect(CALL(pattern,S("find_all"),S("a"),S("aba")),S("[[0,1],[2,3]]"));
    expect(CALL(pattern,S("captures"),S("(a)(b)?"),S("a")),S("[[0,1],[0,1],null]"));
    expect(CALL(pattern,S("replace"),S("a"),S("aa"),S("$1")),S("$1a"));
    expect(CALL(pattern,S("split"),S(","),S("a,b")),S("[\"a\",\"b\"]"));
    expect(CALL(pattern,S("find"),S("x"),S("abc")),S("null"));
    expect(CALL(pattern,S("is_match"),S("a"),S("abc")),S("\1"));
    expect(CALL(calendar,S("zone"),S("Asia/Tokyo")),S("Asia/Tokyo"));
    expect(CALL(calendar,S("to_timestamp"),S("Asia/Tokyo"),S("1970-01-01T09:00:00")),S("0"));
    expect(CALL(calendar,S("to_civil"),S("Asia/Tokyo"),S("0")),S("1970-01-01T09:00:00"));
    Input ny=S("America/New_York");
    expect(CALL(calendar,S("next_transition"),ny,S("1704067200000")),S("1710054000000"));
    ERROR(calendar,S("to_timestamp"),ny,S("2024-03-10T02:30:00"));
    ERROR(calendar,S("to_timestamp"),ny,S("2024-11-03T01:30:00"));
    ERROR(calendar,S("to_timestamp"),ny,S("2024-01-01T12:00:00+09:00"));
    expect(CALL(calendar,S("parse"),S("1970-01-01T09:00:00+09:00")),S("0"));
    expect(CALL(calendar,S("format"),S("0")),S("1970-01-01T00:00:00Z"));
    expect(CALL(calendar,S("parse"),S("1969-12-31T23:59:59.999999Z")),S("-1"));
    ERROR(calendar,S("format"),S("-62167219200001"));
    ERROR(calendar,S("parse"),S("0000-01-01T00:00:00+01:00"));
    expect(CALL(calendar,S("resolve"),S("2024-03-10T02:30:00"),ny),S("[]"));
    expect(CALL(calendar,S("resolve"),S("2024-11-03T01:30:00"),ny),S("[1730611800000,1730615400000]"));
    expect(CALL(calendar,S("resolve"),S("1970-01-01T00:00:00"),S("UTC")),S("[0]"));
    expect(CALL(calendar,S("strftime"),S("0"),S("UTC"),S("%F %T")),S("1970-01-01 00:00:00"));
    expect(CALL(calendar,S("strptime"),S("2024-11-03 01:30:00"),S("%F %T"),ny),S("[1730611800000,1730615400000]"));
    compression(S("gzip_compress"),S("gzip_decompress"));
    compression(S("zstd_compress"),S("zstd_decompress"));
    compression(S("zlib_compress"),S("zlib_decompress"));
    compression(S("deflate_compress"),S("deflate_decompress"));
    Input pixel=S("\xff\x80\0\x7f");
    Buffer png=CALL(raster,S("png"),S("1"),S("1"),pixel);
    expect(CALL(raster,S("dimensions"),B(png)),S("1 1"));
    expect(CALL(raster,S("decode"),B(png)),pixel);
    shiki_provider_v1_free(&png);
    Buffer jpg=CALL(raster,S("jpeg"),S("1"),S("1"),S("\0\0\0\xff"));
    expect(CALL(raster,S("decode"),B(jpg)),S("\0\0\0\xff"));
    expect(CALL(raster,S("jpeg"),S("1"),S("1"),S("\0\0\0"),S("75")),B(jpg));
    ERROR(raster,S("jpeg"),S("1"),S("1"),pixel,S("101"));
    shiki_provider_v1_free(&jpg);
    expect(CALL(exact,S("add"),S("bigint"),S("18446744073709551615"),S("1")),S("18446744073709551616"));
    expect(CALL(exact,S("add"),S("rational"),S("1/3"),S("1/6")),S("1/2"));
    expect(CALL(exact,S("mul"),S("decimal"),S("-0.125"),S("2")),S("-0.250"));
    ERROR(exact,S("div"),S("rational"),S("1"),S("0"));
    ERROR(exact,S("parse"),S("decimal"),S(".5"));
    ERROR(exact,S("parse"),S("bigint"),S("1_000"));
    ERROR(exact,S("parse"),S("rational"),S("1_0/2_0"));
    expect(CALL(exact,S("parse"),S("decimal"),S("1.50")),S("1.50"));
    expect(CALL(exact,S("div"),S("decimal"),S("3"),S("8"),S("2"),S("half_even")),S("0.38"));
    expect(CALL(exact,S("div"),S("bigfloat"),S("1"),S("3"),S("3"),S("floor")),S("0.3125"));
    expect(CALL(exact,S("mul"),S("interval"),S("-1"),S("2"),S("3"),S("4")),S("[-4,8]"));
    ERROR(formats,S("parse"),S("yaml"),S("a: &a 1\nb: *a"));
    ERROR(formats,S("parse"),S("yaml"),S("<<: {a: 1}"));
    ERROR(formats,S("parse"),S("toml"),S("a = [2024-01-01]"));
    expect(CALL(formats,S("parse"),S("toml"),S("a = \"2024-01-01\"")),S("{\"a\":\"2024-01-01\"}"));
    format(S("json")); format(S("toml")); format(S("yaml"));
    expect(CALL(binary,S("decode"),S("latin1-strict"),S("\x80")),S("\xc2\x80"));
    expect(CALL(binary,S("encode"),S("latin1-strict"),S("\xc2\x80")),S("\x80"));
    ERROR(binary,S("encode"),S("latin1-strict"),S("あ"));
    expect(CALL(binary,S("decode"),S("base64"),S("\xff")),S("/w=="));
    expect(CALL(binary,S("encode"),S("base64url"),S("_w")),S("\xff"));
    ERROR(binary,S("encode"),S("base64url"),S("_w=="));
    ERROR(binary,S("encode"),S("base64"),S("/w"));
    expect(CALL(binary,S("encode"),S("f32be"),S("1.5")),S("\x3f\xc0\0\0"));
    expect(CALL(binary,S("decode"),S("f64le"),S("\0\0\0\0\0\0\xf4\xbf")),S("-1.25"));
    ERROR(binary,S("encode"),S("f32le"),S("1e50"));
    ERROR(binary,S("decode"),S("f64be"),S("\0"));
    expect(CALL(binary,S("encode"),S("shift_jis"),S("あ")),S("\x82\xa0"));
    expect(CALL(binary,S("decode"),S("shift_jis"),S("\x82\xa0")),S("あ"));
    expect(CALL(binary,S("encode"),S("utf-16be"),S("あ")),S("\x30\x42"));
    ERROR(binary,S("decode"),S("utf-8"),S("\xff"));
    expect(CALL(unicode,S("normalize"),S("NFKC"),S("ｶﾞ")),S("ガ"));
    ERROR(unicode,S("normalize"),S("NFC"),S("\xff"));
#define N(x) x "\0\0\0\0\0\0\0"
    expect(CALL(science,S("SciFormat.pack"),S(N("\1") "\0\0\0\0\0\0\xf8\x3f" N("\3") "<f4")),
           S("\0" N("\4") "\0\0\xc0\x3f"));
    expect(CALL(science,S("SciFormat.pack"),S(N("\0") N("\1") "?")),S("\1" N("\x14") "unsupported dtype: ?"));
    ERROR(science,S("SciFormat.pack"),S("\1"));
    ERROR(science,S("SciFormat.unknown"),S(""));
    streams();
    return 0;
}
