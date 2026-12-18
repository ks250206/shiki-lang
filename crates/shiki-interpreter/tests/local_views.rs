//! Non-escaping `local` bindings and the zero-copy views `Slice[T]` and
//! `StrView` (ADR 0252): the contextual keyword, the escape check
//! (SHK-T016), views inside `@no_alloc`, and the view API.
use shiki_interpreter::{check, diagnostics};
use shiki_syntax::format_source;
use shiki_syntax::load;
use std::io::ErrorKind;

fn run(src: &str) -> Result<String, (String, String)> {
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into()))
        .map_err(|e| (e.code.to_string(), e.message))?;
    let mut out = Vec::new();
    check(&program)
        .map_err(|e| (e.code.to_string(), e.message))?
        .run(&mut out)
        .map_err(|e| (e.code.to_string(), e.message))?;
    Ok(String::from_utf8(out).unwrap())
}

/// The first error for `src` with its code, message and the source text at
/// its span.
fn rejected(src: &str) -> (String, String, String) {
    let program = match load(src, |_, _| Err(ErrorKind::NotFound.into())) {
        Ok(program) => program,
        Err(e) => {
            let at = src[e.span.start..e.span.end].to_string();
            return (e.code.to_string(), e.message, at);
        }
    };
    let Err(error) = check(&program) else {
        panic!("accepted:\n{src}");
    };
    let at = src[error.span.start..error.span.end].to_string();
    (error.code.to_string(), error.message, at)
}

/// The SHK-T016 message for `src` and the source text at its span.
fn escapes(src: &str) -> (String, String) {
    let (code, message, at) = rejected(src);
    assert_eq!(code, "SHK-T016", "{message}\n{src}");
    (message, at)
}

#[test]
fn local_is_a_contextual_keyword() {
    // `local` stays an ordinary name wherever it is not followed by a name.
    let src = r#"
fn bump(local: Int) -> Int { local + 1 }

fn total(local xs: Slice[Int], local s: StrView, local: Int) -> Int {
  let local v = xs.view(0, 1)
  let local mut w = s
  w = w.trim()
  let local = local * 10
  local + v.len() + w.len()
}

struct Config { local: Bool }

fn main() effects { Console } {
  let local = 2
  let mut c = Config { local: true }
  c.local = local > 1
  println((bump(local), total([7, 8].as_slice(), " ab ".as_view(), local), c.local))
}
"#;
    assert_eq!(run(src).unwrap(), "(3, 23, true)\n");
}

#[test]
fn let_local_binds_one_name_without_else() {
    let (code, message, _) = rejected(
        "fn main() effects { Console } {\n  let local Some(x) = Some(1) else { return }\n  println(x)\n}",
    );
    assert_eq!(code, "SHK-P001", "{message}");
    let (code, message, _) = rejected(
        "fn main() effects { Console } {\n  let local x = 1 else { return }\n  println(x)\n}",
    );
    assert_eq!(code, "SHK-P001");
    assert!(
        message.contains("`let local` binds a single name; it takes no `else` branch"),
        "{message}"
    );
}

#[test]
fn formatter_keeps_local_modifiers() {
    let src = "fn total(local   xs:Slice[Int],local:Int)->Int{\nlet local   mut v=xs.view(0,1)\nlet local=3\nv=v.view(0,0)\nlocal+v.len()}\n";
    let formatted = format_source(src).unwrap();
    assert_eq!(
        formatted,
        "fn total(local xs: Slice[Int], local: Int) -> Int {\n  let local mut v = xs.view(0, 1)\n  let local = 3\n  v = v.view(0, 0)\n  local + v.len()\n}\n"
    );
    assert_eq!(format_source(&formatted).unwrap(), formatted);
}

#[test]
fn borrowed_values_may_flow_inside_their_scope() {
    let src = r#"
struct Pair { a: Int, b: Int }
struct Window { text: StrView, at: Int }

fn longest(local words: Slice[String]) -> Int {
  let mut best = 0
  for w in words {
    if w.len() > best { best = w.len() }
  }
  best
}

fn count(local text: StrView) -> Int {
  let local parts = text.split(",")
  let n = parts.iter().filter(fn(p: StrView) -> Bool { !p.trim().is_empty() }).count()
  let lens = parts.iter().map(fn(p: StrView) -> Int { p.len() }).collect()
  let local firsts = parts.iter().map(fn(p: StrView) -> StrView { p.view(0, 1) }).collect()
  let check = fn() -> Int { text.len() + firsts.len() }
  n + lens.len() + check()
}

// Copies leave the borrow behind.
fn pick(local text: StrView) -> String {
  match text.split_once("=") {
    Some((k, v)) => k.trim().to_string() + v.to_string(),
    None => "",
  }
}

fn nested(local text: StrView) -> Int {
  let local mut cur = text
  while !cur.is_empty() {
    cur = cur.view(1, cur.len())
  }
  let inner = {
    let local t = cur.trim()
    t.len()
  }
  let w = if text.len() > 2 { text.view(0, 2) } else { text }
  let (a, b) = (w, text)
  let win = Window { text: w, at: 1 }
  inner + a.len() + b.len() + win.text.len() + win.at + longest(["a", "bb"].as_slice()) + Pair { a: 1, b: 2 }.a
}

// Scalars never borrow, so a local Int may be returned.
fn twice(local n: Int) -> Int { n * 2 }

fn main() effects { Console } {
  let local v = "a=b, c,d ".as_view()
  let local mut acc = v.view(0, 0)
  for i in 0..<3 {
    acc = v.view(0, i)
  }
  println((count(v), pick(v), nested(v), twice(4), acc))
}
"#;
    assert_eq!(run(src).unwrap(), "(18, \"ab, c,d \", 17, 8, \"a=\")\n");
}

#[test]
fn returning_a_local_value_is_rejected() {
    let (message, at) =
        escapes("fn first(local xs: Slice[Int]) -> Slice[Int] {\n  xs\n}\nfn main() {}");
    assert_eq!(
        message,
        "local 'xs' cannot be returned from 'first': a local value must not outlive the call"
    );
    assert_eq!(at, "xs");

    let (message, at) =
        escapes("fn trimmed(local s: StrView) -> StrView {\n  return s.trim()\n}\nfn main() {}");
    assert_eq!(
        message,
        "a value borrowed from local 's' cannot be returned from 'trimmed': a local value must not outlive the call"
    );
    assert_eq!(at, "s.trim()");

    // A struct holding the borrow escapes with it.
    let (message, _) = escapes(
        "struct Holder { v: StrView }\nfn make(local s: StrView) -> Holder {\n  Holder { v: s }\n}\nfn main() {}",
    );
    assert!(message.contains("borrowed from local 's'"), "{message}");

    // So does a closure capturing it.
    let (message, _) = escapes(
        "fn leak(local v: StrView) -> fn() -> StrView {\n  fn() -> StrView { v }\n}\nfn main() {}",
    );
    assert!(
        message.contains("cannot be returned from 'leak'"),
        "{message}"
    );

    // And an option or tuple that contains it.
    let (message, _) =
        escapes("fn pair(local v: StrView) -> (Int, StrView) {\n  (1, v)\n}\nfn main() {}");
    assert!(
        message.contains("cannot be returned from 'pair'"),
        "{message}"
    );
}

#[test]
fn storing_a_local_value_outside_its_scope_is_rejected() {
    let (message, at) = escapes(
        r#"fn main() effects { Console } {
  let text = "a b c"
  let local v = text.as_view()
  let mut out: Array[StrView] = []
  for w in v.split(" ") {
    out = out.push(w)
  }
  println(out)
}"#,
    );
    assert_eq!(
        message,
        "a value borrowed from local 'v' cannot be stored in 'out', which is not local; declare it with `let local mut out`"
    );
    assert_eq!(at, "out.push(w)");

    let (message, at) = escapes(
        r#"fn main() effects { Console } {
  let local mut keep = "xyz".as_view()
  for i in 0..<3 {
    let s = i.to_string()
    let local t = s.as_view()
    keep = t
  }
  println(keep)
}"#,
    );
    assert_eq!(
        message,
        "local 't' cannot be stored in 'keep', which outlives 't'"
    );
    assert_eq!(at, "t");

    let (message, at) = escapes(
        r#"fn main() effects { Console } {
  let x = {
    let local t = "abc".as_view()
    t
  }
  println(x)
}"#,
    );
    assert_eq!(message, "local 't' escapes the block that declares 't'");
    assert_eq!(at, "t");
}

#[test]
fn passing_a_local_value_needs_a_local_parameter() {
    let (message, at) = escapes(
        r#"fn keep(v: StrView) -> Int { v.len() }
fn main() effects { Console } {
  let local v = "abc".as_view()
  println(keep(v))
}"#,
    );
    assert_eq!(
        message,
        "local 'v' is passed to parameter 'v' of 'keep', which is not local; declare it `local v`"
    );
    assert_eq!(at, "v");

    let (message, _) = escapes(
        r#"fn main() effects { Console } {
  let local v = "abc".as_view()
  let f = fn(x: StrView) -> Int { x.len() }
  println(f(v))
}"#,
    );
    assert_eq!(
        message,
        "local 'v' is passed to the function value 'f', which cannot promise to keep it local"
    );

    // A local parameter accepts both local and ordinary arguments.
    let src = r#"
fn size(local v: StrView) -> Int { v.len() }
fn main() effects { Console } {
  let local v = "abc".as_view()
  let w = "de".as_view()
  println(size(v) + size(w) + size("f".as_view()))
}
"#;
    assert_eq!(run(src).unwrap(), "6\n");
}

#[test]
fn trait_implementations_keep_local_parameters() {
    let (message, at) = escapes(
        r#"trait Measure { fn measure(self: Self, local v: StrView) -> Int }
struct M {}
impl Measure for M { fn measure(self: Self, v: StrView) -> Int { v.len() } }
fn main() {}"#,
    );
    assert_eq!(
        message,
        "method 'M.measure' implements 'Measure.measure', whose parameter 'v' is local, so it must be declared `local v` too"
    );
    assert_eq!(at, "v");

    // Calls through a bound or a trait object use the trait's declaration.
    let src = r#"
trait Measure { fn measure(self: Self, local v: StrView) -> Int }
struct M { k: Int }
impl Measure for M { fn measure(self: Self, local v: StrView) -> Int { v.len() * self.k } }
fn through[T: Measure](m: T, local v: StrView) -> Int { m.measure(v) }
fn dynamic(m: dyn Measure, local v: StrView) -> Int { m.measure(v) }
fn main() effects { Console } {
  let local v = "abc".as_view()
  println((M { k: 1 }.measure(v), through(M { k: 2 }, v), dynamic(M { k: 3 }, v)))
}
"#;
    assert_eq!(run(src).unwrap(), "(3, 6, 9)\n");

    let (message, _) = escapes(
        r#"trait Keep { fn keep(self: Self, v: StrView) -> Int }
fn through[T: Keep](m: T, local v: StrView) -> Int { m.keep(v) }
fn main() {}"#,
    );
    assert!(message.contains("which is not local"), "{message}");
}

#[test]
fn tasks_outlive_their_call() {
    let (message, at) =
        escapes("async fn f(local v: StrView) -> Int effects { Async } { v.len() }\nfn main() {}");
    assert_eq!(
        message,
        "parameter 'v' of async function 'f' cannot be local: the task outlives the call"
    );
    assert_eq!(at, "v");
}

#[test]
fn editors_see_every_escape() {
    let src = "fn a(local v: StrView) -> StrView { v }
fn b(local v: Slice[Int]) -> Slice[Int] { v.view(0, 1) }
fn main() {}
";
    let program = load(src, |_, _| Err(ErrorKind::NotFound.into())).unwrap();
    let found: Vec<_> = diagnostics(&program)
        .into_iter()
        .map(|d| (d.code, src[d.span.start..d.span.end].to_string()))
        .collect();
    assert_eq!(
        found,
        [
            ("SHK-T016", "v".to_string()),
            ("SHK-T016", "v.view(0, 1)".to_string())
        ]
    );
}

#[test]
fn views_are_allowed_in_no_alloc_bodies() {
    let src = r#"
@no_alloc
fn spaces(local text: StrView) -> Int {
  let mut n = 0
  let t = text.trim()
  for c in t {
    if c == ' ' { n += 1 }
  }
  n + t.len() + text.byte_len()
}

@no_alloc
fn sum(local xs: Slice[Int]) -> Int {
  let mut s = 0
  let mid = xs.view(0, xs.len())
  for i in 0..<mid.len() { s += mid[i] }
  for x in mid { s += x }
  s
}

@no_alloc
fn window(xs: Array[Int], lo: Int, hi: Int) -> Int { sum(xs.view(lo, hi)) }

@no_alloc
fn same(a: StrView, b: StrView) -> Bool { a == b && a.starts_with(b) }

fn main() effects { Console } {
  println((spaces(" a b c ".as_view()), window([1, 2, 3, 4], 1, 3), same("ab".as_view(), "ab".as_view())))
}
"#;
    assert_eq!(run(src).unwrap(), "(14, 10, true)\n");

    // Views do not lift the rules on Option or array results.
    let (code, message, _) = rejected(
        "@no_alloc\nfn f(local v: StrView) -> Int {\n  v.split_whitespace().len()\n}\nfn main() {}",
    );
    assert_eq!(code, "SHK-T014", "{message}");
    let (code, message, _) =
        rejected("@no_alloc\nfn f(local v: StrView) -> String {\n  v.to_string()\n}\nfn main() {}");
    assert_eq!(code, "SHK-T014", "{message}");
}

#[test]
fn slice_api_shares_and_bounds() {
    let src = r#"
fn main() effects { Console } {
  let xs = [10, 20, 30, 40, 50]
  let s = xs.view(1, 4)
  println((s, s.len(), s[0], s.get(5), s.first(), s.last()))
  println((s.contains(30), s.index_of(40), s.starts_with([20].as_slice()), s.ends_with(xs.view(3, 4))))
  let (a, b) = s.split_at(1)
  println((a, b, s[1..<3], s.slice(0, 9), s.view(1, 1).is_empty()))
  println((s.iter().map(fn(x: Int) -> Int { x / 10 }).collect(), s.to_array().push(1), s.to_string()))
  let mut total = 0
  for x in s { total += x }
  println((total, s == [20, 30, 40].as_slice(), xs.as_slice() == xs.view(0, 5)))
}
"#;
    assert_eq!(
        run(src).unwrap(),
        "([20, 30, 40], 3, 20, None, Some(20), Some(40))\n\
         (true, Some(2), true, true)\n\
         ([20], [30, 40], [30, 40], None, true)\n\
         ([2, 3, 4], [20, 30, 40, 1], \"[20, 30, 40]\")\n\
         (90, true, true)\n"
    );
    let err = run("fn main() effects { Console } { println([1, 2].view(1, 3)) }").unwrap_err();
    assert_eq!(
        err,
        (
            "SHK-R007".to_string(),
            "view 1..<3 out of bounds for length 2".to_string()
        )
    );
}

#[test]
fn strview_api_matches_string() {
    let src = r#"
fn main() effects { Console } {
  let text = "  héllo, wörld\nline two\r\nend  "
  let v = text.as_view().trim()
  println((v.len(), v.byte_len(), v[1], v.get(99), v.view(0, 5)))
  println((v.find("wö"), v.rfind('l'), v.contains("two"), v.starts_with('h'), v.ends_with("end".as_view())))
  println((v.strip_prefix("hé"), v.strip_suffix("x"), v.split_once(", "), v.rsplit_once(' ')))
  println((v.lines(), v.split_whitespace().len(), v.split(",").len()))
  println(("42".as_view().to_int(), " 1.5 ".as_view().trim().to_f64(), v.chars().count()))
  let words = ["pear", "fig", "apple"].iter().map(fn(w: String) -> StrView { w.as_view() }).collect()
  println((words.sorted(), "fig".as_view() < "pear".as_view(), v.view(0, 5) == "héllo".as_view()))
  let mut n = 0
  for c in v.view(0, 5) { if c == 'l' { n += 1 } }
  println((n, v[0..<5], v.slice(3, 1), v.to_string().len()))
}
"#;
    assert_eq!(
        run(src).unwrap(),
        "(26, 28, 'é', None, \"héllo\")\n\
         (Some(7), Some(13), true, true, true)\n\
         (Some(\"llo, wörld\\nline two\\r\\nend\"), None, Some((\"héllo\", \"wörld\\nline two\\r\\nend\")), Some((\"héllo, wörld\\nline\", \"two\\r\\nend\")))\n\
         ([\"héllo, wörld\", \"line two\", \"end\"], 5, 2)\n\
         (Some(42), Some(1.5), 26)\n\
         ([\"apple\", \"fig\", \"pear\"], true, true)\n\
         (2, \"héllo\", None, 26)\n"
    );
}

#[test]
fn views_are_not_data_or_shared_values() {
    // No hashing, no codecs, no Cell, no tasks.
    let (code, _, _) = rejected(
        "fn main() effects { Console } { println(Set.new().insert(\"a\".as_view()).len()) }",
    );
    assert_eq!(code, "SHK-T008");
    let (code, message, _) = rejected(
        "fn main() effects { Console, State } {\n  let cell = Cell.new(\"\".as_view())\n  println(cell.get())\n}",
    );
    assert_eq!(code, "SHK-T007", "{message}");
    assert!(message.contains("view"), "{message}");
}

#[test]
fn view_types_are_not_prelude_names() {
    // A user type named like a view takes precedence.
    let src = r#"
struct Slice { n: Int }
fn main() effects { Console } {
  let s = Slice { n: 3 }
  println(s.n)
}
"#;
    assert_eq!(run(src).unwrap(), "3\n");
}
