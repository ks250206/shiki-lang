use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};

fn start(dir: &Path, file: &str) -> Command {
    let mut app = Command::new(env!("CARGO_BIN_EXE_shiki"));
    app.current_dir(dir)
        .args(["run", file, "--policy", "policy.json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    app
}
fn output(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}
fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("policy.json"),
        r#"{"event_store":"state.db","timeout_ms":5000}"#,
    )
    .unwrap();
    root
}
#[test]
fn two_processes_cannot_both_append_at_the_same_version() {
    let dir = fixture();
    let root = dir.path();
    fs::write(
        root.join("race.shiki"),
        r#"async fn main() effects { Async, Console, Database } {
  println(await EventStore.append("orders", 0, "1"))
}"#,
    )
    .unwrap();
    let left = start(root, "race.shiki").spawn().unwrap();
    let right = start(root, "race.shiki").spawn().unwrap();
    let mut results = [
        output(left.wait_with_output().unwrap()),
        output(right.wait_with_output().unwrap()),
    ];
    results.sort();
    assert_eq!(
        results,
        [
            "Err(\"version conflict: expected 0, found 1\")\n",
            "Ok((1, 1))\n"
        ]
    );
    fs::write(root.join("policy.json"), "{}").unwrap();
    assert_eq!(
        output(start(root, "race.shiki").output().unwrap()),
        "Err(\"permission denied: EventStore.append\")\n"
    );
}
#[test]
fn replay_snapshot_projection_global_cursor_and_typed_crud_survive_restart() {
    let dir = fixture();
    let root = dir.path();
    fs::write(
        root.join("account.shiki"),
        include_str!("../../../examples/account.shiki"),
    )
    .unwrap();
    for _ in 0..2 {
        assert_eq!(
            output(start(root, "account.shiki").output().unwrap()),
            "Ok(70)\n"
        );
    }
    fs::write(
        root.join("rebuild.shiki"),
        r#"import std.eventstore
enum Event { Deposited(Int), Withdrawn(Int) }
struct Product { name: String, price: F64 }
fn apply(n: Int,e: Event) -> Int { match e { Deposited(a) => n+a, Withdrawn(a) => n-a, } }
fn decode(s: String) -> Result[Event,String] { Json.decode(s) }
fn encode(e: Event) -> Result[String,String] { Json.encode(e) }
fn pack(p: Product) -> Result[String,String] { Json.encode(p) }
fn unpack(s: String) -> Result[Product,String] { Json.decode(s) }
async fn test() -> Result[Bool,String] effects { Async, Database } {
  let all = (await eventstore.read("account",0,256,decode))?
  assert all.len()==2 && eventstore.project(0,all,apply)==70
  let other = (await eventstore.append("other",0,Deposited(10),encode))?
  assert other.position==3 && other.version==1
  let changes = (await eventstore.subscribe(1,256,decode))?
  assert changes[0].version==2 && changes[1].stream=="other"
  assert eventstore.project(100,changes,apply)==80
  assert (await EventStore.save("account",1,"100")).is_err()
  assert (await EventStore.read("account",-1,1)).is_err()
  assert (await EventStore.append("bad",0,"not-json")).is_err()
  assert (await eventstore.read("account",0,1,unpack)).is_err()
  (await eventstore.put("items","k",Product { name:"茶",price:1.25 },pack))?
  let value = (await eventstore.get("items","k",unpack))?
  assert value.unwrap().name=="茶"
  (await eventstore.put("items","k",Product { name:"お茶",price:5.5 },pack))?
  assert (await eventstore.keys("items","",1))? == ["k"]
  assert (await eventstore.keys("items","k",1))?.is_empty()
  Ok(true)
}
async fn main() effects { Async, Database, Console } { println(await test()) }"#,
    )
    .unwrap();
    assert_eq!(
        output(start(root, "rebuild.shiki").output().unwrap()),
        "Ok(true)\n"
    );
    fs::write(
        root.join("delete.shiki"),
        r#"import std.eventstore
struct Product { name: String, price: F64 }
fn unpack(s: String) -> Result[Product,String] { Json.decode(s) }
async fn main() effects { Async,Database,Console } {
  let value = await eventstore.get("items","k",unpack)
  println(value.unwrap().unwrap().price)
  println(await eventstore.remove("items","k"))
  println(await eventstore.get("items","k",unpack))
}"#,
    )
    .unwrap();
    assert_eq!(
        output(start(root, "delete.shiki").output().unwrap()),
        "5.5\nOk(true)\nOk(None)\n"
    );
}
