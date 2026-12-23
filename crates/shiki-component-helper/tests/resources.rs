//! Resources of Shiki components (ADR 0364 section 6, #679), executed by
//! Wasmtime. The host defines the imported resource and logs every call, so
//! the tests compare the order of calls and drops, and what is left.
mod common;
use common::*;
use shiki_component_helper::wasmtime::{
    self, Config, Engine, Store, StoreContextMut,
    component::{Component, Instance, Linker, Resource, ResourceAny, ResourceType, Val},
};
use std::collections::BTreeMap;

struct Bucket;

/// The state of the host. `rep`s are reused at once, as numeric handles are.
#[derive(Default)]
struct Host {
    log: Vec<String>,
    buckets: BTreeMap<u32, (String, BTreeMap<String, i64>)>,
}

impl Host {
    fn create(&mut self, name: &str) -> Resource<Bucket> {
        let rep = (1..).find(|rep| !self.buckets.contains_key(rep)).unwrap();
        self.log.push(format!("new {name}"));
        self.buckets.insert(rep, (name.into(), BTreeMap::new()));
        Resource::new_own(rep)
    }
}

fn engine() -> Engine {
    let mut config = Config::new();
    config
        .wasm_gc(true)
        .wasm_function_references(true)
        .wasm_exceptions(true)
        .wasm_tail_call(true);
    Engine::new(&config).unwrap()
}

fn text(v: &Val) -> String {
    match v {
        Val::String(s) => s.clone(),
        v => panic!("expected text, not {v:?}"),
    }
}

/// Consumes an `own`, and ends a `borrow`.
fn rep(store: &mut StoreContextMut<'_, Host>, v: &Val) -> wasmtime::Result<u32> {
    match v {
        Val::Resource(any) => Ok(any.try_into_resource::<Bucket>(store)?.rep()),
        v => panic!("expected a resource, not {v:?}"),
    }
}

/// The interface `acme:store/kv` and the function `log`.
fn linker(engine: &Engine) -> Linker<Host> {
    let mut linker = Linker::<Host>::new(engine);
    let mut root = linker.root();
    root.func_new("log", move |mut store, _, args, _| {
        store.data_mut().log.push(text(&args[0]));
        Ok(())
    })
    .unwrap();
    root.func_new("note", move |mut store, _, args, _| {
        let Val::S64(n) = args[1] else { panic!() };
        let line = format!("{} {n}", text(&args[0]));
        store.data_mut().log.push(line);
        Ok(())
    })
    .unwrap();
    let mut kv = linker.instance("acme:store/kv").unwrap();
    let ty = ResourceType::host::<Bucket>();
    kv.resource("bucket", ty, |mut store, rep| {
        let (name, _) = store
            .data_mut()
            .buckets
            .remove(&rep)
            .expect("dropped twice");
        store.data_mut().log.push(format!("drop {name}"));
        Ok(())
    })
    .unwrap();
    macro_rules! func {
        ($name:literal, |$store:ident, $args:ident| $body:expr) => {
            kv.func_new($name, move |mut $store, _, $args, results| {
                let result: Option<Val> = $body;
                if let Some(v) = result {
                    results[0] = v;
                }
                Ok(())
            })
            .unwrap();
        };
    }
    func!("[constructor]bucket", |store, args| {
        let bucket = store.data_mut().create(&text(&args[0]));
        Some(Val::Resource(bucket.try_into_resource_any(&mut store)?))
    });
    func!("[method]bucket.get", |store, args| {
        let rep = rep(&mut store, &args[0])?;
        let bucket = &store.data().buckets[&rep];
        Some(Val::S64(
            bucket.1.get(&text(&args[1])).copied().unwrap_or(-1),
        ))
    });
    func!("[method]bucket.set", |store, args| {
        let rep = rep(&mut store, &args[0])?;
        let Val::S64(n) = args[2] else { panic!() };
        let bucket = store.data_mut().buckets.get_mut(&rep).unwrap();
        bucket.1.insert(text(&args[1]), n);
        None
    });
    func!("[static]bucket.merge", |store, args| {
        let (a, b) = (rep(&mut store, &args[0])?, rep(&mut store, &args[1])?);
        let (name, mut all) = store.data_mut().buckets.remove(&a).unwrap();
        let other = store.data().buckets[&b].clone();
        all.extend(other.1);
        let bucket = store.data_mut().create(&format!("{name}+{}", other.0));
        store.data_mut().buckets.get_mut(&bucket.rep()).unwrap().1 = all;
        Some(Val::Resource(bucket.try_into_resource_any(&mut store)?))
    });
    func!("open", |store, args| {
        let name = text(&args[0]);
        Some(Val::Result(if name == "missing" {
            Err(Some(Box::new(Val::String("no bucket".into()))))
        } else {
            let bucket = store.data_mut().create(&name);
            let bucket = bucket.try_into_resource_any(&mut store)?;
            Ok(Some(Box::new(Val::Resource(bucket))))
        }))
    });
    func!("size", |store, args| {
        let rep = rep(&mut store, &args[0])?;
        Some(Val::S64(store.data().buckets[&rep].1.len() as i64))
    });
    linker
}

struct Guest {
    store: Store<Host>,
    instance: Instance,
}

impl Guest {
    fn new(component: &[u8]) -> Self {
        let engine = engine();
        let component = Component::new(&engine, component).unwrap();
        let mut store = Store::new(&engine, Host::default());
        let instance = linker(&engine).instantiate(&mut store, &component).unwrap();
        Self { store, instance }
    }

    fn call(&mut self, name: &str, args: &[Val]) -> wasmtime::Result<Vec<Val>> {
        let (interface, name) = match name.split_once('#') {
            Some((interface, name)) => (Some(interface), name),
            None => (None, name),
        };
        let parent = interface.map(|i| {
            let found = self.instance.get_export_index(&mut self.store, None, i);
            found.expect(i)
        });
        let index = self
            .instance
            .get_export_index(&mut self.store, parent.as_ref(), name);
        let f = self.instance.get_func(&mut self.store, index.expect(name));
        let f = f.unwrap();
        let mut results = vec![Val::Bool(false); f.ty(&self.store).results().len()];
        f.call(&mut self.store, args, &mut results)?;
        Ok(results)
    }

    fn log(&mut self) -> String {
        std::mem::take(&mut self.store.data_mut().log).join(", ")
    }
}

const KV: &str = include_str!("fixtures/kv.wit");

fn n(n: i64) -> [Val; 1] {
    [Val::S64(n)]
}

/// Writes `3*(a, b)` out.
fn expand(trace: &str) -> String {
    match trace.split_once("3*(") {
        Some((before, rest)) => {
            let (part, after) = rest.split_once(')').unwrap();
            format!("{before}{}{after}", [part; 3].join(", "))
        }
        None => trace.into(),
    }
}

/// Every exit drops the live owners, in the reverse order of the variables
/// and the `defer` blocks, and drops nothing that moved.
#[test]
fn imported_resources_are_dropped_on_every_exit() {
    let app = include_str!("fixtures/buckets.shiki");
    let mut guest = Guest::new(&component(app, KV));
    assert_eq!(guest.call("run", &n(4)).unwrap(), n(6));
    let order = "new a, new b, new a+b, drop a+b, drop b";
    assert_eq!(guest.log(), order);
    let twice = "new early, new loop, drop loop, new loop, drop loop, drop early, end";
    for (i, result, order) in [
        (9, 9, "new early, drop early"),
        (1, 1, "new early, new loop, drop loop, drop early, end"),
        (2, 2, twice),
        (3, 2, twice),
    ] {
        assert_eq!(guest.call("early", &n(i)).unwrap(), n(result));
        assert_eq!(guest.log(), order, "early {i}");
    }
    let missing = Val::Result(Err(Some(Box::new(Val::String("no bucket".into())))));
    let there = Val::Result(Ok(Some(Box::new(Val::S64(-1)))));
    for (name, result, order) in [
        ("missing", missing, "new first, drop first"),
        (
            "there",
            there,
            "new first, new there, drop there, drop first",
        ),
    ] {
        let v = guest.call("attempt", &[Val::String(name.into())]).unwrap();
        assert_eq!(v, [result]);
        assert_eq!(guest.log(), order, "attempt {name}");
    }
    #[rustfmt::skip]
    let scenarios = [
        ("nested", 0, 3, "new a, 3*(new b, new c, drop c, new c, drop c, defer b, drop b), drop a"),
        ("nested", 1, 3, "new a, 3*(new b, new c, drop c, defer b, drop b), drop a"),
        ("nested", 2, 1, "new a, new b, new c, drop c, defer b, drop b, drop a"),
        ("nested", 3, -1, "new a, new b, new c, drop c, defer b, drop b, drop a"),
        ("moved", 1, 1, "new one, kept, drop one"),
        ("moved", 2, 2, "new one, drop one"),
        ("moved", 3, 3, "new one, drop one, new two, tail, drop two"),
        ("tried", 1, -3, "new a, new x, new there, new x+there, drop there, new there, drop there, drop x+there, defer, drop a"),
        ("tried", 2, -9, "new a, new x, drop x, defer, drop a"),
        ("arms", 0, 50, ""),
        ("arms", 1, 40, "new o, drop o"),
        ("arms", 5, -1, "new o, take, drop o"),
        ("arms", 6, -1, "new o, drop o"),
        ("closure", 1, -2, "new closure, take, drop closure, new again, take, drop again"),
        ("closure", 2, 2, "new closure, drop closure, new again, drop again"),
        ("items", 0, -1, "new i, take, drop i, new j, take, drop j, new k, new l, drop k, take, drop l"),
        ("whole", 0, -1, "new a, drop a, wild, new b, drop b, arm, new c, drop c"),
        ("late", 1, 1, "new late, drop late"),
        ("errdefer", 1, 2, "new a, new b, drop b, drop a"),
        ("errdefer", 2, -1, "new a, errdefer, drop a"),
        ("parts", 0, 6, "new a, new b, drop a, between, drop b"),
        ("destructure", 0, -2, "new a, new b, drop b, new c, new d, drop c, bound, drop d, drop a"),
        ("loop", 0, -1, "new start, done, drop start"),
        ("loop", 2, -1, "new start, new next, drop start, new next, drop next, done, drop next"),
        ("loop", 9, -1, "new start, new next, drop start, new next, drop next, new next, drop next, done, drop next"),
        ("block", 0, 5, "new inner, drop inner, after"),
        ("temporary", 0, 5, "new t, drop t, new p, new q, drop q, drop p, new r, new s, drop s, drop r"),
        ("nested defer", 1, 4, "new a, new b, outer, inner, drop b, drop a"),
        ("nested defer", 2, 3, "new a, new b, outer, inner, drop b, drop a"),
        ("swap", 0, 7, "new a, new b, new c, drop a, new d, drop b, end, drop d, drop c"),
    ];
    for (name, i, result, order) in scenarios {
        let v = guest.call("scenario", &[Val::String(name.into()), Val::S64(i)]);
        assert_eq!(v.unwrap(), n(result), "{name} {i}");
        assert_eq!(guest.log(), expand(order), "{name} {i}");
    }
    assert_eq!(guest.call("order", &n(1)).unwrap(), n(1));
    let order = "new a, new b, new c, new d, drop c, new unused, drop unused, \
                 drop d, defer 2, drop b, defer 1, drop a";
    assert_eq!(guest.log(), order);
    assert!(guest.store.data().buckets.is_empty());
}

/// An exported function takes and returns resources of an import. It ends
/// every `borrow` itself: Wasmtime refuses the end of a call that did not.
#[test]
fn exports_pass_resources_of_an_import() {
    let app = include_str!("fixtures/buckets.shiki");
    let mut guest = Guest::new(&component(app, KV));
    let make = |guest: &mut Guest, name: &str| {
        Val::Resource(owned(guest.call("make", &[Val::String(name.into())])))
    };
    let (a, b) = (make(&mut guest, "a"), make(&mut guest, "b"));
    let key = Val::String("k".into());
    for _ in 0..3 {
        assert_eq!(
            guest.call("look", &[a.clone(), key.clone()]).unwrap(),
            n(-1)
        );
    }
    let pair = guest.call("pair", &[a, b.clone()]).unwrap();
    let [Val::Tuple(pair)] = &pair[..] else {
        panic!("{pair:?}")
    };
    assert_eq!(pair[1], Val::S64(-1));
    let a = pair[0].clone();
    assert_eq!(guest.call("look", &[a.clone(), key]).unwrap(), n(1));
    assert_eq!(guest.log(), "new a, new b");
    let kept = guest.call("keep", &[a, Val::S64(1)]).unwrap();
    let [Val::Option(Some(kept))] = &kept[..] else {
        panic!("{kept:?}")
    };
    assert_eq!(guest.log(), "");
    let none = guest.call("keep", &[(**kept).clone(), Val::S64(0)]);
    assert_eq!(none.unwrap(), [Val::Option(None)]);
    assert_eq!(guest.log(), "drop a");
    let Val::Resource(b) = b else { panic!() };
    b.resource_drop(&mut guest.store).unwrap();
    assert_eq!(guest.log(), "drop b");
    // An `own` that the host already passed or dropped is no resource now.
    guest
        .call("keep", &[Val::Resource(b), Val::S64(0)])
        .unwrap_err();
    assert_eq!(guest.log(), "");
}

/// `c` has the handle number that `b` had. The `defer` block still holds the
/// cell of `b`, so it traps and never touches the new bucket.
#[test]
fn a_stale_handle_traps_after_the_number_is_used_again() {
    let app = "module app
import wit.acme.store.kv
pub fn stale(n: Int) -> Int effects { Unsafe } {
  let mut c = kv.bucket_new(\"first\")
  let b = kv.bucket_new(\"old\")
  defer { b.handle.set(\"k\", n) }
  if n > 0 { kv.bucket_drop(b) }
  c = kv.bucket_new(\"new\")
  c.handle.get(\"k\")
}";
    let wit = "package acme:store;
interface kv {
  resource bucket {
    constructor(name: string);
    get: func(key: string) -> s64;
    set: func(key: string, value: s64);
  }
}
world app { import kv; export stale: func(n: s64) -> s64; }";
    let component = component(app, wit);
    let mut guest = Guest::new(&component);
    assert_eq!(guest.call("stale", &n(0)).unwrap(), n(-1));
    let order = "new first, new old, new new, drop first, drop old, drop new";
    let log = guest.log();
    assert_eq!(log, order);
    assert!(guest.store.data().buckets.is_empty());
    let e = guest.call("stale", &n(1)).unwrap_err();
    assert!(e.downcast_ref::<wasmtime::Trap>().is_some(), "{e:?}");
    let log = guest.log();
    assert!(
        log.starts_with("new first, new old, drop old, new new, drop first"),
        "{log}"
    );
    let buckets = &guest.store.data().buckets;
    assert!(buckets.values().all(|(_, items)| items.is_empty()));
    // The trap ends the instance, and the host still owns its objects.
    guest.call("stale", &n(0)).unwrap_err();
    assert_eq!(guest.log(), "");
}

const METER: &str = include_str!("fixtures/meter.wit");

impl Guest {
    fn counter(&mut self, start: i64) -> ResourceAny {
        owned(self.call("acme:count/meter#[constructor]counter", &n(start)))
    }

    fn meter(&mut self, name: &str, args: &[Val]) -> wasmtime::Result<Vec<Val>> {
        self.call(&format!("acme:count/meter#{name}"), args)
    }
}

fn owned(result: wasmtime::Result<Vec<Val>>) -> ResourceAny {
    match result.unwrap()[..] {
        [Val::Resource(any)] => any,
        ref v => panic!("expected a resource, not {v:?}"),
    }
}

#[test]
fn exported_resources_keep_their_state() {
    let mut guest = Guest::new(&component(include_str!("fixtures/meter.shiki"), METER));
    let a = guest.counter(5);
    let b = guest.counter(7);
    let (ra, rb) = (Val::Resource(a), Val::Resource(b));
    let add = "[method]counter.add";
    assert_eq!(guest.meter(add, &[ra.clone(), Val::S64(3)]).unwrap(), n(8));
    assert_eq!(guest.meter(add, &[ra.clone(), Val::S64(-1)]).unwrap(), n(7));
    assert_eq!(
        guest
            .meter("[method]counter.value", std::slice::from_ref(&rb))
            .unwrap(),
        n(7)
    );
    assert_eq!(
        guest.meter("total", &[ra.clone(), rb.clone()]).unwrap(),
        n(14)
    );
    assert_eq!(guest.log(), "");
    let c = owned(guest.meter("[static]counter.join", &[ra, rb.clone()]));
    let rc = Val::Resource(c);
    assert_eq!(
        guest
            .meter("[method]counter.value", std::slice::from_ref(&rc))
            .unwrap(),
        n(14)
    );
    b.resource_drop(&mut guest.store).unwrap();
    assert_eq!(guest.log(), "cleanup 7");
    assert_eq!(guest.meter("finish", &[rc]).unwrap(), n(14));
    assert_eq!(guest.log(), "cleanup 14");
    let c = guest.counter(1);
    let rc = Val::Resource(c);
    assert_eq!(
        guest
            .meter("[method]counter.grow", &[rc.clone(), Val::S64(100)])
            .unwrap(),
        n(6)
    );
    assert_eq!(
        guest
            .meter("[method]counter.swap", &[rc.clone(), Val::S64(5)])
            .unwrap(),
        n(127_127_005)
    );
    c.resource_drop(&mut guest.store).unwrap();
    assert_eq!(guest.log(), "cleanup 5");
    for i in 0..3 {
        let c = guest.counter(i);
        c.resource_drop(&mut guest.store).unwrap();
        assert_eq!(guest.log(), format!("cleanup {i}"));
    }
}

/// The Core module of an exported resource with a host that plays the part of
/// the Canonical ABI: a handle is the `rep`, and `[resource-drop]` enters the
/// destructor at once. Nothing checks a `rep` before the guest does.
struct Table {
    store: Store<Vec<String>>,
    instance: wasmtime::Instance,
}

/// What the host does in a call of the guest.
type Host1 = fn(&mut wasmtime::Caller<'_, Vec<String>>, i32) -> wasmtime::Result<()>;

/// Enters an export with one `i32`, and says in the log whether it returned.
fn enter(caller: &mut wasmtime::Caller<'_, Vec<String>>, name: &str, rep: i32) {
    let f = caller.get_export(name).unwrap().into_func().unwrap();
    let mut out = vec![wasmtime::Val::I32(0); f.ty(&*caller).results().len()];
    let result = f.call(&mut *caller, &[wasmtime::Val::I32(rep)], &mut out);
    let trap = result.is_err_and(|e| e.downcast_ref::<wasmtime::Trap>().is_some());
    let said = if trap { "refused" } else { "entered" };
    caller.data_mut().push(said.into());
}

const DTOR: &str = "acme:count/meter#[dtor]counter";
/// The first `rep`: slot 0, generation 1.
const FIRST: i32 = 1 << 16;

impl Table {
    fn new() -> Self {
        Self::with_host(
            |_, _| Ok(()),
            |caller, rep| {
                let dtor = caller.get_export(DTOR).unwrap().into_func().unwrap();
                dtor.typed::<i32, ()>(&*caller)?.call(caller, rep)
            },
        )
    }

    /// `noted` runs in each `note` and `dropped` in each `[resource-drop]`.
    fn with_host(noted: Host1, dropped: Host1) -> Self {
        let component = component(include_str!("fixtures/meter.shiki"), METER);
        let engine = engine();
        let module = wasmtime::Module::new(&engine, core_of(&component)).unwrap();
        let mut linker = wasmtime::Linker::<Vec<String>>::new(&engine);
        let intrinsics = "[export]acme:count/meter";
        let same = |rep: i32| rep;
        linker
            .func_wrap(intrinsics, "[resource-new]counter", same)
            .unwrap();
        linker
            .func_wrap(intrinsics, "[resource-rep]counter", same)
            .unwrap();
        let drop = move |mut caller: wasmtime::Caller<'_, Vec<String>>, rep: i32| {
            caller.data_mut().push("nested".into());
            dropped(&mut caller, rep)
        };
        linker
            .func_wrap(intrinsics, "[resource-drop]counter", drop)
            .unwrap();
        let note = move |mut caller: wasmtime::Caller<'_, Vec<String>>, _: i32, _: i32, n: i64| {
            caller.data_mut().push(format!("cleanup {n}"));
            noted(&mut caller, FIRST)
        };
        linker.func_wrap("$root", "note", note).unwrap();
        let mut store = Store::new(&engine, Vec::new());
        let instance = linker.instantiate(&mut store, &module).unwrap();
        Self { store, instance }
    }

    fn create(&mut self, start: i64) -> wasmtime::Result<i32> {
        let name = "acme:count/meter#[constructor]counter";
        let f = self.instance.get_typed_func(&mut self.store, name)?;
        f.call(&mut self.store, start)
    }

    fn with(&mut self, name: &str, rep: i32) -> wasmtime::Result<i64> {
        let name = format!("acme:count/meter#{name}");
        let f = self.instance.get_typed_func(&mut self.store, &name)?;
        f.call(&mut self.store, rep)
    }

    fn value(&mut self, rep: i32) -> wasmtime::Result<i64> {
        self.with("[method]counter.value", rep)
    }

    fn end(&mut self, rep: i32) -> wasmtime::Result<()> {
        let f = self.instance.get_typed_func(&mut self.store, DTOR)?;
        f.call(&mut self.store, rep)
    }
}

/// Every wrong `rep` traps, and the instance is never entered again.
#[test]
fn a_stale_or_forged_rep_traps() {
    type Wrong = fn(&mut Table, i32) -> wasmtime::Result<i64>;
    let uses: [(&str, Wrong); 3] = [
        ("borrow", |t, rep| t.value(rep)),
        ("own", |t, rep| t.with("finish", rep)),
        ("destructor", |t, rep| t.end(rep).map(|()| 0)),
    ];
    for (name, wrong) in uses {
        for case in ["ended", "reused", "generation 0", "no slot"] {
            let mut table = Table::new();
            let first = table.create(1).unwrap();
            assert_eq!(first, 1 << 16, "slot 0, generation 1");
            let rep = match case {
                "ended" => {
                    table.end(first).unwrap();
                    first
                }
                "reused" => {
                    table.end(first).unwrap();
                    let second = table.create(2).unwrap();
                    assert_eq!(second, 2 << 16, "the same slot");
                    assert_eq!(table.value(second).unwrap(), 2);
                    first
                }
                "generation 0" => 0,
                _ => first + 5,
            };
            let e = wrong(&mut table, rep).unwrap_err();
            let trap = e.downcast_ref::<wasmtime::Trap>();
            assert!(trap.is_some(), "{name} {case}: {e:?}");
            table.store.data_mut().clear();
            for poisoned in [table.create(3).map(i64::from), table.value(2 << 16)] {
                poisoned.unwrap_err();
            }
            assert!(table.store.data().is_empty(), "no cleanup after a trap");
        }
    }
}

/// An `own` parameter leaves its slot through the nested destructor, and its
/// cleanup runs once, when the owner ends.
#[test]
fn an_own_parameter_ends_its_slot_once() {
    let mut table = Table::new();
    let rep = table.create(9).unwrap();
    assert_eq!(table.with("finish", rep).unwrap(), 9);
    assert_eq!(*table.store.data(), ["nested", "cleanup 9"]);
    assert_eq!(table.create(1).unwrap(), 2 << 16);
}

/// The import that a cleanup calls enters the guest again. Only the nested
/// `[resource-drop]` of a move has a permission, for one `rep` and one call.
#[test]
fn a_cleanup_admits_no_other_destructor() {
    let ignored: Host1 = |_, _| Ok(());
    let attacks: [(&str, Host1); 4] = [
        ("the same", |c, rep| {
            enter(c, DTOR, rep);
            Ok(())
        }),
        ("another", |c, rep| {
            enter(c, DTOR, rep + 1);
            Ok(())
        }),
        ("generation 0", |c, _| {
            enter(c, DTOR, 0);
            Ok(())
        }),
        ("a method", |c, rep| {
            enter(c, "acme:count/meter#[method]counter.value", rep + 1);
            Ok(())
        }),
    ];
    for (name, attack) in attacks {
        let mut table = Table::with_host(attack, ignored);
        assert_eq!(table.create(3).unwrap(), FIRST);
        let other = table.create(4).unwrap();
        assert_eq!(other, FIRST + 1);
        // This host goes on after the trap, so the outer call must be intact.
        table.end(FIRST).unwrap();
        assert_eq!(*table.store.data(), ["cleanup 3", "refused"], "{name}");
        assert_eq!(table.value(other).unwrap(), 4, "{name}");
        let reps = [table.create(5).unwrap(), table.create(6).unwrap()];
        assert_eq!(reps, [2 << 16, FIRST + 2], "{name}: freed once");
        assert_eq!(table.value(reps[0]).unwrap(), 5);
    }
}

/// `[resource-drop]` must end the `rep` that moved, once, and nothing else.
#[test]
fn a_move_admits_one_destructor() {
    let quiet: Host1 = |_, _| Ok(());
    let mut table = Table::with_host(quiet, |c, rep| {
        enter(c, DTOR, rep + 1);
        enter(c, DTOR, rep);
        enter(c, DTOR, rep);
        Ok(())
    });
    assert_eq!(table.create(3).unwrap(), FIRST);
    table.create(4).unwrap();
    assert_eq!(table.with("finish", FIRST).unwrap(), 3);
    let log = ["nested", "refused", "entered", "refused", "cleanup 3"];
    assert_eq!(*table.store.data(), log);
    assert_eq!(table.value(FIRST + 1).unwrap(), 4);
    // A host that skips the destructor would keep the permission alive.
    let mut table = Table::with_host(quiet, quiet);
    table.create(3).unwrap();
    let e = table.with("finish", FIRST).unwrap_err();
    assert!(e.downcast_ref::<wasmtime::Trap>().is_some(), "{e:?}");
}

/// A generation never comes back. The slot is not used again after the last.
#[test]
fn a_slot_retires_after_its_last_generation() {
    let mut table = Table::new();
    for generation in 1..=65_535u32 {
        let rep = table.create(1).unwrap();
        assert_eq!(rep.cast_unsigned(), generation << 16);
        table.end(rep).unwrap();
    }
    // The retired slot has the generation 0, which is no `rep`.
    let mut retired = Table::new();
    std::mem::swap(&mut retired, &mut table);
    retired.end(0).unwrap_err();
    for generation in 1..=65_535u32 {
        table.create(1).unwrap();
        table.end((generation << 16).cast_signed()).unwrap();
    }
    let next = table.create(7).unwrap();
    assert_eq!(next, 1 << 16 | 1, "slot 1, generation 1");
    assert_eq!(table.value(next).unwrap(), 7);
    table.value(0).unwrap_err();
}

#[test]
fn a_full_table_traps() {
    let mut table = Table::new();
    let reps: Vec<_> = (0..65_535).map(|i| table.create(i).unwrap()).collect();
    for i in [0, 7, 8, 40_000, 65_534] {
        assert_eq!(table.value(reps[i]).unwrap(), i as i64);
    }
    table.end(reps[40_000]).unwrap();
    assert_eq!(table.create(-1).unwrap(), 2 << 16 | 40_000);
    table.create(0).unwrap_err();
}

/// The checks of the cells themselves. The frontend finds every alias of an
/// owner, so this hands the component generator a module whose owner is an
/// ordinary struct, as if the frontend had missed one.
#[test]
fn a_cell_with_a_loan_or_without_an_owner_traps() {
    const KV: &str = "module kv
pub struct BucketRef { cell: U32 }
pub struct Bucket { pub handle: BucketRef }
pub fn fresh() -> Bucket effects { Unsafe } { panic(\"import\") }
pub fn both(local a: BucketRef, b: Bucket) -> Int effects { Unsafe } { panic(\"import\") }
pub fn look(local a: BucketRef, local b: BucketRef) -> Int effects { Unsafe } { panic(\"import\") }
pub fn bucket_drop(b: Bucket) -> Unit effects { Unsafe } { panic(\"import\") }
";
    const ENTRY: &str = "import kv
pub fn go(n: Int) -> Int effects { Unsafe } {
  let a = kv.fresh()
  let b = a
  match n {
    0 => kv.look(a.handle, b.handle),
    1 => kv.both(a.handle, b),
    2 => {
      kv.bucket_drop(b)
      kv.look(a.handle, a.handle)
    },
    3 => {
      kv.bucket_drop(b)
      kv.bucket_drop(a)
      0
    },
    _ => {
      let other = kv.fresh()
      kv.both(other.handle, b) + kv.look(other.handle, a.handle)
    },
  }
}
";
    let layout = "resource 0 kv bucket kv.Bucket kv.BucketRef kv.bucket_drop
own 0
borrow 0
import kv kv.fresh fresh 0 0 false 0 i32 -
import kv kv.both both 8 0 false s64 i64 i32,i32 0 1 4 0
import kv kv.look look 8 0 false s64 i64 i32,i32 0 1 4 1
fn go go 8 0 false s64 i64 i64 0 s64
";
    let core = emit_component(layout, &[("@", ENTRY), ("kv", KV)]);
    let engine = engine();
    let module = wasmtime::Module::new(&engine, core).unwrap();
    for (n, calls, traps) in [
        // The implicit drop of `b` ends the call.
        (0, "fresh look 1 1 drop 1", false),
        (1, "fresh", true),
        (2, "fresh drop 1", true),
        (3, "fresh drop 1", true),
        (4, "fresh fresh both 2 1", true),
    ] {
        let mut linker = wasmtime::Linker::<Vec<String>>::new(&engine);
        type Caller<'a> = wasmtime::Caller<'a, Vec<String>>;
        let fresh = |mut c: Caller| {
            c.data_mut().push("fresh".into());
            c.data().iter().filter(|s| *s == "fresh").count() as i32
        };
        linker.func_wrap("kv", "fresh", fresh).unwrap();
        for name in ["both", "look"] {
            let f = move |mut c: Caller, a: i32, b: i32| {
                c.data_mut().push(format!("{name} {a} {b}"));
                5i64
            };
            linker.func_wrap("kv", name, f).unwrap();
        }
        let drop = |mut c: Caller, handle: i32| c.data_mut().push(format!("drop {handle}"));
        linker
            .func_wrap("kv", "[resource-drop]bucket", drop)
            .unwrap();
        let mut store = Store::new(&engine, Vec::new());
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let go = instance
            .get_typed_func::<i64, i64>(&mut store, "go")
            .unwrap();
        let result = go.call(&mut store, n);
        assert_eq!(result.is_err(), traps, "{n}: {result:?}");
        assert_eq!(store.data().join(" "), calls, "{n}");
    }
}

/// Each program of `refusals.txt` has the errors that its comments name, at
/// those lines, and its first message contains the text of the title.
#[test]
fn stage_2_refuses_escapes_aliases_and_hidden_effects() {
    let text = include_str!("fixtures/refusals.txt");
    let mut parts = text.split("=== ");
    let head = parts.next().unwrap();
    let cases: Vec<_> = parts.map(|case| case.split_once('\n').unwrap()).collect();
    let (interface, _) = KV.split_once("world app").unwrap();
    let wit = format!("{interface}world app {{ import kv; export go: func(n: s64) -> s64; }}");
    let next = std::sync::atomic::AtomicUsize::new(0);
    let check = |(title, body): &(&str, &str)| {
        let (name, message) = title.split_once(": ").unwrap();
        let source = format!("{head}{body}");
        let mut wanted = Vec::new();
        for (i, line) in source.lines().enumerate() {
            if let Some((_, code)) = line.split_once("//! ") {
                wanted.push((i + 1, code.to_owned()));
            }
        }
        let said = refused(&source, &wit);
        // `path:line:column: error[code]: message`
        let found = said.lines().filter_map(|line| {
            let (place, rest) = line.split_once(": error[")?;
            let row = place.rsplit(':').nth(1)?.parse().ok()?;
            Some((row, rest.split_once(']')?.0.to_owned()))
        });
        assert_eq!(
            found.collect::<Vec<(usize, String)>>(),
            wanted,
            "{name}\n{said}"
        );
        assert!(said.contains(message), "{name}\n{said}");
    };
    shiki();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(case) =
                    cases.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    check(case);
                }
            });
        }
    });
}

/// The rules hold for a resource of this component as well, where the entry
/// module can build an owner and `counter_drop` is an ordinary function.
#[test]
fn an_exported_owner_is_whole_and_alive() {
    let head = include_str!("fixtures/meter.shiki");
    let build = |body: &str| {
        let finish =
            "pub fn finish(c: Counter) -> Int effects { State, Unsafe } { c.handle.value() }";
        assert_eq!(head.matches(finish).count(), 1);
        head.replace(finish, body)
    };
    for (code, message, body) in [
        (
            "SHK-T013",
            "'c' has moved or ended before this cleanup runs",
            "defer { let _ = c.handle.add(1) }\n  counter_drop(c)\n  0",
        ),
        (
            "SHK-T016",
            "a pattern cannot take 'Counter' apart",
            "let Counter { handle: _ } = c\n  0",
        ),
        (
            "SHK-T016",
            "a pattern cannot take 'Counter' apart",
            "match c { Counter { .. } => 1 }",
        ),
        (
            "SHK-T016",
            "an update cannot take 'Counter' apart",
            "let d = Counter { ..c }\n  0",
        ),
    ] {
        let source = format!(
            "pub fn finish(c: Counter) -> Int effects {{ State, Unsafe }} {{\n  {body}\n}}"
        );
        let said = refused(&build(&source), METER);
        assert!(said.contains(&format!("error[{code}]")), "{body}\n{said}");
        assert!(said.contains(message), "{body}\n{said}");
        let line = build(&source)
            .lines()
            .position(|line| line.contains("finish(c"));
        let place = format!(":{}:", line.unwrap() + 2);
        assert!(said.contains(&place), "{body}\n{said}");
    }
    // The state would still be there, so only the flag tells that `c` ended.
    let source = build(
        "pub fn finish(c: Counter) -> Int effects { State, Unsafe } {
  defer { world.note(\"late\", c.handle.add(1)) }
  if c.handle.value() > 5 { counter_drop(c) }
  0
}",
    );
    let mut guest = Guest::new(&component(&source, METER));
    let c = guest.counter(3);
    assert_eq!(guest.meter("finish", &[Val::Resource(c)]).unwrap(), n(0));
    assert_eq!(guest.log(), "late 4, cleanup 4");
    let c = guest.counter(8);
    let e = guest.meter("finish", &[Val::Resource(c)]).unwrap_err();
    assert!(e.downcast_ref::<wasmtime::Trap>().is_some(), "{e:?}");
    assert_eq!(guest.log(), "cleanup 8", "nothing read the counter");
}

/// The search for the owners inside a type ends at a limit, and says so. Only
/// an affine type can own a resource, so the others do not count.
#[test]
fn a_type_with_too_many_parts_is_refused_with_its_place() {
    let source = |count: usize| {
        let mut text = String::from("module app\nimport wit.acme.store.kv\n");
        for i in 0..300 {
            text += &format!("struct T{i} {{ n: Int }}\n");
        }
        text += "struct Plain {\n";
        for i in 0..300 {
            text += &format!("  t{i}: T{i},\n");
        }
        text += "}\n";
        for i in 0..count {
            text += &format!("affine struct S{i} {{ n: Int }}\n");
        }
        text += "affine struct All {\n  plain: Plain,\n";
        for i in 0..count {
            text += &format!("  s{i}: S{i},\n");
        }
        text +=
            "}\nfn all(a: All) -> Int { a.s0.n }\npub fn go(n: Int) -> Int effects { Unsafe } {\n";
        text += "  let b = kv.bucket_new(\"b\")\n  let plain = Plain {";
        for i in 0..300 {
            text += &format!(" t{i}: T{i} {{ n }},");
        }
        text += " }\n  all(All { plain,";
        for i in 0..count {
            text += &format!(" s{i}: S{i} {{ n }},");
        }
        text + " })\n}\n"
    };
    let (interface, _) = KV.split_once("world app").unwrap();
    let wit = format!("{interface}world app {{ import kv; export go: func(n: s64) -> s64; }}");
    // `All` itself is one of the 256.
    let mut guest = Guest::new(&component(&source(255), &wit));
    assert_eq!(guest.call("go", &n(3)).unwrap(), n(3));
    let said = refused(&source(256), &wit);
    let text = source(256);
    let mut lines = text.lines();
    let line = lines
        .position(|line| line.starts_with("  all(All {"))
        .unwrap()
        + 1;
    assert!(
        said.contains(&format!(":{line}:7: error[SHK-B001]")),
        "{said}"
    );
    assert!(said.contains("more than 256 different types"), "{said}");
}

/// Builds `app.shiki` for the world of `app.wit`: the component, or what
/// `shiki` says about a program that it refuses.
fn project(name: &str, files: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let args = "build app.shiki --target component --wit app.wit -o app.wasm";
    let built = std::process::Command::new(shiki())
        .current_dir(&dir)
        .args(args.split(' '))
        .output()
        .unwrap();
    let result = if built.status.success() {
        Ok(std::fs::read(dir.join("app.wasm")).unwrap())
    } else {
        Err(String::from_utf8(built.stderr).unwrap())
    };
    std::fs::remove_dir_all(dir).unwrap();
    result
}

/// A module with a resource that has the same names and the same form in
/// every interface.
const SAME: &str = "
pub struct CounterRef { n: Int }
pub affine struct Counter { pub handle: CounterRef }
pub fn counter_new(n: Int) -> Counter { Counter { handle: CounterRef { n } } }
impl CounterRef { pub fn value(local self: Self) -> Int { self.n } }
";

/// Two resources with one short name are two types, in every position of a
/// contract. Only the declaration of the module of an interface counts.
#[test]
fn a_resource_with_the_same_name_is_another_resource() {
    let wit = "package a:b;
interface one { resource counter { constructor(n: s64); value: func() -> s64; } }
interface two {
  use one.{counter as pail};
  resource counter { constructor(n: s64); value: func() -> s64; }
  mix: func(a: pail, b: counter) -> s64;
  look: func(a: borrow<pail>, b: borrow<counter>) -> s64;
  make: func(n: s64) -> option<pail>;
}
world app { export one; export two; }";
    let one = format!("module one{SAME}");
    let good =
        "pub fn mix(a: one.Counter, b: Counter) -> Int { a.handle.value() * 10 + b.handle.value() }
pub fn look(local a: one.CounterRef, local b: CounterRef) -> Int { a.value() * 10 + b.value() }
pub fn make(n: Int) -> Option[one.Counter] { Some(one.counter_new(n)) }
pub fn counter_drop(c: Counter) -> Unit { () }
";
    let build = |name: &str, from: &str, to: &str| {
        assert!(from.is_empty() || good.matches(from).count() == 1);
        let two = format!("module two\nimport one{SAME}{}", good.replace(from, to));
        let app = "module app\nimport one\nimport two";
        let files = [
            ("app.wit", wit),
            ("one.shiki", one.as_str()),
            ("two.shiki", two.as_str()),
            ("app.shiki", app),
        ];
        project(name, &files)
    };
    let mut guest = Guest::new(&build("same", "", "").unwrap());
    let mut make = |name: &str, i| {
        let name = format!("a:b/{name}#[constructor]counter");
        Val::Resource(owned(guest.call(&name, &n(i))))
    };
    let (a, b) = (make("one", 4), make("two", 2));
    let look = guest.call("a:b/two#look", &[a.clone(), b.clone()]);
    assert_eq!(look.unwrap(), n(42));
    assert_eq!(guest.call("a:b/two#mix", &[a, b]).unwrap(), n(42));
    for (name, from, to, said) in [
        (
            "same-own",
            "mix(a: one.Counter, b: Counter)",
            "mix(a: Counter, b: Counter)",
            "parameter 'a': Shiki type two.Counter does not match WIT type",
        ),
        (
            "same-own-back",
            "mix(a: one.Counter, b: Counter)",
            "mix(a: one.Counter, b: one.Counter)",
            "which is 'two.Counter' in Shiki",
        ),
        (
            "same-borrow",
            "local a: one.CounterRef",
            "local a: CounterRef",
            "which is 'one.CounterRef' in Shiki",
        ),
        (
            "same-result",
            "Option[one.Counter] { Some(one.counter_new(n)) }",
            "Option[Counter] { Some(counter_new(n)) }",
            "which is 'one.Counter' in Shiki",
        ),
        (
            "same-cleanup",
            "counter_drop(c: Counter)",
            "counter_drop(c: one.Counter)",
            "expected 'fn counter_drop(value: two.Counter) -> Unit'",
        ),
    ] {
        let found = build(name, from, to).unwrap_err();
        assert!(found.contains("error[SHK-B001]"), "{name}\n{found}");
        assert!(found.contains(said), "{name}\n{found}");
        assert!(found.contains("two.shiki:"), "{name}\n{found}");
    }
}

/// The versions of a package have their own resources.
#[test]
fn a_resource_of_another_version_is_another_resource() {
    let wit = "package a:b;
interface out {
  use c:d/kv@1.0.0.{bucket};
  use c:d/kv@2.0.0.{bucket as newer};
  both: func(a: bucket, b: borrow<newer>) -> s64;
}
world app { import c:d/kv@1.0.0; import c:d/kv@2.0.0; export out; }
package c:d@1.0.0 {
  interface kv { resource bucket { constructor(name: string); } size: func(b: borrow<bucket>) -> s64; }
}
package c:d@2.0.0 {
  interface kv { resource bucket { constructor(name: string); } size: func(b: borrow<bucket>) -> s64; }
}";
    let build = |name: &str, a: &str, b: &str| {
        let app = format!(
            "module app
import wit.c.d.kv_v1_0_0 as old
import wit.c.d.kv_v2_0_0 as new
pub fn both(a: {a}.Bucket, local b: {b}.BucketRef) -> Int effects {{ Unsafe }} {{
  {a}.size(a.handle) + {b}.size(b)
}}"
        );
        project(name, &[("app.wit", wit), ("app.shiki", &app)])
    };
    build("versions", "old", "new").unwrap();
    for (name, a, b) in [
        ("versions-own", "new", "new"),
        ("versions-borrow", "old", "old"),
        ("versions-both", "new", "old"),
    ] {
        let said = build(name, a, b).unwrap_err();
        let wrong = usize::from(a == "new") + usize::from(b == "old");
        let count = said.matches("does not match WIT type").count();
        assert_eq!(count, wrong, "{name}\n{said}");
        assert!(said.contains("app.shiki:4:"), "{name}\n{said}");
    }
}

/// An alias in the module of an interface leads to the declaration, but two
/// resources cannot share it.
#[test]
fn an_alias_stands_for_the_declared_owner() {
    let wit = "package a:b;
interface one { resource counter { constructor(n: s64); } value: func(c: counter) -> s64; }
world app { export one; }";
    let base = format!("module base{SAME}");
    let one = "module one
import base
pub type Counter = base.Counter
pub fn counter_new(n: Int) -> Counter { base.counter_new(n) }
pub fn value(c: base.Counter) -> Int { c.handle.value() }";
    let files = [
        ("app.wit", wit),
        ("base.shiki", base.as_str()),
        ("one.shiki", one),
        ("app.shiki", "module app\nimport one"),
    ];
    let mut guest = Guest::new(&project("alias", &files).unwrap());
    let c = owned(guest.call("a:b/one#[constructor]counter", &n(8)));
    let value = guest.call("a:b/one#value", &[Val::Resource(c)]);
    assert_eq!(value.unwrap(), n(8));
    let wit = wit.replace(
        "world app { export one; }",
        "interface two { resource counter { constructor(n: s64); } value: func(c: counter) -> s64; }
world app { export one; export two; }",
    );
    let two = one.replace("module one", "module two");
    let files = [
        ("app.wit", wit.as_str()),
        ("base.shiki", base.as_str()),
        ("one.shiki", one),
        ("two.shiki", two.as_str()),
        ("app.shiki", "module app\nimport one\nimport two"),
    ];
    let said = project("shared", &files).unwrap_err();
    let wanted = "Shiki type base.Counter is already the resource";
    assert!(said.contains(wanted), "{said}");
}

/// Two interfaces and two modules share one resource, also under another
/// name. It has one table of slots, so either interface takes the handles.
#[test]
fn a_renamed_resource_is_the_same_resource() {
    let one = format!("module one{SAME}");
    let files = [
        (
            "app.wit",
            "package a:b;
interface one { resource counter { constructor(n: s64); value: func() -> s64; } }
interface two {
  use one.{counter as pail};
  twice: func(c: pail) -> s64;
  again: func(c: borrow<pail>) -> pail;
}
world app { export one; export two; }",
        ),
        ("one.shiki", one.as_str()),
        (
            "two.shiki",
            "module two
import one
pub fn twice(c: one.Counter) -> Int { c.handle.value() * 2 }
pub fn again(local c: one.CounterRef) -> one.Counter { one.counter_new(c.value() + 1) }",
        ),
        ("app.shiki", "module app\nimport one\nimport two"),
    ];
    let mut guest = Guest::new(&project("renamed", &files).unwrap());
    let value = "a:b/one#[method]counter.value";
    let a = owned(guest.call("a:b/one#[constructor]counter", &n(20)));
    let b = owned(guest.call("a:b/two#again", &[Val::Resource(a)]));
    assert_eq!(a.ty(), b.ty());
    assert_eq!(guest.call(value, &[Val::Resource(b)]).unwrap(), n(21));
    let twice = "a:b/two#twice";
    assert_eq!(guest.call(twice, &[Val::Resource(b)]).unwrap(), n(42));
    assert_eq!(guest.call(twice, &[Val::Resource(a)]).unwrap(), n(40));
    guest.call(value, &[Val::Resource(b)]).unwrap_err();
}
