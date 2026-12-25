//! Only an explicit mirror command contacts a remote registry. The reviewed
//! publisher key comes from the caller, never from a manifest or the server.
use super::{ManifestWarning, Options, Result, bundle, error, valid_name};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use semver::Version;
use std::{path::Path, time::Duration};
use url::Url;

fn get(agent: &ureq::Agent, url: &Url, limit: usize, dest: &Path) -> Result<Vec<u8>> {
    let mut response = agent.get(url.as_str()).call().map_err(|e| error(dest, e))?;
    if response.status() != 200 {
        return Err(error(dest, "expected HTTP 200 without redirection"));
    }
    response
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec()
        .map_err(|e| error(dest, e))
}

pub fn mirror(
    base: &str,
    name: &str,
    version: &str,
    key: &str,
    opts: &Options,
) -> Result<Vec<ManifestWarning>> {
    let store = opts.registry()?;
    let invalid = |message| error(store, message);
    let base = Url::parse(base).map_err(|e| error(store, e))?;
    let loopback = matches!(base.host_str(), Some("127.0.0.1" | "[::1]"));
    if !(base.scheme() == "https" || (base.scheme() == "http" && loopback))
        || base.host().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
        || !base.path().ends_with('/')
    {
        return Err(invalid(
            "expected an HTTPS registry URL ending in / (HTTP only on loopback)",
        ));
    }
    if !valid_name(name)
        || !Version::parse(version).is_ok_and(|v| v.build.is_empty() && v.to_string() == version)
    {
        return Err(invalid("expected an exact registry name and version"));
    }
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(
            "expected a 32-byte Ed25519 public key in hexadecimal",
        ));
    }
    let mut raw = [0; 32];
    for (i, byte) in raw.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&key[2 * i..2 * i + 2], 16).unwrap();
    }
    let dir = store.join(name);
    let dest = dir.join(format!("{version}.json"));
    let url = base
        .join(&format!("{name}/{version}.json"))
        .map_err(|e| error(store, e))?;
    let sig_url = base
        .join(&format!("{name}/{version}.sig"))
        .map_err(|e| error(store, e))?;
    let agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(30)))
        .max_redirects(0)
        .build()
        .new_agent();
    let sig = get(&agent, &sig_url, 64, &dest)?;
    if sig.len() != 64 {
        return Err(error(&dest, "invalid Ed25519 signature length"));
    }
    let bytes = get(&agent, &url, bundle::LIMIT, &dest)?;
    let hash = bundle::digest(&bytes);
    let statement = format!("shiki-mirror-v1\n{base}\n{name}\n{version}\n{hash}\n");
    UnparsedPublicKey::new(&ED25519, raw)
        .verify(statement.as_bytes(), &sig)
        .map_err(|_| error(&dest, "invalid Ed25519 registry signature"))?;
    let bundle: bundle::Bundle = serde_json::from_slice(&bytes).map_err(|e| error(&dest, e))?;
    let (doc, warnings) = bundle::registry_manifest(&bundle.manifest, &dest)?;
    let pkg = &doc["package"];
    if pkg["name"].as_str() != Some(name)
        || pkg["version"].as_str() != Some(version)
        || bundle.encode(&dest)? != bytes
    {
        return Err(error(
            &dest,
            "invalid registry identity or noncanonical bundle",
        ));
    }
    bundle.effects(&dest)?;
    bundle::directory(store, true)?;
    bundle::directory(&dir, true)?;
    if dest.try_exists().map_err(|e| error(&dest, e))? {
        if bundle::read(&dest, bundle::LIMIT)? != bytes {
            return Err(error(&dest, "immutable registry version changed"));
        }
    } else {
        bundle::write(&dest, &bytes, false)?;
    }
    println!(
        "{}",
        serde_json::json!({"schemaVersion":1,"registry":base.as_str(),"name":name,
        "version":version,"sha256":hash,"ed25519":key,"signature":sig})
    );
    Ok(warnings)
}
