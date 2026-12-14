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
    assert_eq!(
        execute(entry).unwrap(),
        "Ok(70)\nErr(\"invalid device id\")\n"
    );
    for (line, code) in [
        ("device.close(ready)", "SHK-T013"),
        ("device.close(active)", "SHK-T001"),
        (
            "let forged: device.Device[device.Connected] = device.Device { id: 1 }",
            "SHK-N004",
        ),
        // A struct update is a literal too: it cannot change the state.
        (
            "let forged: device.Device[device.Measuring] = device.Device { ..ready }",
            "SHK-N004",
        ),
    ] {
        let d =
            execute(&entry.replace("  let (idle", &format!("  {line}\n  let (idle"))).unwrap_err();
        assert_eq!(d.code, code, "{d:?}");
    }
}

const CONTAINERS: &str = "
affine struct Box[T] { item: T }
affine enum Slot[T] { Full(T), Vacant }
affine enum Chain[T] { Link(T, Chain[T]), End }
fn take(s: Slot[Box[Ticket]]) -> Int {
    match s { Full(b) => spend(b.item), Vacant => 0 }
}
";

#[test]
fn generic_affine_containers_move_as_a_whole() {
    let src = format!(
        "{CONTAINERS}
    fn main() effects {{ Console }} {{
        let box = Box {{ item: issue() }}
        let slot = Full(box)
        let selected = if true {{ slot }} else {{ Vacant }}
        println(take(selected))
        let chain = Link(issue(), End)
        match chain {{ Link(x, rest) => println(spend(x)), End => () }}
        let empty: Slot[Box[Ticket]] = Vacant
        println(take(empty))
    }}"
    );
    assert_eq!(run(&src).unwrap(), "1\n1\n0\n");
    for body in [
        "let _ = box.item; println(box)",
        "let x = Full(box); println(box)",
        "let s = Full(box); if false { take(s); }; take(s);",
        "let s = Full(box); match s { Full(x) => println(x), Vacant => () }; println(s)",
        "let s = Full(box); match s { Full(x) => println((x,x)), Vacant => () }",
        "let s = Full(box); match s { Full(x) if spend(x.item) > 0 => (), _ => () }",
        "let s = Full(box); let f = fn() { take(s) }",
        "let s = Full(box); let _ = copy(s)",
        "let x = [Full(box)]",
        "let mut s = Full(box)",
        "let vacant = Vacant; println(vacant); take(vacant);",
    ] {
        let src = format!(
            "{CONTAINERS} fn main() effects {{ Console }} {{
            let box = Box {{ item: issue() }}
            {body}
        }}"
        );
        assert_eq!(run(&src).unwrap_err().code, "SHK-T013", "{body}");
    }
    let src =
        format!("{CONTAINERS} fn decode() -> Result[Slot[Int],String] {{ Json.decode(\"{{}}\") }}");
    assert_eq!(run(&src).unwrap_err().code, "SHK-T011");
}

#[test]
fn forwarding_through_recursive_affine_types_checks_every_reusable_slot() {
    let types = "
        affine enum Outer[A,B] { Hide(Inside[B,A]), Empty }
        affine struct Inside[X,Y] { next: Option[Outer[Y,X]], x: X, ys: Array[Y] }
    ";
    let good = format!("{types} fn main() {{ let _: Outer[Int, Ticket] = Empty }}");
    assert_eq!(run(&good).unwrap(), "");
    for bad in [
        "fn f(x: Outer[Ticket, Int]) {}",
        "fn f(x: Outer[Option[Ticket], Int]) {}",
        "fn main() { let x = Hide(Inside { next: None, x: 1, ys: [issue()] }) }",
    ] {
        assert_eq!(
            run(&format!("{types} {bad}")).unwrap_err().code,
            "SHK-T013",
            "{bad}"
        );
    }
}

#[test]
fn imported_affine_sums_allow_matching_but_reserve_construction() {
    let library = "
        module vault
        pub affine enum S[T] { Wrap(T), Closed }
        pub fn open() -> S[Int] { Wrap(42) }";
    let execute = |value: &str| -> Fallible<String> {
        let p = load(
            &format!(
                "import vault
            fn main() effects {{ Console }} {{
                let s: vault.S[Int] = {value}
                match s {{ vault.Wrap(n) => println(n), vault.Closed => () }}
            }}"
            ),
            |_, _| Ok(library.into()),
        )?;
        let mut output = vec![];
        check(&p)?.run(&mut output)?;
        Ok(String::from_utf8(output).unwrap())
    };
    assert_eq!(execute("vault.open()").unwrap(), "42\n");
    for bad in ["vault.Wrap(1)", "vault.Closed"] {
        assert_eq!(execute(bad).unwrap_err().code, "SHK-N004");
    }
}

#[test]
fn pattern_loops_and_filter_do_not_duplicate_payloads() {
    for body in [
        "let item=Some(t); if let Some(a)=item { spend(a); }; item.is_some();",
        "while let Some(a)=Some(t) { spend(a); break }",
        "let copy=Some(t).filter(fn(a:Ticket){ spend(a)==1 })",
        "if let Some(a)=Some(t) { spend(a); spend(a); }",
    ] {
        let source = format!("fn main() {{ let t=issue(); {body} }}");
        assert_eq!(run(&source).unwrap_err().code, "SHK-T013", "{body}");
    }
    assert_eq!(run("fn main() effects {Console}{if let Some(a)=Some(issue()) {println(spend(a))}; println(Some(issue()).map(spend).unwrap())}").unwrap(),"1\n1\n");
}

#[test]
fn struct_updates_move_affine_bases() {
    let src = "
    fn main() effects { Console } {
        let t = issue()
        let u = Ticket { n: 2, ..t }
        let v = Ticket { ..u }
        println(spend(v))
    }";
    assert_eq!(run(src).unwrap(), "2\n");
    for body in [
        "let t = issue(); let u = Ticket { n: 2, ..t }; let k = spend(t)",
        "let t = issue(); let u = Ticket { n: spend(t), ..t }",
        "let t = issue(); let u = Ticket { ..t }; let v = Ticket { ..t }",
    ] {
        let src = format!("fn main() {{ {body} }}");
        assert_eq!(run(&src).unwrap_err().code, "SHK-T013", "{body}");
    }
    // Mutable bindings must hold copyable values, so affine records can never
    // be assigned field by field.
    let d = run("fn main() { let mut t = issue(); t.n = 2 }").unwrap_err();
    assert_eq!(d.code, "SHK-T013");
    assert!(
        d.message.contains("mutable bindings must be copyable"),
        "{d:?}"
    );
}
