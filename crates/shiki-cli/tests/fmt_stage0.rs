//! The default `shiki fmt` lays out f-strings (#1115) and effects with
//! several operations (#1131) as `compiler/format.shiki` does. The frozen
//! parser reads neither.
#[path = "selfhost/literal.rs"]
mod literal;
#[path = "selfhost/program.rs"]
mod program;
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn fmt(args: &[&str], source: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .env("SHIKI_FRONTEND", "stage0")
        .arg("fmt")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(source.as_bytes()).unwrap();
    drop(input);
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// Formats `source` and checks that a second run changes nothing.
fn formatted(source: &str) -> String {
    let once = |source: &str| {
        let out = fmt(&["--stdout", "-"], source);
        assert!(out.status.success(), "{source}\n{}", text(&out.stderr));
        text(&out.stdout)
    };
    let result = once(source);
    assert_eq!(once(&result), result, "{source}");
    result
}

/// Bodies of a function.
const BODIES: &[&str] = &[
    "let v=\"hello\"\nprintln( f\"val={v}\" )",
    r#"f"{{x}} {a+b*2:04} {f"inner={x-1}"}""#,
    r#"let a=[f"",f"plain",f"{x:.2f}{y:>8}{z:,.2}{w:x}"]"#,
    r#"f"q \"{ g( "a\"}",'}' ) }\" \u{7b} \x41 {{}} 日本{語+1}語""#,
    r#"f"{a  /* c */}{ /* } */ b /* { */ :04}!""#,
    r#"xs.=push(f"{a+b}{g(1).await?}")
n+=1"#,
    r#"let q=f"{h(  ).await}{(await g())?}{x}{(await g())?}{f((await g())?)}""#,
    r###"let r=r"f{x}"
let s=r##"f"{x  }"##
let t="f\"{x  }"
// f"{ x
let u=1 /* f"{ */ + 1
let v="""
 f"{a  }"
"""
let w=f"{x  }""###,
    r#"a??f"x={x}"
a ?? f"plain"
f"{a??b}{a??}{-x}{!b}{- x + -y}""#,
    r#"f"{'a:loop{break 'a 42}:04}{if ok{1}else{0}}{match x{1=>2,_=>3}}""#,
    r#"f"{xs[0..<2].map(fn(x:Int){x+1})}"[0..<2].len()"#,
    r#"for c in f"{a}".chars(){}
if s==f"{a}"{1}else{2}
match f"{a}"{"b"=>1,_=>2}"#,
    r#"Log.handle(b,{emit:fn(m:String){println(f"{m+"!"}")},k})"#,
    // A field may span several lines.
    "f\"{\na\n}\"",
    "println(f\"{a+\nb}\")",
    "f\"{a // }\"\n}\"",
    "let s=f\"x{\na+\nb\n}y{c}z\"\nlet t=1",
    "let s=f\"{g(\na,\nb\n)}\"+h(\n1)",
    "if c { f\"{a+\nb}\" } else { f\"{\na}\" }",
    "f\"{a\n- b}\"",
    "g(f\"{a\n- b}\",{\n1\n})",
    "f\"{a\n.b()\n.c()}{\n// c\nb\n\n// d\n}\"",
    r#"f"{if c{let a=1;a}else{2}}""#,
];

const DECLARATIONS: &[&str] = &[
    "effect Log {\n  fn emit(msg: String) -> Unit\n}\n",
    "effect Log{fn emit(msg:String)->Unit}\nfn f() effects{Log}{Log.emit(f\"{a+1}\")}",
    "/// Doc of the group\npub effect   Store[T]{ // trailing\n  /// Doc of get\n  fn get( )->T\n  // note\n\n\n\n  fn put( v:T ,\nw:Array[T])\n\n  /* last */\n}\n",
    "pub(pkg) effect L{fn a()->fn(Int)->Int;fn b(),fn c()}",
    "effect A()->Int\ntrait B{fn f(self:Self)}\neffect C{\n\n\nfn a()\n}\ntrait D{fn g(self:Self)}",
    "effect Ask[T]()->T\nfn f() effects{Ask[ Map[String,Int] ],Console}{Ask[Int]()}",
    "import m.{Ask}\nimport net\neffect L{fn a()}\nfn f() effects{Ask,L,net.Store[Int]}{Ask()}",
    "effect S[T]{fn get()->T;fn put(v:T)}\nfn c[T,R](v:T,b:fn()->R effects{S[T]|e})->R effects{|e}{S[T].handle(b,{get:fn(){v},put:fn(v:T){()}})}",
    "effect A{fn a();fn b()}\nfn f(){A.handle(b,{a:fn(){A.handle(c,{a:fn(){1},b})},b:1})}",
    "effect Log{fn emit(m:String)}\nasync generator fn g(n:Int)->AsyncStream[Int] effects{Async,Log}{let mut i=n\nwhile i>0{yield i\nxs.=push(f\"{i}\")\ni-=1}}",
    "// shiki: imported effects\neffect L{fn a()}\nfn f(){\"effect L {\"}\n// effect L { }\n",
    "effect group IO = { Console, FileSystem }\nfn f() effects { IO } {}",
    "/// Doc\npub effect   group Web={Network;Store[ Int ],} // t\neffect Store[T]{fn get()->T}\nfn f()effects{Web,Clock}{f\"{a  }\"}",
    "effect group All[T]={Network,Cell[fn(T,(Int,U8))->Option[T] effects{Clock}]}\neffect Cell[T]{fn get()->T}\nfn f() effects{All[Int],Cell[Int]}{}",
    "effect group A=\n{\nConsole,\n// c\n\n\nClock\nRandom /* d */\n}\nfn f(){1}",
    "effect /* a */ group /* b */A /* c */ = /* d */{ /* e */Console}",
    "import net\nimport m.{Ask}\npub(pkg) effect group A={net.Store[Int],net.Ask,Ask}\nfn f() effects{A}{}",
    "type T=Int\neffect group A={B}\ntrait C{type X}\neffect group B={Clock}\ntype U=T\neffect L{fn a()}\nimpl C for Int{type X=Int}",
    "effect group G={Clock}\nfn f(){let effect=1\nlet group=2\neffect+group}",
    "\u{feff}effect L{\r\n// c\r\nfn a()\r\n}\r\nfn f(){f\"{a+\r\nb}\"}\r\n",
];

#[test]
fn layout_is_that_of_stage2() {
    let mut cases = BODIES
        .iter()
        .map(|body| format!("fn f() effects {{ Console }} {{\n{body}\n}}\n"))
        .collect::<Vec<_>>();
    cases.extend(BODIES.iter().map(|body| format!("fn f(){{{body}}}")));
    cases.extend(DECLARATIONS.iter().map(|s| s.to_string()));
    let expected = program::run(
        &cases,
        r#"match fmt.format_source(s) {
 Ok(output) => print(output + "\u{1}"),
 Err(d) => panic(s + ast.diagnostic(d)),
}"#,
    );
    let expected = expected.replace("\r\n", "\n");
    let expected = expected.split_terminator('\u{1}').collect::<Vec<_>>();
    assert_eq!(expected.len(), cases.len());
    for (source, expected) in cases.iter().zip(expected) {
        assert_eq!(formatted(source), expected, "{source}");
    }
}

#[test]
fn files_are_checked_and_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.shiki");
    let file = path.to_str().unwrap();
    std::fs::write(
        &path,
        "effect Log {\n  fn emit(msg: String) -> Unit\n}\nfn main() effects { Console } {\n  let v = \"hello\"\n  println( f\"val={ v }\" )\n}\n",
    )
    .unwrap();
    assert!(!fmt(&["--check", file], "").status.success());
    let out = fmt(&[file], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(fmt(&["--check", file], "").status.success());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "effect Log {\n  fn emit(msg: String) -> Unit\n}\nfn main() effects { Console } {\n  let v = \"hello\"\n  println(f\"val={v}\")\n}\n"
    );
}

#[test]
fn a_brace_after_a_field_brace_stays_apart() {
    // `f"{{` would begin with an escaped brace.
    assert_eq!(
        formatted("fn f() { f\"{ { 1 } }{ {2} }\" }"),
        "fn f() { f\"{ { 1 }}{ { 2 }}\" }\n"
    );
}

#[test]
fn errors_keep_their_place() {
    for (source, expected) in [
        (
            "fn f() { f\"{}\" }",
            "1:12: error[SHK-P001]: expected expression in interpolation",
        ),
        (
            "fn f() { f\"{a, b}\" }",
            "1:14: error[SHK-P001]: expected '}' after",
        ),
        (
            "fn f() { f\"{a:q}\" }",
            "1:14: error[SHK-P001]: invalid interpolation format",
        ),
        ("fn f() { f\"a}\" }", "1:13: error[SHK-P001]: unmatched '}'"),
        (
            "fn f() { f\"{a\" }",
            "1:12: error[SHK-P001]: unclosed '{' in interpolated",
        ),
        (
            "fn f() { f\"a\n}",
            "1:10: error[SHK-P001]: unterminated interpolated string",
        ),
        (
            "fn f() {\n  let x = f\"日{abc}\"; let = 1\n}",
            "2:26: error[SHK-P001]: expected identifier",
        ),
        (
            "effect L { fn a() }\nfn f() { let = 1 }",
            "2:14: error[SHK-P001]: ",
        ),
        (
            "effect L {}",
            "1:8: error[SHK-E001]: an effect declares at least one operation",
        ),
        (
            "effect L { fn a() { 1 } }",
            "1:19: error[SHK-E001]: an effect operation has no body",
        ),
        (
            "effect L { fn a() effects { Console } }",
            "1:19: error[SHK-E001]: an effect operation has no 'effects' clause",
        ),
        (
            "effect L { fn a[T](x: T) }",
            "1:16: error[SHK-E001]: an effect operation has no type parameters",
        ),
        (
            "effect L { fn a(); fn a() }",
            "1:23: error[SHK-E001]: duplicate operation 'a'",
        ),
        (
            "effect L { fn handle() }",
            "1:15: error[SHK-E001]: 'handle' installs",
        ),
        (
            "effect L { fn A() }",
            "1:15: error[SHK-E001]: the operation of an effect group starts",
        ),
        (
            "effect group IO = {}",
            "1:14: error[SHK-E001]: an effect group names at least one effect",
        ),
        (
            "effect group IO = { Async }",
            "1:21: error[SHK-E001]: an effect group cannot contain Async: an async",
        ),
        (
            "effect group IO = { Console, Async }",
            "1:30: error[SHK-E001]: an effect group cannot contain Async: an async",
        ),
        (
            "effect group IO = { Console, Nope }",
            "1:30: error[SHK-E001]: unknown effect 'Nope'",
        ),
        (
            "effect group IO = { Clock, Clock }",
            "1:28: error[SHK-E001]: duplicate effect 'Clock'",
        ),
        (
            "effect group IO = { S[Int], S[ Int ] }\neffect S[T]() -> T",
            "1:29: error[SHK-E001]: duplicate effect 'S[Int]'",
        ),
        (
            "effect group IO = { Console | e }",
            "1:31: error[SHK-E001]: expected a fresh effect row variable",
        ),
        (
            "effect group IO = Console",
            "1:19: error[SHK-P001]: expected '{'",
        ),
        (
            "effect group IO = { Console",
            "1:28: error[SHK-P001]: unclosed '{' opened at 1:19",
        ),
        (
            "effect L { fn a() }\nfn f() effects { L",
            "2:19: error[SHK-P001]: unclosed '{' opened at 2:16",
        ),
        (
            "effect group IO { Console }",
            "1:17: error[SHK-P001]: expected '='",
        ),
        (
            "effect group IO = { Console }\nfn f() { let = 1 }",
            "2:14: error[SHK-P001]: ",
        ),
        (
            "effect L { type X }",
            "1:12: error[SHK-P001]: expected 'fn' of an effect operation",
        ),
    ] {
        let out = fmt(&["--stdout", "-"], source);
        let message = text(&out.stderr);
        assert!(!out.status.success(), "{source}");
        assert!(
            message.starts_with(&format!("-:{expected}")),
            "{source}\n{message}"
        );
    }
}
