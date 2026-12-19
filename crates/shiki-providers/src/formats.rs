use super::abi::{Output, text};
use serde_json::Value;

pub(super) fn run(op: &str, args: &[&[u8]]) -> Output {
    let [format, data] = args else { return None };
    let s = text(data)?;
    let format = text(format)?;
    let mut value: Value = match (op, format) {
        ("parse", "toml") => toml::from_str(s).ok()?,
        ("parse", "yaml") => serde_saphyr::from_str(s).ok()?,
        ("parse", "json") | ("serialize", _) => serde_json::from_str(s).ok()?,
        _ => return None,
    };
    value.sort_all_objects();
    match (op, format) {
        ("serialize", "toml") => Some(toml::to_string(&value).ok()?.into_bytes()),
        ("serialize", "yaml") => Some(serde_saphyr::to_string(&value).ok()?.into_bytes()),
        ("parse", _) | ("serialize", "json") => serde_json::to_vec(&value).ok(),
        _ => None,
    }
}
