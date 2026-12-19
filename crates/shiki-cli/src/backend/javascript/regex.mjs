// std.regex (ADR 0179): the interpreter's regex semantics (the Rust regex
// crate) on JavaScript. A port of its parser and translator checks the
// pattern and builds an intermediate form with the same flags, Unicode
// classes, case folding and repetition rules. Patterns whose matches cannot
// differ from the Rust engine's are run as native `v`-mode RegExps; the
// others, and captures that a native RegExp would reset inside loops, run on
// a Pike VM over the same NFA shape the Rust compiler builds.
// Unicode property names and values of the interpreter's regex engine
// (regex-syntax 0.8, Unicode 16.0): each entry is the canonical name
// followed by its other normalized aliases.
const RX_PROP_NAMES = "Age;ASCII_Hex_Digit|ahex;Alphabetic|alpha;Bidi_Class|bc;Bidi_Control|bidic;Bidi_Mirrored|bidim;Bidi_Mirroring_Glyph|bmg;Bidi_Paired_Bracket|bpb;Bidi_Paired_Bracket_Type|bpt;Block|blk;Canonical_Combining_Class|ccc;Cased;Case_Folding|cf;Case_Ignorable|ci;Composition_Exclusion|ce;Changes_When_Casefolded|cwcf;Changes_When_Casemapped|cwcm;Changes_When_Lowercased|cwl;Changes_When_NFKC_Casefolded|cwkcf;Changes_When_Titlecased|cwt;Changes_When_Uppercased|cwu;kAccountingNumeric|cjkaccountingnumeric;kCompatibilityVariant|cjkcompatibilityvariant;kIICore|cjkiicore;kIRG_GSource|cjkirggsource;kIRG_HSource|cjkirghsource;kIRG_JSource|cjkirgjsource;kIRG_KPSource|cjkirgkpsource;kIRG_KSource|cjkirgksource;kIRG_MSource|cjkirgmsource;kIRG_SSource|cjkirgssource;kIRG_TSource|cjkirgtsource;kIRG_UKSource|cjkirguksource;kIRG_USource|cjkirgusource;kIRG_VSource|cjkirgvsource;kOtherNumeric|cjkothernumeric;kPrimaryNumeric|cjkprimarynumeric;kRSUnicode|cjkrsunicode|unicoderadicalstroke|urs;Full_Composition_Exclusion|compex;Dash;Decomposition_Mapping|dm;Decomposition_Type|dt;Default_Ignorable_Code_Point|di;Deprecated|dep;Diacritic|dia;East_Asian_Width|ea;Emoji_Modifier_Base|ebase;Emoji_Component|ecomp;Emoji_Modifier|emod;Emoji;Emoji_Presentation|epres;Equivalent_Unified_Ideograph|equideo;Expands_On_NFC|xonfc;Expands_On_NFD|xonfd;Expands_On_NFKC|xonfkc;Expands_On_NFKD|xonfkd;Extender|ext;Extended_Pictographic|extpict;FC_NFKC_Closure|fcnfkc;General_Category|gc;Grapheme_Cluster_Break|gcb;Grapheme_Base|grbase;Grapheme_Extend|grext;Grapheme_Link|grlink;Hangul_Syllable_Type|hst;Hex_Digit|hex;Hyphen;ID_Continue|idc;ID_Compat_Math_Continue;ID_Compat_Math_Start;Ideographic|ideo;ID_Start|ids;IDS_Binary_Operator|idsb;IDS_Trinary_Operator|idst;IDS_Unary_Operator|idsu;Indic_Conjunct_Break|incb;Indic_Positional_Category|inpc;Indic_Syllabic_Category|insc;ISO_Comment|isc;Jamo_Short_Name|jsn;Joining_Group|jg;Join_Control|joinc;Joining_Type|jt;kEH_Cat;kEH_Desc;kEH_HG;kEH_IFAO;kEH_JSesh;kEH_NoMirror;kEH_NoRotate;Line_Break|lb;Lowercase_Mapping|lc;Logical_Order_Exception|loe;Lowercase|lower;Math;Modifier_Combining_Mark|mcm;Name|na;Unicode_1_Name|na1;Name_Alias;Noncharacter_Code_Point|nchar;NFC_Quick_Check|nfcqc;NFD_Quick_Check|nfdqc;NFKC_Casefold|nfkccf;NFKC_Quick_Check|nfkcqc;NFKC_Simple_Casefold|nfkcscf;NFKD_Quick_Check|nfkdqc;Numeric_Type|nt;Numeric_Value|nv;Other_Alphabetic|oalpha;Other_Default_Ignorable_Code_Point|odi;Other_Grapheme_Extend|ogrext;Other_ID_Continue|oidc;Other_ID_Start|oids;Other_Lowercase|olower;Other_Math|omath;Other_Uppercase|oupper;Pattern_Syntax|patsyn;Pattern_White_Space|patws;Prepended_Concatenation_Mark|pcm;Quotation_Mark|qmark;Radical;Regional_Indicator|ri;Sentence_Break|sb;Script|sc;Simple_Case_Folding|scf|sfc;Script_Extensions|scx;Soft_Dotted|sd;Sentence_Terminal|sterm;Simple_Lowercase_Mapping|slc;Simple_Titlecase_Mapping|stc;Simple_Uppercase_Mapping|suc;White_Space|space|wspace;Titlecase_Mapping|tc;Terminal_Punctuation|term;Uppercase_Mapping|uc;Unified_Ideograph|uideo;Uppercase|upper;Variation_Selector|vs;Vertical_Orientation|vo;Word_Break|wb;XID_Continue|xidc;XID_Start|xids";
const RX_GC_VALUES = "Other|c;Cased_Letter|lc;Control|cc|cntrl;Format|cf;Close_Punctuation|pe;Unassigned|cn;Private_Use|co;Mark|combiningmark|m;Connector_Punctuation|pc;Surrogate|cs;Currency_Symbol|sc;Dash_Punctuation|pd;Decimal_Number|digit|nd;Enclosing_Mark|me;Final_Punctuation|pf;Initial_Punctuation|pi;Letter|l;Letter_Number|nl;Line_Separator|zl;Lowercase_Letter|ll;Modifier_Letter|lm;Other_Letter|lo;Titlecase_Letter|lt;Uppercase_Letter|lu;Math_Symbol|sm;Spacing_Mark|mc;Nonspacing_Mark|mn;Modifier_Symbol|sk;Number|n;Other_Number|no;Open_Punctuation|ps;Other_Punctuation|po;Other_Symbol|so;Punctuation|p|punct;Paragraph_Separator|zp;Symbol|s;Separator|z;Space_Separator|zs";
const RX_SCRIPT_VALUES = "Adlam|adlm;Caucasian_Albanian|aghb;Ahom;Anatolian_Hieroglyphs|hluw;Arabic|arab;Armenian|armn;Imperial_Aramaic|armi;Avestan|avst;Balinese|bali;Bamum|bamu;Bassa_Vah|bass;Batak|batk;Bengali|beng;Bhaiksuki|bhks;Bopomofo|bopo;Brahmi|brah;Braille|brai;Buginese|bugi;Buhid|buhd;Chakma|cakm;Canadian_Aboriginal|cans;Carian|cari;Cham;Cherokee|cher;Chorasmian|chrs;Common|zyyy;Coptic|copt|qaac;Cypro_Minoan|cpmn;Cypriot|cprt;Cuneiform|xsux;Cyrillic|cyrl;Deseret|dsrt;Devanagari|deva;Dives_Akuru|diak;Dogra|dogr;Duployan|dupl;Egyptian_Hieroglyphs|egyp;Elbasan|elba;Elymaic|elym;Ethiopic|ethi;Garay|gara;Georgian|geor;Glagolitic|glag;Gunjala_Gondi|gong;Masaram_Gondi|gonm;Gothic|goth;Grantha|gran;Greek|grek;Gujarati|gujr;Gurung_Khema|gukh;Gurmukhi|guru;Han|hani;Hangul|hang;Hanifi_Rohingya|rohg;Hanunoo|hano;Hatran|hatr;Hebrew|hebr;Hiragana|hira;Pahawh_Hmong|hmng;Nyiakeng_Puachue_Hmong|hmnp;Katakana_Or_Hiragana|hrkt;Old_Hungarian|hung;Inherited|qaai|zinh;Inscriptional_Pahlavi|phli;Inscriptional_Parthian|prti;Old_Italic|ital;Javanese|java;Kaithi|kthi;Kayah_Li|kali;Katakana|kana;Kannada|knda;Kawi;Kharoshthi|khar;Khitan_Small_Script|kits;Khmer|khmr;Khojki|khoj;Khudawadi|sind;Kirat_Rai|krai;Tai_Tham|lana;Lao|laoo;Latin|latn;Lepcha|lepc;Limbu|limb;Linear_A|lina;Linear_B|linb;Lisu;Lycian|lyci;Lydian|lydi;Mahajani|mahj;Makasar|maka;Malayalam|mlym;Mandaic|mand;Manichaean|mani;Marchen|marc;Medefaidrin|medf;Meetei_Mayek|mtei;Mende_Kikakui|mend;Meroitic_Cursive|merc;Meroitic_Hieroglyphs|mero;Miao|plrd;Modi;Mongolian|mong;Mro|mroo;Multani|mult;Myanmar|mymr;Nabataean|nbat;Nag_Mundari|nagm;Nandinagari|nand;Old_North_Arabian|narb;Newa;New_Tai_Lue|talu;Nko|nkoo;Nushu|nshu;Ogham|ogam;Ol_Chiki|olck;Old_Permic|perm;Old_Persian|xpeo;Old_Sogdian|sogo;Old_South_Arabian|sarb;Old_Turkic|orkh;Old_Uyghur|ougr;Ol_Onal|onao;Oriya|orya;Osage|osge;Osmanya|osma;Palmyrene|palm;Pau_Cin_Hau|pauc;Phags_Pa|phag;Psalter_Pahlavi|phlp;Phoenician|phnx;Rejang|rjng;Runic|runr;Samaritan|samr;Saurashtra|saur;SignWriting|sgnw;Sharada|shrd;Shavian|shaw;Siddham|sidd;Sinhala|sinh;Sogdian|sogd;Sora_Sompeng|sora;Soyombo|soyo;Sundanese|sund;Sunuwar|sunu;Syloti_Nagri|sylo;Syriac|syrc;Tagalog|tglg;Tagbanwa|tagb;Tai_Le|tale;Tai_Viet|tavt;Takri|takr;Tamil|taml;Tangut|tang;Tangsa|tnsa;Telugu|telu;Tifinagh|tfng;Thaana|thaa;Thai;Tibetan|tibt;Tirhuta|tirh;Todhri|todr;Toto;Tulu_Tigalari|tutg;Ugaritic|ugar;Unknown|zzzz;Vai|vaii;Vithkuqi|vith;Wancho|wcho;Warang_Citi|wara;Yezidi|yezi;Yi|yiii;Zanabazar_Square|zanb";
const RX_BOOL_PROPS = "ASCII_Hex_Digit Alphabetic Bidi_Control Bidi_Mirrored Case_Ignorable Cased Changes_When_Casefolded Changes_When_Casemapped Changes_When_Lowercased Changes_When_Titlecased Changes_When_Uppercased Dash Default_Ignorable_Code_Point Deprecated Diacritic Emoji Emoji_Component Emoji_Modifier Emoji_Modifier_Base Emoji_Presentation Extended_Pictographic Extender Grapheme_Base Grapheme_Extend Grapheme_Link Hex_Digit Hyphen IDS_Binary_Operator IDS_Trinary_Operator IDS_Unary_Operator ID_Compat_Math_Continue ID_Compat_Math_Start ID_Continue ID_Start Ideographic InCB Join_Control Logical_Order_Exception Lowercase Math Modifier_Combining_Mark Noncharacter_Code_Point Other_Alphabetic Other_Default_Ignorable_Code_Point Other_Grapheme_Extend Other_ID_Continue Other_ID_Start Other_Lowercase Other_Math Other_Uppercase Pattern_Syntax Pattern_White_Space Prepended_Concatenation_Mark Quotation_Mark Radical Regional_Indicator Sentence_Terminal Soft_Dotted Terminal_Punctuation Unified_Ideograph Uppercase Variation_Selector White_Space XID_Continue XID_Start";
class RegexError extends Error {}
class RegexUnsupported extends Error {}
const RX_BAD = "invalid or oversized regex";
const rxBad = reason => { throw new RegexError(`${RX_BAD}: ${reason}`); };
const RX_LIMIT = 16 << 20;
const RX_MATCHES = 1 << 20;
const rxChar = cp => String.fromCodePoint(cp);
const rxTest = (re, cp) => re.test(rxChar(cp));
const RX_WHITE = /^\p{White_Space}$/u;
const RX_ALPHA = /^\p{Alphabetic}$/u;
const RX_ALNUM = /^[\p{Alphabetic}\p{N}]$/u;
const rxIsDigit = c => c >= 0x30 && c <= 0x39;
const rxIsHex = c => rxIsDigit(c) || (c >= 0x41 && c <= 0x46) || (c >= 0x61 && c <= 0x66);
const rxIsMeta = c => c < 0x80 && "\\.+*?()|[]{}^$#&-~".includes(rxChar(c));
const rxEscapable = c => rxIsMeta(c) || (c < 0x80 && !/[0-9A-Za-z<>]/.test(rxChar(c)));
const RX_ASCII_CLASSES = {
  alnum: [[48, 57], [65, 90], [97, 122]], alpha: [[65, 90], [97, 122]], ascii: [[0, 127]],
  blank: [[9, 9], [32, 32]], cntrl: [[0, 31], [127, 127]], digit: [[48, 57]], graph: [[33, 126]],
  lower: [[97, 122]], print: [[32, 126]], punct: [[33, 47], [58, 64], [91, 96], [123, 126]],
  space: [[9, 13], [32, 32]], upper: [[65, 90]], word: [[48, 57], [65, 90], [95, 95], [97, 122]],
  xdigit: [[48, 57], [65, 70], [97, 102]],
};
const rxSeq = asts => asts.length === 0 ? { t: "empty" } : asts.length === 1 ? asts[0] : { t: "concat", asts };
const rxAltOf = asts => asts.length === 0 ? { t: "empty" } : asts.length === 1 ? asts[0] : { t: "alt", asts };
const rxUnionItem = items => items.length === 0 ? { t: "empty" } : items.length === 1 ? items[0] : { t: "union", items };
const rxFlagState = (items, flag) => {
  let negated = false;
  for (const x of items) {
    if (x === "-") negated = true;
    else if (x === flag) return !negated;
  }
  return undefined;
};

// A port of regex-syntax's AST parser (default options, octal off).
class RegexParser {
  constructor(pattern) {
    this.p = Array.from(pattern, ch => ch.codePointAt(0));
    this.i = 0;
    this.ws = false;
    this.groups = [];
    this.classes = [];
    this.captures = 0;
    this.names = new Set();
  }
  eof() { return this.i >= this.p.length; }
  get c() { return this.p[this.i]; }
  is(ch) { return !this.eof() && this.p[this.i] === ch.codePointAt(0); }
  bump() {
    if (this.eof()) return false;
    this.i++;
    return !this.eof();
  }
  bumpIf(prefix) {
    const cps = Array.from(prefix, ch => ch.codePointAt(0));
    if (cps.some((c, k) => this.p[this.i + k] !== c)) return false;
    this.i += cps.length;
    return true;
  }
  bumpSpace() {
    if (!this.ws) return;
    while (!this.eof()) {
      if (rxTest(RX_WHITE, this.c)) this.bump();
      else if (this.is("#")) {
        this.bump();
        while (!this.eof()) {
          const c = this.c;
          this.bump();
          if (c === 10) break;
        }
      } else break;
    }
  }
  bumpAndBumpSpace() {
    if (!this.bump()) return false;
    this.bumpSpace();
    return !this.eof();
  }
  peek() { return this.p[this.i + 1]; }
  peekSpace() {
    if (!this.ws) return this.peek();
    if (this.eof()) return undefined;
    let found = this.i + 1, comment = false;
    for (let k = this.i + 1; k < this.p.length; k++) {
      const c = this.p[k];
      if (rxTest(RX_WHITE, c)) continue;
      if (!comment && c === 35) comment = true;
      else if (comment && c === 10) comment = false;
      else { found = k; break; }
    }
    return this.p[found];
  }
  parse() {
    let concat = [];
    for (;;) {
      this.bumpSpace();
      if (this.eof()) break;
      const c = rxChar(this.c);
      if (c === "(") concat = this.pushGroup(concat);
      else if (c === ")") concat = this.popGroup(concat);
      else if (c === "|") {
        const top = this.groups[this.groups.length - 1];
        if (top?.alt) top.asts.push(rxSeq(concat));
        else this.groups.push({ alt: true, asts: [rxSeq(concat)] });
        this.bump();
        concat = [];
      } else if (c === "[") concat.push(this.setClass());
      else if (c === "?" || c === "*" || c === "+") this.uncounted(concat, c);
      else if (c === "{") this.counted(concat);
      else concat.push(this.primitive());
    }
    const top = this.groups.pop();
    let ast;
    if (!top) ast = rxSeq(concat);
    else if (top.alt) ast = rxAltOf([...top.asts, rxSeq(concat)]);
    else rxBad("unclosed group");
    if (this.groups.length) rxBad("unclosed group");
    if (rxDepth(ast) > 64) rxBad("exceed the maximum number of nested parentheses/brackets (64)");
    return ast;
  }
  pushGroup(concat) {
    const group = this.group();
    if (group.t === "flags") {
      const x = rxFlagState(group.flags, "x");
      if (x !== undefined) this.ws = x;
      concat.push(group);
      return concat;
    }
    const old = this.ws;
    this.groups.push({ alt: false, concat, group, ws: old });
    this.ws = (group.flags && rxFlagState(group.flags, "x")) ?? old;
    return [];
  }
  popGroup(inner) {
    let top = this.groups.pop(), alt = null;
    if (top?.alt) {
      alt = top;
      top = this.groups.pop();
    }
    if (!top || top.alt) rxBad("unopened group");
    this.ws = top.ws;
    this.bump();
    top.group.ast = alt ? rxAltOf([...alt.asts, rxSeq(inner)]) : rxSeq(inner);
    top.concat.push(top.group);
    return top.concat;
  }
  repeatable(concat) {
    const ast = concat.pop();
    if (!ast || ast.t === "empty" || ast.t === "flags") rxBad("repetition operator missing expression");
    return ast;
  }
  uncounted(concat, op) {
    const ast = this.repeatable(concat);
    let greedy = true;
    if (this.bump() && this.is("?")) {
      greedy = false;
      this.bump();
    }
    const [min, max] = op === "?" ? [0, 1] : op === "*" ? [0, null] : [1, null];
    concat.push({ t: "rep", min, max, greedy, ast });
  }
  counted(concat) {
    const ast = this.repeatable(concat);
    const unclosed = "unclosed counted repetition";
    // The count or why it is not one, reported only once read.
    const count = n => typeof n === "string" ? rxBad(n) : n;
    if (!this.bumpAndBumpSpace()) rxBad(unclosed);
    const start = this.decimal();
    if (this.eof()) rxBad(unclosed);
    let min, max;
    if (this.is(",")) {
      if (!this.bumpAndBumpSpace()) rxBad(unclosed);
      min = count(start);
      if (this.is("}")) max = null;
      else max = count(this.decimal());
    } else {
      min = max = count(start);
    }
    if (this.eof() || !this.is("}")) rxBad(unclosed);
    let greedy = true;
    if (this.bumpAndBumpSpace() && this.is("?")) {
      greedy = false;
      this.bump();
    }
    if (max !== null && min > max) rxBad("invalid repetition count range, the start must be <= the end");
    concat.push({ t: "rep", min, max, greedy, ast });
  }
  decimal() {
    while (!this.eof() && rxTest(RX_WHITE, this.c)) this.bump();
    let digits = "";
    while (!this.eof() && rxIsDigit(this.c)) {
      digits += rxChar(this.c);
      this.bumpAndBumpSpace();
    }
    while (!this.eof() && rxTest(RX_WHITE, this.c)) this.bumpAndBumpSpace();
    if (!digits) return "repetition quantifier expects a valid decimal";
    if (BigInt(digits) > 0xffffffffn) return "decimal literal invalid";
    return Number(digits);
  }
  group() {
    this.bump();
    this.bumpSpace();
    if (this.bumpIf("?=") || this.bumpIf("?!") || this.bumpIf("?<=") || this.bumpIf("?<!")) rxBad("look-around, including look-ahead and look-behind, is not supported");
    if (this.bumpIf("?P<") || this.bumpIf("?<")) {
      const index = ++this.captures;
      return { t: "group", kind: "cap", index, name: this.captureName() };
    }
    if (this.bumpIf("?")) {
      if (this.eof()) rxBad("unclosed group");
      const flags = this.flags();
      const end = rxChar(this.c);
      this.bump();
      if (end === ")") {
        if (!flags.length) rxBad("repetition operator missing expression");
        return { t: "flags", flags };
      }
      return { t: "group", kind: "nc", flags };
    }
    return { t: "group", kind: "cap", index: ++this.captures, name: null };
  }
  captureName() {
    if (this.eof()) rxBad("unclosed capture group name");
    const start = this.i;
    for (;;) {
      if (this.is(">")) break;
      const c = this.c, first = this.i === start;
      const ok = c === 95 || (first ? rxTest(RX_ALPHA, c) : c === 46 || c === 91 || c === 93 || rxTest(RX_ALNUM, c));
      if (!ok) rxBad("invalid capture group character");
      if (!this.bump()) break;
    }
    if (this.eof()) rxBad("unclosed capture group name");
    const name = String.fromCodePoint(...this.p.slice(start, this.i));
    this.bump();
    if (!name) rxBad("empty capture group name");
    if (this.names.has(name)) rxBad("duplicate capture group name");
    this.names.add(name);
    return name;
  }
  flags() {
    const items = [];
    let lastNegation = false;
    while (!this.is(":") && !this.is(")")) {
      const c = rxChar(this.c);
      if (c === "-") {
        lastNegation = true;
        if (items.includes("-")) rxBad("flag negation operator repeated");
        items.push("-");
      } else {
        lastNegation = false;
        if (!"imsUuRx".includes(c) || c.length !== 1) rxBad("unrecognized flag");
        if (items.includes(c)) rxBad("duplicate flag");
        items.push(c);
      }
      if (!this.bump()) rxBad("expected flag but got end of regex");
    }
    if (lastNegation) rxBad("dangling flag negation operator");
    return items;
  }
  primitive() {
    const c = rxChar(this.c);
    if (c === "\\") return this.escape();
    this.bump();
    if (c === ".") return { t: "dot" };
    if (c === "^") return { t: "assert", kind: "startLine" };
    if (c === "$") return { t: "assert", kind: "endLine" };
    return { t: "lit", c: c.codePointAt(0), kind: "verbatim" };
  }
  escape() {
    if (!this.bump()) rxBad("incomplete escape sequence, reached end of pattern prematurely");
    const cp = this.c, c = rxChar(cp);
    if (rxIsDigit(cp)) rxBad("backreferences are not supported");
    if (c === "x" || c === "u" || c === "U") return this.hex(c);
    if (c === "p" || c === "P") return this.unicodeClass();
    if ("dswDSW".includes(c) && c.length === 1) {
      this.bump();
      return { t: "perl", kind: c.toLowerCase(), negated: c !== c.toLowerCase() };
    }
    this.bump();
    if (rxIsMeta(cp)) return { t: "lit", c: cp, kind: "meta" };
    if (rxEscapable(cp)) return { t: "lit", c: cp, kind: "superfluous" };
    const special = { a: 7, f: 12, t: 9, n: 10, r: 13, v: 11 }[c];
    if (special !== undefined) return { t: "lit", c: special, kind: "special" };
    if (c === "A") return { t: "assert", kind: "startText" };
    if (c === "z") return { t: "assert", kind: "endText" };
    if (c === "B") return { t: "assert", kind: "notWord" };
    if (c === "<") return { t: "assert", kind: "wordStart" };
    if (c === ">") return { t: "assert", kind: "wordEnd" };
    if (c === "b") {
      if (this.is("{")) {
        const kind = this.specialWordBoundary();
        if (kind) return { t: "assert", kind };
      }
      return { t: "assert", kind: "word" };
    }
    rxBad("unrecognized escape sequence");
  }
  specialWordBoundary() {
    const start = this.i;
    if (!this.bumpAndBumpSpace()) rxBad("found either the beginning of a special word boundary or a bounded repetition on a \\b with an opening brace, but no closing brace");
    const valid = c => (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 45;
    if (!valid(this.c)) {
      this.i = start;
      return null;
    }
    let name = "";
    while (!this.eof() && valid(this.c)) {
      name += rxChar(this.c);
      this.bumpAndBumpSpace();
    }
    if (this.eof() || !this.is("}")) rxBad("special word boundary assertion is either unclosed or contains an invalid character");
    this.bump();
    const kind = { start: "wordStart", end: "wordEnd", "start-half": "wordStartHalf", "end-half": "wordEndHalf" }[name];
    if (!kind) rxBad("unrecognized special word boundary assertion, valid choices are: start, end, start-half or end-half");
    return kind;
  }
  hex(c) {
    const digits = c === "x" ? 2 : c === "u" ? 4 : 8;
    if (!this.bumpAndBumpSpace()) rxBad("incomplete escape sequence, reached end of pattern prematurely");
    let hex = "";
    const braced = this.is("{");
    if (braced) {
      while (this.bumpAndBumpSpace() && !this.is("}")) {
        if (!rxIsHex(this.c)) rxBad("invalid hexadecimal digit");
        hex += rxChar(this.c);
      }
      if (this.eof()) rxBad("incomplete escape sequence, reached end of pattern prematurely");
      this.bumpAndBumpSpace();
      if (!hex) rxBad("hexadecimal literal empty");
    } else {
      for (let k = 0; k < digits; k++) {
        if (k > 0 && !this.bumpAndBumpSpace()) rxBad("incomplete escape sequence, reached end of pattern prematurely");
        if (!rxIsHex(this.c)) rxBad("invalid hexadecimal digit");
        hex += rxChar(this.c);
      }
      this.bumpAndBumpSpace();
    }
    const value = BigInt("0x" + hex);
    if (value > 0x10ffffn || (value >= 0xd800n && value <= 0xdfffn)) rxBad("hexadecimal literal is not a Unicode scalar value");
    return { t: "lit", c: Number(value), kind: digits === 2 && !braced ? "byte" : "hex" };
  }
  unicodeClass() {
    const negated = this.is("P");
    if (!this.bumpAndBumpSpace()) rxBad("incomplete escape sequence, reached end of pattern prematurely");
    if (this.is("{")) {
      let name = "";
      while (this.bumpAndBumpSpace() && !this.is("}")) name += rxChar(this.c);
      if (this.eof()) rxBad("incomplete escape sequence, reached end of pattern prematurely");
      this.bump();
      for (const op of ["!=", ":", "="]) {
        const at = name.indexOf(op);
        if (at >= 0) {
          return { t: "uclass", negated: negated !== (op === "!="), name: name.slice(0, at), value: name.slice(at + op.length) };
        }
      }
      return { t: "uclass", negated, name };
    }
    const c = this.c;
    if (c === 92) rxBad("invalid Unicode character class");
    this.bumpAndBumpSpace();
    return { t: "uclass", negated, name: rxChar(c), one: true };
  }
  setClass() {
    let union = [];
    for (;;) {
      this.bumpSpace();
      if (this.eof()) rxBad("unclosed character class");
      const c = rxChar(this.c), next = this.peek();
      if (c === "[") {
        if (this.classes.length) {
          const ascii = this.asciiClass();
          if (ascii) {
            union.push(ascii);
            continue;
          }
        }
        union = this.classOpen(union);
      } else if (c === "]") {
        const item = rxUnionItem(union);
        const set = this.popClassOp(item);
        const top = this.classes.pop();
        this.bump();
        top.set.kind = set;
        if (!this.classes.length) return top.set;
        top.union.push(top.set);
        union = top.union;
      } else if ((c === "&" && next === 38) || (c === "-" && next === 45) || (c === "~" && next === 126)) {
        this.i += 2;
        const lhs = this.popClassOp(rxUnionItem(union));
        this.classes.push({ op: c === "&" ? "and" : c === "-" ? "sub" : "xor", lhs });
        union = [];
      } else union.push(this.classRange());
    }
  }
  popClassOp(rhs) {
    const top = this.classes[this.classes.length - 1];
    if (!top.op) return rhs;
    this.classes.pop();
    return { t: "binop", op: top.op, lhs: top.lhs, rhs };
  }
  classOpen(parent) {
    if (!this.bumpAndBumpSpace()) rxBad("unclosed character class");
    let negated = false;
    if (this.is("^")) {
      negated = true;
      if (!this.bumpAndBumpSpace()) rxBad("unclosed character class");
    }
    const union = [];
    while (this.is("-")) {
      union.push({ t: "lit", c: 45, kind: "verbatim" });
      if (!this.bumpAndBumpSpace()) rxBad("unclosed character class");
    }
    if (!union.length && this.is("]")) {
      union.push({ t: "lit", c: 93, kind: "verbatim" });
      if (!this.bumpAndBumpSpace()) rxBad("unclosed character class");
    }
    this.classes.push({ union: parent, set: { t: "bracket", negated, kind: null } });
    return union;
  }
  classItem() {
    if (this.is("\\")) return this.escape();
    const c = this.c;
    this.bump();
    return { t: "lit", c, kind: "verbatim" };
  }
  classRange() {
    const first = this.classItem();
    this.bumpSpace();
    if (this.eof()) rxBad("unclosed character class");
    if (!this.is("-") || this.peekSpace() === 93 || this.peekSpace() === 45) {
      if (first.t === "dot" || first.t === "assert") rxBad("invalid escape sequence found in character class");
      return first;
    }
    if (!this.bumpAndBumpSpace()) rxBad("unclosed character class");
    const last = this.classItem();
    if (first.t !== "lit" || last.t !== "lit") rxBad("invalid range boundary, must be a literal");
    if (first.c > last.c) rxBad("invalid character class range, the start must be <= the end");
    return { t: "range", a: first, b: last };
  }
  asciiClass() {
    const start = this.i, reset = () => { this.i = start; return null; };
    if (!this.bump() || !this.is(":")) return reset();
    if (!this.bump()) return reset();
    let negated = false;
    if (this.is("^")) {
      negated = true;
      if (!this.bump()) return reset();
    }
    const from = this.i;
    while (!this.is(":") && this.bump()) {}
    if (this.eof()) return reset();
    const name = String.fromCodePoint(...this.p.slice(from, this.i));
    if (!this.bumpIf(":]") || !Object.hasOwn(RX_ASCII_CLASSES, name)) return reset();
    return { t: "ascii", name, negated };
  }
}
// The nesting depth regex-syntax limits (to 64 here).
function rxDepth(n) {
  switch (n.t) {
    case "bracket": return 1 + rxDepth(n.kind);
    case "rep": return 1 + rxDepth(n.ast);
    case "group": return 1 + rxDepth(n.ast);
    case "alt": case "concat": return 1 + n.asts.reduce((m, x) => Math.max(m, rxDepth(x)), 0);
    case "union": return 1 + n.items.reduce((m, x) => Math.max(m, rxDepth(x)), 0);
    case "binop": return 1 + Math.max(rxDepth(n.lhs), rxDepth(n.rhs));
    default: return 0;
  }
}

// Unicode property lookup with regex-syntax's name normalization.
let rxPropertyIndex = null;
function rxNormalize(name) {
  let s = name, is = false;
  if (s.length >= 2 && s.slice(0, 2).toLowerCase() === "is") {
    is = true;
    s = s.slice(2);
  }
  let out = "";
  for (const ch of s) {
    if (ch === " " || ch === "_" || ch === "-" || ch.codePointAt(0) > 0x7f) continue;
    out += ch.toLowerCase();
  }
  return is && out === "c" ? "isc" : out;
}
function rxAliases(table) {
  const map = new Map();
  for (const entry of table.split(";")) {
    const [canonical, ...aliases] = entry.split("|");
    map.set(rxNormalize(canonical), canonical);
    for (const alias of aliases) map.set(alias, canonical);
  }
  return map;
}
function rxProperty(node) {
  rxPropertyIndex ??= {
    names: rxAliases(RX_PROP_NAMES), gc: rxAliases(RX_GC_VALUES), script: rxAliases(RX_SCRIPT_VALUES),
    bool: new Set(RX_BOOL_PROPS.split(" ")),
  };
  const { names, gc, script, bool } = rxPropertyIndex;
  const gencat = v => ({ any: "Any", assigned: "Assigned", ascii: "ASCII" })[v] ?? gc.get(v);
  let source;
  if (node.value === undefined) {
    const norm = rxNormalize(node.name);
    const prop = norm !== "cf" && norm !== "sc" && norm !== "lc" ? names.get(norm) : undefined;
    if (prop !== undefined) {
      if (prop !== "White_Space" && !bool.has(prop)) rxBad("Unicode property not found");
      source = `\\p{${prop}}`;
    } else if (gencat(norm)) {
      const value = gencat(norm);
      source = ["Any", "Assigned", "ASCII"].includes(value) ? `\\p{${value}}` : `\\p{General_Category=${value}}`;
    } else if (script.has(norm)) source = `\\p{Script=${script.get(norm)}}`;
    else rxBad("Unicode property not found");
  } else {
    const prop = names.get(rxNormalize(node.name)), value = rxNormalize(node.value);
    if (prop === "General_Category") {
      const v = gencat(value);
      if (!v) rxBad("Unicode property value not found");
      source = ["Any", "Assigned", "ASCII"].includes(v) ? `\\p{${v}}` : `\\p{General_Category=${v}}`;
    } else if (prop === "Script" || prop === "Script_Extensions") {
      if (!script.has(value)) rxBad("Unicode property value not found");
      source = `\\p{${prop}=${script.get(value)}}`;
    } else if (["Age", "Grapheme_Cluster_Break", "Sentence_Break", "Word_Break"].includes(prop)) {
      throw new RegexUnsupported(`the regex property \\p{${node.name}=${node.value}} is not supported on JavaScript`);
    } else rxBad(prop === undefined ? "Unicode property not found" : "Unicode property value not found");
  }
  try {
    new RegExp(source, "v");
  } catch {
    throw new RegexUnsupported(`the regex class ${source} is not supported by this JavaScript engine`);
  }
  return { o: "prop", src: source };
}

// Translation to an intermediate form like regex-syntax's HIR. Class
// expressions keep their structure (`set` ranges, `prop`, `perl`, unions,
// set operations, `not` and case `fold`) so they can become JS class syntax.
const RX_DEFAULT_FLAGS = { i: false, m: false, s: false, U: false, u: true, R: false };
const rxApplyFlags = (f, items) => {
  const out = { ...f };
  let enable = true;
  for (const x of items) {
    if (x === "-") enable = false;
    else if (x !== "x") out[x] = enable;
  }
  return out;
};
const rxNode = (k, lo, hi, extra) => ({ k, lo, hi, ...extra });
const rxMul = (a, b) => a === null || b === null ? null : a * b;
function rxRepeat(min, max, greedy, sub) {
  if (sub.hi === 0) {
    min = Math.min(min, 1);
    max = max === null ? 1 : Math.min(max, 1);
  }
  if (min === 0 && max === 0) return rxNode("never", 0, 0, { sub });
  if (min === 1 && max === 1) return sub;
  return rxNode("rep", sub.lo * min, max === null ? null : rxMul(sub.hi, max), { min, max, greedy, sub });
}
// Empty-only parts (`(a){0}`) stay as `never` nodes, which match the empty
// string and keep their groups' numbers without the groups taking part.
function rxConcat(subs) {
  subs = subs.filter(x => x.k !== "empty");
  if (subs.length === 0) return rxNode("empty", 0, 0);
  if (subs.length === 1) return subs[0];
  const hi = subs.some(x => x.hi === null) ? null : subs.reduce((n, x) => n + x.hi, 0);
  return rxNode("cat", subs.reduce((n, x) => n + x.lo, 0), hi, { subs });
}
function rxTranslate(ast) {
  let f = { ...RX_DEFAULT_FLAGS };
  const asciiFold = ranges => {
    const out = [...ranges];
    for (const [a, b] of ranges) {
      for (let c = a; c <= b && c < 128; c++) {
        if (c >= 65 && c <= 90) out.push([c + 32, c + 32]);
        if (c >= 97 && c <= 122) out.push([c - 32, c - 32]);
      }
    }
    return rxRanges(out);
  };
  // Byte classes without Unicode: concrete ASCII ranges.
  const byteSet = item => {
    switch (item.t) {
      case "lit": case "range": {
        const [a, b] = item.t === "lit" ? [item, item] : [item.a, item.b];
        // A `\xNN` byte above 0x7F could match invalid UTF-8; another
        // character is Unicode, which a byte class cannot hold.
        for (const x of [a, b]) if (x.c > 0x7f) rxBad(x.kind === "byte" ? "pattern can match invalid UTF-8" : "Unicode not allowed here");
        return [[a.c, b.c]];
      }
      case "ascii": {
        if (item.negated) rxBad("pattern can match invalid UTF-8");
        return f.i ? asciiFold(RX_ASCII_CLASSES[item.name]) : RX_ASCII_CLASSES[item.name];
      }
      case "uclass": return rxBad("Unicode not allowed here");
      case "perl":
        if (item.negated) rxBad("pattern can match invalid UTF-8");
        return RX_ASCII_CLASSES[{ d: "digit", s: "space", w: "word" }[item.kind]];
      case "bracket": {
        if (item.negated) rxBad("pattern can match invalid UTF-8");
        const inner = byteSet(item.kind);
        return f.i ? asciiFold(inner) : inner;
      }
      case "union": return rxRanges(item.items.flatMap(byteSet));
      case "empty": return [];
      case "binop": {
        let a = byteSet(item.lhs), b = byteSet(item.rhs);
        if (f.i) { a = asciiFold(a); b = asciiFold(b); }
        return rxSetOp(item.op, a, b);
      }
    }
  };
  const foldNegate = (e, negated) => {
    if (f.i) e = { o: "fold", x: e };
    return negated ? { o: "not", x: e } : e;
  };
  const unicodeSet = item => {
    switch (item.t) {
      case "lit": return { o: "set", r: [[item.c, item.c]] };
      case "range": return { o: "set", r: [[item.a.c, item.b.c]] };
      case "ascii": return foldNegate({ o: "set", r: RX_ASCII_CLASSES[item.name] }, item.negated);
      case "uclass": return foldNegate(rxProperty(item), item.negated);
      case "perl": {
        const e = { o: "perl", w: item.kind };
        return item.negated ? { o: "not", x: e } : e;
      }
      case "bracket": return foldNegate(unicodeSet(item.kind), item.negated);
      case "union": return { o: "u", xs: item.items.map(unicodeSet) };
      case "empty": return { o: "u", xs: [] };
      case "binop": {
        let a = unicodeSet(item.lhs), b = unicodeSet(item.rhs);
        if (f.i) { a = { o: "fold", x: a }; b = { o: "fold", x: b }; }
        return { o: item.op, a, b };
      }
    }
  };
  const cls = e => rxNode("cls", 1, 1, { e });
  const go = n => {
    switch (n.t) {
      case "empty": return rxNode("empty", 0, 0);
      case "flags":
        f = rxApplyFlags(f, n.flags);
        return rxNode("empty", 0, 0);
      case "lit": {
        if (!f.u && n.kind === "byte" && n.c > 0x7f) rxBad("pattern can match invalid UTF-8");
        if (f.i && (f.u || (n.c < 128 && /[A-Za-z]/.test(rxChar(n.c))))) {
          return rxNode("lit", 1, 1, { c: n.c, ci: true, uni: f.u });
        }
        return rxNode("lit", 1, 1, { c: n.c, ci: false });
      }
      case "dot":
        if (!f.u) rxBad("pattern can match invalid UTF-8");
        return rxNode("dot", 1, 1, { any: f.s, crlf: f.R });
      case "assert": {
        const word = f.u ? "U" : "A";
        const kind = {
          startLine: f.m ? (f.R ? "startCRLF" : "startLF") : "start",
          endLine: f.m ? (f.R ? "endCRLF" : "endLF") : "end",
          startText: "start", endText: "end",
        }[n.kind] ?? n.kind + word;
        return rxNode("look", 0, 0, { look: kind });
      }
      case "perl":
        if (!f.u) {
          if (n.negated) rxBad("pattern can match invalid UTF-8");
          return cls({ o: "set", r: byteSet(n) });
        }
        return cls(n.negated ? { o: "not", x: { o: "perl", w: n.kind } } : { o: "perl", w: n.kind });
      case "uclass":
        if (!f.u) rxBad("Unicode not allowed here");
        return cls(foldNegate(rxProperty(n), n.negated));
      case "bracket":
        if (!f.u) return cls({ o: "set", r: byteSet(n) });
        return cls(foldNegate(unicodeSet(n.kind), n.negated));
      case "rep": {
        const greedy = f.U ? !n.greedy : n.greedy;
        return rxRepeat(n.min, n.max, greedy, go(n.ast));
      }
      case "group": {
        const old = f;
        if (n.flags) f = rxApplyFlags(f, n.flags);
        const sub = go(n.ast);
        f = old;
        if (n.kind === "nc") return sub;
        return rxNode("cap", sub.lo, sub.hi, { index: n.index, name: n.name, sub });
      }
      case "concat": return rxConcat(n.asts.map(go));
      case "alt": {
        const subs = n.asts.map(go).flatMap(x => x.k === "alt" ? x.subs : [x]);
        const lo = Math.min(...subs.map(x => x.lo));
        const hi = subs.some(x => x.hi === null) ? null : Math.max(...subs.map(x => x.hi));
        return rxNode("alt", lo, hi, { subs });
      }
    }
  };
  return go(ast);
}
// Sorted, merged code point ranges.
function rxRanges(ranges) {
  const sorted = ranges.map(r => [...r]).sort((x, y) => x[0] - y[0]);
  const out = [];
  for (const r of sorted) {
    const last = out[out.length - 1];
    if (last && r[0] <= last[1] + 1) last[1] = Math.max(last[1], r[1]);
    else out.push(r);
  }
  return out;
}
function rxSetOp(op, a, b) {
  const has = (set, c) => set.some(([x, y]) => c >= x && c <= y);
  const out = [];
  for (let c = 0; c < 128; c++) {
    const x = has(a, c), y = has(b, c);
    if (op === "and" ? x && y : op === "sub" ? x && !y : x !== y) out.push([c, c]);
  }
  return rxRanges(out);
}

// Approximate size of the compiled NFAs, for the engine's 1 MiB limit.
const RX_CLASS_COSTS = {
  "\\p{General_Category=Letter}": 42800, "\\p{General_Category=Uppercase_Letter}": 26900,
  "\\p{General_Category=Lowercase_Letter}": 28300, "\\p{General_Category=Number}": 9750,
  "\\p{General_Category=Punctuation}": 11900, "\\p{General_Category=Symbol}": 15900,
  "\\p{General_Category=Decimal_Number}": 5125, "\\p{Alphabetic}": 47600, "\\p{Emoji}": 7650,
  "\\p{White_Space}": 680, "\\p{Script=Greek}": 2247, "\\p{Script=Han}": 3620,
  "\\p{Script=Latin}": 2857, "\\p{Script=Hiragana}": 742, "\\p{Script=Katakana}": 1222,
  "\\p{Script=Cyrillic}": 1245,
};
function rxUtf8Width(c) { return c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4; }
function rxSetCost(ranges) {
  let cost = 64;
  for (const [a, b] of ranges) {
    for (const [w, lo, hi] of [[1, 0, 0x7f], [2, 0x80, 0x7ff], [3, 0x800, 0xffff], [4, 0x10000, 0x10ffff]]) {
      if (b < lo || a > hi) continue;
      cost += [0, 8, 78, 150, 132][w];
    }
  }
  return cost;
}
function rxClassCost(e) {
  switch (e.o) {
    case "set": return rxSetCost(e.r);
    case "prop": return RX_CLASS_COSTS[e.src] ?? 8000;
    case "perl": return { w: 51000, d: 5125, s: 680 }[e.w];
    case "not":
      if (e.x.o === "perl") return { w: 46500, d: 12780, s: 1927 }[e.x.w];
      if (e.x.o === "set" && e.x.r.every(([, b]) => b < 0x80)) return 1000;
      return rxClassCost(e.x);
    case "fold": return Math.round(rxClassCost(e.x) * 1.5);
    case "u": return e.xs.reduce((n, x) => n + rxClassCost(x), 0);
    default: return Math.max(rxClassCost(e.a), rxClassCost(e.b));
  }
}
function rxCost(n) {
  switch (n.k) {
    case "empty": case "never": return 0;
    case "lit":
      if (n.ci && n.uni) return "kKsS".includes(rxChar(n.c)) ? 236 : n.c < 0x80 ? 80 : 96 * rxUtf8Width(n.c);
      if (n.ci) return 80;
      return 32 * rxUtf8Width(n.c);
    case "cls": return rxClassCost(n.e);
    case "dot": return n.any ? 964 : 1000;
    case "look": return 32;
    case "cap": return rxCost(n.sub) + 64;
    case "cat": return n.subs.reduce((s, x) => s + rxCost(x), 0);
    case "alt": return n.subs.reduce((s, x) => s + rxCost(x), 0) + 32 + 8 * n.subs.length;
    case "rep": {
      const c = rxCost(n.sub);
      if (n.max === null) return Math.max(n.min, 1) * c + 40;
      return n.min * c + (n.max - n.min) * (c + 40) + (n.min === 0 && n.max === 1 ? 32 : 0);
    }
  }
}

// Case-folding orbits (simple case folding, as the JS `i` flag sees it),
// built on first use for patterns that are only partly case-insensitive.
let rxOrbits = null;
function rxFoldOrbits() {
  if (rxOrbits) return rxOrbits;
  const parent = new Map();
  const find = x => {
    while (parent.has(x) && parent.get(x) !== x) x = parent.get(x);
    return x;
  };
  const join = (a, b) => {
    const x = find(a), y = find(b);
    if (!parent.has(x)) parent.set(x, x);
    if (!parent.has(y)) parent.set(y, y);
    if (x !== y) parent.set(x, y);
  };
  for (let c = 0; c < 0x1f000; c++) {
    if (c >= 0xd800 && c < 0xe000) continue;
    const s = rxChar(c);
    for (const t of [s.toLowerCase(), s.toUpperCase()]) {
      if (t !== s && t.length === (c > 0xffff ? 2 : 1) && Array.from(t).length === 1) join(c, t.codePointAt(0));
    }
  }
  const components = new Map();
  for (const c of parent.keys()) {
    const root = find(c);
    if (!components.has(root)) components.set(root, []);
    components.get(root).push(c);
  }
  const of = new Map(), list = [];
  for (let members of components.values()) {
    while (members.length) {
      const re = new RegExp(`^${rxEsc(members[0])}$`, "iu");
      const orbit = members.filter(x => rxTest(re, x));
      members = members.filter(x => !orbit.includes(x));
      if (orbit.length < 2) continue;
      list.push(orbit);
      for (const x of orbit) of.set(x, orbit);
    }
  }
  return rxOrbits = { of, list };
}
function rxEsc(c) {
  return (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122) ? rxChar(c) : `\\u{${c.toString(16)}}`;
}
const RX_WORD = "[\\p{Alphabetic}\\p{M}\\p{Nd}\\p{Pc}\\p{Join_Control}]";
const RX_WORD_ASCII = "[0-9A-Z_a-z]";
const RX_LOOKS = {
  start: "(?<![\\s\\S])", end: "(?![\\s\\S])",
  startLF: "(?<![^\\n])", endLF: "(?![^\\n])",
  startCRLF: "(?:(?<![\\s\\S])|(?<=\\n)|(?<=\\r)(?!\\n))", endCRLF: "(?:(?![\\s\\S])|(?=\\r)|(?<!\\r)(?=\\n))",
};
function rxLookSource(kind) {
  if (RX_LOOKS[kind]) return RX_LOOKS[kind];
  const w = kind.endsWith("U") ? RX_WORD : RX_WORD_ASCII;
  switch (kind.slice(0, -1)) {
    case "word": return `(?:(?<=${w})(?!${w})|(?<!${w})(?=${w}))`;
    case "notWord": return `(?:(?<=${w})(?=${w})|(?<!${w})(?!${w}))`;
    case "wordStart": return `(?<!${w})(?=${w})`;
    case "wordEnd": return `(?<=${w})(?!${w})`;
    case "wordStartHalf": return `(?<!${w})`;
    case "wordEndHalf": return `(?!${w})`;
  }
}
// JS source of the HIR. `ignoreCase` is set when every case-sensitive part
// is folded, so the native `i` flag can do the folding.
class RegexEmitter {
  constructor(ignoreCase) {
    this.ignoreCase = ignoreCase;
    this.native = true;
    this.stale = false;
  }
  cls(e) {
    switch (e.o) {
      case "set": return "[" + e.r.map(([a, b]) => a === b ? rxEsc(a) : rxEsc(a) + "-" + rxEsc(b)).join("") + "]";
      case "prop": return e.src;
      case "perl": return { w: RX_WORD, d: "\\p{Nd}", s: "\\p{White_Space}" }[e.w];
      case "u": return "[" + e.xs.map(x => this.cls(x)).join("") + "]";
      case "and": return `[${this.cls(e.a)}&&${this.cls(e.b)}]`;
      case "sub": return `[${this.cls(e.a)}--${this.cls(e.b)}]`;
      case "xor": {
        const a = this.cls(e.a), b = this.cls(e.b);
        return `[[${a}--${b}][${b}--${a}]]`;
      }
      case "not": return `[^${this.cls(e.x)}]`;
      case "fold": {
        const inner = this.cls(e.x);
        if (this.ignoreCase) return inner;
        const re = new RegExp(`^${inner}$`, "v");
        const extra = rxFoldOrbits().list.filter(o => o.some(c => rxTest(re, c))).flat();
        return `[${inner}${extra.map(rxEsc).join("")}]`;
      }
    }
  }
  lit(n) {
    if (!n.ci || this.ignoreCase) return rxEsc(n.c);
    if (!n.uni) return `[${rxEsc(n.c)}${rxEsc(n.c ^ 0x20)}]`;
    const orbit = rxFoldOrbits().of.get(n.c);
    return orbit ? `[${orbit.map(rxEsc).join("")}]` : rxEsc(n.c);
  }
  atom(n) {
    switch (n.k) {
      case "lit": return this.lit(n);
      case "cls": return this.cls(n.e);
      case "dot": return n.any ? "[\\s\\S]" : n.crlf ? "[^\\n\\r]" : "[^\\n]";
    }
  }
  emit(n, loop = false) {
    switch (n.k) {
      case "empty": return "";
      case "never": return `(?:[]${"()".repeat(rxCaptureCount(n.sub))})?`;
      case "lit": case "cls": case "dot": return this.atom(n);
      case "look": return rxLookSource(n.look);
      case "cap":
        if (loop) this.stale = true;
        return `(${this.emit(n.sub, loop)})`;
      case "cat": return n.subs.map(x => this.emit(x, loop)).join("");
      case "alt": return `(?:${n.subs.map(x => this.emit(x, loop)).join("|")})`;
      case "rep": {
        const repeated = loop || n.max === null || n.max > 1;
        const sub = this.emit(n.sub, repeated);
        const copies = n.sub.lo === 0 && n.min !== n.max;
        const lazy = n.greedy ? "" : "?";
        if (n.sub.lo > 0 || n.min === n.max) {
          const q = n.min === 0 && n.max === 1 ? "?" : n.min === 0 && n.max === null ? "*"
            : n.min === 1 && n.max === null ? "+" : n.max === null ? `{${n.min},}`
            : n.min === n.max ? `{${n.min}}` : `{${n.min},${n.max}}`;
          return `(?:${sub})${q}${n.min === n.max ? "" : lazy}`;
        }
        // A sub-expression that can match the empty string: the Rust engine
        // compiles optional copies without an empty-iteration check, and
        // its loops differ from JS ones, so loops go to the Pike VM.
        if (n.max === null || n.max - n.min > 64 || (copies && rxCaptureCount(n.sub) > 0)) {
          this.native = false;
          return "";
        }
        let tail = "";
        for (let k = n.min; k < n.max; k++) tail = n.greedy ? `(?:${sub}${tail}|)` : `(?:|${sub}${tail})`;
        return (n.min ? `(?:${sub}){${n.min}}` : "") + tail;
      }
    }
  }
}
// Capture groups present in the HIR, by index, with their names.
function rxGroups(n, out = []) {
  if (n.k === "never") return out;
  if (n.k === "cap") out.push(n);
  for (const x of [n.sub, ...(n.subs ?? [])]) if (x) rxGroups(x, out);
  return out;
}
// Every group the parser numbered inside n, dropped ones included.
function rxCaptureCount(n) {
  return (n.k === "cap" ? 1 : 0) + [n.sub, ...(n.subs ?? [])].reduce((k, x) => k + (x ? rxCaptureCount(x) : 0), 0);
}
// Whether the folding a pattern needs is all Unicode simple case folding
// of literals and classes, so the JS `i` flag gives the same sets.
function rxIgnoreCase(n) {
  let folded = 0, plain = 0;
  const visitClass = e => {
    if (e.o === "fold") folded++;
    else if (e.o === "set" || e.o === "prop") plain++;
    for (const x of [e.x, e.a, e.b, ...(e.xs ?? [])]) if (x && e.o !== "fold") visitClass(x);
  };
  const visit = n => {
    if (n.k === "lit") {
      if (n.ci && n.uni) folded++;
      else if (n.ci || n.c >= 0x80 || /[A-Za-z]/.test(rxChar(n.c))) plain++;
    } else if (n.k === "cls") visitClass(n.e);
    for (const x of [n.sub, ...(n.subs ?? [])]) if (x) visit(x);
  };
  visit(n);
  return folded > 0 && plain === 0;
}

// The NFA the Rust compiler builds (thompson::Compiler), for the Pike VM.
class RegexProgram {
  constructor(hir, emitter, flags) {
    this.states = [];
    this.flags = flags;
    this.emitter = emitter;
    this.testers = new Map();
    const start = this.add({ t: "save", slot: 0, next: -1 });
    const body = this.c(hir);
    const end = this.add({ t: "save", slot: 1, next: -1 });
    const match = this.add({ t: "match" });
    this.patch(start, body.start);
    this.patch(body.end, end);
    this.patch(end, match);
    this.start = start;
    for (const s of this.states) if (s.t === "union" && s.reverse) s.alts.reverse();
  }
  add(state) {
    this.states.push(state);
    return this.states.length - 1;
  }
  patch(from, to) {
    const s = this.states[from];
    if (s.t === "union") s.alts.push(to);
    else s.next = to;
  }
  union(greedy) { return this.add({ t: "union", alts: [], reverse: !greedy }); }
  empty() { return this.add({ t: "empty", next: -1 }); }
  tester(n) {
    if (n.k === "lit" && !n.ci) return cp => cp === n.c;
    const source = this.emitter.atom(n);
    let entry = this.testers.get(source);
    if (!entry) {
      const re = new RegExp(`^${source}$`, this.flags.replace("g", "").replace("d", ""));
      const seen = new Map();
      entry = cp => {
        let hit = seen.get(cp);
        if (hit === undefined) seen.set(cp, hit = rxTest(re, cp));
        return hit;
      };
      this.testers.set(source, entry);
    }
    return entry;
  }
  c(n) {
    switch (n.k) {
      case "empty": case "never": {
        const e = this.empty();
        return { start: e, end: e };
      }
      case "lit": case "cls": case "dot": {
        const s = this.add({ t: "char", test: this.tester(n), next: -1 });
        return { start: s, end: s };
      }
      case "look": {
        const s = this.add({ t: "look", test: rxLookTest(n.look), next: -1 });
        return { start: s, end: s };
      }
      case "cap": {
        const start = this.add({ t: "save", slot: 2 * n.index, next: -1 });
        const sub = this.c(n.sub);
        const end = this.add({ t: "save", slot: 2 * n.index + 1, next: -1 });
        this.patch(start, sub.start);
        this.patch(sub.end, end);
        return { start, end };
      }
      case "cat": return this.concat(n.subs.map(x => () => this.c(x)));
      case "alt": {
        const union = this.add({ t: "union", alts: [], reverse: false });
        const end = this.empty();
        for (const x of n.subs) {
          const sub = this.c(x);
          this.patch(union, sub.start);
          this.patch(sub.end, end);
        }
        return { start: union, end };
      }
      case "rep": return this.repeat(n);
    }
  }
  concat(parts) {
    if (!parts.length) {
      const e = this.empty();
      return { start: e, end: e };
    }
    const first = parts[0]();
    let end = first.end;
    for (const part of parts.slice(1)) {
      const next = part();
      this.patch(end, next.start);
      end = next.end;
    }
    return { start: first.start, end };
  }
  exactly(sub, n) { return this.concat(Array.from({ length: n }, () => () => this.c(sub))); }
  repeat({ min, max, greedy, sub }) {
    if (min === 0 && max === 1) {
      const union = this.union(greedy), compiled = this.c(sub), empty = this.empty();
      this.patch(union, compiled.start);
      this.patch(union, empty);
      this.patch(compiled.end, empty);
      return { start: union, end: empty };
    }
    if (max === null) {
      if (min === 0) {
        if (sub.lo > 0) {
          const union = this.union(greedy), compiled = this.c(sub);
          this.patch(union, compiled.start);
          this.patch(compiled.end, union);
          return { start: union, end: union };
        }
        const compiled = this.c(sub), plus = this.union(greedy);
        this.patch(compiled.end, plus);
        this.patch(plus, compiled.start);
        const question = this.union(greedy), empty = this.empty();
        this.patch(question, compiled.start);
        this.patch(question, empty);
        this.patch(plus, empty);
        return { start: question, end: empty };
      }
      if (min === 1) {
        const compiled = this.c(sub), union = this.union(greedy);
        this.patch(compiled.end, union);
        this.patch(union, compiled.start);
        return { start: compiled.start, end: union };
      }
      const prefix = this.exactly(sub, min - 1), last = this.c(sub), union = this.union(greedy);
      this.patch(prefix.end, last.start);
      this.patch(last.end, union);
      this.patch(union, last.start);
      return { start: prefix.start, end: union };
    }
    if (min === max) return this.exactly(sub, min);
    const prefix = this.exactly(sub, min), empty = this.empty();
    let prev = prefix.end;
    for (let k = min; k < max; k++) {
      const union = this.union(greedy), compiled = this.c(sub);
      this.patch(prev, union);
      this.patch(union, compiled.start);
      this.patch(union, empty);
      prev = compiled.end;
    }
    this.patch(prev, empty);
    return { start: prefix.start, end: empty };
  }
}
const RX_WORD_TEST = new RegExp(`^${RX_WORD}$`, "v");
function rxCodePointBefore(s, at) {
  if (at <= 0) return -1;
  const c = s.charCodeAt(at - 1);
  if (c >= 0xdc00 && c <= 0xdfff && at >= 2) {
    const h = s.charCodeAt(at - 2);
    if (h >= 0xd800 && h <= 0xdbff) return (h - 0xd800) * 0x400 + c - 0xdc00 + 0x10000;
  }
  return c;
}
function rxLookTest(kind) {
  const prev = (s, at) => rxCodePointBefore(s, at), next = (s, at) => at < s.length ? s.codePointAt(at) : -1;
  if (kind === "start") return (s, at) => at === 0;
  if (kind === "end") return (s, at) => at === s.length;
  if (kind === "startLF") return (s, at) => at === 0 || s.charCodeAt(at - 1) === 10;
  if (kind === "endLF") return (s, at) => at === s.length || s.charCodeAt(at) === 10;
  if (kind === "startCRLF") {
    return (s, at) => at === 0 || s.charCodeAt(at - 1) === 10 || (s.charCodeAt(at - 1) === 13 && s.charCodeAt(at) !== 10);
  }
  if (kind === "endCRLF") {
    return (s, at) => at === s.length || s.charCodeAt(at) === 13 || (s.charCodeAt(at) === 10 && s.charCodeAt(at - 1) !== 13);
  }
  const unicode = kind.endsWith("U");
  const isWord = c => c >= 0 && (unicode ? rxTest(RX_WORD_TEST, c)
    : (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || c === 95 || (c >= 97 && c <= 122));
  const before = (s, at) => isWord(prev(s, at)), after = (s, at) => isWord(next(s, at));
  switch (kind.slice(0, -1)) {
    case "word": return (s, at) => before(s, at) !== after(s, at);
    case "notWord": return (s, at) => before(s, at) === after(s, at);
    case "wordStart": return (s, at) => !before(s, at) && after(s, at);
    case "wordEnd": return (s, at) => before(s, at) && !after(s, at);
    case "wordStartHalf": return (s, at) => !before(s, at);
    case "wordEndHalf": return (s, at) => !after(s, at);
  }
}
// A Pike VM with leftmost-first priorities, as regex-automata's: the first
// thread to reach a state at a position owns it. Returns capture slots
// (UTF-16 offsets, -1 when unset) or null.
function rxPike(program, s, from, anchored, nslots) {
  const states = program.states;
  const list = () => ({ order: [], seen: new Uint8Array(states.length), caps: new Array(states.length) });
  let curr = list(), next = list(), best = null;
  const stack = [];
  let slots = new Array(nslots).fill(-1);
  const closure = (into, sid0, at) => {
    stack.push(sid0);
    while (stack.length) {
      const frame = stack.pop();
      if (typeof frame !== "number") {
        slots[frame.slot] = frame.value;
        continue;
      }
      let sid = frame;
      for (;;) {
        if (into.seen[sid]) break;
        into.seen[sid] = 1;
        into.order.push(sid);
        const st = states[sid];
        if (st.t === "char" || st.t === "match") {
          into.caps[sid] = slots.slice();
          break;
        }
        if (st.t === "look") {
          if (!st.test(s, at)) break;
          sid = st.next;
        } else if (st.t === "empty") sid = st.next;
        else if (st.t === "save") {
          if (st.slot < nslots) {
            stack.push({ slot: st.slot, value: slots[st.slot] });
            slots[st.slot] = at;
          }
          sid = st.next;
        } else {
          for (let k = st.alts.length - 1; k >= 1; k--) stack.push(st.alts[k]);
          sid = st.alts[0];
        }
      }
    }
  };
  for (let at = from; ; ) {
    if (!curr.order.length && (best || (anchored && at > from))) break;
    if (!best && (!anchored || at === from)) {
      slots.fill(-1);
      closure(curr, program.start, at);
    }
    const cp = at < s.length ? s.codePointAt(at) : -1;
    const width = cp > 0xffff ? 2 : 1;
    for (const sid of curr.order) {
      const st = states[sid];
      if (st.t === "match") {
        best = curr.caps[sid];
        break;
      }
      if (st.t === "char" && cp >= 0 && st.test(cp)) {
        slots = curr.caps[sid].slice();
        closure(next, st.next, at + width);
      }
    }
    if (at >= s.length) break;
    at += width;
    [curr, next] = [next, curr];
    next.order = [];
    next.seen.fill(0);
  }
  return best;
}

// A compiled pattern: native RegExps where they agree with the Rust
// engine, the Pike VM otherwise.
class CompiledRegex {
  constructor(pattern) {
    const hir = rxTranslate(new RegexParser(pattern).parse());
    if (rxCost(hir) + 200 > 1 << 20) rxBad("compiled regex exceeds size limit of 1048576 bytes");
    const groups = rxGroups(hir);
    this.groupCount = groups.reduce((n, g) => Math.max(n, g.index), 0) + 1;
    this.names = Array.from({ length: this.groupCount }, () => null);
    for (const g of groups) this.names[g.index] = g.name;
    const ignoreCase = rxIgnoreCase(hir);
    const emitter = new RegexEmitter(ignoreCase);
    const source = emitter.emit(hir);
    this.flags = ignoreCase ? "gvi" : "gv";
    this.native = emitter.native;
    this.stale = emitter.stale;
    if (this.native) this.re = new RegExp(source, this.flags);
    this.source = source;
    this.hir = hir;
    this.emitter = emitter;
  }
  program() { return this.prog ??= new RegexProgram(this.hir, this.emitter, this.flags); }
  // The leftmost-first match at or after `from`: {start, end, groups?}.
  find(s, from, groups) {
    if (this.native) {
      const m = this.exec(s, from);
      if (!m) return null;
      if (groups && !this.stale) {
        return { start: m.index, end: m.index + m[0].length, groups: Array.from({ length: this.groupCount }, (_, k) => m[k]) };
      }
      const found = { start: m.index, end: m.index + m[0].length };
      if (groups) {
        const slots = rxPike(this.program(), s, m.index, true, 2 * this.groupCount);
        found.groups = slots ? this.slots(slots, s) : Array.from({ length: this.groupCount }, (_, k) => m[k]);
      }
      return found;
    }
    const slots = rxPike(this.program(), s, from, false, groups ? 2 * this.groupCount : 2);
    if (!slots) return null;
    const found = { start: slots[0], end: slots[1] };
    if (groups) found.groups = this.slots(slots, s);
    return found;
  }
  // V8 can report an empty match between the halves of a surrogate pair
  // (for `(?![\s\S])`, say), which the Rust engine never does.
  exec(s, from) {
    const inside = at => at > 0 && at < s.length && (s.charCodeAt(at) & 0xfc00) === 0xdc00
      && (s.charCodeAt(at - 1) & 0xfc00) === 0xd800;
    for (let at = from; ; ) {
      this.re.lastIndex = at;
      const m = this.re.exec(s);
      if (!m || (!inside(m.index) && !inside(m.index + m[0].length))) return m;
      at = m.index + (s.codePointAt(m.index) > 0xffff ? 2 : 1);
    }
  }
  slots(slots, s) {
    return Array.from({ length: this.groupCount }, (_, k) =>
      slots[2 * k] >= 0 && slots[2 * k + 1] >= 0 ? s.slice(slots[2 * k], slots[2 * k + 1]) : undefined);
  }
  // Successive matches, skipping an empty match where the last one ended.
  *matches(s, groups) {
    let start = 0, last = -1;
    while (start <= s.length) {
      let m = this.find(s, start, groups);
      if (!m) return;
      if (m.start === m.end && m.end === last) {
        if (start >= s.length) return;
        m = this.find(s, start + (s.codePointAt(start) > 0xffff ? 2 : 1), groups);
        if (!m) return;
      }
      yield m;
      start = last = m.end;
    }
  }
}
const rxCache = new Map();
// `pattern` with every `{` that cannot start a counted repetition (`{n}`,
// `{n,}`, `{n,m}`, spaces allowed around the numbers) escaped, as RE2 reads
// it, or null when there is none (ADR 0222). The braces of `\x{..}`,
// `\u{..}`, `\U{..}`, `\p{..}`, `\P{..}` and `\b{start}` belong to the escape.
function rxLiteralBraces(pattern) {
  const cs = Array.from(pattern);
  const white = c => c !== undefined && RX_WHITE.test(c);
  const digit = c => c !== undefined && c >= "0" && c <= "9";
  const number = i => {
    while (white(cs[i])) i++;
    const from = i;
    while (digit(cs[i])) i++;
    if (i === from) return null;
    while (white(cs[i])) i++;
    return i;
  };
  const counted = i => {
    let k = number(i);
    if (k === null) return false;
    if (cs[k] === ",") {
      k++;
      if (cs[k] !== "}") {
        k = number(k);
        if (k === null) return false;
      }
    }
    return cs[k] === "}";
  };
  let out = "", changed = false;
  for (let i = 0; i < cs.length;) {
    const c = cs[i];
    if (c === "\\") {
      const e = cs[i + 1];
      let end = Math.min(i + 2, cs.length);
      const braced = cs[i + 2] === "{" && ("xuUpP".includes(e ?? "_") || (e === "b" && /^[A-Za-z-]$/.test(cs[i + 3] ?? "")));
      if (braced) {
        const close = cs.indexOf("}", i + 2);
        end = close < 0 ? cs.length : close + 1;
      }
      out += cs.slice(i, end).join("");
      i = end;
      continue;
    }
    if (c === "{" && !counted(i + 1)) {
      out += "\\{";
      changed = true;
    } else out += c;
    i++;
  }
  return changed ? out : null;
}
function rxBuild(pattern) {
  try {
    return new CompiledRegex(pattern);
  } catch (e) {
    // A pattern is read as written first; a `{` that cannot start a
    // counted repetition is then a literal (ADR 0222).
    const literal = e instanceof RegexError ? rxLiteralBraces(pattern) : null;
    if (literal === null) throw e;
    try {
      return new CompiledRegex(literal);
    } catch {
      throw e;
    }
  }
}
function rxCompile(pattern) {
  let compiled = rxCache.get(pattern);
  if (compiled) {
    rxCache.delete(pattern);
  } else {
    compiled = rxBuild(pattern);
    if (rxCache.size >= 64) rxCache.delete(rxCache.keys().next().value);
  }
  rxCache.set(pattern, compiled);
  return compiled;
}
// Rust's `str::parse::<usize>`: an optional `+` and decimal digits.
function rxUsize(text) {
  if (!/^\+?[0-9]+$/.test(text)) return null;
  const n = BigInt(text);
  return n < 1n << 64n ? n : null;
}
function rxCheckTemplate(rx, template) {
  let i = 0;
  while (i < template.length) {
    if (template[i] !== "$") {
      i++;
      continue;
    }
    if (template[i + 1] === "$") {
      i += 2;
      continue;
    }
    let name, braced, next;
    if (template[i + 1] === "{") {
      const end = template.indexOf("}", i + 2);
      [name, braced, next] = end >= 0 ? [template.slice(i + 2, end), true, end + 1] : ["", true, i + 1];
    } else {
      let end = i + 1;
      while (end < template.length && /[0-9A-Za-z_]/.test(template[end])) end++;
      [name, braced, next] = [template.slice(i + 1, end), false, end];
    }
    i = Math.max(next, i + 1);
    if (!name) continue;
    const n = rxUsize(name);
    if (n !== null ? n < BigInt(rx.groupCount) : rx.names.includes(name)) continue;
    const digits = /^[0-9]*/.exec(name)[0].length;
    if (!braced && digits > 0 && digits < name.length) {
      const [d, rest] = [name.slice(0, digits), name.slice(digits)];
      throw new RegexError(`no group named ${name} in the replacement; write \${${d}}${rest} for group ${d} followed by text`);
    }
    throw new RegexError(braced ? `no group \${${name}} in the pattern` : `no group $${name} in the pattern`);
  }
}
// regex-automata's interpolate::string.
function rxExpand(rx, template, groups) {
  let out = "", rest = template;
  const group = ref => {
    const n = rxUsize(ref);
    const index = n !== null ? (n < BigInt(rx.groupCount) ? Number(n) : -1) : rx.names.indexOf(ref);
    if (index >= 0 && groups[index] !== undefined) out += groups[index];
  };
  while (rest.length) {
    const at = rest.indexOf("$");
    if (at < 0) break;
    out += rest.slice(0, at);
    rest = rest.slice(at);
    if (rest[1] === "$") {
      out += "$";
      rest = rest.slice(2);
      continue;
    }
    let ref = null, end = 0;
    if (rest.length > 1 && rest[1] === "{") {
      const close = rest.indexOf("}", 2);
      if (close >= 0) [ref, end] = [rest.slice(2, close), close + 1];
    } else {
      let k = 1;
      while (k < rest.length && /[0-9A-Za-z_]/.test(rest[k])) k++;
      if (k > 1) [ref, end] = [rest.slice(1, k), k];
    }
    if (ref === null) {
      out += "$";
      rest = rest.slice(1);
      continue;
    }
    rest = rest.slice(end);
    group(ref);
  }
  return out + rest;
}
// Scalar and UTF-8 byte offsets of non-decreasing UTF-16 offsets.
class RegexCursor {
  constructor(s) {
    this.s = s;
    this.at = 0;
    this.scalar = 0;
    this.byte = 0;
  }
  move(to) {
    const s = this.s;
    for (let i = this.at; i < to; i++) {
      const c = s.charCodeAt(i);
      this.scalar++;
      if (c < 0x80) this.byte += 1;
      else if (c < 0x800) this.byte += 2;
      else if (c >= 0xd800 && c <= 0xdbff) { this.byte += 4; i++; }
      else this.byte += 3;
    }
    this.at = to;
    return this;
  }
}
function regexRun(name, args, span) {
  const some = x => variant("Some", [x], span), none = () => variant("None", [], span);
  const tuple = xs => variant("@tuple", xs, span);
  const inputLimit = () => { throw new RegexError("regex input limit exceeded"); };
  const outputLimit = () => { throw new RegexError("regex output limit exceeded"); };
  const matchLimit = () => { throw new RegexError("regex match limit exceeded"); };
  if (name === "Regex.escape") {
    const raw = args[0];
    if (utf8Length(raw, 0, raw.length) > RX_LIMIT) inputLimit();
    let escaped = "";
    for (const ch of raw) escaped += rxIsMeta(ch.codePointAt(0)) ? "\\" + ch : ch;
    if (utf8Length(escaped, 0, escaped.length) > RX_LIMIT) outputLimit();
    return escaped;
  }
  const [pattern, subject] = args;
  const replacing = ["Regex.replace_all", "Regex.replace", "Regex.replace_expand", "Regex.replace_all_expand"].includes(name);
  const replacement = replacing ? args[2] : "";
  if (utf8Length(pattern, 0, pattern.length) > 1024 || utf8Length(subject, 0, subject.length) > RX_LIMIT
    || utf8Length(replacement, 0, replacement.length) > RX_LIMIT) inputLimit();
  const rx = rxCompile(pattern);
  const groupsOf = m => array(m.groups.map(g => g === undefined ? none() : some(g)), span);
  const subjectBytes = utf8Length(subject, 0, subject.length);
  switch (name) {
    case "Regex.replace_expand": case "Regex.replace_all_expand": {
      rxCheckTemplate(rx, replacement);
      const all = name === "Regex.replace_all_expand";
      const cursor = new RegexCursor(subject);
      let out = "", bytes = 0, start = 0, i = 0;
      for (const m of rx.matches(subject, true)) {
        if (!all && i === 1) break;
        if (i++ >= RX_MATCHES) matchLimit();
        const piece = subject.slice(start, m.start) + rxExpand(rx, replacement, m.groups);
        out += piece;
        bytes += utf8Length(piece, 0, piece.length);
        if (bytes > RX_LIMIT) outputLimit();
        start = m.end;
      }
      if (bytes + subjectBytes - cursor.move(start).byte > RX_LIMIT) outputLimit();
      return out + subject.slice(start);
    }
    case "Regex.segments": {
      const items = [];
      let start = 0, i = 0;
      for (const m of rx.matches(subject, true)) {
        if (i++ >= RX_MATCHES) matchLimit();
        items.push(tuple([subject.slice(start, m.start), groupsOf(m)]));
        start = m.end;
      }
      return tuple([array(items, span), subject.slice(start)]);
    }
    case "Regex.is_match": return rx.find(subject, 0, false) !== null;
    case "Regex.replace": {
      const m = rx.find(subject, 0, false);
      if (!m) return subject;
      const matched = subject.slice(m.start, m.end);
      if (subjectBytes - utf8Length(matched, 0, matched.length) + utf8Length(replacement, 0, replacement.length) > RX_LIMIT) outputLimit();
      return subject.slice(0, m.start) + replacement + subject.slice(m.end);
    }
    case "Regex.find_span": case "Regex.find_all_spans": {
      const cursor = new RegexCursor(subject);
      const spanOf = m => {
        const [s0, b0] = [cursor.move(m.start).scalar, cursor.byte];
        const [s1, b1] = [cursor.move(m.end).scalar, cursor.byte];
        return tuple([subject.slice(m.start, m.end), BigInt(s0), BigInt(s1), BigInt(b0), BigInt(b1)]);
      };
      if (name === "Regex.find_span") {
        const m = rx.find(subject, 0, false);
        return m ? some(spanOf(m)) : none();
      }
      const items = [];
      let i = 0;
      for (const m of rx.matches(subject, false)) {
        if (i++ >= RX_MATCHES) matchLimit();
        items.push(spanOf(m));
      }
      return array(items, span);
    }
    case "Regex.captures": {
      const m = rx.find(subject, 0, true);
      return m ? some(groupsOf(m)) : none();
    }
    case "Regex.captures_all": {
      const items = [];
      let i = 0;
      for (const m of rx.matches(subject, true)) {
        if (i++ >= RX_MATCHES) matchLimit();
        items.push(groupsOf(m));
      }
      return array(items, span);
    }
    case "Regex.split": {
      const parts = [];
      let last = 0;
      for (const m of rx.matches(subject, false)) {
        parts.push(subject.slice(last, m.start));
        last = m.end;
        if (parts.length > RX_MATCHES + 1) matchLimit();
      }
      parts.push(subject.slice(last));
      if (parts.length > RX_MATCHES + 1) matchLimit();
      return array(parts, span);
    }
    case "Regex.find": case "Regex.capture": case "Regex.capture_named": {
      let index = 0;
      if (name === "Regex.capture") {
        if (args[2] < 0n || args[2] >= BigInt(rx.groupCount)) throw new RegexError("invalid capture group number");
        index = Number(args[2]);
      } else if (name === "Regex.capture_named") {
        index = rx.names.indexOf(args[2]);
        if (index < 0) throw new RegexError("unknown capture group name");
      }
      const m = rx.find(subject, 0, index > 0);
      if (!m) return none();
      const text = index === 0 ? subject.slice(m.start, m.end) : m.groups[index];
      return text === undefined ? none() : some(text);
    }
  }
  // find_all, replace_all
  const cursor = new RegexCursor(subject);
  const replacementBytes = utf8Length(replacement, 0, replacement.length);
  const matches = [];
  let out = "", bytes = 0, start = 0, i = 0;
  for (const m of rx.matches(subject, false)) {
    if (i++ >= RX_MATCHES) matchLimit();
    if (name === "Regex.find_all") matches.push(subject.slice(m.start, m.end));
    else {
      const from = cursor.move(start).byte, to = cursor.move(m.start).byte;
      if (bytes + (to - from) + replacementBytes > RX_LIMIT) outputLimit();
      out += subject.slice(start, m.start) + replacement;
      bytes += to - from + replacementBytes;
      start = m.end;
    }
  }
  if (name === "Regex.find_all") return array(matches, span);
  if (bytes + subjectBytes - cursor.move(start).byte > RX_LIMIT) outputLimit();
  return out + subject.slice(start);
}
function regexOp(name, args, span) {
  try {
    return variant("Ok", [regexRun(name, args, span)], span);
  } catch (e) {
    if (e instanceof RegexError) return variant("Err", [e.message], span);
    throw e;
  }
}

export {
  RegexError, RX_LIMIT, RX_MATCHES, rxIsMeta, rxCompile, RegexCursor,
  rxCheckTemplate, rxExpand,
};
