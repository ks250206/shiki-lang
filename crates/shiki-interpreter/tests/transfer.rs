use shiki_interpreter::check;
use shiki_syntax::{Fallible, load, parse};

fn run(text: &str) -> Fallible<String> {
    let program = parse(text)?;
    let mut out = vec![];
    check(&program)?.run(&mut out)?;
    Ok(String::from_utf8(out).unwrap())
}

fn reject(text: &str, message: &str) {
    let err = run(text).unwrap_err();
    assert_eq!(err.code, "SHK-T007", "{text}: {err:?}");
    assert!(err.message.contains(message), "{text}: {err:?}");
}

#[test]
fn transfers_use_structural_bounds_and_keep_argument_order() {
    assert_eq!(
        run(include_str!("../../../examples/transfer.shiki")).unwrap(),
        "5000\n3300\n"
    );
    let src = r#"
    enum List[T] { Nil, Cons(T, List[T]) }
    fn check_it[T: Send + Sync](x:T) {}
    async fn main() effects { Async } {
        check_it(Cons(Some([1]),Nil))
        check_it(await Atomic.new(1))
    }"#;
    run(src).unwrap();
    for (bound, missing) in [("Send", "Sync"), ("Sync", "Send")] {
        let program =
            include_str!("../../../examples/transfer.shiki").replace("Send + Sync", bound);
        reject(&program, missing);
    }
}

#[test]
fn checks_nested_types_and_cannot_be_forged() {
    reject(
        "struct Bad { f: fn(Int) -> Int } impl Send for Bad {}",
        "Send",
    );

    for ty in [
        "Hidden",
        "Result[Int, Hidden]",
        "Array[(Bool, Hidden)]",
        "Iterator[Int]",
        "fn() -> Int",
        "Node[Int]",
    ] {
        let source = format!(
            "
        struct Hidden {{ f: fn(Int) -> Int }}
        enum Node[T] {{ End, Next(Node[Iterator[T]]) }}
        fn transfer[T: Send](x: T) {{}}
        fn use_value(x: {ty}) {{ transfer(x) }}"
        );
        reject(&source, "Send");
    }
    let dependency = "pub struct Secret { inner: Iterator[Int] }";
    let program = load(
        "import data\nfn read[T: Sync](x:T) {}\nfn bad(x:data.Secret) { read(x) }",
        |_, _| Ok(dependency.into()),
    )
    .unwrap();
    assert_eq!(check(&program).err().unwrap().code, "SHK-T007");
    reject(
        "trait Accept {} struct Box[T] { value:T } impl[T: Send] Accept for Box[T] {} fn need[T: Accept](x:T) {} fn no(x:Box[Iterator[Int]]) { need(x) }",
        "Accept",
    );
}

#[test]
fn only_the_worker_boundary_requires_transfer() {
    let prefix = "async fn task(f: fn(Int) -> Int) -> Int effects { Async } { f(3) }\n";
    let call = "task(fn(x:Int) { x+2 })";
    let main = |body: &str| {
        format!("{prefix}async fn main() effects {{ Async, Console }} {{ println(await {body}) }}")
    };
    assert_eq!(run(&main(call)).unwrap(), "5\n");
    assert_eq!(
        run(&main(&format!("Task.timeout(3000,{call})"))).unwrap(),
        "Ok(5)\n"
    );
    for op in ["join", "select"] {
        reject(&main(&format!("Task.{op}({call},{call})")), "Send");
        reject(
            &main(&format!("Task.timeout(10,Task.{op}({call},{call}))")),
            "Send",
        );
        reject(
            &format!(
                "{prefix} async fn f(m:Mutex) effects {{ Async }} {{ let _ = await Task.{op}(Mutex.with(m,{call}),Mutex.with(m,{call})) }}"
            ),
            "Send",
        );
    }
    reject(
        "async fn f() -> Iterator[Int] effects { Async } { [1].iter() } async fn main() effects { Async } { let _ = await Task.join(f(),f()) }",
        "Send",
    );
}

#[test]
fn affine_arguments_move_once_and_cannot_be_collected_into_arrays() {
    let prefix = "affine struct Item { n:Int } async fn take(x:Item) -> Int effects { Async } { x.n } async fn issue() -> Item effects { Async } { Item { n:42 } }";
    let program = format!(
        "{prefix} async fn main() effects {{ Async, Console }} {{ let a = await issue(); let b = await issue(); println(await Task.join(take(a), take(b))) }}"
    );
    assert_eq!(run(&program).unwrap(), "[42, 42]\n");
    assert!(
        run(&program.replace("take(b)", "take(a)"))
            .unwrap_err()
            .message
            .contains("moved")
    );
    assert!(run(&format!("{prefix} async fn main() effects {{ Async }} {{ let _ = await Task.join(issue(),issue()) }}")).unwrap_err().message.contains("affine"));
}

#[test]
fn existing_trait_names_do_not_override_worker_safety() {
    let src = "trait Send {} trait Sync {} struct Bad { f: fn() -> Int }
               impl Send for Bad {} impl Sync for Bad {}
               fn ordinary[T: Send + Sync](x:T) {}
               fn use_it(x:Bad) { ordinary(x) }";
    check(&parse(src).unwrap()).unwrap();
    let workers = "async fn work(x:Bad) effects { Async } {}
        async fn use_workers(x:Bad) effects { Async } { let _ = await Task.join(work(x),work(x)) }";
    reject(&format!("{src} {workers}"), "Send");
    reject(
        &format!(
            "{src} async fn work[T](x:T) effects {{ Async }} {{}}
        async fn use_workers[T:Send + Sync](x:T) effects {{ Async }} {{
            let _ = await Task.join(work(x),work(x)) }}"
        ),
        "Send",
    );
    let namesake = "struct Send { field:Int } fn enforce[T:Send](x:T) {} fn main() { enforce(1) }";
    for code in [src, namesake] {
        check(&parse(code).unwrap()).unwrap();
        check(&load(&format!("import data\n{code}"), |_, _| Ok(String::new())).unwrap()).unwrap();
    }
}

#[test]
fn managed_heap_handles_cannot_leave_a_worker_through_a_payload() {
    for handle in ["GcHeap", "GcRoot", "GcWeak"] {
        let program = format!(
            "struct Payload {{ value:Option[{handle}] }}
            async fn send(x:Payload) effects {{ Async }} {{}}
            async fn parent(x: Payload) effects {{ Async }} {{
                let _ = await Task.join(send(x), send(x))
            }}"
        );
        reject(&program, "Send");
    }
}

#[test]
fn typed_storage_requires_structural_send_and_shared_callbacks_check_captures() {
    for code in [
        "async fn bad() effects { Async } { let _ = await Channel.new[Iterator[Int]](1) }",
        "async fn bad() effects { Async } { let _ = await Mutex.new(fn(n:Int) { n }) }",
        "fn bad(c:Channel[fn(Int) -> Int]) {}",
        "struct Local { root: GcRoot } async fn bad() effects { Async } { let _ = await Channel.new[Local](1) }",
        "async fn bad[T](c:Channel[T], value:T) effects { Async } { let _ = await Channel.send(c, value) }",
        "async fn bad(m:Mutex[Int], f:fn(Int) -> Int) effects { Async } { let _ = await Task.join(Mutex.with(m,fn(n:Int){(f(n),())}), Mutex.with(m,fn(n:Int){(n,())})) }",
        "trait Send {} struct Bad { f:fn() -> Int } impl Send for Bad {} async fn bad() effects { Async } { let _ = await Channel.new[Bad](1) }",
    ] {
        reject(code, "Send");
    }
    run("fn share[T:Send + Sync](x:T) {} fn check_handle[T: Send](c: Channel[T], m: Mutex[T]) { share(c); share(m) } fn main() {}").unwrap();
}

#[test]
fn typed_storage_rejects_mismatches_and_affine_state_but_moves_messages() {
    let invalid = [
        "async fn bad(c:Channel[Int]) effects { Async } { let _ = await Channel.send(c, false) }",
        "async fn bad(a:Channel[Int], b:Channel) effects { Async } { let _ = await Channel.select([a,b]) }",
        "async fn bad(m:Mutex[Int]) effects { Async } { let _ = await Mutex.with(m,fn(x:Int){(false,x)}) }",
        "async fn bad(m:Mutex[Int]) effects { Async } { let _ = await Mutex.with(m,fn(x:Int){x}) }",
        "async fn bad() effects { Async } { let _ = await Atomic.new(\"oops\") }",
        "async fn bad(a:Atomic[Bool]) effects { Async } { let _ = await Atomic.fetch_add(a, 1) }",
        "async fn bad(a:Atomic[F64]) effects { Async } { let _ = await Atomic.compare_exchange(a, 1, 2) }",
        "async fn bad(a:Atomic[Int]) effects { Async } { let _ = await Atomic.store(a, false) }",
        "affine struct Item { n:Int } async fn bad(x:Item) effects { Async } { let _ = await Mutex.new(x) }",
        "fn bad() -> Result[Channel[Int],String] { Json.decode(\"1\") }",
    ];
    for src in invalid {
        let parsed = parse(src).unwrap();
        assert!(check(&parsed).is_err(), "{src}");
    }
    let src = r#"
        affine struct Item { n:Int }
        async fn main() -> Result[Unit,String] effects { Async, Console } {
            let c = (await Channel.new[Item](1))?
            let value = Item {n:42}
            (await Channel.send(c, value))?
            match (await Channel.recv(c))? {
                Some(item) => println(item.n),
                None => println(0)
            }
            Ok(())
        }
    "#;
    assert_eq!(run(src).unwrap(), "42\n");
    let twice = src.replace(
        "match (await",
        "(await Channel.send(c, value))?; match (await",
    );
    assert!(run(&twice).unwrap_err().message.contains("moved"));
}
