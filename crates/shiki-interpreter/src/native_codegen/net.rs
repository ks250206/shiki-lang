//! Protocol, database and device operations of a standalone program (ADR 0349). Each
//! row fixes the operands and the result that `crates/shiki-rt/c/host_net.c`
//! converts. A program compiles only the rows it performs, so the linker can
//! drop every other entry point with its libraries.
use super::{abi, operand};
use crate::ir::{self, IrTy, core::Function};

/// Operands: `s` String, `i` Int, `b` Array[Int] of bytes, `d` either text
/// or bytes, `h` headers, `p` typed SQL parameters, `q` one such value per
/// statement, `P` Array[Int] of parameters, `Q` one per statement, `f` F64,
/// `l` Array[String], `v` Array of bytes, and a capital letter of `HANDLES`.
/// Operands after `?` are optional.
///
/// Results: `u` (), `i` Int, `b` Bool, `s` String, `o` Option[String], `y`
/// bytes, `O` Option of bytes, `l` Array[String], `g` (String, bytes), `G`
/// Option of it, `r` an HTTP response, `R` Option of an HTTP request, `z` and
/// `Z` the same with a TcpStream as the body, `t` Array[Row], `v` Array of bytes, `f` Array[F64], `m` Array of it, `n` (Int,
/// Int), `x` (String, Bool), `a` Option[(Int, String)], `e` Array[(Int,
/// String, Int, String)], `k` Array[(Int, F64)] or a handle.
///
/// The last column is the entry point of the host provider without its
/// `shiki_host_v2_` prefix.
pub const NET_HOST: &[(&str, &str, char, &str)] = &[
    ("Dns.resolve", "si", 'l', "dns_resolve"),
    ("Tcp.exchange", "ss", 's', "tcp_exchange"),
    ("Tcp.connect", "s", 'T', "tcp_connect"),
    ("Tcp.connect_tls", "ss", 'T', "tcp_connect_tls"),
    ("Tcp.read", "Ti", 'y', "tcp_read"),
    ("Tcp.recv", "T?i", 'O', "tcp_recv"),
    ("Tcp.recv_binary", "T?i", 'O', "tcp_recv"),
    ("Tcp.recv_text", "T?i", 'o', "tcp_recv_text"),
    ("Tcp.send", "Td", 'u', "tcp_send"),
    ("Tcp.write", "Tb", 'u', "tcp_send"),
    ("Tcp.send_binary", "Tb", 'u', "tcp_send"),
    ("Tcp.send_text", "Ts", 'u', "tcp_send"),
    ("Tcp.chunks", "Ti", 'C', "tcp_chunks"),
    ("Tcp.next", "C", 'O', "tcp_next"),
    ("Tcp.close", "T", 'u', "tcp_close"),
    ("Tcp.listen", "s", 'L', "tcp_listen"),
    ("Tcp.accept", "L", 'T', "tcp_accept"),
    ("Tcp.local_address", "L", 's', "tcp_address"),
    ("Tcp.read_exact", "Ti", 'y', "tcp_read_exact"),
    ("Udp.bind", "s", 'U', "udp_bind"),
    ("Udp.send_to", "Usd", 'u', "udp_send"),
    ("Udp.recv_from", "U?i", 'g', "udp_receive"),
    ("Udp.local_address", "U", 's', "udp_address"),
    ("Udp.close", "U", 'u', "udp_close"),
    // Their address may name an HTTPS host (ADR 0472), so they share the entry
    // points of `Https`, which tell them by their number of arguments.
    ("Http.get", "ss", 's', "https_get"),
    ("Http.request", "ssshb", 'r', "https_request"),
    ("Http.connect", "s", 'K', "https_connect"),
    ("Http.send", "Ksshb", 'r', "http_send"),
    ("Http.protocol", "K", 's', "http_protocol"),
    ("Http.disconnect", "K", 'u', "http_disconnect"),
    ("Http.listen", "s", 'V', "http_listen"),
    ("Http.accept", "V", 'R', "http_accept"),
    ("Http.respond", "Xihb", 'u', "http_respond"),
    ("Http.close", "V", 'u', "http_close"),
    ("Http.shutdown", "V", 'u', "http_shutdown"),
    ("Http.drain", "Vi", 'b', "http_drain"),
    ("Http.worker_limit", "V", 'i', "http_worker_limit"),
    // Internal: the event that ends `Http.while_open`.
    ("Http.scope", "V", 'i', "http_scope"),
    // Streamed bodies (ADR 0383). The two numbers are the size limit and the
    // idle timeout.
    ("Http.stream_send", "Ksshbii", 'z', "http_stream_send"),
    ("Http.stream_start", "Ksshii", 'T', "http_stream_start"),
    ("Http.stream_finish", "T", 'z', "http_stream_finish"),
    ("Http.stream_listen", "sii", 'V', "http_stream_listen"),
    ("Http.stream_accept", "V", 'Z', "http_stream_accept"),
    ("Http.stream_respond", "Xihii", 'T', "http_stream_respond"),
    ("Http.stream_end", "Xi", 'u', "http_stream_end"),
    ("Http.stream_abort", "T", 'u', "http_stream_abort"),
    ("Https.stream_listen", "sii", 'V', "https_stream_listen"),
    // HTTP server extensions (ADR 0392).
    ("Http.remote_addr", "X", 's', "http_remote_addr"),
    (
        "Http.configure_server",
        "Viiii",
        'u',
        "http_configure_server",
    ),
    ("Http.listen_with", "siiii", 'V', "http_listen_with"),
    ("Https.listen_with", "siiii", 'V', "https_listen_with"),
    (
        "Http.upgrade_websocket",
        "Xh",
        'W',
        "http_upgrade_websocket",
    ),
    ("Https.get", "sss", 's', "https_get"),
    ("Https.request", "sssshb", 'r', "https_request"),
    ("Https.connect", "ss", 'K', "https_connect"),
    ("Https.listen", "s", 'V', "https_listen"),
    ("WebSocket.exchange", "sss", 's', "websocket_exchange"),
    ("WebSocket.connect", "ss", 'W', "websocket_connect"),
    ("WebSocket.connect_tls", "sss", 'W', "websocket_connect_tls"),
    ("WebSocket.accept", "ss", 'W', "websocket_accept"),
    ("WebSocket.accept_tls", "ss", 'W', "websocket_accept_tls"),
    ("WebSocket.send", "Wd", 'u', "websocket_send_text"),
    ("WebSocket.send_text", "Ws", 'u', "websocket_send_text"),
    ("WebSocket.send_binary", "Wb", 'u', "websocket_send_binary"),
    ("WebSocket.recv", "W", 'G', "websocket_recv"),
    ("WebSocket.recv_text", "W", 'o', "websocket_recv_text"),
    ("WebSocket.recv_binary", "W", 'O', "websocket_recv_binary"),
    ("WebSocket.messages", "W", 'M', "websocket_messages"),
    ("WebSocket.next", "M", 'G', "websocket_next"),
    ("WebSocket.close", "W", 'u', "websocket_close"),
    ("Sql.query_int", "sP", 'i', "sql_query_int"),
    ("Sql.query", "sP", 't', "sql_query"),
    ("Sql.query_params", "sp", 't', "sql_query_params"),
    ("Sql.transaction", "sQ", 't', "sql_transaction"),
    (
        "Sql.transaction_params",
        "sq",
        't',
        "sql_transaction_params",
    ),
    ("Db.query", "ssp", 't', "db_query"),
    ("Db.execute", "ssp", 'i', "db_execute"),
    ("Db.begin", "s", 'D', "db_begin"),
    ("Db.query_in", "Dsp", 't', "db_query_in"),
    ("Db.execute_in", "Dsp", 'i', "db_execute_in"),
    ("Db.commit", "D", 'u', "db_commit"),
    ("Db.rollback", "D", 'u', "db_rollback"),
    ("Http2.connect", "ss", 'K', "http2_connect"),
    ("Http3.request", "sssshb", 'r', "http3_request"),
    ("EventStore.append", "sis", 'n', "event_append"),
    ("EventStore.read", "sii", 'e', "event_read"),
    ("EventStore.subscribe", "ii", 'e', "event_subscribe"),
    ("EventStore.save", "sis", 'u', "event_save"),
    ("EventStore.load", "s", 'a', "event_load"),
    ("EventStore.put", "sss", 'u', "event_put"),
    ("EventStore.get", "ss", 'o', "event_get"),
    ("EventStore.remove", "ss", 'b', "event_remove"),
    ("EventStore.keys", "ssi", 'l', "event_keys"),
    ("Smtp.send", "sssls", 's', "smtp_send"),
    ("Serial.open", "sii", 'S', "serial_open"),
    ("Serial.open_with", "siisii", 'S', "serial_open_with"),
    ("Serial.read", "Si", 'y', "serial_read"),
    ("Serial.write", "Sb", 'u', "serial_write"),
    ("Serial.close", "S", 'u', "serial_close"),
    // Internal: a typed call runs in a generated codec, which passes and
    // receives JSON (compiler/native_formats.shiki).
    ("Rpc.int_json", "ssss", 'i', "rpc_call_int"),
    ("Rpc.array_json", "ssss", 's', "rpc_call"),
    ("Rpc.value_json", "ssss", 's', "rpc_call_json"),
    ("WebRtc.loopback", "ssl", 'l', "webrtc_loopback"),
    ("WebRtc.loopback_bytes", "ssv", 'v', "webrtc_loopback_bytes"),
    ("Ai.generate_int", "s", 'i', "ai_generate_int"),
    ("Ai.generate_json", "ss", 's', "ai_generate"),
    ("Ai.chat_json", "shsvfils", 's', "ai_chat"),
    ("Ai.tool_json", "sssl", 'x', "ai_tool"),
    ("Ai.embed", "s", 'f', "ai_embed"),
    ("Ai.embed_batch", "l", 'm', "ai_embed_batch"),
    ("Ai.rerank", "sl", 'k', "ai_rerank"),
    ("Ai.stream", "s", 'A', "ai_stream"),
    ("Ai.next", "A", 'o', "ai_next"),
    ("Ai.cancel", "A", 'u', "ai_cancel"),
];

/// What `Http.while_open` lowers to, and the entry point it needs.
const UNTIL: &str = "Task.until";
const SCOPE: &str = "Http.scope";

const HANDLES: &[(char, &str)] = &[
    ('T', "TcpStream"),
    ('C', "TcpChunks"),
    ('U', "UdpSocket"),
    ('K', "HttpClient"),
    ('V', "HttpServer"),
    ('X', "HttpExchange"),
    ('W', "WebSocket"),
    ('M', "WebSocketMessages"),
    ('D', "DbTransaction"),
    ('S', "SerialPort"),
    ('A', "AiStream"),
    ('L', "TcpListener"),
];

/// `Io` on a TCP stream. The same names also take files and buffers, whose
/// calls stay in `host_ops.c`.
const STREAM: &[(&str, &str, char, &str)] = &[
    ("Io.read", "Ti", 'O', "io_read"),
    ("Io.read_line", "T", 'o', "io_scan"),
    ("Io.read_until", "Tii", 'O', "io_scan"),
    ("Io.write", "Td", 'u', "tcp_send"),
    ("Io.flush", "T", 'u', "io_flush"),
    ("Io.close", "T", 'u', "tcp_close"),
];

fn find(name: &str) -> Option<&'static (&'static str, &'static str, char, &'static str)> {
    NET_HOST.iter().find(|row| row.0 == name)
}

pub fn contains(name: &str) -> bool {
    find(name).is_some()
}

/// Whether an operation runs on the I/O runtime. The others finish on the
/// thread of their caller, without an executor.
fn waits(name: &str) -> bool {
    let direct = ["Sql.", "Db.", "EventStore.", "Serial."];
    !direct.iter().any(|module| name.starts_with(module))
}

pub(super) fn network(core: &Core) -> bool {
    // Task.until implicitly links Http.scope, just as in defines below.
    super::performs(core, |name| name == UNTIL || contains(name) && waits(name))
}

/// The definitions that select a program's part of `host_net.c`, or None for
/// one that links no host provider. The flag tells whether it
/// needs the task executor.
pub fn defines(core: &Core) -> Option<(String, bool)> {
    let mut names = std::collections::BTreeSet::new();
    super::performs(core, |name| {
        names.insert(name.to_owned());
        false
    });
    let mut rows = NET_HOST
        .iter()
        .filter(|row| names.contains(row.0) || row.0 == SCOPE && names.contains(UNTIL))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return None;
    }
    let any = |wanted: &dyn Fn(&str) -> bool| rows.iter().any(|row| wanted(row.0));
    let network = network(core);
    // Each part of the policy is read by the module that enforces it. A part
    // may need one that a name of its operations does not show.
    let tls = |n: &str| {
        ["Https.", "Http2.", "Http3."]
            .iter()
            .any(|module| n.starts_with(module))
            || n.ends_with("_tls")
            || [
                "Http.get",
                "Http.request",
                "Http.connect",
                "Ai.generate_int",
                "Ai.generate_json",
                "Ai.chat_json",
            ]
            .contains(&n)
    };
    let mut policies = vec![("net", network), ("tls", any(&tls))];
    policies.extend(
        [
            ("sql", "Sql."),
            ("db", "Db."),
            ("http3", "Http3."),
            ("event", "EventStore."),
            ("smtp", "Smtp."),
            ("serial", "Serial."),
            ("webrtc", "WebRtc."),
            ("ai", "Ai."),
        ]
        .map(|(policy, module)| (policy, any(&|n| n.starts_with(module)))),
    );
    if any(&|n| n.starts_with("Tcp.") || n.contains(".stream_")) {
        // A wrapped stream reads, writes and flushes the one inside it.
        let wrapped = super::uses_streams(core);
        rows.extend(STREAM.iter().filter(|row| {
            names.contains(row.0) || wrapped && ["Io.read", "Io.write", "Io.flush"].contains(&row.0)
        }));
    }
    let mut out = String::from("#define SHIKI_NET 1\n");
    if network {
        out.push_str("#define SHIKI_NETWORK 1\n");
    }
    if names.contains(UNTIL) {
        out.push_str("#define SHIKI_NET_UNTIL 1\n");
    }
    // Lists and tuples that only some operations take or return.
    if rows.iter().any(|row| {
        row.1.contains(['f', 'l', 'v']) || ['a', 'e', 'f', 'k', 'm', 'n', 'v', 'x'].contains(&row.2)
    }) {
        out.push_str("#define SHIKI_NET_LISTS 1\n");
    }
    out.push_str("#define SHIKI_NET_POLICIES");
    for (name, _) in policies.iter().filter(|p| p.1) {
        out.push_str(&format!(" shiki_host_v2_{name}_policy,"));
    }
    out.push_str("\n#define SHIKI_NET_TABLE");
    let mut row = |name: &str, args: &str, result: char, entry: &str| {
        let waits = i32::from(waits(name));
        out.push_str(&format!(
            " {{\"{name}\", \"{args}\", '{result}', {waits}, shiki_host_v2_{entry}}},"
        ));
    };
    for &&(name, args, result, entry) in &rows {
        if name == "WebSocket.send" {
            // The kind of the message follows from the type of the value.
            row(name, "Ws", result, entry);
            row(name, "Wb", result, "websocket_send_binary");
        } else if name == "Tcp.close" && names.contains("Tcp.listen") {
            // Only a program that listens has a listener to close.
            row(name, args, result, entry);
            row(name, "L", result, "tcp_unlisten");
        } else {
            row(name, args, result, entry);
        }
    }
    out.push('\n');
    Some((out, network))
}

type Core = ir::Program<Function>;

fn is_array(t: &IrTy, valid: &dyn Fn(&IrTy) -> bool) -> bool {
    matches!(t, IrTy::Array(item) if valid(item))
}

fn is_bytes(t: &IrTy) -> bool {
    is_array(t, &|t| *t == IrTy::Int)
}

fn is_reals(t: &IrTy) -> bool {
    is_array(t, &|t| *t == IrTy::F64)
}

pub(super) fn is_server(core: &Core, t: &IrTy) -> bool {
    is_handle(core, t, 'V')
}

fn is_handle(core: &Core, t: &IrTy, letter: char) -> bool {
    let Some((_, name)) = HANDLES.iter().find(|h| h.0 == letter) else {
        return false;
    };
    let IrTy::Adt(id, args) = t else {
        return false;
    };
    let adt = &core.adts[id.0];
    args.is_empty()
        && adt.item.name.strip_prefix("@host::") == Some(name)
        && matches!(&adt.shape, ir::Shape::Record(fs)
            if matches!(fs.as_slice(), [f] if f.item.name == "handle" && f.ty == IrTy::Int))
}

/// The element types of a tuple.
fn tuple<'a>(core: &Core, t: &'a IrTy) -> Option<&'a [IrTy]> {
    match t {
        IrTy::Adt(id, args) if core.adts[id.0].item.name == shiki_syntax::TUPLE => Some(args),
        _ => None,
    }
}

fn option<'a>(core: &Core, t: &'a IrTy) -> Option<&'a IrTy> {
    match t {
        IrTy::Adt(id, args) if abi::is_builtin_option_adt(&core.adts[id.0]) => args.first(),
        _ => None,
    }
}

fn is_headers(core: &Core, t: &IrTy) -> bool {
    matches!(t, IrTy::Array(pair)
        if tuple(core, pair) == Some(&[IrTy::String, IrTy::String]))
}

fn is_message(core: &Core, t: &IrTy) -> bool {
    matches!(tuple(core, t), Some([IrTy::String, body]) if is_bytes(body))
}

/// `std.time.Timestamp`, a record of one Int.
fn is_timestamp(core: &Core, t: &IrTy) -> bool {
    let IrTy::Adt(id, args) = t else {
        return false;
    };
    let adt = &core.adts[id.0];
    let name = adt.item.name.trim_start_matches('@');
    args.is_empty()
        && matches!(
            name.rsplit_once("::")
                .or_else(|| name.rsplit_once('@'))
                .or_else(|| name.rsplit_once('.')),
            Some(("std::time" | "std.time", "Timestamp"))
        )
        && matches!(&adt.shape, ir::Shape::Record(fs)
            if matches!(fs.as_slice(), [f] if f.item.name == "millis" && f.ty == IrTy::Int))
}

/// The type letter of a field or parameter (`ShikiHostV2Begin` of
/// `shiki_host_net.h`).
fn scalar(core: &Core, t: &IrTy) -> Option<char> {
    Some(match t {
        IrTy::Int => 'i',
        IrTy::F64 => 'f',
        IrTy::Bool => 'b',
        IrTy::String => 's',
        IrTy::Char => 'c',
        t if is_bytes(t) => 'y',
        t if is_timestamp(core, t) => 't',
        _ => return None,
    })
}

fn is_parameter(core: &Core, t: &IrTy, time: bool) -> bool {
    matches!(scalar(core, option(core, t).unwrap_or(t)), Some(c) if c != 'c' && (time || c != 't'))
}

/// `()`, one value or a tuple of them.
fn is_parameters(core: &Core, t: &IrTy, time: bool) -> bool {
    *t == IrTy::Unit
        || match tuple(core, t) {
            Some(items) => items.iter().all(|t| is_parameter(core, t, time)),
            None => is_parameter(core, t, time),
        }
}

fn accepts(core: &Core, letter: char, t: &IrTy, time: bool) -> bool {
    match letter {
        's' => *t == IrTy::String,
        'i' => *t == IrTy::Int,
        'f' => *t == IrTy::F64,
        'l' => is_array(t, &|t| *t == IrTy::String),
        'v' => is_array(t, &is_bytes),
        'b' | 'P' => is_bytes(t),
        'd' => *t == IrTy::String || is_bytes(t),
        'h' => is_headers(core, t),
        'Q' => is_array(t, &is_bytes),
        'p' => is_parameters(core, t, time),
        // The number of statements belongs to the policy: a tuple holds one
        // parameter list each, or is the list of the only statement.
        'q' => match tuple(core, t) {
            Some(items) => items.iter().all(|t| is_parameters(core, t, time)),
            None => is_parameters(core, t, time),
        },
        letter => is_handle(core, t, letter),
    }
}

/// The row type of `Array[Row]` with the letters of its fields.
fn row<'a>(core: &'a Core, t: &IrTy, time: bool) -> Option<(&'a ir::Adt, Vec<(bool, char)>)> {
    let IrTy::Array(item) = t else { return None };
    let IrTy::Adt(id, args) = &**item else {
        return None;
    };
    let adt = &core.adts[id.0];
    let ir::Shape::Record(fields) = &adt.shape else {
        return None;
    };
    if !args.is_empty() || adt.item.name == shiki_syntax::TUPLE {
        return None;
    }
    let letters = fields
        .iter()
        .map(|f| {
            let inner = option(core, &f.ty);
            let letter = scalar(core, inner.unwrap_or(&f.ty))?;
            (time || letter != 't').then_some((inner.is_some(), letter))
        })
        .collect::<Option<Vec<_>>>()?;
    Some((adt, letters))
}

/// Check the operands and the result of an operation before a runtime helper
/// reads or materializes a slot of these types.
pub(super) fn signature(
    core: &Core,
    f: &Function,
    name: &str,
    args: &[ir::ValueId],
    ty: &IrTy,
) -> bool {
    let Some((_, params, result, _)) = find(name) else {
        return false;
    };
    let time = name.starts_with("Db.");
    let required = params.split('?').next().unwrap_or_default().len();
    let letters = params.chars().filter(|&c| c != '?').collect::<Vec<_>>();
    if !(required..=letters.len()).contains(&args.len())
        || !letters.iter().zip(0..args.len()).all(|(&letter, i)| {
            operand(f, args, i).is_some_and(|t| {
                accepts(core, letter, t, time) || name == "Tcp.close" && is_handle(core, t, 'L')
            })
        })
    {
        return false;
    }
    let IrTy::Adt(id, types) = ty else {
        return false;
    };
    let [ok, IrTy::String] = types.as_slice() else {
        return false;
    };
    let is_tuple = |t: &IrTy, items: &[IrTy]| tuple(core, t) == Some(items);
    let some = |valid: &dyn Fn(&IrTy) -> bool| option(core, ok).is_some_and(valid);
    // `z` and `Z` stream the body that `r` and `R` hold.
    let is_body = |t: &IrTy| match result {
        'z' | 'Z' => is_handle(core, t, 'T'),
        _ => is_bytes(t),
    };
    abi::is_builtin_result_adt(&core.adts[id.0])
        && match result {
            'u' => *ok == IrTy::Unit,
            'i' => *ok == IrTy::Int,
            'b' => *ok == IrTy::Bool,
            's' => *ok == IrTy::String,
            'y' => is_bytes(ok),
            'l' => is_array(ok, &|t| *t == IrTy::String),
            'v' => is_array(ok, &is_bytes),
            'f' => is_reals(ok),
            'm' => is_array(ok, &is_reals),
            'n' => is_tuple(ok, &[IrTy::Int, IrTy::Int]),
            'x' => is_tuple(ok, &[IrTy::String, IrTy::Bool]),
            'a' => some(&|t| is_tuple(t, &[IrTy::Int, IrTy::String])),
            'k' => is_array(ok, &|t| is_tuple(t, &[IrTy::Int, IrTy::F64])),
            'e' => is_array(ok, &|t| {
                is_tuple(t, &[IrTy::Int, IrTy::String, IrTy::Int, IrTy::String])
            }),
            'o' => some(&|t| *t == IrTy::String),
            'O' => some(&is_bytes),
            'g' => is_message(core, ok),
            'G' => some(&|t| is_message(core, t)),
            'r' | 'z' => matches!(tuple(core, ok), Some([IrTy::Int, headers, body])
                if is_headers(core, headers) && is_body(body)),
            'R' | 'Z' => some(&|t| {
                matches!(tuple(core, t),
                    Some([exchange, IrTy::String, IrTy::String, headers, body])
                        if is_handle(core, exchange, 'X')
                            && is_headers(core, headers)
                            && is_body(body))
            }),
            't' => row(core, ok, time).is_some(),
            &letter => is_handle(core, ok, letter),
        }
}

/// The site data of an operation: its name and, for one that answers rows,
/// the schema of `shiki_host_net.h`, the descriptor of the row record and
/// that of a Timestamp.
pub(super) fn site_data(
    core: &Core,
    name: &str,
    ty: &IrTy,
    descriptor: impl Fn(&ir::Adt) -> Vec<u8>,
) -> Vec<u8> {
    let mut data = name.as_bytes().to_vec();
    if !matches!(find(name), Some((_, _, 't', _))) {
        return data;
    }
    let IrTy::Adt(_, types) = ty else { return data };
    let Some((adt, letters)) = row(core, &types[0], true) else {
        return data;
    };
    let ir::Shape::Record(fields) = &adt.shape else {
        return data;
    };
    let record = descriptor(adt);
    let end = record.iter().position(|&b| b == 0).unwrap_or(record.len());
    data.push(0);
    data.extend(&record[..end]);
    for (field, (nullable, letter)) in fields.iter().zip(letters) {
        data.push(b'\n');
        if nullable {
            data.push(b'?');
        }
        data.push(letter as u8);
        data.extend(field.item.name.as_bytes());
    }
    // Two NULs end a descriptor, as in other site data.
    data.push(0);
    data.extend(record);
    data.push(0);
    data.extend(b"Timestamp\x000\0millis\0");
    data
}
