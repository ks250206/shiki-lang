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

int main(void) {
    assert(shiki_provider_v1_abi_version()==SHIKI_PROVIDER_ABI_VERSION);
    error(shiki_provider_v1_crypto,NULL,1);
    assert(shiki_provider_v1_crypto(NULL,0,NULL)==SHIKI_PROVIDER_ERROR);
    ERROR(binary,S("decode"),S("utf-8"),((Input){NULL,1}));
    crypto();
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
    compression(S("gzip_compress"),S("gzip_decompress"));
    compression(S("zlib_compress"),S("zlib_decompress"));
    compression(S("deflate_compress"),S("deflate_decompress"));
    Input pixel=S("\xff\x80\0\x7f");
    Buffer png=CALL(raster,S("png"),S("1"),S("1"),pixel);
    expect(CALL(raster,S("dimensions"),B(png)),S("1 1"));
    expect(CALL(raster,S("decode"),B(png)),pixel);
    shiki_provider_v1_free(&png);
    Buffer jpg=CALL(raster,S("jpeg"),S("1"),S("1"),S("\0\0\0\xff"));
    expect(CALL(raster,S("decode"),B(jpg)),S("\0\0\0\xff"));
    shiki_provider_v1_free(&jpg);
    expect(CALL(exact,S("add"),S("bigint"),S("18446744073709551615"),S("1")),S("18446744073709551616"));
    expect(CALL(exact,S("add"),S("rational"),S("1/3"),S("1/6")),S("1/2"));
    expect(CALL(exact,S("mul"),S("decimal"),S("-0.125"),S("2")),S("-0.25"));
    ERROR(exact,S("div"),S("rational"),S("1"),S("0"));
    format(S("json")); format(S("toml")); format(S("yaml"));
    expect(CALL(binary,S("encode"),S("shift_jis"),S("あ")),S("\x82\xa0"));
    expect(CALL(binary,S("decode"),S("shift_jis"),S("\x82\xa0")),S("あ"));
    expect(CALL(binary,S("encode"),S("utf-16be"),S("あ")),S("\x30\x42"));
    ERROR(binary,S("decode"),S("utf-8"),S("\xff"));
    return 0;
}
