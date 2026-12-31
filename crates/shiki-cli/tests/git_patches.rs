//! `[patch]` in the top-level `shiki.toml` (ADR 0484, #1173), and tokens that
//! GitHub refuses (#1174).
#![cfg(not(target_family = "wasm"))]

use crate::git_dependencies::{BareRepo, shiki};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
};
use tempfile::TempDir;

fn manifest(name: &str, version: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2026\"\n\n{rest}")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn miyabi(n: usize) -> String {
    format!("pub struct Token {{ pub n: Int }}\npub fn release() -> Int {{ {n} }}\n")
}

/// An application and its library `iroha` want two commits of `miyabi`.
struct World {
    tmp: TempDir,
    cache: PathBuf,
    miyabi: BareRepo,
    revs: Vec<String>,
    iroha: BareRepo,
    iroha_rev: String,
}

impl World {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let miyabi_repo = BareRepo::new(root, "miyabi");
        miyabi_repo.write_file("shiki.toml", &manifest("miyabi", "0.1.0", ""));
        let revs: Vec<_> = (1..=3)
            .map(|n| {
                miyabi_repo.write_file("src/lib.shiki", &miyabi(n));
                miyabi_repo.commit_and_push(&format!("release {n}"))
            })
            .collect();
        let iroha = BareRepo::new(root, "iroha");
        let mut world = Self {
            cache: root.join("cache"),
            miyabi: miyabi_repo,
            revs,
            iroha,
            iroha_rev: String::new(),
            tmp,
        };
        world.iroha_rev = world.write_iroha("");
        world
    }

    fn root(&self) -> &Path {
        self.tmp.path()
    }

    /// Commit an `iroha` that wants the second `miyabi`, by another alias.
    fn write_iroha(&self, rest: &str) -> String {
        let dependency = format!(
            "[dependencies]\nbase = {{ git = \"{}\", rev = \"{}\" }}\n{rest}",
            self.miyabi.url, self.revs[1]
        );
        let text = manifest("iroha", "0.1.0", &dependency);
        self.iroha.write_file("shiki.toml", &text);
        self.iroha.write_file(
            "src/lib.shiki",
            "import base\npub fn double(t: base.Token) -> Int { t.n * 2 + base.release() }\n",
        );
        self.iroha.commit_and_push("iroha")
    }

    fn git(&self, rev: usize) -> String {
        format!(
            "{{ git = \"{}\", rev = \"{}\" }}",
            self.miyabi.url, self.revs[rev]
        )
    }

    fn app_manifest(&self, patch: &str) -> String {
        let dependencies = format!(
            "[dependencies]\nmiyabi = {}\niroha = {{ git = \"{}\", rev = \"{}\" }}\n{patch}",
            self.git(0),
            self.iroha.url,
            self.iroha_rev
        );
        manifest("app", "0.1.0", &dependencies)
    }

    /// Its output is 40, plus 11 times the `release` of the one `miyabi`.
    fn app(&self, dir: &str, patch: &str) -> PathBuf {
        let app = self.root().join(dir);
        fs::create_dir_all(app.join("src")).unwrap();
        fs::write(app.join("shiki.toml"), self.app_manifest(patch)).unwrap();
        fs::write(
            app.join("src/main.shiki"),
            "import miyabi\nimport iroha\nfn main() effects { Console } {\n  println(iroha.double(miyabi.Token { n: 20 }) + miyabi.release() * 10)\n}\n",
        )
        .unwrap();
        app
    }

    /// A working copy of `miyabi` next to the application.
    fn local(&self, name: &str, version: &str, n: usize) -> PathBuf {
        let dir = self.root().join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("shiki.toml"), manifest("miyabi", version, "")).unwrap();
        fs::write(dir.join("src/lib.shiki"), miyabi(n)).unwrap();
        dir
    }

    fn shiki(&self, dir: &Path, args: &[&str], ok: bool) -> Output {
        shiki(dir, &self.cache, args, &[], ok)
    }

    fn original(&self, rev: usize) -> Value {
        json!({"source": "git", "version": "0.1.0", "git": self.miyabi.url, "rev": self.revs[rev]})
    }

    /// What `patched` of a lock must be for the first two commits.
    fn originals(&self) -> Value {
        let mut all = vec![self.original(0), self.original(1)];
        all.sort_by_key(|o| o["rev"].as_str().unwrap().to_owned());
        Value::from(all)
    }
}

fn read_lock(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("shiki.lock")).unwrap()).unwrap()
}

fn pins(dir: &Path, name: &str) -> Vec<Value> {
    let lock = read_lock(dir);
    let all = lock["packages"].as_array().unwrap().iter();
    all.filter(|p| p["name"] == name).cloned().collect()
}

fn only_pin(dir: &Path, name: &str) -> Value {
    let mut found = pins(dir, name);
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}

#[test]
fn a_conflict_names_who_asks_for_what_and_shows_a_patch_that_works() {
    let world = World::new();
    let app = world.app("app", "");
    let text = stderr(&world.shiki(&app, &["lock"], false));
    assert!(text.contains("SHK-I004"), "{text}");
    assert!(
        text.contains("conflicting versions for git package 'miyabi'"),
        "{text}"
    );
    for (user, rev) in [("app", 0), ("iroha", 1)] {
        let rev = &world.revs[rev];
        let line = format!("{user} 0.1.0 asks for {} (rev {rev})", &rev[..12]);
        assert!(text.contains(&line), "{line}: {text}");
    }
    assert!(!app.join("shiki.lock").exists());

    // The commit in the example is the one of the application itself.
    let at = text.find("  [patch]\n").unwrap_or_else(|| panic!("{text}"));
    let example: Vec<_> = text[at..].lines().take(2).map(str::trim).collect();
    assert_eq!(example[1], format!("miyabi = {}", world.git(0)));
    let app = world.app("app", &format!("\n{}\n", example.join("\n")));
    world.shiki(&app, &["lock"], true);
    assert_eq!(
        world.shiki(&app, &["run", "--locked"], true).stdout,
        b"51\n"
    );

    // JSON output stays one object.
    let app = world.app("app", "");
    let out = world.shiki(&app, &["check", "--format", "json"], false);
    let text = stderr(&out) + &String::from_utf8_lossy(&out.stdout);
    serde_json::from_str::<Value>(text.trim()).unwrap_or_else(|e| panic!("{e}: {text}"));
}

#[test]
fn a_git_patch_joins_the_graph_and_is_recorded_in_the_lock() {
    let world = World::new();
    let app = world.app("app", &format!("\n[patch]\nmiyabi = {}\n", world.git(2)));
    let out = world.shiki(&app, &["lock"], true);
    assert!(!stderr(&out).contains("[patch]"), "{}", stderr(&out));
    let pin = only_pin(&app, "miyabi");
    assert_eq!(pin["source"], "git");
    assert_eq!(pin["rev"], world.revs[2]);
    assert_eq!(pin["patched"], world.originals());
    assert_eq!(read_lock(&app)["schemaVersion"], 1);
    assert_eq!(only_pin(&app, "iroha").get("patched"), None);

    // The values of one type cross between the two users.
    let lock = fs::read(app.join("shiki.lock")).unwrap();
    for args in [
        &["check"][..],
        &["check", "--locked"],
        &["check", "--offline"],
    ] {
        world.shiki(&app, args, true);
    }
    for args in [&["run", "--locked"][..], &["run", "--offline"], &["run"]] {
        assert_eq!(world.shiki(&app, args, true).stdout, b"73\n", "{args:?}");
    }
    // Nobody needs the replaced commits any more once there is a lock.
    let cold = world.root().join("cold");
    shiki(&app, &cold, &["run", "--locked"], &[], true);
    world.shiki(&app, &["lock"], true);
    assert_eq!(fs::read(app.join("shiki.lock")).unwrap(), lock);

    let sbom = world.shiki(&app, &["sbom", "--offline"], true).stdout;
    let sbom: Value = serde_json::from_slice(&sbom).unwrap();
    let components = sbom["components"].as_array().unwrap();
    let component = components.iter().find(|c| c["name"] == "miyabi").unwrap();
    let property = json!({
        "name": "shiki:patched",
        "value": format!("git 0.1.0 {} {}", world.miyabi.url, world.revs[0])
    });
    assert!(
        component["properties"]
            .as_array()
            .unwrap()
            .contains(&property)
    );

    // Another patch, and none, make the lock stale.
    for patch in [format!("\n[patch]\nmiyabi = {}\n", world.git(1)), "".into()] {
        fs::write(app.join("shiki.toml"), world.app_manifest(&patch)).unwrap();
        for args in [&["check", "--locked"][..], &["check", "--offline"]] {
            let text = stderr(&world.shiki(&app, args, false));
            assert!(text.contains("run shiki lock"), "{text}");
        }
    }
    let patch = format!("\n[patch]\nmiyabi = {}\n", world.git(1));
    fs::write(app.join("shiki.toml"), world.app_manifest(&patch)).unwrap();
    world.shiki(&app, &["lock"], true);
    // The library already asked for this commit, so only one is replaced.
    let pin = only_pin(&app, "miyabi");
    assert_eq!(pin["patched"], json!([world.original(0)]));
    assert_eq!(
        world.shiki(&app, &["run", "--locked"], true).stdout,
        b"62\n"
    );
}

#[test]
fn a_lock_cannot_hide_or_invent_a_patch() {
    let world = World::new();
    let app = world.app("app", &format!("\n[patch]\nmiyabi = {}\n", world.git(1)));
    world.shiki(&app, &["lock"], true);
    let path = app.join("shiki.lock");
    let good = read_lock(&app);
    let id = |name: &str| {
        let packages = good["packages"].as_array().unwrap();
        packages.iter().position(|p| p["name"] == name).unwrap()
    };
    let edits: [&dyn Fn(&mut Value); 4] = [
        &|lock| {
            let pin = lock["packages"][id("miyabi")].as_object_mut().unwrap();
            pin.remove("patched");
        },
        &|lock| lock["packages"][id("miyabi")]["patched"] = json!([]),
        &|lock| {
            let patched = &mut lock["packages"][id("miyabi")]["patched"];
            patched.as_array_mut().unwrap().push(world.original(2));
        },
        &|lock| lock["packages"][id("iroha")]["patched"] = json!([]),
    ];
    for (i, edit) in edits.iter().enumerate() {
        let mut lock = good.clone();
        edit(&mut lock);
        assert_ne!(lock, good);
        fs::write(&path, serde_json::to_vec(&lock).unwrap()).unwrap();
        for args in [&["check", "--locked"][..], &["check", "--offline"]] {
            let text = stderr(&world.shiki(&app, args, false));
            assert!(text.contains("run shiki lock"), "{i}: {text}");
        }
    }
}

/// Append `extra` to what the lock says `name` replaced, and expect every use
/// of the lock to refuse it.
fn reject_extra(world: &World, app: &Path, name: &str, extra: Value) {
    edit_patched(world, app, name, &|all| all.push(extra.clone()));
}

fn edit_patched(world: &World, app: &Path, name: &str, edit: &dyn Fn(&mut Vec<Value>)) {
    let path = app.join("shiki.lock");
    let good = fs::read(&path).unwrap();
    let mut lock = read_lock(app);
    let packages = lock["packages"].as_array_mut().unwrap();
    let pin = packages.iter_mut().find(|p| p["name"] == name).unwrap();
    let all = pin["patched"].as_array_mut().unwrap();
    let before = all.clone();
    edit(all);
    assert_ne!(*all, before);
    let shown = all.clone();
    fs::write(&path, serde_json::to_vec(&lock).unwrap()).unwrap();
    for args in [
        &["check", "--locked"][..],
        &["check", "--offline"],
        &["check"],
        &["sbom", "--offline"],
    ] {
        let text = stderr(&world.shiki(app, args, false));
        assert!(
            text.contains("run shiki lock"),
            "{args:?} {shown:?}: {text}"
        );
    }
    fs::write(&path, good).unwrap();
    world.shiki(app, &["check", "--locked"], true);
}

/// An application with only these `[dependencies]` and `[patch]`.
fn bare_app(world: &World, dir: &str, dependencies: &str, patch: &str) -> PathBuf {
    let app = world.app(dir, "");
    let text = format!("[dependencies]\n{dependencies}\n[patch]\n{patch}\n");
    fs::write(app.join("shiki.toml"), manifest("app", "0.1.0", &text)).unwrap();
    fs::write(app.join("src/main.shiki"), "fn main() {}\n").unwrap();
    app
}

#[test]
fn an_edge_cannot_vouch_for_two_entries_of_a_lock() {
    let world = World::new();
    world.local("local", "0.1.0", 7);
    let url = &world.miyabi.url;
    let local = "miyabi = { path = \"../local\" }";

    for (dir, selector) in [("branch", ", branch = \"main\""), ("head", "")] {
        let dependency = format!("miyabi = {{ git = \"{url}\"{selector} }}\n");
        let app = bare_app(&world, dir, &dependency, local);
        world.shiki(&app, &["lock"], true);
        assert_eq!(
            only_pin(&app, "miyabi")["patched"],
            json!([world.original(2)])
        );
        reject_extra(&world, &app, "miyabi", world.original(0));
    }

    let app = bare_app(
        &world,
        "rev",
        &format!("miyabi = {}\n", world.git(0)),
        local,
    );
    world.shiki(&app, &["lock"], true);
    for (key, value) in [("tag", "v9"), ("version", "0.9.0")] {
        let mut extra = world.original(0);
        extra[key] = Value::from(value);
        reject_extra(&world, &app, "miyabi", extra);
    }
    // Neither does an entry become true by standing alone.
    edit_patched(&world, &app, "miyabi", &|all| {
        all[0]["tag"] = Value::from("v9");
    });

    // Two edges, one of which could stand for both.
    let two = format!(
        "miyabi = {{ git = \"{url}\", branch = \"main\" }}\nother = {}\n",
        world.git(1)
    );
    let app = bare_app(&world, "two", &two, local);
    world.shiki(&app, &["lock"], true);
    let pin = only_pin(&app, "miyabi");
    assert_eq!(pin["patched"].as_array().unwrap().len(), 2);
    world.shiki(&app, &["check", "--locked"], true);
    reject_extra(&world, &app, "miyabi", world.original(0));

    let store = world.root().join("store");
    let published = world.root().join("published");
    fs::create_dir_all(published.join("src")).unwrap();
    fs::write(
        published.join("shiki.toml"),
        manifest("miyabi", "1.0.0", ""),
    )
    .unwrap();
    fs::write(published.join("src/lib.shiki"), miyabi(3)).unwrap();
    let registry = ["--registry", store.to_str().unwrap()];
    world.shiki(&published, &[&["publish"], &registry[..]].concat(), true);
    let app = bare_app(&world, "registry", "miyabi = \"^1.0\"\n", local);
    world.shiki(&app, &[&["lock"], &registry[..]].concat(), true);
    let extra = json!({"source": "registry", "version": "1.0.1"});
    reject_extra(&world, &app, "miyabi", extra);

    // What no `shiki lock` writes, for a package from the registry and Git.
    for (key, value) in [
        ("version", "not-semver"),
        ("source", "elsewhere"),
        ("git", url.as_str()),
        ("rev", &world.revs[0]),
        ("tag", "v1.0.0"),
        ("subdir", "packages/x"),
    ] {
        edit_patched(&world, &app, "miyabi", &|all| {
            all[0][key] = Value::from(value);
        });
    }
    let app = world.root().join("branch");
    for (key, value) in [
        ("version", json!("not-semver")),
        ("source", json!("elsewhere")),
        ("rev", json!("not-even-a-sha")),
        ("rev", json!(world.revs[2][..12])),
        ("rev", Value::Null),
        ("git", Value::Null),
        ("tag", json!("-x")),
    ] {
        edit_patched(&world, &app, "miyabi", &|all| all[0][key] = value.clone());
    }
}

#[test]
fn a_new_lock_forgets_what_a_removed_dependency_asked_for() {
    let world = World::new();
    world.local("local", "0.1.0", 7);
    let dependencies = format!(
        "miyabi = {{ git = \"{}\", branch = \"main\" }}\niroha = {{ git = \"{}\", rev = \"{}\" }}\n",
        world.miyabi.url, world.iroha.url, world.iroha_rev
    );
    let local = "miyabi = { path = \"../local\" }".to_owned();
    // The second patch is the head of the branch, so that only the library
    // asks for something else.
    for (dir, patch, before, after) in [
        ("path", local, 2, json!([world.original(2)])),
        ("git", format!("miyabi = {}", world.git(2)), 1, json!([])),
    ] {
        let app = bare_app(&world, dir, &dependencies, &patch);
        world.shiki(&app, &["lock"], true);
        let pin = only_pin(&app, "miyabi");
        assert_eq!(pin["patched"].as_array().unwrap().len(), before);
        world.shiki(&app, &["remove", "iroha"], true);
        assert_eq!(only_pin(&app, "miyabi")["patched"], after);
        let edited = fs::read(app.join("shiki.lock")).unwrap();
        world.shiki(&app, &["check", "--locked"], true);
        world.shiki(&app, &["lock"], true);
        assert_eq!(fs::read(app.join("shiki.lock")).unwrap(), edited);
    }
}

#[test]
fn a_patch_added_to_a_lock_with_tags_records_what_each_edge_asked_for() {
    let world = World::new();
    world.local("local", "0.1.0", 7);
    let url = &world.miyabi.url;
    world.miyabi.tag_annotated("v0.1.0", "0.1.0");
    let dependencies = format!(
        "one = {{ git = \"{url}\", tag = \"v0.1.0\" }}\ntwo = {}\n",
        world.git(2)
    );
    let app = bare_app(&world, "app", &dependencies, "");
    world.shiki(&app, &["lock"], true);
    let file = app.join("shiki.toml");
    let text = fs::read_to_string(&file).unwrap() + "miyabi = { path = \"../local\" }\n";
    fs::write(&file, text).unwrap();
    // This keeps the pins of the old lock, whose one entry has the tag.
    world.shiki(world.root(), &["new", "other", "--lib"], true);
    world.shiki(&app, &["add", "other", "--path", "../other"], true);
    let mut tagged = world.original(2);
    tagged["tag"] = Value::from("v0.1.0");
    assert_eq!(
        only_pin(&app, "miyabi")["patched"],
        json!([world.original(2), tagged])
    );
    world.shiki(&app, &["check", "--locked"], true);
}

#[test]
fn a_refresh_for_paths_does_not_change_what_a_patch_replaced() {
    let world = World::new();
    world.local("local", "0.1.0", 7);
    let lib = world.root().join("lib");
    fs::create_dir_all(lib.join("src")).unwrap();
    let write = |rev: usize, source: &str| {
        let text = format!("[dependencies]\nmiyabi = {}\n", world.git(rev));
        fs::write(lib.join("shiki.toml"), manifest("lib", "0.1.0", &text)).unwrap();
        fs::write(lib.join("src/lib.shiki"), source).unwrap();
    };
    write(0, "pub fn n() -> Int { 1 }\n");
    let local = "miyabi = { path = \"../local\" }";
    let app = bare_app(&world, "app", "lib = { path = \"../lib\" }\n", local);
    world.shiki(&app, &["lock"], true);
    // Other sources with the same request are only a refresh.
    write(0, "pub fn n() -> Int { 2 }\n");
    world.shiki(&app, &["check"], true);
    let lock = fs::read(app.join("shiki.lock")).unwrap();
    write(1, "pub fn n() -> Int { 2 }\n");
    let text = stderr(&world.shiki(&app, &["check"], false));
    assert!(text.contains("run shiki lock"), "{text}");
    assert_eq!(fs::read(app.join("shiki.lock")).unwrap(), lock);
    world.shiki(&app, &["lock"], true);
    let pin = only_pin(&app, "miyabi");
    assert_eq!(pin["patched"], json!([world.original(1)]));
}

#[test]
fn a_path_patch_replaces_git_dependencies_by_a_working_copy() {
    let world = World::new();
    let local = world.local("local", "0.1.0", 7);
    let app = world.app("app", "\n[patch]\nmiyabi = { path = \"../local\" }\n");
    world.shiki(&app, &["lock"], true);
    let pin = only_pin(&app, "miyabi");
    assert_eq!(pin["source"], "path");
    assert_eq!(pin.get("git"), None);
    assert_eq!(pin["patched"], world.originals());
    for args in [&["run", "--locked"][..], &["run", "--offline"]] {
        assert_eq!(world.shiki(&app, args, true).stdout, b"117\n");
    }

    // A change of the copy refreshes the lock like any path dependency, and
    // the record of what it replaces stays.
    fs::write(local.join("src/lib.shiki"), miyabi(8)).unwrap();
    world.shiki(&app, &["check", "--locked"], false);
    assert_eq!(world.shiki(&app, &["run"], true).stdout, b"128\n");
    assert_eq!(only_pin(&app, "miyabi")["patched"], world.originals());

    // Editing the dependencies keeps it, too.
    world.shiki(world.root(), &["new", "other", "--lib"], true);
    world.shiki(&app, &["add", "other", "--path", "../other"], true);
    assert_eq!(only_pin(&app, "miyabi")["patched"], world.originals());
    assert_eq!(
        world.shiki(&app, &["run", "--locked"], true).stdout,
        b"128\n"
    );
    world.shiki(&app, &["remove", "miyabi"], true);
    assert_eq!(
        only_pin(&app, "miyabi")["patched"],
        json!([world.original(1)])
    );
    let args = ["add", "miyabi", "--git", &world.miyabi.url, "--rev"];
    let args = [&args[..], &[&world.revs[0]]].concat();
    let out = world.shiki(&app, &args, true);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("(miyabi 0.1.0, path, from [patch], sha256 "),
        "{text}"
    );
    assert_eq!(only_pin(&app, "miyabi")["patched"], world.originals());

    // A copy with an incompatible version is used as told, but not silently.
    world.local("local", "0.2.0", 9);
    let text = stderr(&world.shiki(&app, &["lock"], true));
    assert!(
        text.contains("[patch] replaces miyabi 0.1.0, which iroha 0.1.0 asks for"),
        "{text}"
    );
    assert!(
        text.contains("with the incompatible miyabi 0.2.0"),
        "{text}"
    );
    assert_eq!(
        world.shiki(&app, &["run", "--locked"], true).stdout,
        b"139\n"
    );
}

#[test]
fn a_patch_of_a_dependency_is_ignored() {
    let mut world = World::new();
    world.iroha_rev = world.write_iroha(&format!("\n[patch]\nmiyabi = {}\n", world.git(1)));
    let app = world.app("app", "");
    let text = stderr(&world.shiki(&app, &["lock"], false));
    assert!(text.contains("conflicting versions"), "{text}");

    // Neither does it get in the way of the one that counts, nor does it have
    // to make sense.
    for broken in [
        format!("\n[patch]\nmiyabi = {}\n", world.git(0)),
        "\n[patch]\nmiyabi = 1\n\"a b\" = { git = \"http://example.com/x\" }\n".to_owned(),
    ] {
        world.iroha_rev = world.write_iroha(&broken);
        let app = world.app("app", &format!("\n[patch]\nmiyabi = {}\n", world.git(2)));
        let text = stderr(&world.shiki(&app, &["lock"], true));
        assert!(!text.contains("patch"), "{text}");
        assert_eq!(only_pin(&app, "miyabi")["rev"], world.revs[2]);
        assert_eq!(
            world.shiki(&app, &["run", "--locked"], true).stdout,
            b"73\n"
        );
    }

    // The same for a path dependency, whose own checks do use its patch.
    let lib = world.root().join("lib");
    fs::create_dir_all(lib.join("src")).unwrap();
    let text = format!(
        "[dependencies]\nmiyabi = {}\n\n[patch]\nmiyabi = {}\n",
        world.git(0),
        world.git(2)
    );
    fs::write(lib.join("shiki.toml"), manifest("lib", "0.1.0", &text)).unwrap();
    fs::write(lib.join("src/lib.shiki"), "import miyabi\n").unwrap();
    world.shiki(&lib, &["lock"], true);
    assert_eq!(only_pin(&lib, "miyabi")["rev"], world.revs[2]);
    let user = world.root().join("user");
    fs::create_dir_all(user.join("src")).unwrap();
    let text = manifest(
        "user",
        "0.1.0",
        "[dependencies]\nlib = { path = \"../lib\" }\n",
    );
    fs::write(user.join("shiki.toml"), text).unwrap();
    fs::write(user.join("src/main.shiki"), "import lib\nfn main() {}\n").unwrap();
    world.shiki(&user, &["lock"], true);
    let pin = only_pin(&user, "miyabi");
    assert_eq!(pin["rev"], world.revs[0]);
    assert_eq!(pin.get("patched"), None);
}

#[test]
fn unused_and_invalid_patches_are_reported() {
    let world = World::new();
    world.local("local", "0.1.0", 7);
    // The name is the one of the package, not the one that a user imports.
    let patch = format!(
        "\n[patch]\nmiyabi = {}\nmiyabbi = {{ path = \"../none\" }}\nbase = {{ path = \"../local\" }}\n",
        world.git(1)
    );
    let app = world.app("app", &patch);
    let text = stderr(&world.shiki(&app, &["lock"], true));
    assert!(
        text.contains(
            "unused [patch] 'miyabbi': no dependency has this package name; did you mean 'miyabi'?"
        ),
        "{text}"
    );
    assert!(text.contains("unused [patch] 'base'"), "{text}");
    assert!(!text.contains("unused [patch] 'miyabi'"), "{text}");

    // A patch that agrees with every user is used, and replaces nothing.
    let app = world.app("agrees", "");
    let text = format!(
        "[dependencies]\nmiyabi = {}\n\n[patch]\nmiyabi = {}\n",
        world.git(0),
        world.git(0)
    );
    fs::write(app.join("shiki.toml"), manifest("agrees", "0.1.0", &text)).unwrap();
    fs::write(app.join("src/main.shiki"), "import miyabi\nfn main() {}\n").unwrap();
    let text = stderr(&world.shiki(&app, &["lock"], true));
    assert!(!text.contains("unused"), "{text}");
    assert_eq!(only_pin(&app, "miyabi")["patched"], json!([]));
    world.shiki(&app, &["check", "--locked"], true);

    let url = &world.miyabi.url;
    let two = format!(
        "{{ git = \"{url}\", rev = \"{}\", tag = \"v1\" }}",
        world.revs[0]
    );
    let both = format!("{{ git = \"{url}\", path = \"../local\" }}");
    let iroha = format!("{{ git = \"{}\" }}", world.iroha.url);
    for (entry, expected) in [
        (
            "miyabi = \"0.1\"",
            "[patch] 'miyabi' needs a git or path source",
        ),
        ("miyabi = {}", "[patch] 'miyabi' needs a git or path source"),
        (
            "miyabi = { version = \"0.1\" }",
            "[patch] 'miyabi' needs a git or path source",
        ),
        (
            "crates-io.miyabi = { path = \"../local\" }",
            "[patch] 'crates-io' needs a git or path source",
        ),
        (
            "\"https://github.com/o/r\".miyabi = { path = \"../local\" }",
            "is not a package name",
        ),
        (
            "miyabi = { path = \"\" }",
            "[patch] 'miyabi': field 'path' must be a non-empty string",
        ),
        (
            "miyabi = { git = \"\" }",
            "[patch] 'miyabi': invalid git URL",
        ),
        (
            &format!("miyabi = {both}"),
            "[patch] 'miyabi': cannot combine 'git' with 'path'",
        ),
        (
            &format!("miyabi = {two}"),
            "[patch] 'miyabi': specify at most one of tag, rev, branch, or version",
        ),
        (
            "miyabi = { git = \"https://github.com/o/r\", rev = \"main\" }",
            "[patch] 'miyabi': invalid git rev",
        ),
        (
            "miyabi = { git = \"https://github.com/o/r\", revv = \"1\" }",
            "[patch] 'miyabi': unknown field 'revv'",
        ),
        // The rules for the URL of a dependency hold here, too.
        (
            "miyabi = { git = \"http://github.com/o/r\" }",
            "[patch] 'miyabi': plain HTTP git URLs are allowed only on loopback",
        ),
        (
            "miyabi = { git = \"https://user:secret@github.com/o/r\" }",
            "[patch] 'miyabi': git HTTPS URL must have a host and path, without embedded credentials",
        ),
        (
            "miyabi = { git = \"ext::sh -c id\" }",
            "[patch] 'miyabi': invalid git URL",
        ),
        // What only the source itself can tell.
        (
            "miyabi = { path = \"../none\" }",
            "[patch] 'miyabi': ../none: ",
        ),
        (
            &format!("miyabi = {iroha}"),
            "[patch] 'miyabi': that source has the package 'iroha', not 'miyabi'",
        ),
    ] {
        let app = world.app("bad", &format!("\n[patch]\n{entry}\n"));
        let text = stderr(&world.shiki(&app, &["lock"], false));
        assert!(text.contains("SHK-I004"), "{entry}: {text}");
        assert!(text.contains(expected), "{entry}: {text}");
        assert!(!text.contains("secret"), "{text}");
        assert!(!app.join("shiki.lock").exists());
    }
    let app = world.app("bad", "");
    let text = format!("patch = 1\n{}", world.app_manifest(""));
    fs::write(app.join("shiki.toml"), text).unwrap();
    let text = stderr(&world.shiki(&app, &["lock"], false));
    assert!(text.contains("expected [patch] table"), "{text}");

    // A replacement that needs what it replaces would be its own dependency.
    let wrapper = world.root().join("wrapper");
    fs::create_dir_all(wrapper.join("src")).unwrap();
    let text = format!("[dependencies]\nold = {}\n", world.git(0));
    fs::write(
        wrapper.join("shiki.toml"),
        manifest("miyabi", "0.1.0", &text),
    )
    .unwrap();
    fs::write(wrapper.join("src/lib.shiki"), miyabi(1)).unwrap();
    let app = world.app("bad", "\n[patch]\nmiyabi = { path = \"../wrapper\" }\n");
    let text = stderr(&world.shiki(&app, &["lock"], false));
    assert!(text.contains("cyclic package dependency"), "{text}");
}

#[test]
fn a_patch_reaches_tags_subdirectories_and_registry_packages() {
    let world = World::new();
    // `app` is in one repository with `core`, and uses it by its path.
    let mono = BareRepo::new(world.root(), "mono");
    let core = |n: usize| {
        mono.write_file("packages/core/shiki.toml", &manifest("core", "1.0.0", ""));
        mono.write_file("packages/core/src/lib.shiki", &miyabi(n));
    };
    core(1);
    mono.write_file(
        "packages/user/shiki.toml",
        &manifest(
            "user",
            "1.0.0",
            "[dependencies]\ncore = { path = \"../core\" }\n",
        ),
    );
    mono.write_file(
        "packages/user/src/lib.shiki",
        "import core\npub fn n() -> Int { core.release() }\n",
    );
    let first = mono.commit_and_push("first");
    mono.tag_annotated("v1.0.0", "1.0.0");
    core(2);
    mono.commit_and_push("second");
    mono.tag_annotated("v1.1.0", "1.1.0");
    // The registry has a `core` as well.
    let store = world.root().join("store");
    let published = world.root().join("published");
    fs::create_dir_all(published.join("src")).unwrap();
    fs::write(published.join("shiki.toml"), manifest("core", "1.3.0", "")).unwrap();
    fs::write(published.join("src/lib.shiki"), miyabi(3)).unwrap();
    let registry = ["--registry", store.to_str().unwrap()];
    world.shiki(&published, &[&["publish"], &registry[..]].concat(), true);

    let app = world.root().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    let url = &mono.url;
    let text = format!(
        "[dependencies]\nuser = {{ git = \"{url}\", tag = \"v1.0.0\", subdir = \"packages/user\" }}\nother = {{ package = \"core\", version = \"1\" }}\n\n[patch]\ncore = {{ git = \"{url}\", version = \"^1.1\", subdir = \"packages/core\" }}\n"
    );
    fs::write(app.join("shiki.toml"), manifest("app", "0.1.0", &text)).unwrap();
    fs::write(
        app.join("src/main.shiki"),
        "import user\nimport other\nfn main() effects { Console } { println(user.n() * 10 + other.release()) }\n",
    )
    .unwrap();
    world.shiki(&app, &[&["lock"], &registry[..]].concat(), true);
    let pin = only_pin(&app, "core");
    assert_eq!(pin["tag"], "v1.1.0");
    assert_eq!(pin["subdir"], "packages/core");
    assert_eq!(
        pin["patched"],
        json!([
            {"source": "git", "version": "1.0.0", "git": url, "rev": first, "subdir": "packages/core"},
            {"source": "registry", "version": "1.3.0"}
        ])
    );
    // Nothing of the registry is left in the graph.
    for args in [&["run", "--locked"][..], &["run", "--offline"], &["run"]] {
        assert_eq!(world.shiki(&app, args, true).stdout, b"22\n", "{args:?}");
    }
    // The tag of the patch is as immutable as the one of a dependency.
    mono.write_file("packages/core/src/lib.shiki", &miyabi(4));
    let moved = mono.commit_and_push("moved");
    mono.force_move_tag("v1.1.0", &moved);
    let text = stderr(&world.shiki(&app, &["check", "--locked"], false));
    assert!(text.contains("moved from"), "{text}");
}

#[test]
fn members_share_the_patch_of_their_workspace() {
    let world = World::new();
    world.local("local", "0.1.0", 7);
    let root = world.root();
    let workspace = |patch: &str| {
        let text = format!("[workspace]\nmembers = [\"one\", \"two\"]\n{patch}");
        fs::write(root.join("shiki.toml"), text).unwrap();
    };
    workspace("\n[patch]\nmiyabi = { path = \"local\" }\nunrelated = { path = \"none\" }\n");
    let one = world.app("one", "");
    let two = world.app("two", &format!("\n[patch]\nmiyabi = {}\n", world.git(2)));
    let text = fs::read_to_string(two.join("shiki.toml")).unwrap();
    fs::write(two.join("shiki.toml"), text.replace("\"app\"", "\"two\"")).unwrap();
    // A package below the workspace that is no member of it stands alone.
    let alone = world.app("alone", "");
    world.shiki(&alone, &["lock"], false);

    for (member, output) in [(&one, "117\n"), (&two, "73\n")] {
        let text = stderr(&world.shiki(member, &["lock"], true));
        assert!(!text.contains("unused"), "{text}");
        let out = world.shiki(member, &["run", "--locked"], true);
        assert_eq!(String::from_utf8_lossy(&out.stdout), output);
        assert_eq!(only_pin(member, "miyabi")["patched"], world.originals());
    }
    world.shiki(root, &["check", "--workspace", "--locked"], true);
    // A change up there makes the locks of the members stale.
    workspace(&format!("\n[patch]\nmiyabi = {}\n", world.git(1)));
    let text = stderr(&world.shiki(&one, &["check", "--locked"], false));
    assert!(text.contains("run shiki lock"), "{text}");
    world.shiki(&one, &["lock"], true);
    assert_eq!(
        world.shiki(&one, &["run", "--locked"], true).stdout,
        b"62\n"
    );
    // A virtual manifest is checked even when no member gets that far.
    workspace("\n[patch]\nmiyabi = \"0.1\"\n");
    let text = stderr(&world.shiki(root, &["check", "--workspace"], false));
    assert!(text.contains("needs a git or path source"), "{text}");
}

/// A `git` that answers for github.com like the real one: it refuses every
/// token, and serves `repo` to those who send none, unless it is private.
#[cfg(unix)]
struct GitHub {
    bin: PathBuf,
    log: PathBuf,
}

#[cfg(unix)]
impl GitHub {
    fn new(root: &Path, repo: &BareRepo) -> Self {
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let log = root.join("requests");
        let path = std::env::var_os("PATH").unwrap();
        let real = std::env::split_paths(&path)
            .map(|dir| dir.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let base = crate::git_dependencies::file_url(repo.bare.parent().unwrap());
        let script = format!(
            r#"#!/bin/sh
for arg in "$@"; do
  case "$arg" in ls-remote|fetch) net=1 ;; https://github.com/*) url=$arg ;; esac
done
[ -n "$net" ] || exec '{real}' "$@"
[ "$GIT_TERMINAL_PROMPT" = 0 ] || exit 1
if [ -n "$GIT_CONFIG_VALUE_0" ]; then
  echo token >> '{log}'
  echo "remote: Invalid username or token." >&2
  echo "fatal: Authentication failed for '$url/' ($GIT_CONFIG_VALUE_0)" >&2
  exit 128
fi
echo none >> '{log}'
if [ -n "$TEST_PRIVATE" ]; then
  echo "fatal: could not read Username for 'https://github.com': terminal prompts disabled" >&2
  exit 128
fi
GIT_ALLOW_PROTOCOL=file exec '{real}' -c 'url.{base}/.insteadOf=https://github.com/o/' "$@"
"#,
            real = real.display(),
            log = log.display(),
        );
        let this = Self { bin, log };
        this.write("git", &script);
        this
    }

    fn write(&self, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let file = self.bin.join(name);
        fs::write(&file, script).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn path(&self) -> String {
        let path = std::env::var("PATH").unwrap();
        format!("{}:{path}", self.bin.display())
    }

    fn requests(&self) -> Vec<String> {
        let log = fs::read_to_string(&self.log).unwrap_or_default();
        let _ = fs::remove_file(&self.log);
        log.lines().map(str::to_owned).collect()
    }
}

#[cfg(unix)]
#[test]
fn a_refused_token_does_not_hide_a_public_repository() {
    const SECRET: &str = "ghp_refused_token_0987654321";
    let world = World::new();
    let github = GitHub::new(world.root(), &world.miyabi);
    let app = world.root().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    let text = format!(
        "[dependencies]\nmiyabi = {{ git = \"https://github.com/o/miyabi.git\", rev = \"{}\" }}\n",
        world.revs[0]
    );
    fs::write(app.join("shiki.toml"), manifest("app", "0.1.0", &text)).unwrap();
    fs::write(app.join("src/main.shiki"), "import miyabi\nfn main() {}\n").unwrap();
    github.write("gh", "#!/bin/sh\nexit 1\n");
    let path = github.path();
    let run = |cache: &str, env: &[(&str, &str)], args: &[&str], ok: bool| {
        let env = [&[("PATH", path.as_str()), ("GH_HOST", "")], env].concat();
        let out = shiki(&app, &world.root().join(cache), args, &env, ok);
        let text = stderr(&out) + &String::from_utf8_lossy(&out.stdout);
        assert!(!text.contains(SECRET), "{text}");
        text
    };

    for (cache, name) in [("c1", "GITHUB_TOKEN"), ("c2", "GH_TOKEN")] {
        let text = run(cache, &[(name, SECRET)], &["lock"], true);
        assert!(!text.contains("oken"), "{text}");
        let requests = github.requests();
        assert_eq!(requests[..2], ["token", "none"], "{requests:?}");
        let tokens = requests.iter().filter(|r| *r == "token").count();
        assert_eq!(tokens, 1, "{requests:?}");
    }
    // A cold cache under `--format json` keeps the output clean.
    let args = ["check", "--locked", "--format", "json"];
    let text = run("c3", &[("GITHUB_TOKEN", SECRET)], &args, true);
    assert!(!text.contains("oken"), "{text}");
    serde_json::from_str::<Value>(text.trim()).unwrap_or_else(|e| panic!("{e}: {text}"));
    github.requests();
    // Without a token there is nothing to leave out.
    run("c4", &[], &["lock"], true);
    assert!(github.requests().iter().all(|r| r == "none"));

    // A private repository: both ways fail, once each.
    let private = ("TEST_PRIVATE", "1");
    for name in ["GITHUB_TOKEN", "GH_TOKEN"] {
        let text = run("c5", &[(name, SECRET), private], &["lock"], false);
        assert!(text.contains("SHK-I004"), "{text}");
        assert!(text.contains(&format!("refused the token from {name},")));
        assert!(text.contains("may be invalid or expired"), "{text}");
        assert_eq!(github.requests(), ["token", "none"]);
    }
    github.write("gh", &format!("#!/bin/sh\necho {SECRET}\n"));
    let text = run("c5", &[private], &["lock"], false);
    assert!(text.contains("refused the token from the gh CLI (gh auth token),"));
    assert_eq!(github.requests(), ["token", "none"]);
    github.write("gh", "#!/bin/sh\nexit 1\n");
    let text = run("c5", &[private], &["lock"], false);
    assert!(text.contains("could not read Username"), "{text}");
    assert!(!text.contains("oken"), "{text}");
    assert_eq!(github.requests(), ["none"]);
}
