//! Policies that approve the SQL of libraries (#1165, ADR 0474): `[statements]`
//! of a package, `statements_from` of a policy, `shiki policy bundle`, and what
//! `shiki check --policy` asks for.
#![cfg(not(target_family = "wasm"))]

use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;

const ADD: &str = "INSERT INTO notes(body) VALUES (?1)";
const COUNT: &str = "SELECT count(*) AS n FROM notes";
const PURGE: &str = "DELETE FROM notes";

const LIBRARY: &str = r#"
struct Total { n: Int }
pub async fn add(body: String) -> Result[Int, String] effects { Async, Database } {
  await Db.execute("app", "notes_add", body)
}
pub async fn count() -> Result[Int, String] effects { Async, Database } {
  let rows: Array[Total] = await Db.query("app", "notes_count", ())?
  Ok(rows[0].n)
}
pub async fn purge() -> Result[Int, String] effects { Async, Database } {
  await Db.execute("app", "notes_purge", ())
}
"#;

const APP: &str = r#"
import notes
async fn main() -> Result[Unit, String] effects { Async, Console, Database } {
  println(await notes.add("hello")?)
  println(await notes.count()?)
  Ok(())
}
"#;

struct Case {
    temp: TempDir,
}

impl Case {
    /// `app` with the path dependency `notes`, which ships three statements.
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let case = Self { temp };
        case.write(
            "notes/shiki.toml",
            "[package]\nname = \"notes\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[statements]\nsqlite = \"sql/sqlite.json\"\npostgres = \"sql/postgres.json\"\n",
        );
        case.write("notes/src/lib.shiki", LIBRARY);
        case.library_sql(&json!({"notes_add": ADD, "notes_count": COUNT, "notes_purge": PURGE}));
        case.write(
            "notes/sql/postgres.json",
            &json!({"notes_add": "INSERT INTO notes(body) VALUES ($1)"}).to_string(),
        );
        case.write(
            "app/shiki.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nnotes = { path = \"../notes\" }\n",
        );
        case.write("app/src/main.shiki", APP);
        case.policy(json!({"statements_from": ["notes"]}));
        case.run(&["lock"], true);
        rusqlite::Connection::open(case.path("app/app.db"))
            .unwrap()
            .execute_batch("CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT NOT NULL) STRICT;")
            .unwrap();
        case
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn library_sql(&self, statements: &Value) {
        self.write("notes/sql/sqlite.json", &statements.to_string());
    }

    fn policy(&self, extra: Value) {
        let mut database = json!({"driver": "sqlite", "path": "app.db"});
        for (key, value) in extra.as_object().unwrap() {
            database[key] = value.clone();
        }
        self.write(
            "app/policy.json",
            &json!({"databases": {"app": database}}).to_string(),
        );
    }

    fn output(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_shiki"))
            .current_dir(self.path("app"))
            .env("SHIKI_CACHE_DIR", self.path("cache"))
            .env("SHIKI_FRONTEND", "stage0")
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_REGISTRY")
            .args(args)
            .output()
            .unwrap()
    }

    /// Standard output of a success, standard error of a failure.
    fn run(&self, args: &[&str], success: bool) -> String {
        let out = self.output(args);
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert_eq!(
            out.status.code(),
            Some(i32::from(!success)),
            "{args:?}\n{stdout}\n{stderr}"
        );
        if success { stdout } else { stderr }
    }

    fn fails(&self, args: &[&str], expected: &str) {
        let stderr = self.run(args, false);
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const CHECK: &[&str] = &["check", "--policy", "policy.json"];
const RUN: &[&str] = &["run", "--policy", "policy.json"];
const BUNDLE: &[&str] = &["policy", "bundle", "--policy", "policy.json"];

#[test]
fn an_application_approves_the_sql_of_a_library_by_its_name() {
    let case = Case::new();
    case.run(CHECK, true);
    assert_eq!(case.run(RUN, true), "1\n1\n");
    // From another directory, the policy still belongs to its own package.
    let policy = case.path("app/policy.json");
    let out = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(case.temp.path())
        .env("SHIKI_CACHE_DIR", case.path("cache"))
        .env("SHIKI_FRONTEND", "stage0")
        .args(["run", "app", "--policy", policy.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(text(&out.stdout), "1\n2\n", "{}", text(&out.stderr));
}

#[test]
fn a_library_that_the_policy_does_not_name_is_refused() {
    let case = Case::new();
    // A dependency alone approves nothing.
    case.policy(json!({"statements": {}}));
    case.fails(CHECK, "statement 'notes_add' is not approved");
    case.fails(RUN, "permission denied: Db.execute");
    // The dependency of a dependency is not a choice of the application.
    case.write(
        "middle/shiki.toml",
        "[package]\nname = \"middle\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nnotes = { path = \"../notes\" }\n",
    );
    case.write(
        "middle/src/lib.shiki",
        "import notes\npub fn one() -> Int { 1 }\n",
    );
    let manifest = fs::read_to_string(case.path("app/shiki.toml")).unwrap();
    case.write(
        "app/shiki.toml",
        &manifest.replace(
            "notes = { path = \"../notes\" }",
            "middle = { path = \"../middle\" }",
        ),
    );
    case.write("app/src/main.shiki", "fn main() {}");
    case.run(&["lock"], true);
    case.policy(json!({"statements_from": ["notes"]}));
    for args in [CHECK, RUN, BUNDLE] {
        case.fails(
            args,
            "library 'notes' of statements_from is not in [dependencies]",
        );
    }
    case.policy(json!({"statements_from": ["middle"]}));
    case.fails(
        CHECK,
        "library 'middle' (package middle) has no sqlite statements",
    );
}

#[test]
fn check_asks_only_for_the_statements_that_main_can_reach() {
    let case = Case::new();
    // `purge` of the library is never called, so nobody has to approve it.
    case.policy(json!({"statements": {"notes_add": ADD, "notes_count": COUNT}}));
    case.run(CHECK, true);
    assert_eq!(case.run(RUN, true), "1\n1\n");
    case.write(
        "app/src/main.shiki",
        &APP.replace("notes.count()", "notes.purge()"),
    );
    case.fails(CHECK, "statement 'notes_purge' is not approved");
}

/// Methods of a package, some with the name of a function of it.
#[test]
fn check_follows_the_methods_of_a_library() {
    let case = Case::new();
    case.write(
        "notes/src/lib.shiki",
        r#"
type Outcome = Result[Int, String]
pub fn save() -> Int { 1 }
pub fn open() -> Int { 1 }
pub fn work() -> Int { 1 }
pub struct Store { pub id: Int }
impl Store {
  pub async fn save(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "save", ()) }
  pub async fn open() -> Outcome effects { Async, Database } { await Db.execute("app", "open", ()) }
}
pub trait First { async fn work(self: Self) -> Outcome effects { Async, Database } }
pub trait Second { async fn work(self: Self) -> Outcome effects { Async, Database } }
impl First for Store {
  async fn work(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "first", ()) }
}
impl Second for Store {
  async fn work(self: Self) -> Outcome effects { Async, Database } { await Db.execute("app", "second", ()) }
}
pub async fn second[T: Second](x: T) -> Outcome effects { Async, Database } { await x.work() }
"#,
    );
    case.policy(json!({"statements": {}}));
    let all = ["save", "open", "first", "second"];
    let cases: [(&str, &[&str]); 4] = [
        ("Ok(notes.save() + notes.open() + notes.work())", &[]),
        ("await notes.Store { id: 1 }.save()", &["save"]),
        ("await notes.Store.open()", &["open"]),
        (
            "await notes.second(notes.Store { id: 1 })",
            &["first", "second"],
        ),
    ];
    for (body, expected) in cases {
        case.write(
            "app/src/main.shiki",
            &format!("import notes\nasync fn main() -> Result[Int, String] effects {{ Async, Database }} {{ {body} }}\n"),
        );
        let out = case.output(&["check", "--all", "--policy", "policy.json"]);
        let shown = text(&out.stdout) + &text(&out.stderr);
        let found = all.map(|name| shown.contains(&format!("statement '{name}' is not approved")));
        assert_eq!(
            found,
            all.map(|name| expected.contains(&name)),
            "{body}\n{shown}"
        );
        assert_eq!(out.status.success(), expected.is_empty(), "{body}\n{shown}");
    }
}

#[test]
fn the_same_statement_name_twice_is_an_error() {
    let case = Case::new();
    // Even with the same SQL.
    case.policy(json!({"statements": {"notes_add": ADD}, "statements_from": ["notes"]}));
    for args in [CHECK, RUN, BUNDLE] {
        case.fails(
            args,
            "statement 'notes_add' of library 'notes' has the name of a statement of the policy itself",
        );
    }
    case.policy(json!({"statements_from": ["notes", "notes"]}));
    case.fails(CHECK, "statements_from names 'notes' twice");
    // Two libraries.
    case.write(
        "copy/shiki.toml",
        "[package]\nname = \"copy\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[statements]\nsqlite = \"s.json\"\n",
    );
    case.write("copy/src/lib.shiki", "pub fn one() -> Int { 1 }\n");
    case.write("copy/s.json", &json!({"notes_add": PURGE}).to_string());
    let manifest = fs::read_to_string(case.path("app/shiki.toml")).unwrap();
    case.write(
        "app/shiki.toml",
        &(manifest + "copy = { path = \"../copy\" }\n"),
    );
    case.run(&["lock"], true);
    case.policy(json!({"statements_from": ["notes", "copy"]}));
    case.fails(
        CHECK,
        "statement 'notes_add' of library 'copy' has the name of a statement of library 'notes'",
    );
}

#[test]
fn only_the_sql_that_the_lock_pins_is_approved() {
    let case = Case::new();
    let lock = fs::read_to_string(case.path("app/shiki.lock")).unwrap();
    let pins: Value = serde_json::from_str(&lock).unwrap();
    let pin = &pins["packages"][1]["statements"];
    assert_eq!(pin["sqlite"].as_object().unwrap().len(), 3);
    assert_eq!(pin["postgres"].as_object().unwrap().len(), 1);

    // The library changes one statement and adds another behind the lock.
    // Other changes of a path dependency refresh the lock, but no SQL does.
    case.library_sql(&json!({
        "notes_add": ADD, "notes_count": PURGE, "notes_purge": PURGE, "notes_new": COUNT
    }));
    for args in [CHECK, RUN, &["run"]] {
        case.fails(
            args,
            "the SQL statements of the path dependency notes changed",
        );
    }
    case.fails(BUNDLE, "changed; run shiki lock");
    assert_eq!(
        fs::read_to_string(case.path("app/shiki.lock")).unwrap(),
        lock
    );
    // An update says which SQL the policy will approve from now on.
    let out = case.output(&["update"]);
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("SQL statements differ from the previous lock: changed sqlite notes_count, added sqlite notes_new;"),
        "{stderr}"
    );
    assert_eq!(text(&case.output(&["lock"]).stderr), "");
    let bundle: Value = serde_json::from_str(&case.run(BUNDLE, true)).unwrap();
    assert_eq!(
        bundle["databases"]["app"]["statements"]["notes_count"],
        PURGE
    );

    // The digests of a lock are what its reviewers see, so they must be true.
    let lock = fs::read_to_string(case.path("app/shiki.lock")).unwrap();
    let mut forged: Value = serde_json::from_str(&lock).unwrap();
    forged["packages"][1]["statements"] = pin.clone();
    case.write("app/shiki.lock", &forged.to_string());
    for args in [CHECK, RUN, BUNDLE] {
        case.run(args, false);
    }

    fs::remove_file(case.path("app/shiki.lock")).unwrap();
    for args in [CHECK, RUN, BUNDLE] {
        case.fails(args, "run shiki lock");
        assert!(!case.path("app/shiki.lock").exists());
    }
    // A policy outside any package has no dependencies to name.
    let outside = tempfile::tempdir().unwrap();
    let policy = outside.path().join("policy.json");
    fs::copy(case.path("app/policy.json"), &policy).unwrap();
    case.fails(
        &["policy", "bundle", "--policy", policy.to_str().unwrap()],
        "no directory above it has a shiki.toml",
    );
}

#[test]
fn the_statements_of_a_package_stay_inside_it_and_are_plain_sql() {
    let case = Case::new();
    let manifest = fs::read_to_string(case.path("notes/shiki.toml")).unwrap();
    case.write("secret.json", &json!({"notes_add": ADD}).to_string());
    let absolute = case.path("secret.json");
    for path in [
        "../secret.json",
        "sql/../../secret.json",
        "./sql/sqlite.json",
        "sql//sqlite.json",
        "sql\\\\sqlite.json",
        "C:/sqlite.json",
        "sql/sqlite.txt",
        "",
        absolute.to_str().unwrap(),
    ] {
        case.write(
            "notes/shiki.toml",
            &manifest.replace("sql/sqlite.json", path),
        );
        case.fails(
            &["lock"],
            "[statements] sqlite expects the path of a .json file",
        );
    }
    case.write(
        "notes/shiki.toml",
        &manifest.replace("postgres =", "mysql ="),
    );
    case.fails(&["lock"], "unknown database driver 'mysql'");
    case.write("notes/shiki.toml", &manifest);

    // Links, for the file and for a directory on the way.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let (sql, kept) = (case.path("notes/sql"), case.path("notes/kept"));
        let file = sql.join("sqlite.json");
        let original = fs::read(&file).unwrap();
        fs::remove_file(&file).unwrap();
        symlink(&absolute, &file).unwrap();
        case.run(&["lock"], false);
        fs::remove_file(&file).unwrap();
        fs::write(&file, original).unwrap();
        fs::rename(&sql, &kept).unwrap();
        symlink(&kept, &sql).unwrap();
        case.run(&["lock"], false);
        fs::remove_file(&sql).unwrap();
        fs::rename(&kept, &sql).unwrap();
        case.run(&["lock"], true);
    }

    for (content, expected) in [
        (
            r#"{"a": "SELECT 1", "a": "DELETE FROM notes"}"#,
            "statement \"a\" appears twice",
        ),
        (
            r#"{"a": "DROP TABLE notes"}"#,
            "sqlite statement \"a\" is not a query or data change",
        ),
        (
            r#"{"": "SELECT 1"}"#,
            "invalid name \"\" of a sqlite statement",
        ),
        (r#"{"a": 1}"#, "expected a string"),
        (
            r#"["SELECT 1"]"#,
            "an object of SQL texts by statement name",
        ),
    ] {
        case.write("notes/sql/sqlite.json", content);
        case.fails(&["lock"], expected);
    }
    fs::remove_file(case.path("notes/sql/sqlite.json")).unwrap();
    case.run(&["lock"], false);
}

#[test]
fn a_bundled_policy_needs_no_packages() {
    let case = Case::new();
    let before = fs::read_to_string(case.path("app/policy.json")).unwrap();
    let printed = case.run(BUNDLE, true);
    let bundle: Value = serde_json::from_str(&printed).unwrap();
    assert_eq!(
        bundle,
        json!({"databases": {"app": {"driver": "sqlite", "path": "app.db", "statements": {
            "notes_add": ADD, "notes_count": COUNT, "notes_purge": PURGE
        }}}})
    );
    // The policy that names libraries is not one that a program may use.
    let native = ["policy", "check", "--target", "native", "--policy"];
    let check = |file| case.output(&[&native[..], &[file]].concat());
    let refused = check("policy.json");
    assert_eq!(refused.status.code(), Some(1));
    let refused = text(&refused.stdout) + &text(&refused.stderr);
    assert!(refused.contains("shiki policy bundle"), "{refused}");

    case.run(&[BUNDLE, &["-o", "complete.json"]].concat(), true);
    assert_eq!(
        fs::read_to_string(case.path("app/complete.json")).unwrap(),
        printed
    );
    assert_eq!(
        fs::read_to_string(case.path("app/policy.json")).unwrap(),
        before
    );
    let accepted = check("complete.json");
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "{}",
        text(&accepted.stdout)
    );
    // A bundle of a bundle is the same.
    let again = case.run(&["policy", "bundle", "--policy", "complete.json"], true);
    assert_eq!(again, printed);
    fs::remove_file(case.path("app/shiki.lock")).unwrap();
    assert_eq!(
        case.run(&["policy", "bundle", "--policy=complete.json"], true),
        printed
    );
    case.run(&["lock"], true);
    assert_eq!(
        case.run(&["run", "--policy", "complete.json"], true),
        "1\n1\n"
    );

    // The source is never replaced, and a failure leaves the old output.
    case.fails(
        &[BUNDLE, &["-o", "policy.json"]].concat(),
        "would replace the policy",
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("policy.json", case.path("app/link.json")).unwrap();
        case.fails(
            &[BUNDLE, &["-o", "link.json"]].concat(),
            "would replace the policy",
        );
    }
    assert_eq!(
        fs::read_to_string(case.path("app/policy.json")).unwrap(),
        before
    );
    case.policy(json!({"statements_from": ["nobody"]}));
    case.run(&[BUNDLE, &["-o", "complete.json"]].concat(), false);
    assert_eq!(
        fs::read_to_string(case.path("app/complete.json")).unwrap(),
        printed
    );
    // Relative paths of a policy start at its own directory.
    case.policy(json!({"statements_from": ["notes"]}));
    let out = case.output(&[BUNDLE, &["-o", "../complete.json"]].concat());
    assert!(out.status.success());
    assert!(
        text(&out.stderr).contains("another directory"),
        "{}",
        text(&out.stderr)
    );

    for args in [
        &["policy", "bundle"][..],
        &["policy", "bundle", "--policy"],
        &["policy", "bundle", "--policy", "a", "--policy", "b"],
        &["policy", "bundle", "--policy", "policy.json", "main.shiki"],
        &["policy", "bundle", "--policy", "policy.json", "--json"],
    ] {
        assert_eq!(case.output(args).status.code(), Some(2), "{args:?}");
    }
}

/// What is written is what was validated: the policy is read only once. A
/// second read of this pipe would wait forever.
#[cfg(unix)]
#[test]
fn bundle_reads_the_policy_once() {
    let case = Case::new();
    let expected = case.run(BUNDLE, true);
    let policy = fs::read(case.path("app/policy.json")).unwrap();
    let pipe = case.path("app/pipe.json");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .current_dir(case.path("app"))
        .env("SHIKI_CACHE_DIR", case.path("cache"))
        .args(["policy", "bundle", "--policy", "pipe.json"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::spawn(move || fs::write(pipe, policy));
    let start = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed().as_secs() > 30 {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the policy was read again");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(text(&out.stdout), expected);
}

#[test]
fn policy_check_knows_the_statements_of_libraries() {
    let case = Case::new();
    let check = || {
        let out = case.output(&["policy", "check", "--policy", "policy.json", "--json"]);
        serde_json::from_slice::<Value>(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", text(&out.stderr)))
    };
    let report = check();
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["unusedGrants"], json!([]), "{report}");
    // Nothing uses the SQL of the library any more.
    case.write("notes/src/lib.shiki", "pub fn one() -> Int { 1 }\n");
    case.run(&["lock"], true);
    case.write(
        "app/src/main.shiki",
        r#"async fn main() -> Result[Int, String] effects { Async, Database } { await Db.execute("app", "own", ()) }"#,
    );
    case.policy(json!({"statements": {"own": PURGE}, "statements_from": ["notes"]}));
    let report = check();
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(
        report["unusedGrants"][0]["grant"], "databases[app].statements_from[notes]",
        "{report}"
    );
    case.policy(json!({"statements": {"own": PURGE}, "statements_from": ["nobody"]}));
    let report = check();
    assert_eq!(report["ok"], false, "{report}");
}

#[test]
fn a_registry_and_git_keep_the_statements_of_a_package() {
    let case = Case::new();
    case.run(&["publish", "../notes", "--registry", "../store"], true);
    let manifest = fs::read_to_string(case.path("app/shiki.toml")).unwrap();
    let path = "notes = { path = \"../notes\" }";
    case.write("app/shiki.toml", &manifest.replace(path, "notes = \"0.1\""));
    case.run(&["lock", "--registry", "../store"], true);
    // Only the verified copy counts, and it needs no registry.
    fs::rename(case.path("store"), case.path("gone")).unwrap();
    case.library_sql(&json!({"notes_add": PURGE}));
    let expected = json!({"notes_add": ADD, "notes_count": COUNT, "notes_purge": PURGE});
    let bundled = || {
        let bundle: Value = serde_json::from_str(&case.run(BUNDLE, true)).unwrap();
        bundle["databases"]["app"]["statements"].clone()
    };
    assert_eq!(bundled(), expected);
    assert_eq!(case.run(RUN, true), "1\n1\n");

    // A commit, even when the working tree has other SQL.
    case.library_sql(&expected);
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(case.path("notes"))
            .envs([
                ("GIT_AUTHOR_NAME", "Shiki Test"),
                ("GIT_AUTHOR_EMAIL", "test@shiki.invalid"),
                ("GIT_COMMITTER_NAME", "Shiki Test"),
                ("GIT_COMMITTER_EMAIL", "test@shiki.invalid"),
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
        text(&out.stdout).trim().to_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "one"]);
    let revision = git(&["rev-parse", "HEAD"]);
    case.library_sql(&json!({"notes_add": PURGE}));
    let url = url::Url::from_file_path(case.path("notes").canonicalize().unwrap()).unwrap();
    let pinned = |revision: &str| {
        case.write(
            "app/shiki.toml",
            &manifest.replace(
                path,
                &format!("notes = {{ git = \"{url}\", rev = \"{revision}\" }}"),
            ),
        );
    };
    pinned(&revision);
    fs::remove_file(case.path("app/shiki.lock")).unwrap();
    case.run(&["lock"], true);
    assert_eq!(bundled(), expected);
    assert_eq!(case.run(RUN, true), "1\n2\n");

    // A link in the commit is not followed.
    #[cfg(unix)]
    {
        fs::remove_file(case.path("notes/sql/sqlite.json")).unwrap();
        std::os::unix::fs::symlink("postgres.json", case.path("notes/sql/sqlite.json")).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "link"]);
        pinned(&git(&["rev-parse", "HEAD"]));
        case.run(&["lock"], false);
    }
}

#[test]
fn a_package_without_statements_keeps_its_hash_and_lock() {
    let case = Case::new();
    case.write(
        "notes/shiki.toml",
        "[package]\nname = \"notes\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    case.run(&["lock"], true);
    let lock = fs::read_to_string(case.path("app/shiki.lock")).unwrap();
    assert!(!lock.contains("statements"), "{lock}");
    case.fails(
        CHECK,
        "library 'notes' (package notes) has no sqlite statements",
    );
}
