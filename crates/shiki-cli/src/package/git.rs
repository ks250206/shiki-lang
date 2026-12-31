//! Direct Git dependency resolution, caching, and supply-chain verification.
//!
//! Uses the system `git` binary with no working-tree checkouts: package trees are
//! read directly from bare repository mirrors in memory via `ls-tree` and
//! `cat-file`, preventing checkout hooks, filters, and symlink attacks.
use super::{
    MANIFEST, Result,
    bundle::{self, Bundle, LIMIT, digest, directory},
    error,
};
use semver::{Version, VersionReq};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap, HashSet},
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use url::Url;

const FILES: usize = 4096;
const MAX_DEPTH: usize = 64;
const LS_REMOTE_LIMIT: usize = 4 * 1024 * 1024;
const LS_TREE_LIMIT: usize = 4 * 1024 * 1024;
const STDERR_LIMIT: usize = 256 * 1024;
const SMALL_STDOUT_LIMIT: usize = 64 * 1024;
const GH_TOKEN_LIMIT: usize = 4096;
const TIMEOUT_GH: Duration = Duration::from_secs(10);
const TIMEOUT_LOCAL: Duration = Duration::from_secs(30);
const TIMEOUT_LS_REMOTE: Duration = Duration::from_secs(60);
const TIMEOUT_FETCH: Duration = Duration::from_secs(120);
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(60);
const STALE_LOCK_AGE: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GitSelector {
    Tag(String),
    Rev(String),
    Branch(String),
    Version(VersionReq),
    DefaultHead,
}

impl std::fmt::Display for GitSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tag(tag) => write!(f, "tag {tag}"),
            Self::Rev(rev) => write!(f, "rev {rev}"),
            Self::Branch(branch) => write!(f, "branch {branch}"),
            Self::Version(req) => write!(f, "version {req}"),
            Self::DefaultHead => f.write_str("default branch"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GitSpec {
    pub url: String,
    pub selector: GitSelector,
    pub subdir: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GitResolved {
    pub url: String,
    pub commit: String,
    pub tag: Option<String>,
    pub subdir: Option<String>,
}

struct BoundedOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn spawn_bounded_reader(
    mut stream: impl Read + Send + 'static,
    limit: usize,
    overflowed: Arc<AtomicBool>,
) -> thread::JoinHandle<(Vec<u8>, bool)> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let cap = (limit as u64).saturating_add(1);
        let _ = stream.by_ref().take(cap).read_to_end(&mut buf);
        let over = buf.len() > limit;
        if over {
            overflowed.store(true, Ordering::Relaxed);
            buf.truncate(limit);
        }
        (buf, over)
    })
}

fn run_command_bounded(
    cmd: &mut Command,
    stdout_limit: usize,
    stderr_limit: usize,
    timeout: Duration,
) -> std::result::Result<BoundedOutput, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stdout_pipe = child.stdout.take().ok_or("missing stdout pipe")?;
    let stderr_pipe = child.stderr.take().ok_or("missing stderr pipe")?;

    let overflowed = Arc::new(AtomicBool::new(false));
    let out_handle = spawn_bounded_reader(stdout_pipe, stdout_limit, Arc::clone(&overflowed));
    let err_handle = spawn_bounded_reader(stderr_pipe, stderr_limit, Arc::clone(&overflowed));

    let deadline = Instant::now() + timeout;
    let status = loop {
        if overflowed.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            // Detach reader threads on abort so an orphaned helper grandchild
            // (e.g. git-remote-https / ssh) holding a pipe FD cannot hang us.
            drop(out_handle);
            drop(err_handle);
            return Err("subprocess output exceeded size limit".to_owned());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(out_handle);
                    drop(err_handle);
                    return Err(format!("subprocess timed out after {}s", timeout.as_secs()));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                drop(out_handle);
                drop(err_handle);
                return Err(e.to_string());
            }
        }
    };

    let (stdout, out_over) = out_handle.join().unwrap_or_default();
    let (stderr, err_over) = err_handle.join().unwrap_or_default();
    if out_over || err_over {
        return Err("subprocess output exceeded size limit".to_owned());
    }
    Ok(BoundedOutput {
        status,
        stdout,
        stderr,
    })
}

fn valid_host_token(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '?' | '#')
        })
}

/// Where a token came from. Diagnostics name this, never the token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenSource {
    GithubToken,
    GhToken,
    GhCli,
}

impl std::fmt::Display for TokenSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::GithubToken => "GITHUB_TOKEN",
            Self::GhToken => "GH_TOKEN",
            Self::GhCli => "the gh CLI (gh auth token)",
        })
    }
}

/// The token to send: `GITHUB_TOKEN`, then `GH_TOKEN`, then the one of `gh`.
fn choose_token(
    var: impl Fn(&str) -> Option<String>,
    gh: impl FnOnce() -> Option<String>,
) -> Option<(TokenSource, String)> {
    let trimmed = |token: String| {
        let token = token.trim();
        (!token.is_empty()).then(|| token.to_owned())
    };
    [
        ("GITHUB_TOKEN", TokenSource::GithubToken),
        ("GH_TOKEN", TokenSource::GhToken),
    ]
    .into_iter()
    .find_map(|(name, source)| Some((source, trimmed(var(name)?)?)))
    .or_else(|| Some((TokenSource::GhCli, trimmed(gh()?)?)))
}

#[derive(Default)]
struct AuthContext {
    host_prefix: Option<String>,
    header_value: Option<String>,
    source: Option<TokenSource>,
    /// The server refused the token, but answered without it (#1174). The
    /// other commands of this operation no longer send it.
    rejected: Cell<bool>,
    secrets: Vec<String>,
}

impl AuthContext {
    /// Collect environment tokens strictly for redaction without invoking external tools
    /// or attaching credentials to any command.
    fn redactor_only() -> Self {
        let mut ctx = Self::default();
        for var in ["GITHUB_TOKEN", "GH_TOKEN"] {
            if let Some(tok) = env::var(var).ok().filter(|s| !s.trim().is_empty()) {
                ctx.add_secret(&tok);
            }
        }
        ctx
    }

    /// Build credentials lazily for an actual network Git operation (`ls-remote` or `fetch`).
    fn for_network_url(url: &str) -> Self {
        let mut ctx = Self::redactor_only();
        let Ok(parsed) = Url::parse(url) else {
            return ctx;
        };
        if parsed.scheme() != "https" {
            return ctx;
        }
        let Some(host) = parsed.host_str() else {
            return ctx;
        };
        if !valid_host_token(host) {
            return ctx;
        }
        let gh_host = env::var("GH_HOST")
            .ok()
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| valid_host_token(h));
        let is_github = host.eq_ignore_ascii_case("github.com")
            || gh_host
                .as_deref()
                .is_some_and(|h| host.eq_ignore_ascii_case(h));
        if !is_github {
            return ctx;
        }

        if let Some((source, token)) =
            choose_token(|name| env::var(name).ok(), || gh_cli_token(host))
        {
            let authority = match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            };
            ctx.set_token(source, &token, format!("https://{authority}/"));
        }
        ctx
    }

    fn set_token(&mut self, source: TokenSource, token: &str, host_prefix: String) {
        self.add_secret(token);
        let encoded = base64_encode(format!("x-access-token:{token}").as_bytes());
        self.host_prefix = Some(host_prefix);
        self.header_value = Some(format!("AUTHORIZATION: basic {encoded}"));
        self.source = Some(source);
    }

    /// The source of the token that the next network command sends, if any.
    fn sends(&self) -> Option<TokenSource> {
        self.source.filter(|_| !self.rejected.get())
    }

    fn add_secret(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let s = trimmed.to_owned();
        if !self.secrets.contains(&s) {
            self.secrets.push(s);
        }
        for variant in [
            base64_encode(trimmed.as_bytes()),
            base64_encode(format!("x-access-token:{trimmed}").as_bytes()),
            base64_encode(format!(":{trimmed}").as_bytes()),
        ] {
            if !self.secrets.contains(&variant) {
                self.secrets.push(variant);
            }
        }
    }

    fn apply_network(&self, cmd: &mut Command) {
        if self.sends().is_none() {
            return;
        }
        if let (Some(prefix), Some(header)) = (&self.host_prefix, &self.header_value) {
            cmd.env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", format!("http.{prefix}.extraHeader"))
                .env("GIT_CONFIG_VALUE_0", header);
        }
    }

    fn redact(&self, text: &str) -> String {
        redact_secrets(text, &self.secrets)
    }
}

fn gh_cli_token(host: &str) -> Option<String> {
    if !valid_host_token(host) {
        return None;
    }
    let mut cmd = Command::new("gh");
    cmd.args(["auth", "token", "--hostname", host])
        .env("GH_PROMPT_DISABLED", "1");
    let out = run_command_bounded(&mut cmd, GH_TOKEN_LIMIT, GH_TOKEN_LIMIT, TIMEOUT_GH).ok()?;
    if !out.status.success() {
        return None;
    }
    let tok = String::from_utf8(out.stdout).ok()?;
    let trimmed = tok.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let mut result = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() && result.contains(secret.as_str()) {
            result = result.replace(secret.as_str(), "[REDACTED]");
        }
    }
    result
}

/// Sanitize untrusted strings before writing them to a terminal so ANSI escape sequences,
/// C0/C1 controls, and Unicode bidi overrides cannot spoof or corrupt terminal output.
pub fn sanitize_terminal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control()
            || matches!(
                c,
                '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'
            )
        {
            for esc in c.escape_debug() {
                out.push(esc);
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn url_scheme(url: &str) -> Option<&str> {
    url.split_once("://").map(|(scheme, _)| scheme)
}

pub fn is_remote_url(url: &str) -> bool {
    matches!(url_scheme(url), Some("https" | "ssh"))
}

pub fn is_local_or_loopback_url(url: &str) -> bool {
    matches!(url_scheme(url), Some("file" | "http"))
}

/// The repository that a normalized URL names, for comparisons only: a fetch
/// uses the URL as written. Git hosts serve `owner/repo` and `owner/repo.git`
/// alike, so one trailing `.git` does not count (#1163). The path keeps its
/// case, which tells repositories apart on some hosts.
pub fn repository(url: &str) -> String {
    let url = url.trim_end_matches('/');
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    // `Url` does this for https and http, but not for ssh, nor for a lock that
    // was edited by hand.
    let (user, host) = match authority.rsplit_once('@') {
        Some((user, host)) => (format!("{user}@"), host),
        None => (String::new(), authority),
    };
    let host = host.to_ascii_lowercase();
    let port = match scheme {
        "https" => ":443",
        "http" => ":80",
        "ssh" => ":22",
        _ => "",
    };
    let host = host.strip_suffix(port).unwrap_or(&host);
    // `/.git` alone is the directory inside a work tree, not a suffix.
    let path = match path.strip_suffix(".git") {
        Some(bare) if !bare.ends_with('/') => bare,
        _ => path,
    };
    format!("{scheme}://{user}{host}{path}")
}

/// Whether a locked URL names the repository of `url`.
pub fn same_repository(locked: Option<&str>, url: &str) -> bool {
    locked.is_some_and(|locked| locked == url || repository(locked) == repository(url))
}

/// Normalize and validate a Git repository URL or shorthand (`github.com/owner/repo`).
/// Rejects embedded credentials, control characters, option-like hosts/usernames, and unsafe schemes.
pub fn normalize_url(raw: &str, file: &Path) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(error(file, "invalid git URL"));
    }
    if trimmed.starts_with("ext::") {
        return Err(error(file, "unsafe git transport 'ext::' is forbidden"));
    }
    if trimmed.contains("://") {
        let parsed =
            Url::parse(trimmed).map_err(|e| error(file, format!("invalid git URL: {e}")))?;
        let check_host = |p: &Url| -> Result<()> {
            let Some(host) = p.host_str() else {
                return Err(error(file, "git URL is missing a host"));
            };
            if host.is_empty()
                || host.starts_with('-')
                || host.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(error(file, "invalid git host"));
            }
            Ok(())
        };
        match parsed.scheme() {
            "https" => {
                check_host(&parsed)?;
                if !parsed.username().is_empty()
                    || parsed.password().is_some()
                    || parsed.query().is_some()
                    || parsed.fragment().is_some()
                    || parsed.path() == "/"
                    || parsed.path().is_empty()
                {
                    return Err(error(
                        file,
                        "git HTTPS URL must have a host and path, without embedded credentials, query, or fragment",
                    ));
                }
            }
            "http" => {
                check_host(&parsed)?;
                let loopback =
                    matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
                if !loopback
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                    || parsed.query().is_some()
                    || parsed.fragment().is_some()
                    || parsed.path() == "/"
                    || parsed.path().is_empty()
                {
                    return Err(error(
                        file,
                        "plain HTTP git URLs are allowed only on loopback hosts without embedded credentials",
                    ));
                }
            }
            "ssh" => {
                check_host(&parsed)?;
                let user = parsed.username();
                if user.starts_with('-')
                    || user.chars().any(|c| c.is_control() || c.is_whitespace())
                    || parsed.password().is_some()
                    || parsed.query().is_some()
                    || parsed.fragment().is_some()
                    || parsed.path() == "/"
                    || parsed.path().is_empty()
                {
                    return Err(error(
                        file,
                        "git SSH URL must have a valid host, user, and path without an embedded password",
                    ));
                }
            }
            "file" => {
                if parsed.query().is_some()
                    || parsed.fragment().is_some()
                    || parsed.path().is_empty()
                {
                    return Err(error(file, "invalid file:// git URL"));
                }
            }
            other => {
                return Err(error(
                    file,
                    format!(
                        "unsupported git URL scheme '{other}' (expected https, ssh, file, or host/owner/repo shorthand)"
                    ),
                ));
            }
        }
        let mut s = parsed.to_string();
        while s.ends_with('/') && s.len() > parsed.scheme().len() + 4 {
            s.pop();
        }
        return Ok(s);
    }

    // Shorthand form: `github.com/owner/repo` or `gitlab.com/group/sub/repo`
    if trimmed.starts_with('/')
        || trimmed.starts_with('.')
        || trimmed.contains('@')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
    {
        return Err(error(
            file,
            "invalid git shorthand URL (expected host/owner/repo, https://..., ssh://..., or file://...)",
        ));
    }
    let Some((host, rest)) = trimmed.split_once('/') else {
        return Err(error(
            file,
            "invalid git shorthand URL (expected host/owner/repo)",
        ));
    };
    let rest = rest.trim_end_matches('/');
    if !host.contains('.')
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || rest.is_empty()
        || !rest.contains('/')
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
    {
        return Err(error(
            file,
            "invalid git shorthand URL (expected host/owner/repo, e.g. github.com/owner/repo)",
        ));
    }
    let expanded = format!("https://{host}/{rest}");
    normalize_url(&expanded, file)
}

pub fn normalize_subdir(raw: &str, file: &Path) -> Result<String> {
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_control)
    {
        return Err(error(
            file,
            "invalid git subdir (expected a clean relative path such as packages/math)",
        ));
    }
    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains(':') {
            return Err(error(
                file,
                "invalid git subdir (must not contain empty, '.', '..', or drive segments)",
            ));
        }
        parts.push(segment);
    }
    Ok(parts.join("/"))
}

/// Resolve a relative `path = "..."` dependency inside a Git repository without escaping the repo root.
pub fn resolve_subdir_path(
    base_subdir: Option<&str>,
    rel: &Path,
    file: &Path,
) -> Result<Option<String>> {
    let mut stack: Vec<String> = base_subdir
        .map(|s| s.split('/').map(str::to_owned).collect())
        .unwrap_or_default();
    let Some(rel_str) = rel.to_str() else {
        return Err(error(file, "expected UTF-8 dependency path"));
    };
    if rel_str.is_empty() || rel_str.starts_with('/') || rel_str.contains('\\') {
        return Err(error(
            file,
            "path dependency inside git package must be a relative POSIX path",
        ));
    }
    for segment in rel_str.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return Err(error(
                        file,
                        "path dependency inside git package cannot escape repository root",
                    ));
                }
            }
            other if other.chars().any(char::is_control) || other.contains(':') => {
                return Err(error(file, "invalid path dependency inside git package"));
            }
            other => stack.push(other.to_owned()),
        }
    }
    Ok((!stack.is_empty()).then(|| stack.join("/")))
}

pub fn validate_ref_name(name: &str, kind: &str, file: &Path) -> Result<()> {
    if name.is_empty()
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.contains("..")
        || name.contains("@{")
        || name.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
    {
        return Err(error(file, format!("invalid git {kind} '{name}'")));
    }
    Ok(())
}

pub fn validate_rev(rev: &str, file: &Path) -> Result<String> {
    if !(7..=40).contains(&rev.len()) || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(error(
            file,
            "invalid git rev (expected 7 to 40 hexadecimal characters)",
        ));
    }
    Ok(rev.to_ascii_lowercase())
}

pub fn is_full_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn global_cache_root() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("SHIKI_CACHE_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("git"));
    }
    env::home_dir().map(|home| home.join(".shiki").join("cache").join("git"))
}

pub fn cache_root(project_root: &Path) -> PathBuf {
    global_cache_root().unwrap_or_else(|| project_root.join(".shiki").join("cache").join("git"))
}

/// Build an isolated `git` command.
/// - Clears inherited `GIT_DIR` / `GIT_WORK_TREE` / object env overrides.
/// - Enforces fsck, disables hooks/symlinks/fsmonitor/submodules/gc/ext transport.
/// - When `network_scheme` is `Some(scheme)`, strictly pins `GIT_ALLOW_PROTOCOL` to that
///   single scheme (preventing https->http downgrade redirects) and attaches network auth.
fn base_git_command(network_scheme: Option<&str>, auth: Option<&AuthContext>) -> Command {
    #[cfg(windows)]
    const HOOKS_DISABLED: &str = "core.hooksPath=NUL";
    #[cfg(not(windows))]
    const HOOKS_DISABLED: &str = "core.hooksPath=/dev/null";

    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.symlinks=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "submodule.recurse=false",
            "-c",
            "fetch.fsckObjects=true",
            "-c",
            "transfer.fsckObjects=true",
            "-c",
            "gc.auto=0",
            "-c",
            HOOKS_DISABLED,
        ]);
    if let Some(scheme) = network_scheme {
        cmd.env("GIT_ALLOW_PROTOCOL", scheme);
        if let Some(a) = auth {
            a.apply_network(&mut cmd);
        }
    }
    cmd
}

/// Build a strictly read-only, zero-network, zero-write local `git` command.
/// Used for inspecting and extracting objects from bare mirrors without ever
/// triggering lazy promisor fetches, transport protocols, optional locks,
/// auto-gc, commit-graph writes, or inherited trace log file writes.
fn readonly_git_command() -> Command {
    let mut cmd = base_git_command(None, None);
    for (key, _) in env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_TRACE")
        {
            cmd.env_remove(&key);
        }
    }
    cmd.env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.file.allow=never",
            "-c",
            "protocol.http.allow=never",
            "-c",
            "protocol.https.allow=never",
            "-c",
            "protocol.ssh.allow=never",
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "-c",
            "remote.origin.promisor=false",
            "-c",
            "core.commitGraph=false",
            "-c",
            "gc.auto=0",
        ]);
    cmd
}

/// Whether the stderr of a failed network command (in the C locale) says that
/// the server wants other credentials. A missing repository or ref, a failed
/// connection, a certificate and a proxy say something else.
fn is_auth_failure(stderr: &str) -> bool {
    let text = stderr.to_ascii_lowercase();
    [
        "authentication failed",
        "could not read username for",
        "could not read password for",
        "invalid username or",
        "bad credentials",
        "the requested url returned error: 401",
        "the requested url returned error: 403",
    ]
    .iter()
    .any(|pattern| text.contains(pattern))
}

/// Why a network command failed.
struct NetworkError {
    error: super::Error,
    /// No other command can succeed with the credentials at hand.
    auth: bool,
}

impl From<NetworkError> for super::Error {
    fn from(failure: NetworkError) -> Self {
        failure.error
    }
}

/// Run `git args` against the remote `url`. When the server refuses the token
/// (#1174), try once more without it: a public repository needs none, and an
/// expired token must not get in the way. No other failure is tried again.
#[allow(clippy::too_many_arguments)]
fn run_network_git(
    url: &str,
    auth: &AuthContext,
    dir: Option<&Path>,
    args: &[&str],
    stdout_limit: usize,
    timeout: Duration,
    file: &Path,
    context: &str,
) -> std::result::Result<BoundedOutput, NetworkError> {
    let other = |error| NetworkError { error, auth: false };
    let scheme = url_scheme(url).ok_or_else(|| other(error(file, "invalid git URL")))?;
    let run = || {
        let mut cmd = base_git_command(Some(scheme), Some(auth));
        // `is_auth_failure` reads the messages, so they must not be translated.
        cmd.env("LC_ALL", "C");
        if let Some(dir) = dir {
            cmd.arg("-C").arg(dir);
        }
        cmd.args(args);
        run_command_bounded(&mut cmd, stdout_limit, STDERR_LIMIT, timeout)
            .map_err(|e| other(invocation_error(auth, file, context, &e)))
    };
    let refused = |out: &BoundedOutput| {
        !out.status.success() && is_auth_failure(&String::from_utf8_lossy(&out.stderr))
    };
    let first = run()?;
    if !refused(&first) {
        return check_status(first, auth, file, context).map_err(other);
    }
    let Some(source) = auth.sends() else {
        let error = check_status(first, auth, file, context).err();
        let error = error.unwrap_or_else(|| self::error(file, "git authentication failed"));
        return Err(NetworkError { error, auth: true });
    };
    auth.rejected.set(true);
    let second = run()?;
    if !refused(&second) {
        return check_status(second, auth, file, context).map_err(other);
    }
    let stderr = String::from_utf8_lossy(&second.stderr);
    let detail = format!(
        "git {context} failed: {url} refused the token from {source}, and access without a token failed too; the token may be invalid or expired, or may not have access to this repository (git: {})",
        stderr.trim()
    );
    Err(NetworkError {
        error: error(file, auth.redact(&detail)),
        auth: true,
    })
}

fn invocation_error(auth: &AuthContext, file: &Path, context: &str, reason: &str) -> super::Error {
    error(
        file,
        auth.redact(&format!("failed to invoke git ({context}): {reason}")),
    )
}

fn run_git(
    mut cmd: Command,
    auth: &AuthContext,
    stdout_limit: usize,
    timeout: Duration,
    file: &Path,
    context: &str,
) -> Result<BoundedOutput> {
    let out = run_command_bounded(&mut cmd, stdout_limit, STDERR_LIMIT, timeout)
        .map_err(|e| invocation_error(auth, file, context, &e))?;
    check_status(out, auth, file, context)
}

fn check_status(
    out: BoundedOutput,
    auth: &AuthContext,
    file: &Path,
    context: &str,
) -> Result<BoundedOutput> {
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        let detail = if msg.is_empty() {
            format!("git {context} exited with status {}", out.status)
        } else {
            format!("git {context} failed: {msg}")
        };
        return Err(error(file, auth.redact(&detail)));
    }
    Ok(out)
}

/// Atomic directory-based lock guarding concurrent `git fetch` on a shared bare mirror.
struct RepoLock(PathBuf);

impl RepoLock {
    fn acquire(bare_dir: &Path, file: &Path) -> Result<Self> {
        let parent = bare_dir
            .parent()
            .ok_or_else(|| error(bare_dir, "invalid cache path"))?;
        fs::create_dir_all(parent).map_err(|e| error(parent, e))?;
        directory(parent, false)?;
        let lock_dir = parent.join(format!(
            "{}.lock",
            bare_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("repo")
        ));
        let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
        loop {
            match fs::create_dir(&lock_dir) {
                Ok(()) => return Ok(Self(lock_dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::metadata(&lock_dir)
                        && let Ok(modified) = meta.modified()
                        && SystemTime::now()
                            .duration_since(modified)
                            .is_ok_and(|age| age > STALE_LOCK_AGE)
                    {
                        let _ = fs::remove_dir_all(&lock_dir);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(error(
                            &lock_dir,
                            "timed out waiting for git mirror cache lock",
                        ));
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(error(file, e)),
            }
        }
    }
}

impl Drop for RepoLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Parse `git ls-remote` output into a map of `ref_name -> peeled_commit_sha`.
fn parse_ls_remote(stdout: &[u8]) -> BTreeMap<String, String> {
    let mut direct = BTreeMap::new();
    let mut peeled = BTreeMap::new();
    for line in String::from_utf8_lossy(stdout).lines() {
        let Some((sha, reference)) = line.split_once('\t') else {
            continue;
        };
        let sha = sha.trim().to_ascii_lowercase();
        if !is_full_sha(&sha) {
            continue;
        }
        let reference = reference.trim();
        if let Some(base) = reference.strip_suffix("^{}") {
            peeled.insert(base.to_owned(), sha);
        } else {
            direct.insert(reference.to_owned(), sha);
        }
    }
    for (k, v) in peeled {
        direct.insert(k, v);
    }
    direct
}

fn select_semver_tag(
    refs: &BTreeMap<String, String>,
    req: &VersionReq,
    subdir: Option<&str>,
) -> Option<(String, String)> {
    let parse_tag_version = |tag: &str, prefix: Option<&str>| -> Option<Version> {
        let rest = match prefix {
            Some(p) => tag.strip_prefix(p)?.strip_prefix('/')?,
            None => {
                if tag.contains('/') {
                    return None;
                }
                tag
            }
        };
        let ver_str = rest.strip_prefix('v').unwrap_or(rest);
        let ver = Version::parse(ver_str).ok()?;
        (ver.build.is_empty() && req.matches(&ver)).then_some(ver)
    };

    let mut candidate_prefixes: Vec<Option<&str>> = vec![None];
    if let Some(sub) = subdir {
        candidate_prefixes.push(Some(sub));
        if let Some(last) = sub.rsplit('/').next()
            && last != sub
        {
            candidate_prefixes.push(Some(last));
        }
    }

    for prefix in candidate_prefixes {
        let mut best: Option<(Version, String, String)> = None;
        for (full_ref, sha) in refs {
            let Some(tag) = full_ref.strip_prefix("refs/tags/") else {
                continue;
            };
            if let Some(ver) = parse_tag_version(tag, prefix) {
                let replace = match &best {
                    None => true,
                    Some((best_ver, best_tag, _)) => {
                        ver > *best_ver || (ver == *best_ver && tag > best_tag.as_str())
                    }
                };
                if replace {
                    best = Some((ver, tag.to_owned(), sha.clone()));
                }
            }
        }
        if let Some((_, tag, sha)) = best {
            return Some((tag, sha));
        }
    }
    None
}

pub fn tag_matches_req(tag: &str, req: &VersionReq, subdir: Option<&str>) -> bool {
    let candidates = [
        Some(tag),
        subdir.and_then(|s| tag.strip_prefix(s).and_then(|r| r.strip_prefix('/'))),
        subdir
            .and_then(|s| s.rsplit('/').next())
            .and_then(|last| tag.strip_prefix(last).and_then(|r| r.strip_prefix('/'))),
    ];
    candidates.into_iter().flatten().any(|rest| {
        let ver_str = rest.strip_prefix('v').unwrap_or(rest);
        Version::parse(ver_str)
            .ok()
            .is_some_and(|v| v.build.is_empty() && req.matches(&v))
    })
}

fn ensure_bare_repo(bare_dir: &Path, redactor: &AuthContext, file: &Path) -> Result<()> {
    if bare_dir.join("HEAD").is_file() {
        return Ok(());
    }
    let parent = bare_dir
        .parent()
        .ok_or_else(|| error(bare_dir, "invalid cache path"))?;
    fs::create_dir_all(parent).map_err(|e| error(parent, e))?;
    directory(parent, false)?;
    let tmp = parent.join(format!(
        ".init-{}-{}.tmp",
        std::process::id(),
        bare_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("repo")
    ));
    let _ = fs::remove_dir_all(&tmp);
    let mut cmd = base_git_command(None, None);
    cmd.args(["init", "--bare", "-q", "--template=", "--"])
        .arg(&tmp);
    run_git(
        cmd,
        redactor,
        SMALL_STDOUT_LIMIT,
        TIMEOUT_LOCAL,
        file,
        "init --bare",
    )?;
    if let Err(e) = fs::rename(&tmp, bare_dir) {
        let _ = fs::remove_dir_all(&tmp);
        if !bare_dir.join("HEAD").is_file() {
            return Err(error(bare_dir, e));
        }
    }
    Ok(())
}

fn is_bare_repo_dir(bare_dir: &Path) -> bool {
    bare_dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        && bare_dir
            .join("HEAD")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
}

fn has_commit(bare_dir: &Path, rev: &str) -> Option<String> {
    if !is_bare_repo_dir(bare_dir) {
        return None;
    }
    let mut cmd = readonly_git_command();
    cmd.arg("-C").arg(bare_dir).args([
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{rev}^{{commit}}"),
    ]);
    let out =
        run_command_bounded(&mut cmd, SMALL_STDOUT_LIMIT, STDERR_LIMIT, TIMEOUT_LOCAL).ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8(out.stdout)
        .ok()?
        .trim()
        .to_ascii_lowercase();
    is_full_sha(&sha).then_some(sha)
}

fn parse_show_ref(stdout: &[u8]) -> BTreeMap<String, String> {
    let mut direct = BTreeMap::new();
    let mut peeled = BTreeMap::new();
    for line in String::from_utf8_lossy(stdout).lines() {
        let Some((sha, reference)) = line.split_once(' ') else {
            continue;
        };
        let sha = sha.trim().to_ascii_lowercase();
        if !is_full_sha(&sha) {
            continue;
        }
        let reference = reference.trim();
        if let Some(base) = reference.strip_suffix("^{}") {
            peeled.insert(base.to_owned(), sha);
        } else {
            direct.insert(reference.to_owned(), sha);
        }
    }
    for (k, v) in peeled {
        direct.insert(k, v);
    }
    direct
}

fn select_local_semver_tag(
    bare_dir: &Path,
    req: &VersionReq,
    subdir: Option<&str>,
) -> Option<(String, String)> {
    if !is_bare_repo_dir(bare_dir) {
        return None;
    }
    let mut cmd = readonly_git_command();
    cmd.arg("-C")
        .arg(bare_dir)
        .args(["show-ref", "--tags", "-d"]);
    let out = run_command_bounded(&mut cmd, LS_REMOTE_LIMIT, STDERR_LIMIT, TIMEOUT_LOCAL).ok()?;
    if !out.status.success() {
        return None;
    }
    let refs = parse_show_ref(&out.stdout);
    select_semver_tag(&refs, req, subdir)
}

fn fetch_ref_or_commit(
    bare_dir: &Path,
    url: &str,
    refspec: Option<&str>,
    target_rev: Option<&str>,
    file: &Path,
) -> Result<String> {
    if let Some(rev) = target_rev
        && let Some(full) = has_commit(bare_dir, rev)
    {
        return Ok(full);
    }

    let _lock = RepoLock::acquire(bare_dir, file)?;
    // Re-check after acquiring the lock in case a sibling process already fetched this commit.
    if let Some(rev) = target_rev
        && let Some(full) = has_commit(bare_dir, rev)
    {
        return Ok(full);
    }

    let auth = AuthContext::for_network_url(url);
    fetch_with(bare_dir, url, refspec, target_rev, &auth, file)
}

fn fetch_with(
    bare_dir: &Path,
    url: &str,
    refspec: Option<&str>,
    target_rev: Option<&str>,
    auth: &AuthContext,
    file: &Path,
) -> Result<String> {
    ensure_bare_repo(bare_dir, auth, file)?;

    let mut attempts: Vec<Vec<String>> = Vec::new();
    if let Some(r) = refspec {
        let local_refspec = if r.starts_with("refs/tags/") {
            format!("{r}:{r}")
        } else {
            r.to_owned()
        };
        attempts.push(vec![
            "fetch".into(),
            "--no-tags".into(),
            "--depth=1".into(),
            "--".into(),
            url.into(),
            local_refspec.clone(),
        ]);
        attempts.push(vec![
            "fetch".into(),
            "--no-tags".into(),
            "--".into(),
            url.into(),
            local_refspec,
        ]);
    }
    if let Some(rev) = target_rev
        && is_full_sha(rev)
    {
        attempts.push(vec![
            "fetch".into(),
            "--no-tags".into(),
            "--depth=1".into(),
            "--".into(),
            url.into(),
            rev.into(),
        ]);
    }
    // Full ref fetch fallback (handles abbreviated SHAs and servers without allowReachableSHA1InWant)
    attempts.push(vec![
        "fetch".into(),
        "--tags".into(),
        "--".into(),
        url.into(),
        "+refs/heads/*:refs/remotes/origin/*".into(),
    ]);

    let mut last_err = None;
    for args in attempts {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match run_network_git(
            url,
            auth,
            Some(bare_dir),
            &args,
            STDERR_LIMIT,
            TIMEOUT_FETCH,
            file,
            "fetch",
        ) {
            Ok(_) => {
                if let Some(rev) = target_rev {
                    if let Some(full) = has_commit(bare_dir, rev) {
                        return Ok(full);
                    }
                    last_err = Some(error(
                        file,
                        auth.redact(&format!("git commit '{rev}' not found in {url}")),
                    ));
                } else if let Some(full) = has_commit(bare_dir, "FETCH_HEAD") {
                    return Ok(full);
                }
            }
            // The other attempts would meet the same refusal.
            Err(e) if e.auth => return Err(e.error),
            Err(e) => {
                last_err = Some(e.error);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| error(file, auth.redact(&format!("failed to fetch {url}")))))
}

/// Resolve a `GitSpec` strictly from local cache without contacting any remote.
pub fn resolve_offline(spec: &GitSpec, project_root: &Path) -> Result<GitResolved> {
    let redactor = AuthContext::redactor_only();
    if let GitSelector::Rev(rev) = &spec.selector {
        let bare_dir = bare_repo_path(project_root, &spec.url);
        if let Some(full) = has_commit(&bare_dir, rev) {
            return Ok(GitResolved {
                url: spec.url.clone(),
                commit: full,
                tag: None,
                subdir: spec.subdir.clone(),
            });
        }
    }
    Err(error(
        &cache_root(project_root),
        redactor.redact(&format!(
            "offline cache miss for git {} (cannot contact remote under --offline)",
            spec.url
        )),
    ))
}

/// Resolve a locally identifiable `GitSpec` strictly from local bare mirror
/// cache in read-only editor analysis mode (zero network, zero filesystem writes).
pub fn resolve_readonly_cached(
    spec: &GitSpec,
    project_root: &Path,
    alias: &str,
    manifest_file: &Path,
) -> Result<GitResolved> {
    let redactor = AuthContext::redactor_only();
    let safe_url = sanitize_terminal(&redactor.redact(&spec.url));
    let bare_dir = bare_repo_path(project_root, &spec.url);

    match &spec.selector {
        GitSelector::Rev(rev) => {
            if let Some(full) = has_commit(&bare_dir, rev) {
                return Ok(GitResolved {
                    url: spec.url.clone(),
                    commit: full,
                    tag: None,
                    subdir: spec.subdir.clone(),
                });
            }
            Err(error(
                manifest_file,
                format!(
                    "git dependency '{alias}' ({safe_url} @ {rev}) is not cached locally and shiki.lock is absent; run shiki lock to fetch and pin it (read-only analysis does not access the network or write shiki.lock)"
                ),
            ))
        }
        GitSelector::Tag(tag) => {
            if let Some(full) = has_commit(&bare_dir, &format!("refs/tags/{tag}")) {
                return Ok(GitResolved {
                    url: spec.url.clone(),
                    commit: full,
                    tag: Some(tag.clone()),
                    subdir: spec.subdir.clone(),
                });
            }
            Err(error(
                manifest_file,
                format!(
                    "git dependency '{alias}' ({safe_url}, tag '{tag}') is not cached locally without shiki.lock; run shiki lock to fetch and pin it (read-only analysis does not access the network or write shiki.lock)"
                ),
            ))
        }
        GitSelector::Version(req) => {
            if let Some((tag, commit)) =
                select_local_semver_tag(&bare_dir, req, spec.subdir.as_deref())
            {
                return Ok(GitResolved {
                    url: spec.url.clone(),
                    commit,
                    tag: Some(tag),
                    subdir: spec.subdir.clone(),
                });
            }
            Err(error(
                manifest_file,
                format!(
                    "git dependency '{alias}' ({safe_url}, version '{req}') is not cached locally without shiki.lock; run shiki lock to fetch and pin it (read-only analysis does not access the network or write shiki.lock)"
                ),
            ))
        }
        GitSelector::Branch(branch) => Err(error(
            manifest_file,
            format!(
                "git dependency '{alias}' ({safe_url}, branch '{branch}') cannot be uniquely identified without shiki.lock; run shiki lock to pin it (read-only analysis does not access the network or write shiki.lock)"
            ),
        )),
        GitSelector::DefaultHead => Err(error(
            manifest_file,
            format!(
                "git dependency '{alias}' ({safe_url}) cannot be uniquely identified without shiki.lock; run shiki lock to pin it (read-only analysis does not access the network or write shiki.lock)"
            ),
        )),
    }
}

pub fn is_bundle_cached(project_root: &Path, sha256: &str) -> bool {
    let path = bundle_cache_path(project_root, sha256);
    path.exists() || path.is_symlink()
}

/// Resolve a `GitSpec` against the remote repository (or local bare cache for full SHAs).
pub fn resolve_remote(spec: &GitSpec, project_root: &Path, file: &Path) -> Result<GitResolved> {
    match &spec.selector {
        GitSelector::Tag(tag) => {
            let auth = AuthContext::for_network_url(&spec.url);
            let out = run_network_git(
                &spec.url,
                &auth,
                None,
                &[
                    "ls-remote",
                    "--",
                    &spec.url,
                    &format!("refs/tags/{tag}"),
                    &format!("refs/tags/{tag}^{{}}"),
                ],
                LS_REMOTE_LIMIT,
                TIMEOUT_LS_REMOTE,
                file,
                "ls-remote",
            )?;
            let refs = parse_ls_remote(&out.stdout);
            let commit = refs
                .get(&format!("refs/tags/{tag}"))
                .cloned()
                .ok_or_else(|| {
                    error(
                        file,
                        auth.redact(&format!("git tag '{tag}' not found in {}", spec.url)),
                    )
                })?;
            Ok(GitResolved {
                url: spec.url.clone(),
                commit,
                tag: Some(tag.clone()),
                subdir: spec.subdir.clone(),
            })
        }
        GitSelector::Version(req) => {
            let auth = AuthContext::for_network_url(&spec.url);
            let out = run_network_git(
                &spec.url,
                &auth,
                None,
                &["ls-remote", "--tags", "--", &spec.url],
                LS_REMOTE_LIMIT,
                TIMEOUT_LS_REMOTE,
                file,
                "ls-remote --tags",
            )?;
            let refs = parse_ls_remote(&out.stdout);
            let (tag, commit) =
                select_semver_tag(&refs, req, spec.subdir.as_deref()).ok_or_else(|| {
                    error(
                        file,
                        auth.redact(&format!(
                            "no git tag matching version '{req}' in {}",
                            spec.url
                        )),
                    )
                })?;
            Ok(GitResolved {
                url: spec.url.clone(),
                commit,
                tag: Some(tag),
                subdir: spec.subdir.clone(),
            })
        }
        GitSelector::Branch(branch) => {
            let auth = AuthContext::for_network_url(&spec.url);
            let out = run_network_git(
                &spec.url,
                &auth,
                None,
                &[
                    "ls-remote",
                    "--heads",
                    "--",
                    &spec.url,
                    &format!("refs/heads/{branch}"),
                ],
                LS_REMOTE_LIMIT,
                TIMEOUT_LS_REMOTE,
                file,
                "ls-remote --heads",
            )?;
            let refs = parse_ls_remote(&out.stdout);
            let commit = refs
                .get(&format!("refs/heads/{branch}"))
                .cloned()
                .ok_or_else(|| {
                    error(
                        file,
                        auth.redact(&format!("git branch '{branch}' not found in {}", spec.url)),
                    )
                })?;
            Ok(GitResolved {
                url: spec.url.clone(),
                commit,
                tag: None,
                subdir: spec.subdir.clone(),
            })
        }
        GitSelector::Rev(rev) => {
            let bare_dir = bare_repo_path(project_root, &spec.url);
            let full = fetch_ref_or_commit(&bare_dir, &spec.url, None, Some(rev), file)?;
            Ok(GitResolved {
                url: spec.url.clone(),
                commit: full,
                tag: None,
                subdir: spec.subdir.clone(),
            })
        }
        GitSelector::DefaultHead => {
            let auth = AuthContext::for_network_url(&spec.url);
            let out = run_network_git(
                &spec.url,
                &auth,
                None,
                &["ls-remote", "--", &spec.url, "HEAD"],
                LS_REMOTE_LIMIT,
                TIMEOUT_LS_REMOTE,
                file,
                "ls-remote HEAD",
            )?;
            let refs = parse_ls_remote(&out.stdout);
            let commit = refs.get("HEAD").cloned().ok_or_else(|| {
                error(
                    file,
                    auth.redact(&format!("HEAD ref not found in {}", spec.url)),
                )
            })?;
            Ok(GitResolved {
                url: spec.url.clone(),
                commit,
                tag: None,
                subdir: spec.subdir.clone(),
            })
        }
    }
}

/// Verify that a pinned Git tag still points to the locked commit on the remote.
/// Immediately detects force-moved / re-tagged releases under `--locked`.
pub fn verify_remote_tag(url: &str, tag: &str, expected_commit: &str, file: &Path) -> Result<()> {
    let auth = AuthContext::for_network_url(url);
    let out = run_network_git(
        url,
        &auth,
        None,
        &[
            "ls-remote",
            "--",
            url,
            &format!("refs/tags/{tag}"),
            &format!("refs/tags/{tag}^{{}}"),
        ],
        LS_REMOTE_LIMIT,
        TIMEOUT_LS_REMOTE,
        file,
        "ls-remote",
    )?;
    let refs = parse_ls_remote(&out.stdout);
    let actual = refs.get(&format!("refs/tags/{tag}")).ok_or_else(|| {
        error(
            file,
            auth.redact(&format!(
                "git tag '{tag}' on {url} no longer exists (locked at {expected_commit})"
            )),
        )
    })?;
    if actual != expected_commit {
        return Err(error(
            file,
            auth.redact(&format!(
                "git tag '{tag}' on {url} moved from {expected_commit} to {actual}; refusing re-tagged release under --locked"
            )),
        ));
    }
    Ok(())
}

fn bare_repo_path(project_root: &Path, url: &str) -> PathBuf {
    cache_root(project_root)
        .join("repos")
        .join(format!("{}.git", digest(url.as_bytes())))
}

fn bundle_cache_path(project_root: &Path, sha256: &str) -> PathBuf {
    cache_root(project_root)
        .join("bundles")
        .join(format!("{sha256}.json"))
}

fn read_blob_bounded(
    bare_dir: &Path,
    oid: &str,
    limit: usize,
    redactor: &AuthContext,
    file: &Path,
) -> Result<Vec<u8>> {
    if !is_full_sha(oid) {
        return Err(error(file, "invalid git blob object id"));
    }
    let mut size_cmd = readonly_git_command();
    size_cmd
        .arg("-C")
        .arg(bare_dir)
        .args(["cat-file", "-s", oid]);
    let size_out = run_git(
        size_cmd,
        redactor,
        SMALL_STDOUT_LIMIT,
        TIMEOUT_LOCAL,
        file,
        "cat-file -s",
    )?;
    let size: usize = String::from_utf8_lossy(&size_out.stdout)
        .trim()
        .parse()
        .map_err(|e| error(file, format!("invalid git object size: {e}")))?;
    if size > limit {
        return Err(error(file, "git file exceeds size limit"));
    }
    let mut blob_cmd = readonly_git_command();
    blob_cmd
        .arg("-C")
        .arg(bare_dir)
        .args(["cat-file", "blob", oid]);
    let blob_out = run_git(
        blob_cmd,
        redactor,
        limit,
        TIMEOUT_LOCAL,
        file,
        "cat-file blob",
    )?;
    if blob_out.stdout.len() > limit {
        return Err(error(file, "git file exceeds size limit"));
    }
    Ok(blob_out.stdout)
}

/// Extract `shiki.toml` and `src/**/*.shiki` directly from a bare repo commit into memory.
fn extract_bundle_from_bare(
    bare_dir: &Path,
    commit: &str,
    subdir: Option<&str>,
    redactor: &AuthContext,
    file: &Path,
) -> Result<Bundle> {
    // Ensure every directory prefix component of `subdir` is a real git tree (never a symlink/gitlink).
    if let Some(sub) = subdir {
        let mut prefix_paths = Vec::new();
        let mut acc = String::new();
        for seg in sub.split('/') {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            prefix_paths.push(acc.clone());
        }
        for p in &prefix_paths {
            let mut check = readonly_git_command();
            check
                .arg("--literal-pathspecs")
                .arg("-C")
                .arg(bare_dir)
                .args(["ls-tree", "-z", commit, "--", p]);
            let out = run_git(
                check,
                redactor,
                SMALL_STDOUT_LIMIT,
                TIMEOUT_LOCAL,
                file,
                "ls-tree",
            )?;
            let entries: Vec<&[u8]> = out
                .stdout
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .collect();
            if entries.len() != 1 {
                return Err(error(
                    file,
                    format!("git subdir '{sub}' not found at commit {commit}"),
                ));
            }
            let line = std::str::from_utf8(entries[0])
                .map_err(|_| error(file, "expected UTF-8 path in git tree"))?;
            if !line.starts_with("040000 tree ") {
                return Err(error(
                    file,
                    format!("git subdir '{sub}' must be a regular directory (no symlinks)"),
                ));
            }
        }
    }

    let prefix = subdir.map(|s| format!("{s}/")).unwrap_or_default();
    let manifest_path = format!("{prefix}{MANIFEST}");
    let src_dir = format!("{prefix}src");
    let src_prefix = format!("{prefix}src/");

    let mut ls_cmd = readonly_git_command();
    ls_cmd
        .arg("--literal-pathspecs")
        .arg("-C")
        .arg(bare_dir)
        .args([
            "ls-tree",
            "-r",
            "-z",
            commit,
            "--",
            &manifest_path,
            &src_dir,
        ]);
    let ls_out = run_git(
        ls_cmd,
        redactor,
        LS_TREE_LIMIT,
        TIMEOUT_LOCAL,
        file,
        "ls-tree -r",
    )?;

    let mut manifest_oid: Option<String> = None;
    let mut source_oids: Vec<(String, String)> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut entry_count = 0usize;

    for raw_entry in ls_out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        entry_count += 1;
        if entry_count > FILES {
            return Err(error(file, "source tree exceeds limit"));
        }
        let entry = std::str::from_utf8(raw_entry)
            .map_err(|_| error(file, "expected UTF-8 path in git tree"))?;
        let Some((meta, path)) = entry.split_once('\t') else {
            return Err(error(file, "malformed git ls-tree output"));
        };
        if !seen_paths.insert(path.to_owned()) {
            return Err(error(file, format!("duplicate path '{path}' in git tree")));
        }
        let mut parts = meta.split(' ');
        let mode = parts.next().unwrap_or("");
        let kind = parts.next().unwrap_or("");
        let oid = parts.next().unwrap_or("");
        if kind != "blob" || !matches!(mode, "100644" | "100755") {
            return Err(error(
                file,
                format!("only regular source files allowed in git package (rejected '{path}')"),
            ));
        }
        if !is_full_sha(oid) {
            return Err(error(file, format!("invalid git object id for '{path}'")));
        }
        if path == manifest_path {
            if manifest_oid.replace(oid.to_owned()).is_some() {
                return Err(error(file, "duplicate shiki.toml in git tree"));
            }
        } else if let Some(rel) = path.strip_prefix(&src_prefix) {
            if rel.split('/').count() > MAX_DEPTH {
                return Err(error(file, "source tree exceeds depth limit"));
            }
            if rel.ends_with(".shiki") {
                source_oids.push((rel.to_owned(), oid.to_owned()));
            }
        } else if path == src_dir {
            // `src` itself was a blob/symlink rather than a directory
            return Err(error(file, "expected src directory (no symlinks)"));
        }
    }

    let manifest_oid = manifest_oid.ok_or_else(|| {
        error(
            file,
            format!("missing {manifest_path} in git commit {commit}"),
        )
    })?;
    let manifest_bytes = read_blob_bounded(bare_dir, &manifest_oid, LIMIT, redactor, file)?;
    let manifest = String::from_utf8(manifest_bytes).map_err(|e| error(file, e))?;
    let mut remaining = LIMIT.saturating_sub(manifest.len());
    let mut sources = BTreeMap::new();
    for (rel, oid) in source_oids {
        let bytes = read_blob_bounded(bare_dir, &oid, remaining, redactor, file)?;
        remaining -= bytes.len();
        let text = String::from_utf8(bytes).map_err(|e| error(file, e))?;
        if sources.insert(rel.clone(), text).is_some() {
            return Err(error(file, format!("duplicate source '{rel}' in git tree")));
        }
    }

    // The paths come from the manifest, so they need a listing of their own.
    // Git does not follow links in a path, and a link itself has another mode.
    let doc = manifest
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| error(file, e))?;
    let mut statements = BTreeMap::new();
    for (driver, path) in super::manifest::statement_files(&doc, file)? {
        let full = format!("{prefix}{path}");
        let mut ls = readonly_git_command();
        ls.arg("--literal-pathspecs")
            .arg("-C")
            .arg(bare_dir)
            .args(["ls-tree", "-z", commit, "--", &full]);
        let out = run_git(
            ls,
            redactor,
            SMALL_STDOUT_LIMIT,
            TIMEOUT_LOCAL,
            file,
            "ls-tree",
        )?;
        let oid = std::str::from_utf8(&out.stdout)
            .ok()
            .and_then(|line| line.strip_suffix('\0')?.split_once('\t'))
            .filter(|(_, name)| *name == full)
            .and_then(|(meta, _)| {
                meta.strip_prefix("100644 blob ")
                    .or_else(|| meta.strip_prefix("100755 blob "))
            })
            .filter(|oid| is_full_sha(oid))
            .ok_or_else(|| {
                error(
                    file,
                    format!(
                        "[statements] {driver}: '{full}' is not a regular file at commit {commit}"
                    ),
                )
            })?;
        let bytes = read_blob_bounded(bare_dir, oid, remaining, redactor, file)?;
        remaining -= bytes.len();
        statements.insert(driver, bundle::statements(&bytes, file)?);
    }

    Ok(Bundle {
        manifest,
        sources,
        statements,
    })
}

/// Fetch or load from cache the verified `Bundle` for a resolved Git commit.
/// Under `offline == true`, ZERO remote git calls are ever performed.
pub fn fetch_bundle(
    resolved: &GitResolved,
    expected_sha256: Option<&str>,
    project_root: &Path,
    offline: bool,
    file: &Path,
) -> Result<(Bundle, String)> {
    // 1. Fast path: verified content-addressed bundle cache (zero git subprocesses!)
    if let Some(expected) = expected_sha256 {
        let cached = bundle_cache_path(project_root, expected);
        if cached.exists() || cached.is_symlink() {
            let bytes = bundle::read(&cached, LIMIT)?;
            let hash = digest(&bytes);
            if hash != expected {
                return Err(error(&cached, "SHA-256 mismatch"));
            }
            let bundle: Bundle = serde_json::from_slice(&bytes).map_err(|e| error(&cached, e))?;
            if bundle.encode(&cached)? != bytes {
                return Err(error(&cached, "noncanonical cached git bundle"));
            }
            return Ok((bundle, hash));
        }
    }

    let redactor = AuthContext::redactor_only();
    let bare_dir = bare_repo_path(project_root, &resolved.url);

    // 2. Check if the bare mirror already contains the exact commit locally (no network/gh CLI).
    let commit_local = has_commit(&bare_dir, &resolved.commit).is_some();
    if !commit_local {
        if offline {
            return Err(error(
                &cache_root(project_root),
                redactor.redact(&format!(
                    "offline cache miss for git {} @ {}",
                    resolved.url,
                    &resolved.commit[..12.min(resolved.commit.len())]
                )),
            ));
        }
        let refspec = resolved.tag.as_ref().map(|t| format!("refs/tags/{t}"));
        let actual = fetch_ref_or_commit(
            &bare_dir,
            &resolved.url,
            refspec.as_deref(),
            Some(&resolved.commit),
            file,
        )?;
        if actual != resolved.commit {
            return Err(error(
                file,
                redactor.redact(&format!(
                    "git commit mismatch for {} (expected {}, got {actual})",
                    resolved.url, resolved.commit
                )),
            ));
        }
    }

    // 3. Extract tree in memory from bare mirror and verify content SHA-256.
    let bundle = extract_bundle_from_bare(
        &bare_dir,
        &resolved.commit,
        resolved.subdir.as_deref(),
        &redactor,
        file,
    )?;
    let bytes = bundle.encode(file)?;
    let hash = digest(&bytes);
    if expected_sha256.is_some_and(|e| e != hash) {
        return Err(error(file, "SHA-256 mismatch"));
    }

    // 4. Persist canonical bundle to content-addressed cache when online.
    if !offline {
        let bundles_dir = cache_root(project_root).join("bundles");
        fs::create_dir_all(&bundles_dir).map_err(|e| error(&bundles_dir, e))?;
        directory(&bundles_dir, false)?;
        bundle::write(&bundles_dir.join(format!("{hash}.json")), &bytes, true)?;
    }

    Ok((bundle, hash))
}

fn format_toml_value(val: &toml_edit::Value) -> String {
    if let Some(s) = val.as_str() {
        format!("\"{}\"", sanitize_terminal(s))
    } else if let Some(b) = val.as_bool() {
        b.to_string()
    } else if let Some(i) = val.as_integer() {
        i.to_string()
    } else if let Some(f) = val.as_float() {
        f.to_string()
    } else if let Some(arr) = val.as_array() {
        let vals: Vec<String> = arr.iter().map(format_toml_value).collect();
        format!("[{}]", vals.join(", "))
    } else if let Some(tbl) = val.as_inline_table() {
        let mut keys: Vec<&str> = tbl.iter().map(|(k, _)| k).collect();
        keys.sort_unstable();
        let entries: Vec<String> = keys
            .into_iter()
            .filter_map(|k| {
                let v = tbl.get(k)?;
                Some(format!("{}={}", sanitize_terminal(k), format_toml_value(v)))
            })
            .collect();
        format!("{{{}}}", entries.join(", "))
    } else {
        sanitize_terminal(val.to_string().trim())
    }
}

/// Extract human-readable, terminal-sanitized declared permissions/capabilities from
/// `[capabilities]` or `[permissions]` in a package manifest (`shiki.toml`).
pub fn declared_permissions(doc: &toml_edit::DocumentMut) -> Vec<String> {
    let mut perms = Vec::new();
    for section in ["capabilities", "permissions"] {
        let Some(table) = doc.get(section).and_then(toml_edit::Item::as_table_like) else {
            continue;
        };
        let mut keys: Vec<&str> = table.iter().map(|(k, _)| k).collect();
        keys.sort_unstable();
        for key in keys {
            let Some(item) = table.get(key) else {
                continue;
            };
            let skey = sanitize_terminal(key);
            if let Some(b) = item.as_bool() {
                if b {
                    perms.push(format!("{skey}=true"));
                }
            } else if let Some(n) = item.as_integer() {
                perms.push(format!("{skey}={n}"));
            } else if let Some(f) = item.as_float() {
                perms.push(format!("{skey}={f}"));
            } else if let Some(s) = item.as_str() {
                if !s.trim().is_empty() {
                    perms.push(format!("{skey}=\"{}\"", sanitize_terminal(s)));
                }
            } else if let Some(arr) = item.as_array() {
                if !arr.is_empty() {
                    let vals: Vec<String> = arr.iter().map(format_toml_value).collect();
                    perms.push(format!("{skey}=[{}]", vals.join(", ")));
                }
            } else if let Some(sub) = item.as_table_like()
                && !sub.is_empty()
            {
                let mut sub_keys: Vec<&str> = sub.iter().map(|(k, _)| k).collect();
                sub_keys.sort_unstable();
                let entries: Vec<String> = sub_keys
                    .into_iter()
                    .filter_map(|sk| {
                        let v = sub.get(sk)?;
                        let formatted = v
                            .as_value()
                            .map(format_toml_value)
                            .unwrap_or_else(|| sanitize_terminal(v.to_string().trim()));
                        Some(format!("{}={formatted}", sanitize_terminal(sk)))
                    })
                    .collect();
                perms.push(format!("{skey}={{{}}}", entries.join(", ")));
            }
        }
    }
    perms
}

/// SemVer compatibility track used to allow multi-version coexistence across incompatible major
/// versions (e.g. `1.x` and `2.x`) while rejecting conflicting commits within the same major track.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CompatTrack(u64, u64, u64);

pub type TrackMap = HashMap<(String, Option<String>, CompatTrack), (String, String, String)>;

pub fn compat_track(version: &str) -> CompatTrack {
    match Version::parse(version) {
        Ok(v) if v.major >= 1 => CompatTrack(v.major, 0, 0),
        Ok(v) if v.minor >= 1 => CompatTrack(0, v.minor, 0),
        Ok(v) => CompatTrack(0, 0, v.patch),
        Err(_) => CompatTrack(0, 0, 0),
    }
}

/// Record a resolved package, and return the `(name, version, commit)` before
/// it that has another commit in the same compatibility track.
/// `url` is the identity of the repository (see [`repository`]).
pub fn find_conflict(
    tracks: &mut TrackMap,
    url: &str,
    subdir: Option<&str>,
    name: &str,
    version: &str,
    commit: &str,
) -> Option<(String, String, String)> {
    let key = (
        url.to_owned(),
        subdir.map(str::to_owned),
        compat_track(version),
    );
    let new = || (name.to_owned(), version.to_owned(), commit.to_owned());
    let first = tracks.entry(key).or_insert_with(new);
    (first.2 != commit).then(|| first.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_shorthand_and_standard_urls() {
        let f = Path::new("shiki.toml");
        assert_eq!(
            normalize_url("github.com/owner/repo", f).unwrap(),
            "https://github.com/owner/repo"
        );
        assert_eq!(
            normalize_url("gitlab.com/group/sub/repo/", f).unwrap(),
            "https://gitlab.com/group/sub/repo"
        );
        assert_eq!(
            normalize_url("https://github.com/owner/repo/", f).unwrap(),
            "https://github.com/owner/repo"
        );
        assert_eq!(
            normalize_url("ssh://git@github.com/owner/repo", f).unwrap(),
            "ssh://git@github.com/owner/repo"
        );
        assert_eq!(
            normalize_url("file:///tmp/my-repo.git/", f).unwrap(),
            "file:///tmp/my-repo.git"
        );
        assert_eq!(
            normalize_url("http://127.0.0.1:8080/owner/repo", f).unwrap(),
            "http://127.0.0.1:8080/owner/repo"
        );
    }

    #[test]
    fn spellings_of_one_repository_are_the_same() {
        let f = Path::new("shiki.toml");
        let id = |raw: &str| repository(&normalize_url(raw, f).unwrap());
        for (spellings, expected) in [
            (
                &[
                    "github.com/owner/repo",
                    "github.com/owner/repo.git",
                    "https://GitHub.com/owner/repo.git/",
                    "HTTPS://github.com:443/owner/repo/",
                ][..],
                "https://github.com/owner/repo",
            ),
            (
                &[
                    "ssh://git@github.com/owner/repo",
                    "ssh://git@GitHub.com:22/owner/repo.git",
                ],
                "ssh://git@github.com/owner/repo",
            ),
            (
                &["file:///srv/Repo", "file:///srv/Repo.git/"],
                "file:///srv/Repo",
            ),
        ] {
            for raw in spellings {
                assert_eq!(id(raw), expected, "{raw}");
            }
        }
        // A lock is compared as it is, without `normalize_url`.
        for (locked, url) in [
            (
                "https://GitHub.com:443/org/repo.git",
                "https://github.com/org/repo",
            ),
            (
                "http://localhost:80/org/repo.git/",
                "http://localhost/org/repo",
            ),
            ("http://[::1]:80/org/repo", "http://[::1]/org/repo"),
            (
                "ssh://git@github.com:22/org/repo",
                "ssh://git@github.com/org/repo.git",
            ),
        ] {
            assert!(same_repository(Some(locked), url), "{locked}");
        }
        // The default port of another scheme is a port like any other.
        for (locked, url) in [
            (
                "https://github.com:80/org/repo",
                "https://github.com/org/repo",
            ),
            (
                "https://github.com:8443/org/repo",
                "https://github.com/org/repo",
            ),
            ("http://localhost:443/org/repo", "http://localhost/org/repo"),
            (
                "ssh://git@github.com:443/org/repo",
                "ssh://git@github.com/org/repo",
            ),
        ] {
            assert!(!same_repository(Some(locked), url), "{locked}");
        }
        assert!(!same_repository(None, "https://github.com/org/repo"));
        // Everything else may be another repository.
        let others = [
            "https://github.com/owner/repo",
            "https://github.com/Owner/repo",
            "https://github.com/owner/repo.git.git",
            "https://github.com/owner/repo.github",
            "https://github.com/owner/repogit",
            "https://github.com/owner/repo/.git",
            "https://github.com:8443/owner/repo",
            "https://gitlab.com/owner/repo",
            "ssh://git@github.com/owner/repo",
            "ssh://other@github.com/owner/repo",
            "ssh://git@github.com:2222/owner/repo",
            "http://localhost/owner/repo",
        ];
        for (i, a) in others.iter().enumerate() {
            for b in &others[i + 1..] {
                assert_ne!(id(a), id(b), "{a} {b}");
            }
        }
    }

    #[test]
    fn rejects_unsafe_credentialed_and_option_injection_urls() {
        let f = Path::new("shiki.toml");
        for bad in [
            "",
            "-u=evil",
            "ext::sh -c id",
            "https://user:secret@github.com/owner/repo",
            "https://token@github.com/owner/repo",
            "https://-evil.com/owner/repo",
            "ssh://-oProxyCommand=id@github.com/owner/repo",
            "ssh://git@-oProxyCommand=id/owner/repo",
            "ssh://git:pass@github.com/owner/repo",
            "-evil.com/owner/repo",
            "http://example.com/owner/repo",
            "https://github.com/owner/repo?q=1",
            "github.com/only-owner",
            "notahost/owner/repo",
            "ftp://example.com/owner/repo",
        ] {
            assert!(normalize_url(bad, f).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn validates_and_resolves_subdirs_without_escape() {
        let f = Path::new("shiki.toml");
        assert_eq!(
            normalize_subdir("packages/math/", f).unwrap(),
            "packages/math"
        );
        for bad in ["", "/", "/abs", "../escape", "a/../b", "a\\b", "./a"] {
            assert!(
                normalize_subdir(bad, f).is_err(),
                "expected error for {bad:?}"
            );
        }
        assert_eq!(
            resolve_subdir_path(Some("packages/app"), Path::new("../core"), f).unwrap(),
            Some("packages/core".to_owned())
        );
        assert_eq!(
            resolve_subdir_path(Some("packages/app"), Path::new("../.."), f).unwrap(),
            None
        );
        assert!(resolve_subdir_path(Some("packages/app"), Path::new("../../.."), f).is_err());
    }

    #[test]
    fn selects_highest_matching_semver_tag_and_peels_annotated() {
        let stdout = b"\
1111111111111111111111111111111111111111\trefs/tags/v1.0.0\n\
2222222222222222222222222222222222222222\trefs/tags/v1.2.0\n\
3333333333333333333333333333333333333333\trefs/tags/v1.2.0^{}\n\
4444444444444444444444444444444444444444\trefs/tags/v2.0.0\n\
";
        let refs = parse_ls_remote(stdout);
        let req = VersionReq::parse("^1.1").unwrap();
        let (tag, sha) = select_semver_tag(&refs, &req, None).unwrap();
        assert_eq!(tag, "v1.2.0");
        assert_eq!(sha, "3333333333333333333333333333333333333333");
    }

    #[test]
    fn base64_and_redaction_cover_raw_and_encoded_tokens() {
        assert_eq!(
            base64_encode(b"x-access-token:abc"),
            "eC1hY2Nlc3MtdG9rZW46YWJj"
        );
        let mut auth = AuthContext::default();
        auth.add_secret("ghp_secret_12345");
        let leaked = format!(
            "error: header AUTHORIZATION: basic {} and raw ghp_secret_12345",
            base64_encode(b"x-access-token:ghp_secret_12345")
        );
        let clean = auth.redact(&leaked);
        assert!(!clean.contains("ghp_secret_12345"));
        assert!(!clean.contains(&base64_encode(b"x-access-token:ghp_secret_12345")));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn sanitizes_terminal_escape_sequences_and_includes_numeric_permissions() {
        let manifest = r#"
[package]
name = "demo"
version = "1.0.0"

[capabilities]
max_connections = 16
timeout_sec = 2.5
network = ["\u001b[31mevil.example\u001b[0m\r\nspoof"]
"#;
        let doc = manifest.parse::<toml_edit::DocumentMut>().unwrap();
        let perms = declared_permissions(&doc);
        assert!(
            perms.contains(&"max_connections=16".to_owned()),
            "{perms:?}"
        );
        assert!(perms.contains(&"timeout_sec=2.5".to_owned()), "{perms:?}");
        let net = perms.iter().find(|p| p.starts_with("network=")).unwrap();
        assert!(!net.contains('\x1b'), "raw ESC leaked: {net:?}");
        assert!(!net.contains('\r'), "raw CR leaked: {net:?}");
        assert!(!net.contains('\n'), "raw LF leaked: {net:?}");
        assert!(net.contains("\\u{1b}"), "escaped ESC missing: {net:?}");
    }

    #[test]
    fn rejects_invalid_gh_host_values() {
        assert!(!valid_host_token(""));
        assert!(!valid_host_token("-oProxyCommand=id"));
        assert!(!valid_host_token("github.com/evil"));
        assert!(!valid_host_token("github.com\nevil"));
        assert!(valid_host_token("github.enterprise.internal"));
    }

    #[test]
    fn tokens_come_from_the_environment_before_gh() {
        let choose = |github: &str, gh: &str, cli: Option<&str>| {
            choose_token(
                |name| match name {
                    "GITHUB_TOKEN" => Some(github.to_owned()),
                    "GH_TOKEN" => Some(gh.to_owned()),
                    _ => None,
                },
                || cli.map(str::to_owned),
            )
        };
        let found = |source, token: &str| Some((source, token.to_owned()));
        assert_eq!(
            choose(" a\n", "b", Some("c")),
            found(TokenSource::GithubToken, "a")
        );
        assert_eq!(
            choose(" ", "b", Some("c")),
            found(TokenSource::GhToken, "b")
        );
        assert_eq!(choose("", "", Some("c\n")), found(TokenSource::GhCli, "c"));
        assert_eq!(choose("", "", Some("\n")), None);
        assert_eq!(choose("", "", None), None);
    }

    #[test]
    fn only_refused_credentials_are_auth_failures() {
        for refused in [
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
            "fatal: could not read Password for 'https://x@github.com': terminal prompts disabled",
            "remote: Invalid username or token. Password authentication is not supported for Git operations.\nfatal: Authentication failed for 'https://github.com/o/r.git/'",
            "remote: Bad credentials\nfatal: unable to access 'https://github.com/o/r/': The requested URL returned error: 401",
            "fatal: unable to access 'https://github.com/o/r/': The requested URL returned error: 403",
        ] {
            assert!(is_auth_failure(refused), "{refused}");
        }
        for other in [
            "",
            "fatal: couldn't find remote ref refs/tags/v9",
            "fatal: remote error: upload-pack: not our ref 401403",
            "remote: Repository not found.\nfatal: repository 'https://github.com/o/r/' not found",
            "fatal: unable to access 'https://github.com/o/r/': Could not resolve host: github.com",
            "fatal: unable to access 'https://github.com/o/r/': Failed to connect to github.com port 443",
            "fatal: unable to access 'https://github.com/o/r/': SSL certificate problem: self-signed certificate",
            "fatal: unable to access 'https://github.com/o/r/': CONNECT tunnel failed, response 403",
            "fatal: unable to access 'https://github.com/o/r/': The requested URL returned error: 500",
            "fatal: transport 'http' not allowed",
        ] {
            assert!(!is_auth_failure(other), "{other}");
        }
    }

    const TOKEN: &str = "ghp_unit_test_token_1234567890";

    /// Serves a bare repository over plain HTTP. `status` decides on each
    /// request by whether it has an `Authorization` header.
    struct Server {
        url: String,
        commit: String,
        /// Whether each request had the header.
        requests: Arc<std::sync::Mutex<Vec<bool>>>,
        dir: tempfile::TempDir,
    }

    impl Server {
        fn new(status: fn(bool) -> u16) -> Self {
            use std::io::{BufRead, BufReader, Write};
            let dir = tempfile::tempdir().unwrap();
            let repo = dir.path().join("repo.git");
            let git = |args: &[&str]| {
                let out = Command::new("git")
                    .arg("-C")
                    .arg(dir.path())
                    .args(["-c", "user.name=t", "-c", "user.email=t@shiki.invalid"])
                    .args(args)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{args:?}: {out:?}");
                String::from_utf8(out.stdout).unwrap().trim().to_owned()
            };
            git(&["init", "-q", "-b", "main", "work"]);
            git(&["-C", "work", "commit", "-q", "--allow-empty", "-m", "one"]);
            git(&["-C", "work", "tag", "v1.0.0"]);
            let commit = git(&["-C", "work", "rev-parse", "HEAD"]);
            git(&["clone", "-q", "--bare", "work", "repo.git"]);
            git(&["-C", "repo.git", "update-server-info"]);

            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/repo.git", listener.local_addr().unwrap());
            let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = Arc::clone(&requests);
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    let Some(Ok(first)) = lines.next() else {
                        continue;
                    };
                    let mut sent = false;
                    for line in lines.map_while(std::result::Result::ok) {
                        if line.is_empty() {
                            break;
                        }
                        sent |= line.to_ascii_lowercase().starts_with("authorization:");
                    }
                    log.lock().unwrap().push(sent);
                    let path = first.split(' ').nth(1).unwrap_or_default();
                    let path = path.split('?').next().unwrap().trim_start_matches('/');
                    let body = path
                        .strip_prefix("repo.git/")
                        .and_then(|path| fs::read(repo.join(path)).ok());
                    let (code, body) = match (status(sent), body) {
                        (200, Some(body)) => (200, body),
                        (200, None) => (404, Vec::new()),
                        (code, _) => (code, Vec::new()),
                    };
                    let head = format!(
                        "HTTP/1.1 {code} x\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                }
            });
            Self {
                url,
                commit,
                requests,
                dir,
            }
        }

        fn auth(&self, source: Option<TokenSource>) -> AuthContext {
            let mut auth = AuthContext::default();
            if let Some(source) = source {
                let host = self.url.strip_suffix("repo.git").unwrap();
                auth.set_token(source, TOKEN, host.to_owned());
            }
            auth
        }

        fn ls_remote(
            &self,
            auth: &AuthContext,
        ) -> std::result::Result<BTreeMap<String, String>, String> {
            run_network_git(
                &self.url,
                auth,
                None,
                &["ls-remote", "--", &self.url],
                LS_REMOTE_LIMIT,
                TIMEOUT_LS_REMOTE,
                Path::new("shiki.toml"),
                "ls-remote",
            )
            .map(|out| parse_ls_remote(&out.stdout))
            .map_err(|e| e.error.message)
        }

        fn requests(&self) -> Vec<bool> {
            std::mem::take(&mut *self.requests.lock().unwrap())
        }
    }

    /// The server of a public repository that checks a token when it gets one.
    fn public(token: bool) -> u16 {
        if token { 401 } else { 200 }
    }

    #[test]
    fn a_refused_token_is_left_out_once_for_a_public_repository() {
        for status in [public as fn(bool) -> u16, |t| if t { 403 } else { 200 }] {
            let server = Server::new(status);
            let auth = server.auth(Some(TokenSource::GithubToken));
            let refs = server.ls_remote(&auth).unwrap();
            assert_eq!(refs["refs/tags/v1.0.0"], server.commit);
            assert_eq!(server.requests()[..2], [true, false]);
            // The rest of the same operation does not send it again.
            server.ls_remote(&auth).unwrap();
            assert!(server.requests().iter().all(|sent| !sent));
        }

        let server = Server::new(public);
        let auth = server.auth(Some(TokenSource::GhToken));
        let mirror = server.dir.path().join("mirror.git");
        let commit = server.commit.clone();
        let fetched = fetch_with(
            &mirror,
            &server.url,
            Some("refs/tags/v1.0.0"),
            Some(&commit),
            &auth,
            Path::new("shiki.toml"),
        );
        assert_eq!(fetched.unwrap(), commit);
        let requests = server.requests();
        assert_eq!(requests.iter().filter(|sent| **sent).count(), 1);
        assert!(requests[0]);
    }

    #[test]
    fn a_token_that_works_is_sent_every_time() {
        let server = Server::new(|token| if token { 200 } else { 401 });
        let auth = server.auth(Some(TokenSource::GithubToken));
        server.ls_remote(&auth).unwrap();
        server.ls_remote(&auth).unwrap();
        assert!(server.requests().iter().all(|sent| *sent));
    }

    #[test]
    fn a_private_repository_names_the_source_of_the_refused_token() {
        for (source, name) in [
            (TokenSource::GithubToken, "the token from GITHUB_TOKEN,"),
            (TokenSource::GhToken, "the token from GH_TOKEN,"),
            (
                TokenSource::GhCli,
                "the token from the gh CLI (gh auth token),",
            ),
        ] {
            let server = Server::new(|_| 401);
            let auth = server.auth(Some(source));
            let message = server.ls_remote(&auth).unwrap_err();
            assert!(message.contains(name), "{message}");
            assert!(message.contains("invalid or expired"), "{message}");
            assert!(message.contains("may not have access"), "{message}");
            assert!(!message.contains(TOKEN), "{message}");
            assert!(!message.contains(&base64_encode(TOKEN.as_bytes())));
            assert_eq!(server.requests(), [true, false]);

            // A fetch has several ways to try, which all need the same access.
            let auth = server.auth(Some(source));
            let mirror = server.dir.path().join("mirror.git");
            let fetched = fetch_with(
                &mirror,
                &server.url,
                Some("refs/tags/v1.0.0"),
                Some(&server.commit),
                &auth,
                Path::new("shiki.toml"),
            );
            let message = fetched.unwrap_err().message;
            assert!(message.contains(name), "{message}");
            assert!(!message.contains(TOKEN), "{message}");
            assert_eq!(server.requests(), [true, false]);
        }
    }

    #[test]
    fn other_failures_and_missing_tokens_are_not_tried_again() {
        // Neither a server error nor a missing repository is about the token.
        for status in [|_| 500, (|_| 404) as fn(bool) -> u16] {
            let server = Server::new(status);
            let auth = server.auth(Some(TokenSource::GithubToken));
            let message = server.ls_remote(&auth).unwrap_err();
            assert!(!message.contains("GITHUB_TOKEN"), "{message}");
            let requests = server.requests();
            assert!(!requests.is_empty() && requests.iter().all(|sent| *sent));
        }
        // A commit that does not exist.
        let server = Server::new(|_| 200);
        let auth = server.auth(Some(TokenSource::GithubToken));
        let mirror = server.dir.path().join("mirror.git");
        let missing = "0123456789".repeat(4);
        let file = Path::new("shiki.toml");
        let fetched = fetch_with(&mirror, &server.url, None, Some(&missing), &auth, file);
        let message = fetched.unwrap_err().message;
        assert!(message.contains("not found"), "{message}");
        assert!(!message.contains("GITHUB_TOKEN"), "{message}");
        assert!(server.requests().iter().all(|sent| *sent));
        // Without a token there is nothing to leave out.
        let server = Server::new(|_| 401);
        let message = server.ls_remote(&server.auth(None)).unwrap_err();
        assert!(message.contains("could not read Username"), "{message}");
        assert!(!message.contains("token"), "{message}");
        assert_eq!(server.requests(), [false]);
    }
}
