//! ADRs 0335 and 0337. The linked direct module owns memory zero. Only the adapter
//! uses the canonical ABI, including its import return allocator.
use super::wasi_policy::Network;
use std::{fmt::Write, io, process::Command};
use wasmparser::{Parser, Payload};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

#[path = "wasip2/exit.rs"]
mod exit;
#[path = "wasip2/library.rs"]
pub mod library;

#[derive(Default)]
pub(super) struct Services {
    proxy: bool,
    http: bool,
    tcp: bool,
    streams: bool,
    bodies: bool,
    udp: bool,
    dns: bool,
    operation: Option<String>,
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
                        "shiki_incoming_stream" => {
                            services.proxy = true;
                            services.bodies = true;
                        }
                        // Io.* uses this ABI for both kinds of TcpStream.
                        // Only an HTTP constructor or handler can introduce a body.
                        s if s.starts_with("shiki_Http.body_") => (),
                        "shiki_body_cleanup" => services.bodies = true,
                        s if s.starts_with("shiki_Http.") => {
                            services.http = true;
                            services.bodies |= s.starts_with("shiki_Http.stream_");
                            services
                                .operation
                                .get_or_insert_with(|| s.trim_start_matches("shiki_").to_owned());
                        }
                        s if s.starts_with("shiki_Tcp.") => {
                            services.tcp = true;
                            services.streams |= s != "shiki_Tcp.exchange";
                            services
                                .operation
                                .get_or_insert_with(|| s.trim_start_matches("shiki_").to_owned());
                        }
                        s if s.starts_with("shiki_Udp.") => {
                            services.udp = true;
                            services
                                .operation
                                .get_or_insert_with(|| s.trim_start_matches("shiki_").to_owned());
                        }
                        "shiki_Dns.resolve" => {
                            services.dns = true;
                            services
                                .operation
                                .get_or_insert_with(|| "Dns.resolve".to_owned());
                        }
                        _ => (),
                    }
                }
                break;
            }
        }
        Ok(services)
    }

    pub(super) fn operation(&self) -> Option<&str> {
        self.operation.as_deref()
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
            source = exit::numeric(&source);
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
        http_client(&mut source);
        source.push_str(include_str!("wasip2/http.wat"));
        source.push_str(include_str!("wasip2/sockets.wat"));
        if self.bodies || self.streams {
            let limit = network.receive_limit.unwrap_or(65_536);
            writeln!(source, "(global $receive-limit i32 (i32.const {limit}))").unwrap();
            source.push_str(include_str!("wasip2/stream-io.wat"));
        }
        if self.bodies {
            body_table(&mut source, network);
            source.push_str(include_str!("wasip2/http-streams.wat"));
        }
        if self.streams {
            tcp_table(&mut source, network);
            source.push_str(include_str!("wasip2/tcp-streams.wat"));
        }
        // `shiki_io_step` and its neighbours serve every kind of operation.
        // Without the arms of the others, a component imports no more than
        // its own services need.
        for (kind, used) in [
            ("http", self.http),
            ("bodies", self.bodies),
            ("body", self.http || self.proxy),
            ("tcp", self.tcp),
            ("streams", self.streams),
            ("dns", self.dns),
            ("udp", self.udp),
        ] {
            if !used {
                source = source
                    .replace(&format!(";; Begin {kind}\n"), "(;\n")
                    .replace(&format!(";; End {kind}\n"), ";)\n");
            }
        }
        let mut cleanup = String::new();
        if self.bodies {
            cleanup.push_str("call $body-cleanup ");
        }
        if self.http {
            cleanup.push_str("call $http-cleanup ");
        }
        if self.streams {
            cleanup.push_str("call $tcp-cleanup ");
        }
        source = source.replace(";; Release command streams", &cleanup);
        if self.udp {
            cleanup.push_str("call $udp-cleanup");
        }
        source = source.replace(";; Release request-scoped sockets", &cleanup);
        // Adapters cannot have data segments. Materialize the validated
        // records in scratch. Only integer constants enter the WAT source.
        source.push_str(&library::records(&network.records));
        source.push(')');
        wat::parse_str(source).map_err(io::Error::other)
    }
}

/// The adapter cannot reference data segments or retain scratch memory.
/// Generate exact ASCII comparisons and the 32 integer rows of ADR 0459.
fn http_client(source: &mut String) {
    source.push_str(include_str!("wasip2/http-client.wat"));
    for (name, words, fold) in [
        (
            "allowed-method",
            "GET HEAD POST PUT PATCH DELETE OPTIONS",
            false,
        ),
        (
            "denied-field",
            "host content-length transfer-encoding connection proxy-connection upgrade keep-alive te trailer expect proxy-authorization proxy-authenticate http2-settings",
            true,
        ),
    ] {
        writeln!(
            source,
            "(func ${name} (param $p i32) (param $n i32) (result i32)"
        )
        .unwrap();
        for word in words.split_ascii_whitespace() {
            writeln!(
                source,
                "block local.get $n i32.const {} i32.ne br_if 0",
                word.len()
            )
            .unwrap();
            for (i, byte) in word.bytes().enumerate() {
                let lower = if fold { "call $ascii-lower" } else { "" };
                writeln!(
                    source,
                    "local.get $p i32.load8_u offset={i} {lower} i32.const {byte} i32.ne br_if 0"
                )
                .unwrap();
            }
            source.push_str("i32.const 1 return end\n");
        }
        source.push_str("i32.const 0)\n");
    }
    let mut save = String::from("(func $http-save (param $offset i32) (result i32)\n");
    let mut find = String::from(
        "(func $http-find (param $id i64) (param $close i32) (result i32)
        local.get $id i64.eqz if i32.const 0 return end\n",
    );
    let mut cleanup = String::from("(func $http-cleanup\n");
    for i in 0..32 {
        writeln!(
            source,
            "(global $id{i} (mut i64) (i64.const 0)) (global $grant{i} (mut i32) (i32.const 0))"
        )
        .unwrap();
        writeln!(
            save,
            "global.get $id{i} i64.eqz if
            global.get $http-generation global.set $id{i}
            local.get $offset global.set $grant{i} i32.const 1 return end"
        )
        .unwrap();
        writeln!(
            find,
            "global.get $id{i} local.get $id i64.eq if
            local.get $close if i64.const 0 global.set $id{i} i32.const 0 return end
            call $policy global.get $grant{i} i32.add return end"
        )
        .unwrap();
        writeln!(cleanup, "i64.const 0 global.set $id{i}").unwrap();
    }
    writeln!(
        source,
        "{save} i32.const 0)\n{find} i32.const 0)\n{cleanup})"
    )
    .unwrap();
}

/// wit-component adapters have neither private memory nor tables. Generate
/// fixed rows of scalar globals and copy one row to working globals for the
/// duration of a synchronous call. Nothing points into the guest's arena.
fn tcp_table(source: &mut String, network: &Network) {
    let connections = network.max_connections.unwrap_or(32);
    // Allow a bounded number of stalled closes without consuming the
    // application's live connection budget. See ADR 0458.
    let slots = connections + 8;
    let timeout = u64::from(network.timeout_ms.unwrap_or(10_000)) * 1_000_000;
    writeln!(
        source,
        "(global $capacity i32 (i32.const {slots}))
        (global $connections i32 (i32.const {connections}))
        (global $timeout i64 (i64.const {timeout}))"
    )
    .unwrap();
    scalar_table(
        source,
        "",
        slots,
        &[
            "key", "socket", "input", "output", "busy", "prefix", "length", "reader", "writer",
            "read-by", "write-by",
        ],
    );
}

fn body_table(source: &mut String, network: &Network) {
    writeln!(
        source,
        "
        (global $body-max i32 (i32.const {}))
        (global $body-idle-max i32 (i32.const {}))
        (global $body-head-ns i64 (i64.const {}))",
        network.stream_limit.unwrap_or(64 << 20),
        network.idle_timeout_ms.unwrap_or(30_000),
        u64::from(network.timeout_ms.unwrap_or(10_000)) * 1_000_000
    )
    .unwrap();
    scalar_table(
        source,
        "b-",
        32,
        &[
            "b-key",
            "b-mode",
            "b-limit",
            "b-count",
            "b-length",
            "b-idle",
            "b-by",
            "b-eof",
            "b-token",
            "b-output",
            "b-input",
            "b-outgoing",
            "b-incoming",
            "b-future",
            "b-response",
        ],
    );
}

fn scalar_table(source: &mut String, prefix: &str, slots: u32, fields: &[&str]) {
    let mut load = format!("(func ${prefix}load-slot (param $index i32)\n");
    let mut save = format!("(func ${prefix}save-slot (param $index i32)\n");
    for index in 0..slots {
        for code in [&mut load, &mut save] {
            writeln!(code, "local.get $index i32.const {index} i32.eq if").unwrap();
        }
        for &field in fields {
            let ty = if matches!(
                field,
                "key" | "read-by" | "write-by" | "b-key" | "b-by" | "b-eof"
            ) {
                "i64"
            } else {
                "i32"
            };
            let mut global = |name: &str| {
                writeln!(source, "(global ${name} (mut {ty}) ({ty}.const 0))").unwrap();
            };
            if index == 0 {
                global(field);
            }
            global(&format!("{field}-{index}"));
            writeln!(load, "global.get ${field}-{index} global.set ${field}").unwrap();
            writeln!(save, "global.get ${field} global.set ${field}-{index}").unwrap();
        }
        load.push_str("return end\n");
        save.push_str("return end\n");
    }
    for code in [load, save] {
        writeln!(source, "{code} unreachable)").unwrap();
    }
}

pub(super) fn encode(
    core: &[u8],
    run: bool,
    services: &Services,
    network: &Network,
) -> io::Result<Vec<u8>> {
    let mut resolve = Resolve::default();
    let mut wit = include_str!("wasip2/command.wit").to_owned();
    if run && !services.proxy {
        resolve.push_str("exit.wit", "package wasi:cli@0.2.12;\ninterface exit { exit-with-code: func(status-code: u8); }").map_err(io::Error::other)?;
        wit = wit.replace("import exit;", "import wasi:cli/exit@0.2.12;");
    }
    let package = resolve
        .push_str("command.wit", &wit)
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
