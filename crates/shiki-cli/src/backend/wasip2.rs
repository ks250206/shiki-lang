//! ADRs 0335 and 0337. The linked direct module owns memory zero. Only the adapter
//! uses the canonical ABI, including its import return allocator.
use super::wasi_policy::Network;
use std::{fmt::Write, io, process::Command};
use wasmparser::{Parser, Payload};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

#[derive(Default)]
pub(super) struct Services {
    proxy: bool,
    http: bool,
    tcp: bool,
    udp: bool,
    dns: bool,
}

impl Services {
    pub(super) fn inspect(core: &[u8]) -> io::Result<Self> {
        let mut services = Self::default();
        for part in Parser::new(0).parse_all(core) {
            if let Payload::ImportSection(section) = part.map_err(io::Error::other)? {
                for item in section.into_imports() {
                    let item = item.map_err(io::Error::other)?;
                    if item.module != "wasi_snapshot_preview1" {
                        continue;
                    }
                    match item.name {
                        "shiki_incoming" => services.proxy = true,
                        s if s.starts_with("shiki_Http.") => services.http = true,
                        s if s.starts_with("shiki_Tcp.") => services.tcp = true,
                        s if s.starts_with("shiki_Udp.") => services.udp = true,
                        "shiki_Dns.resolve" => services.dns = true,
                        _ => (),
                    }
                }
                break;
            }
        }
        Ok(services)
    }

    pub(super) fn world(&self) -> &'static str {
        if self.proxy { "proxy" } else { "command" }
    }

    pub(super) fn required(&self) -> bool {
        self.proxy || self.http || self.tcp || self.udp || self.dns
    }

    pub(super) fn configure(&self, cmd: &mut Command, network: &Network) {
        if self.http {
            cmd.args(["-S", "http"]);
        }
        if (self.tcp || self.udp || self.dns) && network.sockets {
            cmd.args(["-S", "inherit-network"]);
        }
        if self.dns && network.dns {
            cmd.args(["-S", "allow-ip-name-lookup"]);
        }
    }

    fn adapter(&self, run: bool, network: &Network) -> io::Result<Vec<u8>> {
        if !self.required() {
            return Ok(if run {
                include_bytes!(concat!(env!("OUT_DIR"), "/run.wasm")).to_vec()
            } else {
                include_bytes!(concat!(env!("OUT_DIR"), "/command.wasm")).to_vec()
            });
        }
        if self.proxy && run {
            return Err(io::Error::other(
                "HTTP handlers require shiki build --target wasip2 and wasmtime serve",
            ));
        }
        let mut source = include_str!("wasip2/adapter.wat")
            .trim_end()
            .strip_suffix(')')
            .unwrap()
            .replace(";; Network imports", include_str!("wasip2/imports.wat"));
        if self.proxy {
            // The component encoder validates imports against the WIT world
            // before pruning. Comment out the command-only WAT definitions
            // and supply the shared direct runtime's Preview 1 exports here.
            source = source
                .replace(";; Begin command", "(;")
                .replace(";; End command", ";)");
            source.push_str(
                r#"
                (export "wasi:http/incoming-handler@0.2.0#handle" (func $handle))
                (export "proc_exit" (func $proxy-exit))
                (export "fd_write" (func $stdio-write))
                (export "environ_sizes_get" (func $empty-env))
                (export "environ_get" (func $empty-env))
                "#,
            );
        } else if run {
            source = source.replace("(func $exit-status))", "(func $exit-code))");
        }
        source.push_str(include_str!("wasip2/network.wat"));
        // The adapter is shared with commands. Only shiki_incoming references
        // these constants, so wit-component drops them for command worlds.
        writeln!(
            source,
            "(global $proxy-random i32 (i32.const {})) (global $proxy-clock i32 (i32.const {}))",
            u8::from(network.proxy_random),
            u8::from(network.proxy_clock)
        )
        .unwrap();
        source.push_str(include_str!("wasip2/http.wat"));
        source.push_str(include_str!("wasip2/sockets.wat"));
        // `shiki_io_step` and its neighbours serve every kind of operation.
        // Without the arms of the others, a component imports no more than
        // its own services need.
        for (kind, used) in [
            ("http", self.http),
            ("body", self.http || self.proxy),
            ("tcp", self.tcp),
            ("dns", self.dns),
            ("udp", self.udp),
        ] {
            if !used {
                source = source
                    .replace(&format!(";; Begin {kind}\n"), "(;\n")
                    .replace(&format!(";; End {kind}\n"), ";)\n");
            }
        }
        if self.proxy && self.udp {
            source = source.replace(";; Release request-scoped sockets", "call $udp-cleanup");
        }
        // Adapters cannot have data segments. Materialize the validated
        // records in scratch. Only integer constants enter the WAT source.
        let records = &network.records;
        writeln!(
            source,
            "(func $policy (result i32) (local $p i32) i32.const {} call $space local.set $p",
            records.len() + 8
        )
        .unwrap();
        for (i, chunk) in records.as_chunks::<8>().0.iter().enumerate() {
            let word = i64::from_le_bytes(*chunk);
            writeln!(
                source,
                "local.get $p i64.const {word} i64.store offset={}",
                i * 8
            )
            .unwrap();
        }
        writeln!(
            source,
            "local.get $p i64.const 0 i64.store offset={} local.get $p))",
            records.len()
        )
        .unwrap();
        wat::parse_str(source).map_err(io::Error::other)
    }
}

pub(super) fn encode(
    core: &[u8],
    run: bool,
    services: &Services,
    network: &Network,
) -> io::Result<Vec<u8>> {
    let mut resolve = Resolve::default();
    let package = resolve
        .push_str("command.wit", include_str!("wasip2/command.wit"))
        .map_err(io::Error::other)?;
    let world = resolve
        .select_world(&[package], Some(services.world()))
        .map_err(io::Error::other)?;
    let mut adapter = services.adapter(run, network)?;
    embed_component_metadata(&mut adapter, &resolve, world, StringEncoding::UTF8)
        .map_err(io::Error::other)?;
    ComponentEncoder::default()
        .module(core)
        .and_then(|c| c.adapter("wasi_snapshot_preview1", &adapter))
        .and_then(|c| c.validate(true).encode())
        .map_err(|e| io::Error::other(format!("WASI component encoding failed: {e:#}")))
}
