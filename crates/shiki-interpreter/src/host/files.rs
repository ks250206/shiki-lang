//! Open roots relative to the trusted policy. Guest paths are resolved by
//! cap-std from those directory handles, including during symlink traversal.
use super::{Error, Literal, Result, Span, Value, int, string, text};
use crate::standard;
use cap_std::fs::{Dir, OpenOptions};
use std::{
    io::{Read, Write},
    path::{Component, Path},
};

const TEXT_LIMIT: usize = 4 * 1024 * 1024;
const ENTRIES: usize = 16384;

#[derive(Default)]
pub(super) struct Files {
    read: Option<Dir>,
    create: Option<Dir>,
    modify: Option<Dir>,
}

pub(super) fn read_text(source: impl Read) -> Result<String> {
    let mut result = String::new();
    source
        .take(TEXT_LIMIT as u64 + 1)
        .read_to_string(&mut result)?;
    if result.len() > TEXT_LIMIT {
        return Err("text exceeds 4 MiB".into());
    }
    Ok(result)
}

pub(super) fn strings(values: Vec<String>) -> Result<Value> {
    Value::array(values.into_iter().map(string).collect(), Span::default())
        .map_err(|d| d.message.into())
}

impl Files {
    pub(super) fn open(
        base: &Path,
        read: Option<&Path>,
        create: Option<&Path>,
        modify: Option<&Path>,
    ) -> Result<Self> {
        let open =
            |path: &Path| Dir::open_ambient_dir(base.join(path), cap_std::ambient_authority());
        Ok(Self {
            read: read.map(open).transpose()?,
            create: create.map(open).transpose()?,
            modify: modify.map(open).transpose()?,
        })
    }

    pub(super) fn call(&self, name: &str, args: &[Value]) -> Result<Value> {
        let dir = match name {
            "Fs.read_text" | "Fs.read_bytes" | "Fs.list" | "Fs.exists" | "Fs.metadata" => {
                &self.read
            }
            "Fs.remove" | "Fs.rename" | "Fs.append_text" => &self.modify,
            "Fs.create_dir" | "Fs.write_text" | "Fs.write_bytes" => &self.create,
            _ => unreachable!(),
        }
        .as_ref()
        .ok_or_else(|| -> Error { format!("permission denied: {name}").into() })?;
        let path = relative(text(&args[0]))?;
        match name {
            "Fs.exists" => {
                let found = match dir.symlink_metadata(path) {
                    Ok(_) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    Err(e) => return Err(e.into()),
                };
                return Ok(Value::Lit(Literal::Bool(found)));
            }
            "Fs.metadata" => {
                let meta = dir.symlink_metadata(path)?;
                let kind = if meta.is_file() {
                    "file"
                } else if meta.is_dir() {
                    "directory"
                } else if meta.file_type().is_symlink() {
                    "symlink"
                } else {
                    "other"
                };
                let modified = meta.modified()?.into_std();
                let millis = match modified.duration_since(std::time::UNIX_EPOCH) {
                    Ok(d) => i64::try_from(d.as_millis())?,
                    Err(e) => -i64::try_from(e.duration().as_millis())?,
                };
                return Value::record(
                    crate::types::FILE_METADATA,
                    [
                        ("kind".into(), string(kind.into())),
                        ("size".into(), int(meta.len().try_into()?)),
                        ("modified_ms".into(), int(millis)),
                    ]
                    .into(),
                    Span::default(),
                )
                .map_err(|e| e.message.into());
            }
            "Fs.remove" | "Fs.rename" | "Fs.append_text" => {
                if path.file_name().is_none() {
                    return Err("cannot modify the granted root".into());
                }
                let meta = dir.symlink_metadata(path)?;
                if !meta.is_dir() && !meta.is_file() {
                    return Err("expected a regular file or directory".into());
                }
                match name {
                    "Fs.rename" => {
                        let destination = relative(text(&args[1]))?;
                        if destination.file_name().is_none() {
                            return Err("cannot modify the granted root".into());
                        }
                        dir.rename(path, dir, destination)?;
                    }
                    "Fs.remove" if meta.is_dir() => dir.remove_dir(path)?,
                    "Fs.remove" => dir.remove_file(path)?,
                    _ => {
                        if !meta.is_file() {
                            return Err("expected a regular file".into());
                        }
                        let contents = text(&args[1]);
                        let mut file = dir.open_with(path, OpenOptions::new().append(true))?;
                        let stat = file.metadata()?;
                        if !stat.is_file() {
                            return Err("expected a regular file".into());
                        }
                        if stat.len().saturating_add(contents.len() as u64) > TEXT_LIMIT as u64 {
                            return Err("text exceeds 4 MiB".into());
                        }
                        file.write_all(contents.as_bytes())?;
                        file.flush()?;
                    }
                }
            }
            "Fs.read_text" | "Fs.read_bytes" => {
                if !dir.symlink_metadata(path)?.is_file() {
                    return Err("expected a regular file".into());
                }
                let file = dir.open(path)?;
                if !file.metadata()?.is_file() {
                    return Err("expected a regular file".into());
                }
                if name == "Fs.read_bytes" {
                    let mut bytes = Vec::new();
                    file.take(standard::BYTE_LIMIT as u64 + 1)
                        .read_to_end(&mut bytes)?;
                    return standard::array(bytes).map_err(Into::into);
                }
                return read_text(file).map(string);
            }
            "Fs.write_bytes" => {
                let contents = standard::bytes(&args[1])?;
                let mut file =
                    dir.open_with(path, OpenOptions::new().write(true).create_new(true))?;
                file.write_all(&contents)?;
                file.flush()?;
            }
            "Fs.write_text" => {
                let contents = text(&args[1]);
                if contents.len() > TEXT_LIMIT {
                    return Err("text exceeds 4 MiB".into());
                }
                let mut file =
                    dir.open_with(path, OpenOptions::new().write(true).create_new(true))?;
                file.write_all(contents.as_bytes())?;
                file.flush()?;
            }
            "Fs.create_dir" => dir.create_dir(path)?,
            "Fs.list" => {
                let mut entries = Vec::new();
                for entry in dir.read_dir(path)? {
                    if entries.len() >= ENTRIES {
                        return Err("directory exceeds 16384 entries".into());
                    }
                    entries.push(
                        entry?
                            .file_name()
                            .into_string()
                            .map_err(|_| "file name is not UTF-8")?,
                    );
                }
                entries.sort();
                return strings(entries);
            }
            _ => unreachable!(),
        }
        Ok(Value::Lit(Literal::Unit))
    }
}

fn relative(raw: &str) -> Result<&Path> {
    let path = Path::new(raw);
    if raw.is_empty()
        || raw.contains(['\\', ':', '\0'])
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err("expected a relative path inside the granted directory".into());
    }
    Ok(path)
}
