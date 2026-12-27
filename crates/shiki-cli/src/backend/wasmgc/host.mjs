// Portable browser & edge WasmGC host runtime (ADR 0283, 0288, 0290, 0432).
// Zero Node-only APIs: uses only Web Standard `TextEncoder`, `TextDecoder`,
// `DataView`, `Uint8Array`, `WebAssembly`, optional clocks, timers and crypto.
// Works identically in browsers, Cloudflare Workers, Deno, Bun, and Node.js 24+.

import {
  fmPow, fmAtan2, fmHypot, fmSin, fmCos, fmTan, fmAsin, fmAcos, fmAtan,
  fmExp, fmLog, fmLog10, fmLog2, fmSinh, fmCosh, fmTanh, fmCbrt,
} from "../javascript/fmath.mjs";
import { createJsonHost } from "./json.mjs";
import { createRegexHost } from "./regex.mjs";
import { createCryptoHost } from "./crypto.mjs";
import { COMPUTE_CAPABILITIES, createComputeHost } from "./compute.mjs";
import { exchangePacket } from "../javascript/normalization.mjs";
import { createFormatsHost, createPacketHost } from "./formats.mjs";

const UTF8_ENC = new TextEncoder();
// The most UTF-8 bytes one case conversion makes on Wasm (ADR 0354).
const TEXT_LIMIT = 1048576;
// `ignoreBOM: true` ensures leading U+FEFF is preserved verbatim across UTF-8 bridge.
const UTF8_DEC = new TextDecoder("utf-8", { fatal: false, ignoreBOM: true });

export class WasmGcHostError extends Error {
  constructor(code, message, cause) {
    super(message, cause !== undefined ? { cause } : undefined);
    this.name = "WasmGcHostError";
    this.code = code;
  }
}

let cachedJsStringSupport = null;

/** Probe whether this WebAssembly engine supports `{ builtins: ["js-string"] }`. */
export function supportsJsStringBuiltins() {
  if (cachedJsStringSupport !== null) return cachedJsStringSupport;
  try {
    // Minimal valid module importing `wasm:js-string.length : (externref) -> i32`.
    const probe = new Uint8Array([
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      0x01, 0x06, 0x01, 0x60, 0x01, 0x6f, 0x01, 0x7f,
      0x02, 0x19, 0x01,
      0x0e, 0x77, 0x61, 0x73, 0x6d, 0x3a, 0x6a, 0x73, 0x2d, 0x73, 0x74, 0x72, 0x69, 0x6e, 0x67,
      0x06, 0x6c, 0x65, 0x6e, 0x67, 0x74, 0x68,
      0x00, 0x00,
    ]);
    const mod = new WebAssembly.Module(probe, { builtins: ["js-string"] });
    cachedJsStringSupport = !WebAssembly.Module.imports(mod).some(i => i.module === "wasm:js-string");
  } catch {
    cachedJsStringSupport = false;
  }
  return cachedJsStringSupport;
}

/** Inspect a compiled `WebAssembly.Module` to report its required capabilities. */
export function requiredCapabilities(module) {
  const imports = WebAssembly.Module.imports(module);
  const exports = WebAssembly.Module.exports(module);
  const modules = new Set(imports.map(i => i.module));
  const hostNames = new Set(imports.filter(i => i.module === "shiki:host").map(i => i.name));
  const exportNames = new Set(exports.map(e => e.name));
  // When compiled with `{ builtins: ["js-string"] }`, the engine consumes the
  // `wasm:js-string` import at compile time; `__shiki_u16_get` / `__shiki_u16_set`
  // exports still identify a module emitted for `wasm:js-string` interop.
  const jsStringBuiltins = modules.has("wasm:js-string")
    || exportNames.has("__shiki_u16_get")
    || exportNames.has("__shiki_u16_set");
  return {
    imports,
    capabilities: {
      json: modules.has("shiki:json"),
      ...(modules.has("shiki:clock") ? { clock: true } : {}),
      ...(modules.has("shiki:entropy") ? { entropy: true } : {}),
      ...(modules.has("shiki:unicode") ? { unicode: true } : {}),
      ...(modules.has("shiki:async") || modules.has("shiki:clock") || modules.has("shiki:entropy")
        || WebAssembly.Module.customSections(module, "shiki.async").length ? { async: true } : {}),
      regex: modules.has("shiki:regex"),
      crypto: modules.has("shiki:crypto"),
      // The other compute domains (ADR 0357) appear only when they are needed.
      ...Object.fromEntries(COMPUTE_CAPABILITIES.filter(name => modules.has("shiki:" + name)).map(name => [name, true])),
      // Listed only for a module that imports it (ADR 0371).
      ...(modules.has("shiki:formats") ? { formats: true } : {}),
      math: hostNames.has("math"),
      jsStringBuiltins,
    },
  };
}

/** Build the portable JS fallback polyfill for `wasm:js-string` when native
 * `{ builtins: ["js-string"] }` is unavailable or disabled. Uses the module's
 * exported `__shiki_u16_get` / `__shiki_u16_set` array accessors after link. */
function createJsStringPolyfill(getExports) {
  const CHUNK = 8192;
  return {
    fromCharCodeArray(arr, start, end) {
      const get = getExports().__shiki_u16_get;
      let out = "";
      for (let i = start; i < end; i += CHUNK) {
        const stop = Math.min(i + CHUNK, end);
        const codes = new Array(stop - i);
        for (let k = i; k < stop; k++) codes[k - i] = get(arr, k);
        out += String.fromCharCode(...codes);
      }
      return out;
    },
    intoCharCodeArray(str, arr, start) {
      const set = getExports().__shiki_u16_set;
      const n = str.length;
      for (let i = 0; i < n; i++) set(arr, start + i, str.charCodeAt(i));
      return n;
    },
    length(str) { return str.length; },
  };
}

/** Create the portable capability-gated host imports for a WasmGC module. */
// Packed change points generated by shiki-syntax/tests/selfhost_unicode.rs.
const xidRanges = [0,194,232,263,364,382,384,391,492,683,684,727,728,734,736,747,748,771,860,867,988,995,2824,2843,2888,2947,2964,2995,2996,3003,3004,3074,3523,3540,3547,3552,3567,3576,3583,3584,3611,3614,3619,3628,3635,3636,3643,3720,3727,4056,4063,4616,4622,4640,4651,5312,5319,5468,5475,5480,5507,5668,5679,5684,5702,5880,5886,5888,5894,5900,5906,5912,5918,5928,5955,6060,6079,6092,6210,6252,6275,6446,6568,6587,6594,6599,6992,6999,7002,7028,7038,7063,7070,7076,7082,7099,7106,7147,7156,7167,7168,7235,7238,7243,7362,7468,7479,7834,7879,7880,7938,7979,8110,8147,8152,8171,8172,8182,8184,8195,8282,8299,8302,8339,8342,8355,8358,8376,8451,8550,8560,8579,8620,8643,8736,8743,8768,8798,8835,9002,9096,9102,9235,9450,9463,9466,9539,9542,9571,9610,9616,9626,9664,9671,9734,9744,9751,9780,9791,9796,9807,9892,9899,9924,9931,9932,9947,9960,9970,9975,9978,10004,10014,10020,10030,10043,10044,10078,10080,10099,10104,10111,10122,10128,10138,10179,10184,10227,10228,10234,10236,10246,10256,10263,10284,10303,10308,10319,10404,10411,10436,10443,10448,10455,10460,10467,10472,10482,10484,10490,10508,10526,10532,10542,10552,10566,10568,10599,10612,10619,10620,10650,10699,10710,10712,10758,10768,10775,10808,10815,10824,10831,10916,10923,10948,10955,10960,10967,10984,10994,10999,11002,11032,11038,11048,11054,11064,11075,11076,11139,11146,11152,11162,11200,11239,11242,11264,11270,11280,11287,11316,11327,11332,11343,11428,11435,11460,11467,11472,11479,11496,11506,11511,11514,11540,11550,11556,11566,11576,11598,11616,11635,11640,11647,11658,11664,11674,11712,11719,11720,11786,11791,11792,11799,11820,11835,11844,11851,11864,11879,11884,11891,11892,11899,11904,11919,11924,11939,11948,11963,12008,12026,12044,12058,12068,12074,12088,12099,12100,12126,12128,12186,12224,12290,12311,12340,12347,12356,12363,12452,12459,12520,12530,12535,12538,12564,12570,12580,12586,12600,12630,12636,12643,12652,12659,12664,12675,12682,12688,12698,12736,12803,12806,12816,12823,12852,12859,12868,12875,12964,12971,13008,13015,13032,13042,13047,13050,13076,13082,13092,13098,13112,13142,13148,13171,13180,13187,13194,13200,13210,13248,13255,13262,13264,13314,13331,13364,13371,13380,13387,13550,13559,13562,13588,13594,13604,13610,13627,13628,13651,13662,13664,13695,13706,13712,13722,13760,13803,13824,13830,13840,13847,13916,13931,14024,14031,14064,14071,14072,14083,14108,14122,14124,14142,14164,14170,14172,14178,14208,14234,14272,14282,14288,14343,14534,14539,14542,14572,14595,14622,14652,14658,14696,14855,14860,14867,14868,14875,14892,14899,14992,14999,15000,15007,15046,15051,15054,15095,15096,15107,15124,15131,15132,15138,15164,15170,15208,15219,15232,15363,15364,15458,15464,15490,15528,15574,15576,15582,15584,15590,15592,15610,15619,15648,15655,15796,15814,15892,15898,15907,15926,15968,15974,16116,16154,16156,16387,16558,16639,16642,16680,16707,16730,16747,16762,16775,16778,16791,16798,16827,16838,16855,16906,16955,16958,17016,17027,17176,17183,17184,17207,17208,17219,17388,17395,18724,18731,18744,18755,18780,18787,18788,18795,18808,18819,18980,18987,19000,19011,19140,19147,19160,19171,19196,19203,19204,19211,19224,19235,19292,19299,19524,19531,19544,19555,19820,19830,19840,19878,19912,19971,20032,20099,20440,20451,20472,20487,22964,22975,23040,23047,23148,23171,23468,23483,23524,23555,23626,23640,23679,23754,23764,23811,23882,23888,23939,23988,23995,24004,24010,24016,24067,24274,24400,24415,24416,24435,24438,24440,24450,24488,24622,24632,24638,24680,24707,25060,25091,25254,25259,25260,25283,25560,25603,25724,25730,25776,25794,25840,25882,25923,26040,26051,26068,26115,26288,26307,26408,26434,26476,26627,26718,26736,26755,26966,27004,27010,27124,27134,27176,27202,27240,27295,27296,27330,27384,27390,27588,27650,27671,27858,27927,27956,27970,28008,28078,28112,28162,28175,28294,28347,28354,28395,28570,28624,28675,28818,28896,28930,28968,28983,28994,29035,29176,29187,29228,29251,29420,29431,29440,29506,29516,29522,29607,29622,29627,29650,29655,29662,29675,29676,29699,30466,30723,31832,31843,31864,31875,32024,32035,32056,32067,32096,32103,32104,32111,32112,32119,32120,32127,32248,32259,32468,32475,32500,32507,32508,32523,32532,32539,32564,32579,32592,32603,32624,32643,32692,32715,32724,32731,32756,32818,32824,33022,33028,33106,33108,33223,33224,33279,33280,33343,33408,33602,33652,33670,33672,33686,33732,33803,33804,33823,33824,33835,33872,33879,33880,33891,33912,33939,33940,33947,33948,33955,33956,33963,34024,34035,34048,34071,34088,34107,34108,34179,34340,45059,45972,45999,46014,46027,46032,46083,46232,46239,46240,46263,46264,46275,46496,46527,46528,46590,46595,46684,46723,46748,46755,46780,46787,46812,46819,46844,46851,46876,46883,46908,46915,46940,46947,46972,46978,47104,49175,49184,49287,49322,49344,49351,49368,49379,49396,49415,49756,49766,49772,49783,49792,49799,50158,50163,50176,50199,50368,50375,50748,50819,50944,51139,51200,53251,79616,79875,168500,168771,168952,168963,170036,170051,170114,170155,170160,170243,170430,170432,170450,170488,170495,170618,170627,170946,170952,171103,171136,171147,171556,171567,171896,171915,171916,171975,172042,172047,172058,172063,172078,172083,172174,172192,172210,172212,172291,172496,172546,172555,172754,172824,172866,172904,172930,173003,173024,173039,173040,173047,173054,173099,173210,173240,173251,173342,173392,173443,173556,173570,173587,173774,173828,173887,173890,173928,173955,173974,173979,174018,174059,174076,174083,174246,174300,174339,174350,174355,174386,174392,174402,174440,174467,174556,174571,174574,174587,174786,174791,174794,174807,174814,174823,174842,174851,174854,174859,174860,174959,174968,174979,175022,175040,175051,175062,175068,175111,175132,175143,175164,175175,175196,175235,175260,175267,175292,175299,175468,175475,175528,175539,175544,175555,176014,176044,176050,176056,176066,176104,176131,220816,220867,220956,220975,221168,254979,256440,256451,256872,257027,257052,257103,257120,257143,257146,257151,257188,257195,257244,257251,257268,257275,257276,257283,257288,257295,257300,257307,257736,257871,258424,258451,259320,259395,259648,259659,259872,260035,260072,260098,260160,260226,260288,260302,260308,260406,260416,260551,260552,260559,260560,260575,260576,260583,260584,260591,260592,260599,260600,260607,261108,261186,261224,261255,261356,261374,261376,261383,261484,261526,261531,261754,261763,261884,261899,261920,261931,261952,261963,261984,261995,262004,262147,262192,262199,262300,262307,262380,262387,262392,262399,262456,262467,262520,262659,263148,263427,263636,264182,264184,264707,264820,264835,265028,265090,265092,265219,265344,265399,265516,265539,265690,265708,265731,265848,265859,266000,266019,266048,266055,266072,266243,266872,266882,266920,266947,267088,267107,267248,267267,267424,267459,267664,267715,267756,267763,267820,267827,267852,267859,267864,267871,267912,267919,267976,267983,268008,268015,268020,268035,268240,268291,269532,269571,269656,269699,269728,269827,269848,269855,270020,270027,270080,270339,270360,270371,270372,270379,270552,270559,270564,270579,270580,270591,270680,270723,270812,270851,270972,271235,271308,271315,271320,271363,271448,271491,271592,271619,271720,271875,272096,272123,272128,272387,272390,272400,272406,272412,272434,272451,272464,272471,272480,272487,272600,272610,272620,272638,272640,272771,272884,272899,273012,273155,273184,273191,273302,273308,273411,273624,273667,273752,273795,273868,273923,273992,274435,274724,274947,275148,275203,275404,275459,275602,275616,275650,275688,275714,275755,275864,275878,275896,275903,275992,276995,277160,277166,277172,277187,277192,277259,277280,277294,277312,277351,277436,277442,277507,277620,277663,277664,277699,277786,277828,277955,278026,278040,278211,278292,278403,278492,278530,278543,278754,278812,278938,278983,278990,278999,279000,279038,279055,279234,279276,279306,279308,279363,279460,279490,279528,279554,279567,279710,279764,279770,279808,279827,279830,279839,279840,279875,280014,280016,280027,280028,280066,280079,280270,280327,280340,280358,280372,280378,280427,280428,280435,280436,280579,280648,280655,280754,280800,280826,280831,280838,280840,281091,281116,281123,281124,281131,281144,281151,281208,281215,281252,281283,281470,281516,281538,281576,281602,281616,281623,281652,281663,281668,281679,281764,281771,281796,281803,281808,281815,281832,281838,281847,281850,281876,281886,281892,281902,281912,281923,281924,281950,281952,281975,281994,282000,282010,282036,282050,282068,282115,282152,282159,282160,282171,282172,282179,282328,282335,282338,282372,282378,282380,282390,282392,282398,282412,282418,282439,282442,282447,282448,282502,282508,282627,282838,282911,282924,282946,282984,283002,283007,283016,283139,283330,283411,283416,283423,283424,283458,283496,284163,284350,284376,284386,284420,284515,284530,284536,284675,284866,284932,284947,284948,284994,285032,285187,285358,285411,285412,285442,285480,285506,285584,285699,285804,285814,285872,285890,285928,285955,285980,286723,286898,286956,287363,287618,287656,287743,287772,287783,287784,287795,287824,287831,287836,287843,287938,287960,287966,287972,287982,287999,288002,288007,288010,288016,288066,288104,288387,288416,288427,288582,288608,288618,288647,288648,288655,288658,288660,288771,288774,288815,288974,289003,289006,289020,289054,289056,289091,289094,289139,289322,289384,289399,289400,289475,289764,289835,289836,290178,290208,290563,290692,290754,290792,290819,290852,290859,291006,291036,291042,291075,291076,291138,291176,291275,291392,291402,291488,291494,291548,291843,291868,291875,291880,291887,292038,292060,292074,292076,292082,292088,292094,292123,292126,292128,292162,292200,292227,292248,292255,292260,292267,292394,292412,292418,292424,292430,292451,292452,292482,292520,292547,292720,292738,292776,292802,292807,292808,293763,293838,293852,293890,293899,293902,293907,293956,293963,294098,294124,294138,294156,294210,294252,294595,294596,294915,298600,299011,299456,299479,300304,300355,301596,310851,311236,311299,315584,315650,315655,315678,315736,315779,331756,331779,334108,361475,361594,361704,368643,370916,370947,371068,371074,371112,371139,371452,371458,371496,371523,371640,371650,371668,371715,371906,371932,371971,371984,372034,372072,372111,372192,372215,372288,374019,374196,374210,374248,375043,375296,375427,375524,375535,375632,375811,376108,376126,376131,376134,376352,376382,376399,376448,376707,376712,376719,376722,376724,376770,376779,376796,376835,406380,406527,406660,407043,407500,407555,411208,411267,411468,442307,442320,442327,442352,442359,442364,442371,443556,443595,443596,443715,443724,443735,443736,443795,443812,443843,445424,454659,455084,455107,455156,455171,455204,455235,455272,455286,455292,472002,472040,474114,474296,474306,474396,476318,476324,476566,476584,476598,476620,476654,476684,476694,476720,476842,476856,477450,477460,477506,477516,477550,477556,477566,477568,477698,477704,479235,479572,479579,479860,479867,479872,479883,479884,479895,479900,479911,479924,479931,479976,479983,479984,479991,480016,480023,480280,480287,480300,480311,480340,480347,480372,480379,480488,480495,480508,480515,480532,480539,480540,480555,480580,480587,481948,481955,482052,482059,482156,482163,482284,482291,482388,482395,482516,482523,482620,482627,482748,482755,482852,482859,482980,482987,483084,483091,483120,483130,483328,485378,485596,485614,485812,485846,485848,485906,485908,485998,486016,486022,486080,490499,491016,491075,491100,491319,491522,491548,491554,491620,491630,491656,491662,491668,491674,491692,491715,491960,492094,492096,492547,492724,492738,492767,492792,492802,492840,492859,492860,494147,494266,494268,494339,494514,494568,496451,496562,496616,497475,497594,497603,497606,497644,498435,498556,498563,498574,498579,498586,498591,498618,498627,498646,498648,498683,498688,499587,499612,499619,499632,499639,499644,499651,499708,499715,500500,500546,500572,500739,501010,501039,501040,501058,501096,505859,505872,505879,505984,505991,505996,506003,506004,506015,506016,506023,506060,506067,506080,506087,506088,506095,506096,506123,506124,506143,506144,506151,506152,506159,506160,506167,506176,506183,506188,506195,506196,506207,506208,506215,506216,506223,506224,506231,506232,506239,506240,506247,506252,506259,506260,506271,506284,506291,506316,506323,506336,506343,506356,506363,506364,506371,506408,506415,506480,506503,506512,506519,506536,506543,506608,520130,520168,524291,695168,695299,712828,712835,735928,735939,765828,765891,768376,778243,780408,786435,806188,806211,840168,999427,1044736,3671042,3672000];
function xid(code, bit) {
  let lo = 0, hi = xidRanges.length;
  while (lo + 1 < hi) {
    const mid = (lo + hi) >>> 1;
    if ((xidRanges[mid] >>> 2) <= code) lo = mid;
    else hi = mid;
  }
  return (xidRanges[lo] & bit) !== 0;
}

function monotonicMillis() {
  const ms = globalThis.performance?.now?.();
  if (!Number.isFinite(ms) || ms < 0) throw new WasmGcHostError("SHK-B002", "invalid monotonic clock");
  return ms;
}

// ADR 0432. Split the conversion at whole milliseconds so a long-lived
// host never rounds a large integral nanosecond count through Number.
function clockImports(denied) {
  let origin, last = 0n;
  return {
    now_millis() {
      if (denied) return -1n;
      const ms = Date.now();
      if (!Number.isSafeInteger(ms) || ms < 0) throw new WasmGcHostError("SHK-B002", "invalid wall clock");
      return BigInt(ms);
    },
    monotonic_nanos() {
      if (denied) return -1n;
      const ms = monotonicMillis();
      origin ??= ms;
      const elapsed = ms - origin;
      const whole = Math.floor(elapsed);
      const ns = BigInt(whole) * 1000000n + BigInt(Math.round((elapsed - whole) * 1e6));
      if (ns > 0x7fffffffffffffffn) throw new WasmGcHostError("SHK-B002", "monotonic clock overflow");
      if (ns > last) last = ns;
      return last;
    },
  };
}

// There is at most one live timer, for the next deadline of the entire
// executor. A host can wake early, so check again before resuming Wasm.
function waitForTimer(ms, signal) {
  return new Promise((resolve, reject) => {
    if (typeof setTimeout !== "function" || typeof clearTimeout !== "function") {
      throw new WasmGcHostError("SHK-B002", "host timers unavailable");
    }
    const end = monotonicMillis() + ms;
    let timer;
    function finish(error) {
      clearTimeout(timer);
      signal?.removeEventListener("abort", abort);
      if (error !== undefined) reject(error);
      else resolve();
    }
    function abort() { finish(signal.reason); }
    function wake() {
      try {
        clearTimeout(timer);
        const left = end - monotonicMillis();
        if (left > 0) timer = setTimeout(wake, Math.ceil(left));
        else finish();
      } catch (error) { finish(error); }
    }
    signal?.addEventListener("abort", abort, { once: true });
    if (signal?.aborted) abort();
    else wake();
  });
}

// One request fits Web Crypto's 65,536-byte quota. Consume each byte once,
// in order, and clear the temporary buffer even if a later request fails.
function entropyImports(bridge, denied) {
  const empty = new Uint8Array(0);
  let data = empty, at = 0;
  function bytes(n) {
    // ADR 0453: 2 is policy denial, distinct from 1 (OS entropy unavailable).
    if (denied) return 2;
    data.fill(0);
    at = 0;
    if (!Number.isInteger(n) || n < 0 || n > 65536) throw new RangeError("invalid entropy length");
    data = n === 0 ? empty : new Uint8Array(n);
    try {
      if (n) globalThis.crypto.getRandomValues(data);
      return 0;
    } catch {
      data.fill(0);
      data = empty;
      return 1;
    }
  }
  return {
    bytes,
    byte(i) {
      if (i !== at || i >= data.length) throw new RangeError("invalid entropy offset");
      const value = data[i];
      data[at++] = 0;
      return value;
    },
    v4() {
      const status = bytes(16);
      if (status) return status;
      data[6] = (data[6] & 15) | 64;
      data[8] = (data[8] & 63) | 128;
      const hex = Array.from(data, b => b.toString(16).padStart(2, "0")).join("");
      data.fill(0);
      bridge.stage([hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-"));
      return 0;
    },
  };
}

export function createHost(options = {}) {
  return prepareHost(options).host;
}

function prepareHost(options) {
  const writeOut = options.stdout ?? (() => {});
  const writeErr = options.stderr ?? (() => {});
  const permissions = {
    json: true,
    ...Object.fromEntries(COMPUTE_CAPABILITIES.map(name => [name, true])),
    formats: true,
    unicode: true,
    ...(options.permissions ?? {}),
  };

  let boundModule = null;
  let boundExports = null;
  const legacyStack = [];
  let pending = false;
  let trapReport = null;
  let computed = null;
  const saved = [];
  const faults = new Map();
  let bytes = [];
  let output = "";
  const marks = [];
  // The UTF-8 size of the output since a measured mark, or -1.
  let size = -1;
  let taken = new Uint8Array(0);
  let useJsStrings = options.useJsStrings ?? true;

  function flush() {
    if (bytes.length === 0) return "";
    const chunk = UTF8_DEC.decode(Uint8Array.from(bytes));
    bytes = [];
    return chunk;
  }
  function quote(s, q = '"') {
    const escapes = { "\n": "\\n", "\r": "\\r", "\t": "\\t", "\0": "\\0", "\\": "\\\\", [q]: "\\" + q };
    return q + s.replace(/["'\\\p{Cc}]/gu, c =>
      escapes[c] ?? (c === '"' || c === "'" ? c : "\\u{" + c.codePointAt(0).toString(16) + "}")) + q;
  }
  function append(text) {
    output += text;
    if (size >= 0) size += UTF8_ENC.encode(text).length;
  }
  function captured() {
    output += flush();
    size = -1;
    const start = marks.pop();
    const text = output.slice(start);
    output = output.slice(0, start);
    return text;
  }

  // Rust's `{}`, `{:e}` and `{:.n}` of an f64 (ADR 0288).
  const view = new DataView(new ArrayBuffer(8));
  // The shortest digits that read back as x != 0 (finite). When two of that
  // length are equally close, ECMAScript picks the even last digit and Rust
  // the larger one, as `shortest` of the JavaScript runtime.
  function digits(x) {
    x = Math.abs(x);
    const [m, e] = x.toExponential().split("e");
    const d = m.replace(".", "");
    const last = Number(d.at(-1));
    if (last === 9) return [d, Number(e)];
    const up = d.slice(0, -1) + (last + 1);
    if (Number(up[0] + "." + up.slice(1) + "e" + e) !== x) return [d, Number(e)];
    // x = mant * 2^exp exactly; the tie is x = (2 * d + 1) * 10^k / 2.
    const [, mant, exp] = exact(x);
    const k = Number(e) - (d.length - 1);
    let left = 2n * mant, right = 2n * BigInt(d) + 1n;
    if (exp >= 0) left <<= BigInt(exp); else right <<= BigInt(-exp);
    if (k >= 0) right *= 10n ** BigInt(k); else left *= 10n ** BigInt(-k);
    return [left === right ? up : d, Number(e)];
  }
  function special(x) {
    if (Number.isNaN(x)) return "NaN";
    if (x === Infinity) return "inf";
    if (x === -Infinity) return "-inf";
  }
  // The nearest decimal may miss the wider upper interval at a power
  // of two. Try its neighbour at the same precision before adding a digit.
  function shortestF32(x) {
    const a = Math.abs(x);
    for (let n = 0; n < 9; n++) {
      const text = a.toExponential(n);
      const y = Number(text);
      if (Math.fround(y) === a) return Math.sign(x) * y;
      const [m, e] = text.split("e");
      const up = Number((Number(m.replace(".", "")) + 1) + "e" + (Number(e) - n));
      if (Math.fround(up) === a) return Math.sign(x) * up;
    }
    return x;
  }

  function display(x) {
    const s = special(x);
    if (s) return s;
    const sign = x < 0 || Object.is(x, -0) ? "-" : "";
    if (x === 0) return sign + "0";
    const [d, e] = digits(x);
    if (e < 0) return sign + "0." + "0".repeat(-e - 1) + d;
    if (d.length <= e + 1) return sign + d + "0".repeat(e + 1 - d.length);
    return sign + d.slice(0, e + 1) + "." + d.slice(e + 1);
  }
  function exponent(x) {
    const s = special(x);
    if (s) return s;
    const sign = x < 0 || Object.is(x, -0) ? "-" : "";
    if (x === 0) return sign + "0e0";
    const [d, e] = digits(x);
    return sign + d[0] + (d.length > 1 ? "." + d.slice(1) : "") + "e" + e;
  }
  function exact(x) {
    view.setFloat64(0, x);
    const bits = view.getBigUint64(0);
    const exp = Number((bits >> 52n) & 0x7ffn);
    const frac = bits & ((1n << 52n) - 1n);
    return [bits >> 63n ? "-" : "", exp ? frac | (1n << 52n) : frac, exp ? exp - 1075 : -1074];
  }
  function divide(num, den) {
    const q = num / den, r = num % den;
    return 2n * r > den || (2n * r === den && q % 2n === 1n) ? q + 1n : q;
  }
  function exponentFixed(x, n) {
    const s = special(x);
    if (s) return s;
    const [sign, m, e] = exact(x);
    let big = 0n, k = 0;
    if (m !== 0n) {
      k = Number(Math.abs(x).toExponential().split("e")[1]);
      for (;;) {
        const shift = n - k;
        let num = m, den = 1n;
        if (e >= 0) num <<= BigInt(e); else den <<= BigInt(-e);
        if (shift >= 0) num *= 10n ** BigInt(shift); else den *= 10n ** BigInt(-shift);
        big = divide(num, den);
        if (big >= 10n ** BigInt(n + 1)) k += 1;
        else if (big < 10n ** BigInt(n)) k -= 1;
        else break;
      }
    }
    const t = big.toString().padStart(n + 1, "0");
    return sign + t[0] + (n > 0 ? "." + t.slice(1) : "") + "e" + k;
  }
  function magnitude(x) {
    const a = Math.abs(x);
    return x !== 0 && Number.isFinite(x) && !(a >= 1e-6 && a < 1e9) ? exponent(x) : display(x);
  }
  function fixed(x, n) {
    const s = special(x);
    if (s) return s;
    const [sign, m, e] = exact(x);
    let q = m * 10n ** BigInt(n);
    if (e >= 0) q <<= BigInt(e);
    else {
      const d = 1n << BigInt(-e);
      const r = q % d;
      q /= d;
      if (2n * r > d || (2n * r === d && q % 2n === 1n)) q += 1n;
    }
    let t = q.toString().padStart(n + 1, "0");
    if (n > 0) t = t.slice(0, -n) + "." + t.slice(-n);
    return sign + t;
  }
  function parseF64(text) {
    if (!/^[+-]?(inf|infinity|nan|(\d+\.?\d*|\.\d+)(e[+-]?\d+)?)$/i.test(text)) return null;
    const t = text.replace(/^([+-]?)inf(inity)?$/i, "$1Infinity").replace(/^[+-]?nan$/i, "NaN");
    return Number(t);
  }
  const properties = {
    64: /\p{White_Space}/u, 65: /\p{Alphabetic}/u, 66: /\p{N}/u,
    67: /[\p{Alphabetic}\p{N}]/u, 68: /\p{Uppercase}/u, 69: /\p{Lowercase}/u,
  };
  const mathOps = [
    (a, b) => a % b, (a, b) => fmPow(a, b), (a, b) => fmAtan2(a, b), (a, b) => fmHypot(a, b),
    fmSin, fmCos, fmTan, fmAsin, fmAcos, fmAtan, fmExp, fmLog, fmLog10, fmLog2,
    fmSinh, fmCosh, fmTanh, fmCbrt,
  ];

  // Convert the captured text in place. A result over the limit records the
  // text of the trap that the module raises next.
  function mapCase(upper) {
    const start = marks[marks.length - 1];
    const text = output.slice(start);
    const mapped = upper ? text.toUpperCase() : text.toLowerCase();
    // A UTF-16 code unit takes at most three UTF-8 bytes.
    if (mapped.length > TEXT_LIMIT / 3) {
      const size = UTF8_ENC.encode(mapped).length;
      if (size > TEXT_LIMIT) {
        if (!pending) {
          computed = `SHK-R007 String.${upper ? "to_upper" : "to_lower"} output is ${size} bytes, over the limit of ${TEXT_LIMIT} bytes (${TEXT_LIMIT / 1048576} MiB)`;
        }
        return false;
      }
    }
    output = output.slice(0, start) + mapped;
    return true;
  }

  // Shared bridge object used by json/regex/crypto host boundaries.
  const bridge = {
    get useJsStrings() { return useJsStrings; },
    capture: captured,
    printInteger(text) { append(flush()); append(text); },
    stage(text) {
      marks.push(output.length);
      output += text;
    },
  };

  // Engine traps and stack overflows can bypass catch_all_ref, leaving
  // ACTIVE set. A synchronous guest can only be re-entered from an import.
  // The managed driver also owns the instance across JSPI suspension.
  let importDepth = 0, admitting = false;
  function track(fn) {
    return (...args) => {
      importDepth++;
      try { return fn(...args); }
      finally { importDepth--; }
    };
  }

  function enter() {
    if (importDepth || ((timerModule || running) && !entering)) {
      throw new WasmGcHostError("SHK-B002", "use await host.main() for timer modules and avoid re-entry");
    }
    // A root timer resumes in a new Wasm entry. A sibling can still own a
    // stored fault, so discard those only on a new invocation.
    if (entering !== "resume") {
      saved.length = 0;
      faults.clear();
    }
    entering = null;
    legacyStack.length = marks.length = bytes.length = 0;
    output = "";
    pending = false;
    computed = trapReport = null;
    return 0;
  }

  const shikiHost = {
    enter,
    // Modules built before ADR 0439 imported this on every call and return.
    frame(id) {
      if (id === -0x80000000) return enter();
      if (id >= 0) legacyStack.push(id);
      else if (id === -1) legacyStack.pop();
      else if (id <= -3) legacyStack.length = -3 - id;
      return legacyStack.length;
    },
    print(op, type, value) {
      if (type === 3) { bytes.push(Number(value)); return; }
      const chunk = flush();
      append(type === 4 && op ? quote(chunk) : chunk);
      if (type < 3) append(type === 0 ? String(value) : type === 1 ? String(!!value) : "()");
      if (type === 5) {
        const text = output + (op ? "\n" : "");
        output = "";
        if (op === 3 && globalThis.process?.env?.SHIKI_NO_DBG === "1") return;
        if (op === 2 || op === 3) writeErr(text); else writeOut(text);
      }
      if (type === 7) {
        view.setBigInt64(0, value);
        let x = view.getFloat64(0);
        if ((op === -1 || op === -3) && x && Number.isFinite(x)) {
          x = shortestF32(x);
        }
        if (op < 0) {
          const debug = op !== -1;
          append(debug && x && (Math.abs(x) < 1e-4 || Math.abs(x) >= 1e16)
            ? exponent(x) : display(x) + (debug && Number.isInteger(x) ? ".0" : ""));
          return;
        }
        append(op === 0 ? display(x) : op === 1 ? exponent(x) : op === 32 ? magnitude(x)
          : op >= 64 ? exponentFixed(x, op - 64) : fixed(x, op - 2));
      }
      if (type === 8) {
        const c = String.fromCodePoint(Number(value));
        append(op ? quote(c, "'") : c);
      }
      if (type === 9) {
        marks.push(output.length);
        size = op ? 0 : -1;
      }
      if (type === 11) {
        // A trap in a cleanup must not replace the text of the first one.
        const text = captured();
        if (!pending) computed = text;
      }
    },
    print_str(op, str) {
      append(flush());
      append(op ? quote(str) : str);
    },
    math(op, a, b) {
      if (op < 32) return mathOps[op](a, b);
      if (op === 32 || op === 33) {
        const x = parseF64(captured());
        return op === 32 ? (x ?? NaN) : Number(x !== null);
      }
      if (op === 34 || op === 35) return Number(!mapCase(op === 34));
      if (op === 70 || op === 71) return Number(xid(a, op - 69));
      return Number(properties[op].test(String.fromCodePoint(a)));
    },
    take(i) {
      if (i === -2) return size + bytes.length;
      if (i >= 0) return taken[i];
      taken = UTF8_ENC.encode(captured());
      return taken.length;
    },
    take_str() {
      return captured();
    },
    trap(id, a, b, length) {
      // The trap of a task stays with the task until its parent fails with it
      // (compiler/wasm_tasks.shiki). `a` is the number of a stored trap.
      if (id === -2) { saved.push([pending, trapReport, computed]); [pending, trapReport, computed] = [false, null, null]; return; }
      if (id === -3) { [pending, trapReport, computed] = saved.pop(); return; }
      if (id === -4) { faults.set(a, [pending, trapReport, computed]); return; }
      if (id === -5) { if (!pending && faults.has(a)) [pending, trapReport, computed] = faults.get(a); return; }
      if (id === -6) { faults.delete(a); return; }
      // Cleanups must not print the rest of an interrupted value.
      output = "";
      marks.length = 0;
      bytes.length = 0;
      if (pending) return;
      pending = true;
      const [data] = WebAssembly.Module.customSections(boundModule, "shiki.sites");
      const sites = JSON.parse(UTF8_DEC.decode(new Uint8Array(data)));
      // Snapshot before throwing. Unwind handlers, task polls and the
      // outer entry restore the live prefix as they leave.
      const readSite = boundExports.__shiki_site;
      const callers = [];
      if (typeof readSite === "function") {
        for (let i = 0; i < 10000; i++) {
          const index = readSite(i);
          if (index === -1) break;
          callers.push(sites[index]);
        }
      } else {
        for (const index of legacyStack) callers.push(sites[index]);
      }
      callers.reverse();
      const site = id === -1
        ? [...(callers.shift() ?? ["main", 0, 0, 0]).slice(0, 4), "SHK-R005", "call depth limit exceeded"]
        : sites[id];
      if (computed !== null && id >= 0) {
        site[4] = computed.slice(0, 8);
        site[5] = computed.slice(9);
      } else if (site[4] === "SHK-R007" && (site[5] === "index" || site[5] === "view")) {
        const what = site[5] === "view" ? "view " + a + "..<" + b : "index " + a;
        site[5] = what + " out of bounds for length " + length;
      }
      trapReport = [site, ...callers];
    },
  };

  const imports = { "shiki:host": shikiHost };
  if (permissions.entropy === true) imports["shiki:entropy"] = entropyImports(bridge, options.denyEntropyReads);
  if (permissions.clock === true) imports["shiki:clock"] = clockImports(options.denyClockReads);
  // The driver yields between polls, outside all user frames. Only this
  // instance's private token means suspension. Traps keep their own path.
  const suspended = {};
  let delay, running = false, entering = null, timerModule = false, promisingMain;
  const jspi = typeof WebAssembly.Suspending === "function" && typeof WebAssembly.promising === "function";
  function timerDelay(ms) {
    if (!running || ms < 0n || ms > 10000n) throw new WasmGcHostError("SHK-B002", "invalid timer request");
    return Number(ms);
  }
  if (permissions.async === true) imports["shiki:async"] = {
    wait(ms) {
      delay = timerDelay(ms);
      throw suspended;
    },
    // A nested Task.run cannot unwind its caller. Never advance the
    // executor's shared time until this wait actually completes.
    wait_nested: jspi
      ? new WebAssembly.Suspending(ms => waitForTimer(timerDelay(ms), options.signal))
      : () => { throw new WasmGcHostError("SHK-B002", "nested Task.sleep requires WebAssembly Promise Integration"); },
  };
  if (permissions.json) imports["shiki:json"] = createJsonHost(bridge);
  if (permissions.regex) imports["shiki:regex"] = createRegexHost(bridge);
  if (permissions.crypto) imports["shiki:crypto"] = createCryptoHost(bridge);
  for (const name of COMPUTE_CAPABILITIES) {
    if (permissions[name]) imports["shiki:" + name] = { ...imports["shiki:" + name], ...createComputeHost(name, bridge) };
  }
  if (permissions.unicode) imports["shiki:unicode"] = createPacketHost(exchangePacket, 0x7fffffff,
    () => { throw new RangeError("shiki:unicode received a malformed packet"); });
  if (permissions.formats) imports["shiki:formats"] = createFormatsHost();

  // Leave the admission hooks outside the callback they guard. JSPI
  // Suspending objects are linked directly and protected by running.
  for (const namespace of Object.values(imports)) {
    for (const [name, fn] of Object.entries(namespace)) {
      if (typeof fn === "function" && fn !== enter && fn !== shikiHost.frame) namespace[name] = track(fn);
    }
  }

  const host = {
    imports,
    permissions,
    setUseJsStrings(v) { useJsStrings = v; },
    bind(module, instance) {
      boundModule = module;
      boundExports = instance.exports;
      // Native exports are frozen. Keep the original Wasm functions for
      // trap capture and JSPI, but expose only live sites to inspectors.
      const site = boundExports.__shiki_site;
      if (typeof site === "function") {
        const exports = Object.assign(Object.create(null), boundExports);
        exports.__shiki_site = i => !admitting && (importDepth || running) ? site(i) : -1;
        Object.defineProperty(instance, "exports", { value: Object.freeze(exports), configurable: true });
      }
      const timers = WebAssembly.Module.imports(module).filter(i => i.module === "shiki:async");
      timerModule = timers.length > 0;
      promisingMain = jspi && timers.some(i => i.name === "wait_nested")
        ? WebAssembly.promising(boundExports.main) : null;
      setStackBudget(instance, options.stackSize, promisingMain !== null);
    },
    async main() {
      if (running || importDepth) throw new WasmGcHostError("SHK-B002", "main is already running");
      running = true;
      try {
        let next = "start";
        for (;;) {
          options.signal?.throwIfAborted();
          entering = next;
          try { return promisingMain ? await promisingMain() : boundExports.main(); }
          catch (error) { if (error !== suspended) throw error; }
          await waitForTimer(delay, options.signal);
          next = "resume";
        }
      } finally { entering = null; running = false; }
    },
    polyfillImports() {
      return createJsStringPolyfill(() => boundExports);
    },
    get pending() { return pending; },
    get trapReport() { return trapReport; },
  };

  // Preserve namespace replacement and inherited methods without modifying
  // caller-owned objects. Even a custom enter must pass admission before
  // calling user code. The guest resets its old sites just after it returns.
  function linkImports(required, custom = {}) {
    const linked = { ...imports };
    for (const key of Object.keys(custom)) linked[key] = Object.create(null);
    for (const { module, name } of required) {
      if (!Object.hasOwn(custom, module)) continue;
      const fn = custom[module][name];
      const callback = typeof fn === "function" ? track(fn) : fn;
      if (module === "shiki:host" && name === "enter" && typeof fn === "function") {
        linked[module][name] = active => {
          enter();
          admitting = true;
          try { return callback(active); }
          finally { admitting = false; }
        };
      } else {
        linked[module][name] = callback;
      }
    }
    return linked;
  }
  return { host, linkImports };
}

// Host callbacks run on the same stack, so leave them 128 KiB. The guest
// takes 32 KiB more for the cleanups that run after a trap.
const STACK_RESERVE = (128 + 32) * 1024;
// WebAssembly.promising runs the entire entry on a separate stack, even
// before its first wait. Leave headroom below V8's 984 KiB default (ADR 0432).
const JSPI_STACK_LIMIT = 768 * 1024;
const PROBE_LIMIT = 4 * 1024 * 1024;
const PROBE_ARGS = new Array(256).fill(0);
const PROBE_FRAME = PROBE_ARGS.length * 8;

// A lower bound of the free stack. Each level passes 256 arguments of eight
// bytes. Stop at 4 MiB: the limit of the engine can exceed the real stack.
function freeStack() {
  let levels = 0;
  const descend = () => {
    levels++;
    if (levels * PROBE_FRAME < PROBE_LIMIT) descend.apply(null, PROBE_ARGS);
  };
  try {
    descend();
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
  return levels * PROBE_FRAME;
}

// The module traps with SHK-R005 before its frames exceed this budget
// (ADR 0269). `stackSize` is the stack limit in bytes of the calling thread.
function setStackBudget(instance, stackSize, usesJSPI) {
  const budget = instance.exports.__shiki_stack;
  if (!(budget instanceof WebAssembly.Global)) return;
  const size = stackSize ?? freeStack();
  if (!Number.isSafeInteger(size) || size <= 0) {
    throw new WasmGcHostError("SHK-B002", "stackSize must be a positive number of bytes");
  }
  const available = usesJSPI ? Math.min(size, JSPI_STACK_LIMIT) : size;
  budget.value = Math.min(Math.max(available - STACK_RESERVE, 0), 0x3fffffff);
}

/** Instantiate a Shiki WasmGC `.wasm` binary with capability enforcement and
 * automatic `wasm:js-string` built-in detection / fallback. Pass `stackSize`
 * in bytes when the thread has more stack than the default, for example with
 * `node --stack-size` or `resourceLimits.stackSizeMb`. JSPI entries cap
 * this estimate at 768 KiB before the 160 KiB reserve. For async programs
 * grant `permissions.async`, `permissions.clock` for reads and `permissions.entropy`
 * for OS randomness. Call
 * `await loaded.host.main()`. An optional AbortSignal cancels a timer. */
export async function instantiate(source, options = {}) {
  const mode = options.jsStringBuiltins ?? "auto";
  const allowPolyfill = options.allowJsStringPolyfill ?? true;

  let module;
  if (source instanceof WebAssembly.Module) {
    module = source;
  } else if (mode === "off") {
    try {
      module = await WebAssembly.compile(source);
    } catch (e) {
      throw new WasmGcHostError("SHK-B002", "failed to compile WasmGC module: " + e.message, e);
    }
  } else if (mode === "on") {
    try {
      module = await WebAssembly.compile(source, { builtins: ["js-string"] });
    } catch (e) {
      throw new WasmGcHostError("SHK-B002", "host runtime does not support wasm:js-string builtins: " + e.message, e);
    }
  } else {
    try {
      module = await WebAssembly.compile(source, { builtins: ["js-string"] });
    } catch {
      try {
        module = await WebAssembly.compile(source);
      } catch (e) {
        throw new WasmGcHostError("SHK-B002", "failed to compile WasmGC module: " + e.message, e);
      }
    }
  }

  const { imports: moduleImports, capabilities } = requiredCapabilities(module);
  const remainingJsString = moduleImports.filter(i => i.module === "wasm:js-string");
  const needsJsStringImport = remainingJsString.length > 0;

  if (mode === "on" && (needsJsStringImport || !supportsJsStringBuiltins())) {
    throw new WasmGcHostError("SHK-B002", "host runtime does not support wasm:js-string builtins");
  }

  const { host, linkImports } = prepareHost({ ...options, useJsStrings: capabilities.jsStringBuiltins });

  // Enforce explicit host capability permissions before linking.
  for (const cap of ["json", ...COMPUTE_CAPABILITIES, "formats", "unicode", "clock", "entropy", "async"]) {
    const grant = host.permissions[cap];
    if (capabilities[cap] && (cap === "clock" || cap === "entropy" || cap === "async" ? grant !== true : !grant)) {
      throw new WasmGcHostError("SHK-B002", `WasmGC module requires denied host capability 'shiki:${cap}'`);
    }
  }

  // Inspect post-compile `WebAssembly.Module.imports(module)`: if any
  // `wasm:js-string` import remains (whether because `jsStringBuiltins: "off"`,
  // a pre-compiled `WebAssembly.Module`, or a runtime that silently ignored
  // `{ builtins: ["js-string"] }`), automatically supply the portable JS
  // polyfill unless the caller supplied a custom `imports["wasm:js-string"]`.
  const importObj = linkImports(moduleImports, options.imports ?? {});
  if (needsJsStringImport && !importObj["wasm:js-string"]) {
    if (!allowPolyfill) {
      throw new WasmGcHostError("SHK-B002", "WasmGC module requires wasm:js-string builtins (fallback polyfill disabled)");
    }
    const exported = new Set(WebAssembly.Module.exports(module).map(e => e.name));
    const needsGet = remainingJsString.some(i => i.name === "fromCharCodeArray");
    const needsSet = remainingJsString.some(i => i.name === "intoCharCodeArray");
    if ((needsGet && !exported.has("__shiki_u16_get")) || (needsSet && !exported.has("__shiki_u16_set"))) {
      throw new WasmGcHostError("SHK-B002", "WasmGC module requires native wasm:js-string builtins (missing fallback accessors)");
    }
    importObj["wasm:js-string"] = host.polyfillImports();
  }

  let instance;
  try {
    instance = await WebAssembly.instantiate(module, importObj);
  } catch (e) {
    throw new WasmGcHostError("SHK-B002", "failed to instantiate WasmGC module: " + e.message, e);
  }
  host.bind(module, instance);
  return {
    module,
    instance,
    host,
    capabilities,
    jsStringMode: capabilities.jsStringBuiltins
      ? (needsJsStringImport ? "polyfill" : "native")
      : "utf8-bridge",
  };
}

/** Instantiate and execute `main()`, returning `{ ok, trap, capabilities, jsStringMode }`. */
export async function run(source, options = {}) {
  const loaded = await instantiate(source, options);
  try {
    await loaded.host.main();
    return {
      ok: true,
      trap: null,
      capabilities: loaded.capabilities,
      jsStringMode: loaded.jsStringMode,
    };
  } catch (e) {
    if (loaded.host.pending && e instanceof WebAssembly.Exception) {
      return {
        ok: false,
        trap: loaded.host.trapReport,
        capabilities: loaded.capabilities,
        jsStringMode: loaded.jsStringMode,
      };
    }
    throw e;
  }
}
