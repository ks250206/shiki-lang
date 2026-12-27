//! ADRs 0312 and 0358. Decode a single snapshot before constructing any
//! Wasmtime arguments. Settings reach the guest runtime of wasi_host.shiki as
//! reserved SHIKI_WASI_* variables, which Env.get can never name.
use serde::Deserialize;
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Grants {
    files: Option<Files>,
    read_root: Option<PathBuf>,
    create_root: Option<PathBuf>,
    #[serde(alias = "write_root")]
    modify_root: Option<PathBuf>,
    #[serde(alias = "env")]
    environment: Vec<String>,
    clock: bool,
    random: bool,
    file_limit: Option<u32>,
    timeout_ms: Option<u32>,
    stream_limit: Option<u32>,
    idle_timeout_ms: Option<u32>,
    #[serde(alias = "max_bytes")]
    receive_limit: Option<u32>,
    max_connections: Option<u32>,
    system: Vec<String>,
    network: Vec<SocketAddr>,
    dns: Vec<String>,
    udp: Vec<Datagrams>,
    http: Vec<String>,
    https_hosts: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Files {
    root: PathBuf,
    allow: Vec<String>,
    temp: Option<String>,
}

/// `files.temp` without `.` components, with the path rules of the guest.
fn temporary(area: &str) -> Result<String, String> {
    let parts: Vec<_> = area.split('/').collect();
    if area.is_empty()
        || area.starts_with('/')
        || area.contains(['\\', ':', '\0'])
        || parts.contains(&"..")
    {
        return Err("invalid policy: files.temp must be a relative path inside files.root".into());
    }
    Ok(parts
        .into_iter()
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>()
        .join("/"))
}

/// The same bounds as the interpreter's policy.
fn bounded(value: Option<u32>, most: u32) -> Result<Option<u32>, String> {
    match value {
        Some(n) if !(1..=most).contains(&n) => {
            Err(format!("invalid policy: expected a limit in 1..={most}"))
        }
        _ => Ok(value),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Datagrams {
    bind: SocketAddr,
    peers: Vec<SocketAddr>,
}

#[derive(Default)]
pub struct Network {
    // Only validated, non-secret destination names and numeric addresses.
    pub records: Vec<u8>,
    pub sockets: bool,
    pub dns: bool,
    pub timeout_ms: Option<u32>,
    pub stream_limit: Option<u32>,
    pub idle_timeout_ms: Option<u32>,
    pub receive_limit: Option<u32>,
    pub max_connections: Option<u32>,
    // Proxies have no CLI environment. Embed their clock and random grants.
    pub proxy_random: bool,
    pub proxy_clock: bool,
}

impl Network {
    fn add(&mut self, kind: u32, owner: u32, name: &str, address: Option<SocketAddr>, id: u32) {
        // See network.wat. Fixed prefix followed by padded UTF-8. Numeric
        // addresses are stored in host-independent Canonical ABI order.
        let size = (48 + name.len()).next_multiple_of(8);
        let mut entry = vec![0; size];
        for (i, n) in [kind, owner, name.len() as u32, size as u32]
            .into_iter()
            .enumerate()
        {
            entry[4 * i..4 * i + 4].copy_from_slice(&n.to_le_bytes());
        }
        if let Some(addr) = address {
            entry[16] = u8::from(addr.is_ipv6());
            entry[20..22].copy_from_slice(&addr.port().to_le_bytes());
            match addr {
                SocketAddr::V4(v4) => entry[24..28].copy_from_slice(&v4.ip().octets()),
                SocketAddr::V6(v6) => {
                    for (i, part) in v6.ip().segments().iter().enumerate() {
                        entry[24 + 2 * i..26 + 2 * i].copy_from_slice(&part.to_le_bytes());
                    }
                    entry[40..44].copy_from_slice(&v6.scope_id().to_le_bytes());
                }
            }
        }
        entry[44..48].copy_from_slice(&id.to_le_bytes());
        entry[48..48 + name.len()].copy_from_slice(name.as_bytes());
        self.records.extend(entry);
    }
}

fn hostname(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// ADR 0459. This is a lookup key, not the Host header. Exclude numeric
/// final labels including alternate IPv4 spellings accepted by some resolvers.
pub fn https_key(authority: &str) -> Option<String> {
    let (host, port) = authority.rsplit_once(':').unwrap_or((authority, "443"));
    let last = host.rsplit('.').next()?.to_ascii_lowercase();
    let number = port.parse::<u16>().ok()?;
    (hostname(host)
        && last.bytes().any(|c| c.is_ascii_alphabetic())
        && !last
            .strip_prefix("0x")
            .is_some_and(|s| s.bytes().all(|c| c.is_ascii_hexdigit()))
        && number != 0
        && number.to_string() == port)
        .then(|| format!("{}:{port}", host.to_ascii_lowercase()))
}

fn destinations(g: &Grants) -> Result<Network, String> {
    let mut net = Network {
        sockets: !g.network.is_empty() || !g.udp.is_empty(),
        dns: !g.dns.is_empty(),
        timeout_ms: bounded(g.timeout_ms, 600_000)?,
        stream_limit: bounded(g.stream_limit, 1 << 30)?,
        idle_timeout_ms: bounded(g.idle_timeout_ms, 600_000)?,
        receive_limit: bounded(g.receive_limit, 524_288)?,
        max_connections: bounded(g.max_connections, 32)?,
        proxy_random: g.random,
        proxy_clock: g.clock,
        ..Default::default()
    };
    for addr in &g.network {
        if addr.port() == 0 {
            return Err("invalid policy: network requires a nonzero port".into());
        }
        net.add(1, 0, &addr.to_string(), Some(*addr), 0);
    }
    for name in &g.dns {
        if !hostname(name) {
            return Err("invalid policy: invalid DNS name".into());
        }
        net.add(2, 0, name, None, 0);
    }
    for (index, rule) in g.udp.iter().enumerate() {
        let id = index as u32 + 1;
        if rule.bind.ip().is_multicast()
            || rule.bind.ip() == std::net::Ipv4Addr::BROADCAST
            || rule.peers.is_empty()
            || g.udp[..index].iter().any(|r| r.bind == rule.bind)
        {
            return Err(
                "invalid policy: expected a unique UDP bind address and at least one peer".into(),
            );
        }
        net.add(3, 0, &rule.bind.to_string(), Some(rule.bind), id);
        for (i, addr) in rule.peers.iter().enumerate() {
            if addr.port() == 0
                || addr.ip().is_unspecified()
                || addr.ip().is_multicast()
                || addr.ip() == std::net::Ipv4Addr::BROADCAST
                || rule.peers[..i].contains(addr)
            {
                return Err(
                    "invalid policy: expected unique unicast UDP peers with nonzero ports".into(),
                );
            }
            net.add(4, id, &addr.to_string(), Some(*addr), 0);
        }
    }
    for authority in &g.http {
        if !authority.rsplit_once(':').is_some_and(|(name, port)| {
            hostname(name)
                && port
                    .parse::<u16>()
                    .is_ok_and(|p| p != 0 && p.to_string() == port)
        }) {
            return Err("invalid policy: expected an HTTP host:port".into());
        }
        net.add(5, 0, authority, None, 0);
    }
    let mut seen = std::collections::BTreeSet::new();
    for authority in &g.https_hosts {
        let key =
            https_key(authority).ok_or("invalid policy: expected an HTTPS hostname[:port]")?;
        if !seen.insert(key.clone()) {
            return Err("invalid policy: duplicate HTTPS authority".into());
        }
        net.add(6, 0, &key, None, 0);
    }
    Ok(net)
}

/// The policy of a component library (ADR 0364, section 7). It has no process
/// whose environment could carry settings, so the build embeds them. No host
/// path is part of it.
#[derive(Debug, PartialEq)]
pub struct Library {
    pub file_limit: u32,
    /// All file permissions share one root.
    pub unified: bool,
    pub random: bool,
    pub clock: bool,
    /// Reading, creating and modifying files.
    pub files: [bool; 3],
    /// HTTP destinations, in the format of [`Network::records`].
    pub records: Vec<u8>,
}

impl Default for Library {
    /// Without a policy, every operation is denied. Proxies differ.
    fn default() -> Self {
        Self {
            file_limit: 4 << 20,
            unified: false,
            random: false,
            clock: false,
            files: [false; 3],
            records: Vec::new(),
        }
    }
}

impl Library {
    pub fn load(path: &str) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("cannot read policy: {e}"))?;
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let grants: Grants =
            serde_json::from_slice(bytes).map_err(|e| format!("invalid policy: {e}"))?;
        let temp = grants.files.as_ref().is_some_and(|f| f.temp.is_some());
        // A setting without an effect would look like one that works.
        for (present, name) in [
            (!grants.environment.is_empty(), "environment"),
            (!grants.system.is_empty(), "system"),
            (!grants.dns.is_empty(), "dns"),
            (!grants.https_hosts.is_empty(), "https_hosts"),
            (!grants.udp.is_empty(), "udp"),
            (temp, "files.temp"),
            (grants.timeout_ms.is_some(), "timeout_ms"),
            (grants.stream_limit.is_some(), "stream_limit"),
            (grants.idle_timeout_ms.is_some(), "idle_timeout_ms"),
            (grants.receive_limit.is_some(), "receive_limit"),
            (grants.max_connections.is_some(), "max_connections"),
        ] {
            if present {
                return Err(format!(
                    "invalid policy: a component library cannot use '{name}'"
                ));
            }
        }
        let records = destinations(&grants)?.records;
        let (roots, unified) = roots(&grants)?;
        if roots.iter().flatten().any(|p| p.as_os_str().is_empty()) {
            return Err("invalid policy: empty root".into());
        }
        let default = Self::default();
        Ok(Self {
            file_limit: bounded(grants.file_limit, 64 << 20)?.unwrap_or(default.file_limit),
            unified,
            random: grants.random,
            clock: grants.clock,
            files: roots.map(|r| r.is_some()),
            records,
        })
    }

    /// Everything that the build embeds except the records, as one line.
    pub fn settings(&self) -> String {
        let [read, create, modify] = self.files;
        let flags = [self.unified, self.random, self.clock, read, create, modify];
        let flags = flags.map(|f| if f { " 1" } else { " 0" }).concat();
        format!("{}{flags}", self.file_limit)
    }
}

const PERMISSIONS: [&str; 3] = ["read", "create", "modify"];

/// The roots for [`PERMISSIONS`], and whether they come from `files`.
fn roots(grants: &Grants) -> Result<([Option<PathBuf>; 3], bool), String> {
    let mut roots = [
        grants.read_root.clone(),
        grants.create_root.clone(),
        grants.modify_root.clone(),
    ];
    let Some(files) = &grants.files else {
        return Ok((roots, false));
    };
    if roots.iter().any(Option::is_some) || files.allow.is_empty() {
        return Err(
            "invalid policy: files requires permissions and cannot be combined with separate roots"
                .into(),
        );
    }
    for name in &files.allow {
        let i = PERMISSIONS
            .iter()
            .position(|n| n == name)
            .ok_or_else(|| format!("invalid policy: unknown file permission '{name}'"))?;
        if roots[i].replace(files.root.clone()).is_some() {
            return Err(format!(
                "invalid policy: duplicate file permission '{name}'"
            ));
        }
    }
    Ok((roots, true))
}

type Arguments = (Vec<String>, Vec<(String, String)>);
pub fn snapshot(path: &str, component: bool) -> Result<(Arguments, Network), String> {
    if path.is_empty() {
        return Ok((
            Default::default(),
            Network {
                proxy_random: true,
                proxy_clock: true,
                ..Default::default()
            },
        ));
    }
    let bytes = fs::read(path).map_err(|e| format!("cannot read policy: {e}"))?;
    let grants: Grants =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid policy: {e}"))?;
    let network = destinations(&grants)?;
    if !component
        && (!network.records.is_empty()
            || grants.stream_limit.is_some()
            || grants.idle_timeout_ms.is_some()
            || grants.receive_limit.is_some()
            || grants.max_connections.is_some())
    {
        return Err("invalid policy: network requires --target wasip2".into());
    }
    let base = Path::new(path).parent().unwrap_or(Path::new("."));
    let mut settings = Vec::new();
    if let Some(files) = &grants.files {
        settings.push("SHIKI_WASI_UNIFIED=1".to_owned());
        if let Some(area) = &files.temp {
            settings.push(format!("SHIKI_WASI_TEMP={}", temporary(area)?));
        }
    }
    let (roots, _) = roots(&grants)?;
    if let Some(n) = bounded(grants.file_limit, 64 << 20)? {
        settings.push(format!("SHIKI_WASI_FILE_LIMIT={n}"));
    }
    if let Some(n) = bounded(grants.timeout_ms, 600_000)? {
        settings.push(format!("SHIKI_WASI_TIMEOUT={n}"));
    }
    for (i, fact) in grants.system.iter().enumerate() {
        if fact != "platform" {
            return Err(format!(
                "invalid policy: WASI has no system fact '{fact}'; expected 'platform'"
            ));
        }
        if i > 0 {
            return Err("invalid policy: duplicate system fact 'platform'".into());
        }
        settings.push("SHIKI_WASI_PLATFORM=1".into());
    }
    let mut args: Vec<_> = settings.iter().map(|s| format!("--env={s}")).collect();
    let mut env = Vec::new();
    let mut fd = 3;
    for (name, root) in PERMISSIONS.into_iter().zip(roots) {
        if let Some(root) = root {
            if root.as_os_str().is_empty() {
                return Err("invalid policy: empty root".into());
            }
            let dir = base
                .join(root)
                .canonicalize()
                .map_err(|e| format!("invalid policy: {name} root: {e}"))?;
            let host = dir
                .to_str()
                .filter(|s| dir.is_dir() && !s.contains("::") && !s.ends_with(':'))
                .ok_or_else(|| format!("invalid policy: invalid {name} directory"))?;
            args.push(format!("--dir={host}::/{name}"));
            args.push(format!("--env=SHIKI_WASI_{}={fd}", name.to_uppercase()));
            fd += 1;
        }
    }
    // A set, like Env.list: a repeated name is one grant.
    for key in std::collections::BTreeSet::from_iter(grants.environment) {
        if key.is_empty() || key.contains(['=', '\0']) {
            return Err(format!("invalid policy: invalid environment name '{key}'"));
        }
        match std::env::var(&key) {
            Ok(value) if value.len() <= 65536 => {
                env.push((format!("SHIKI_VALUE_{key}"), format!("1{value}")));
                args.push(format!("--env=SHIKI_VALUE_{key}"))
            }
            // The program learns why a granted value is unavailable, as in
            // the interpreter, but never sees the value.
            Err(std::env::VarError::NotPresent) => args.push(format!("--env=SHIKI_VALUE_{key}=0")),
            Ok(_) => args.push(format!("--env=SHIKI_VALUE_{key}=2")),
            Err(_) => args.push(format!("--env=SHIKI_VALUE_{key}=3")),
        }
    }
    if grants.clock {
        args.push("--env=SHIKI_WASI_CLOCK=1".into());
    }
    if grants.random {
        args.push("--env=SHIKI_WASI_RANDOM=1".into());
    }
    Ok(((args, env), network))
}

#[cfg(test)]
mod tests {
    use super::Library;

    #[test]
    fn a_library_policy_denies_by_default_and_names_no_path() {
        let parse = |text: &str| Library::parse(text.as_bytes());
        assert_eq!(parse("{}"), Ok(Library::default()));
        assert_eq!(Library::default().settings(), "4194304 0 0 0 0 0 0");
        // The directories do not exist.
        let policy = parse(
            r#"{"random":true,"read_root":"/none/secret","modify_root":"m","file_limit":9,"http":["a.test:80"]}"#,
        )
        .unwrap();
        assert_eq!(policy.settings(), "9 0 1 0 1 0 1");
        assert!(!policy.records.is_empty());
        assert!(!format!("{policy:?}").contains("secret"));
        let unified = parse(r#"{"files":{"root":"r","allow":["create","read"]}}"#).unwrap();
        assert_eq!(unified.settings(), "4194304 1 0 0 1 1 0");
        for (text, message) in [
            (r#"{"env":["A"]}"#, "cannot use 'environment'"),
            (r#"{"timeout_ms":5}"#, "cannot use 'timeout_ms'"),
            (
                r#"{"files":{"root":"r","allow":["read"],"temp":"t"}}"#,
                "cannot use 'files.temp'",
            ),
            (r#"{"read_root":""}"#, "empty root"),
            (
                r#"{"files":{"root":"r","allow":["read","read"]}}"#,
                "duplicate file permission",
            ),
            (r#"{"http":["a.test"]}"#, "expected an HTTP host:port"),
            (r#"{"clocks":true}"#, "unknown field"),
        ] {
            let error = parse(text).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }
}
