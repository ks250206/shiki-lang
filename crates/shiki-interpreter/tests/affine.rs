use shiki_interpreter::check;
use shiki_syntax::{Fallible, load, parse};

const LIB: &str = "
affine struct Ticket { n: Int }
fn spend(t: Ticket) -> Int { t.n }
fn issue() -> Ticket { Ticket { n: 1 } }
fn copy[T](x: T) -> (T,T) { (x,x) }
";

fn run(src: &str) -> Fallible<String> {
    let program = parse(&format!("{LIB}\n{src}"))?;
    let mut output = vec![];
    check(&program)?.run(&mut output)?;
    Ok(String::from_utf8(output).unwrap())
}

#[test]
fn movements_join_on_live_paths_only() {
    let src = "
    fn spend_once(t: Ticket, b: Bool) -> Int {
        if b { return spend(t) }
        spend(t)
    }
    fn choose(t: Ticket, b: Bool) -> Ticket {
        if b { t } else { t }
    }
    fn main() effects { Console } {
        let t = issue()
        let t = choose(t, false)
        let both = (t,issue())
        let (a,b) = both
        println(spend_once(a, false))
        let value = Some(b)
        match value { Some(x) => println(spend(x)), None => println(0) }
        let x = issue()
        println(match true { true => spend(x), false => spend(x) })
        for i in 0..<2 { let x = issue(); println(spend(x)) }
    }";
    assert_eq!(run(src).unwrap(), "1\n".repeat(5));
}

#[test]
fn reject_aliasing_even_through_inference_and_repeated_contexts() {
    for body in [
        "let a = t; spend(t);",
        "let a = (t, t)",
        "let a = (t, 0); spend(a.0); println(a.1)",
        "let a = Some(t); println(a.is_some()); println(a)",
        "let a: Result[Ticket, Int] = Ok(t); println(a); println(a)",
        "let a = None; println(a); let b: Option[Ticket] = a",
        "if true { spend(t); }; spend(t);",
        "match true { true => { spend(t); }, false => () }; spend(t);",
        "while spend(t) == 0 {}",
        "for i in 0..<2 { spend(t); }",
        "let f = fn() { spend(t) }",
        "match Some(t) { Some(v) if spend(v) == 0 => (), _ => () }",
        "let mut alias = t",
        "let it = [t]",
        "let a = copy(t)",
        "let f = copy; let a = f(Some(t))",
        "let a = (0..<2).map(fn(i: Int) { issue() })",
    ] {
        let src = format!("fn main() effects {{ Console }} {{ let t = issue(); {body} }}");
        let d = run(&src).unwrap_err();
        assert_eq!(d.code, "SHK-T013", "{body}: {d:?}");
    }
    for item in [
        "struct Bag { inner: Option[Ticket] }",
        "enum Box { Wrap(Ticket) }",
        "struct Box[T] { x: T } fn f(t: Ticket) { let b = Box { x: t } }",
        "fn f(t: Ticket) requires spend(t) == 1\n{}",
        "fn f() -> Ticket ensures spend(result) == 1\n{ issue() }",
        "fn f(xs: Array[Ticket]) {}",
    ] {
        let d = run(item).unwrap_err();
        assert_eq!(d.code, "SHK-T013", "{item}: {d:?}");
    }
    assert_eq!(
        run("fn f() -> Result[Ticket,String] { Json.decode(\"{}\") }")
            .unwrap_err()
            .code,
        "SHK-T011"
    );
}

#[test]
fn nominal_scalars_and_contextual_modifier() {
    let source = "newtype User = Int
        newtype Port = Int
        newtype Ready = Unit
        fn affine(x: User) -> Int { x.value() }
        fn main() effects { Console } { println(affine(User(7))); println(Ready(()).value()) }";
    assert_eq!(run(source).unwrap(), "7\n()\n");
    assert_eq!(
        run(&source.replace("affine(User(7))", "affine(Port(7))"))
            .unwrap_err()
            .code,
        "SHK-T001"
    );
    assert_eq!(
        run(&source.replace("affine(User(7))", "affine(7)"))
            .unwrap_err()
            .code,
        "SHK-T001"
    );
}

#[test]
fn module_owns_transitions_and_rejects_stale_handles() {
    let entry = include_str!("../../../examples/typestate/main.shiki");
    let device = include_str!("../../../examples/typestate/device.shiki");
    let execute = |src: &str| -> Fallible<String> {
        let p = load(src, |_, _| Ok(device.to_owned()))?;
        let mut output = vec![];
        check(&p)?.run(&mut output)?;
        Ok(String::from_utf8(output).unwrap())
    };
    assert_eq!(execute(entry).unwrap(), "Ok(70)\nErr(invalid device id)\n");
    for (line, code) in [
        ("device.close(ready)", "SHK-T013"),
        ("device.close(active)", "SHK-T001"),
        (
            "let forged: device.Device[device.Connected] = device.Device { id: 1 }",
            "SHK-N004",
        ),
    ] {
        let d =
            execute(&entry.replace("  let (idle", &format!("  {line}\n  let (idle"))).unwrap_err();
        assert_eq!(d.code, code, "{d:?}");
    }
}
