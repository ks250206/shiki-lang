//! Drive the Tier 2 entry points as the C adapter does: `Http2`, `Http3`,
//! `EventStore`, `Smtp`, `Serial`, `Rpc`, `WebRtc` and `Ai`. The policies are
//! one per process, so every test shares them.
#![cfg(feature = "default")]
// `Op` is opaque to the caller, as it is to C.
#![allow(improper_ctypes)]
#[macro_use]
mod ffi;
use ffi::*;
use shiki_host_providers::op::{Arg, Cell, Op, ReplyView, Text};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Mutex, MutexGuard, OnceLock,
        atomic::{AtomicU32, Ordering::SeqCst},
    },
    time::Duration,
};

type Policy = unsafe extern "C" fn(Text, Text, *mut Text) -> u32;
unsafe extern "C" {
    fn shiki_host_v2_net_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_tls_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_http3_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_event_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_smtp_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_serial_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_webrtc_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_ai_policy(json: Text, base: Text, error: *mut Text) -> u32;
}
const POLICIES: [Policy; 8] = [
    shiki_host_v2_net_policy,
    shiki_host_v2_tls_policy,
    shiki_host_v2_http3_policy,
    shiki_host_v2_event_policy,
    shiki_host_v2_smtp_policy,
    shiki_host_v2_serial_policy,
    shiki_host_v2_webrtc_policy,
    shiki_host_v2_ai_policy,
];
begins!(
    shiki_host_v2_http2_connect,
    shiki_host_v2_http3_request,
    shiki_host_v2_event_append,
    shiki_host_v2_event_read,
    shiki_host_v2_event_subscribe,
    shiki_host_v2_event_save,
    shiki_host_v2_event_load,
    shiki_host_v2_event_put,
    shiki_host_v2_event_get,
    shiki_host_v2_event_remove,
    shiki_host_v2_event_keys,
    shiki_host_v2_smtp_send,
    shiki_host_v2_serial_open,
    shiki_host_v2_serial_open_with,
    shiki_host_v2_serial_read,
    shiki_host_v2_serial_write,
    shiki_host_v2_serial_close,
    shiki_host_v2_rpc_call_int,
    shiki_host_v2_rpc_call,
    shiki_host_v2_rpc_call_json,
    shiki_host_v2_webrtc_loopback,
    shiki_host_v2_webrtc_loopback_bytes,
    shiki_host_v2_ai_generate_int,
    shiki_host_v2_ai_generate,
    shiki_host_v2_ai_chat,
    shiki_host_v2_ai_tool,
    shiki_host_v2_ai_embed,
    shiki_host_v2_ai_embed_batch,
    shiki_host_v2_ai_rerank,
    shiki_host_v2_ai_stream,
    shiki_host_v2_ai_next,
    shiki_host_v2_ai_cancel
);

/// The granted peer, a directory and a pair of UDP addresses.
struct World {
    peer: TcpListener,
    address: String,
    dir: PathBuf,
    pair: [String; 2],
}

fn world() -> (MutexGuard<'static, ()>, &'static World) {
    static TURN: Mutex<()> = Mutex::new(());
    static WORLD: OnceLock<World> = OnceLock::new();
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let world = WORLD.get_or_init(|| {
        let peer = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = peer.local_addr().unwrap().to_string();
        let pair = [(); 2].map(|()| UdpSocket::bind("127.0.0.1:0").unwrap());
        let pair = pair.map(|s| s.local_addr().unwrap().to_string());
        let dir = std::env::temp_dir().join(format!("shiki-protocols-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let service = format!(r#"{{"address":"{address}","model":"m"}}"#);
        let json = format!(
            r#"{{"network":["{address}","{0}","{1}"],"webrtc":[["{0}","{1}"]],"timeout_ms":400,
                "event_store":"events.db","serial_ports":["/dev/shiki-absent"],
                "smtp":[{{"address":"{address}","name":"mail.test","security":"none",
                    "senders":["a@b.c"]}}],
                "ai":{service},"ai_embed":{service},"ai_rerank":{service},"ai_stream":{service},
                "ai_tools":{{"address":"{address}","model":"m","tools":[{{"name":"forecast","arguments":[
                    {{"name":"days","type":"Int","allowed":[-1,2]}}]}}]}}}}"#,
            pair[0], pair[1]
        );
        let base = dir.to_str().unwrap().as_bytes();
        for policy in POLICIES {
            let mut error = NONE;
            let status = unsafe { policy(raw(json.as_bytes()), raw(base), &mut error) };
            assert_eq!(status, OK);
            let again = unsafe { policy(raw(json.as_bytes()), raw(base), &mut error) };
            assert_eq!(again, FAILED, "a policy is loaded once");
        }
        World {
            peer,
            address,
            dir,
            pair,
        }
    });
    (turn, world)
}

fn items(items: &[Text]) -> Arg {
    Arg {
        items: items.as_ptr(),
        count: items.len() as u64,
        ..arg()
    }
}

/// The body of one HTTP request, whose client now waits for an answer.
fn receive(peer: &TcpListener) -> (TcpStream, String) {
    let (mut s, _) = peer.accept().unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut head = vec![];
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        s.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap().to_lowercase();
    let size = head.split("content-length: ").nth(1).unwrap();
    let mut sent = vec![0; size.lines().next().unwrap().parse().unwrap()];
    s.read_exact(&mut sent).unwrap();
    (s, String::from_utf8(sent).unwrap())
}

/// The error of an operation that finished when it began, or None if it has
/// yet to be waited for.
fn settled(op: &Pending) -> Option<String> {
    let mut view = std::mem::MaybeUninit::<ReplyView>::uninit();
    let mut error = NONE;
    match unsafe { shiki_host_v2_op_reply(op.0, view.as_mut_ptr(), &mut error) } {
        INVALID => None,
        FAILED => {
            let why = unsafe { std::slice::from_raw_parts(error.data, error.len as usize) };
            Some(String::from_utf8(why.to_vec()).unwrap())
        }
        status => panic!("status {status}"),
    }
}

fn refused(begin: Begin, args: &[Arg]) -> String {
    settled(&start(begin, args)).expect("refused before any wait")
}

/// Nobody connected and nothing is left behind.
fn untouched(peer: &TcpListener) {
    peer.set_nonblocking(true).unwrap();
    let nobody = peer.accept().map(drop).unwrap_err();
    peer.set_nonblocking(false).unwrap();
    assert_eq!(nobody.kind(), ErrorKind::WouldBlock);
    assert_eq!(live(), (0, 0));
}

fn respond(peer: &TcpListener, kind: &str, body: &str) -> (TcpStream, String) {
    let (mut s, sent) = receive(peer);
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    (s, sent)
}

fn asked(peer: &TcpListener, begin: Begin, args: &[Arg], body: &str) -> Result<Reply, String> {
    std::thread::scope(|scope| {
        let server = scope.spawn(|| respond(peer, "application/json", body));
        let reply = call(begin, args);
        server.join().unwrap();
        reply
    })
}

/// The cells of a finished operation as text.
fn cells(op: Pending, width: usize) -> Vec<Vec<String>> {
    let (mut cells, mut rows) = (null(), 0);
    unsafe {
        assert_eq!(shiki_host_v2_op_wait(op.0, 0, 0), OK);
        let mut view = std::mem::MaybeUninit::<ReplyView>::uninit();
        let mut error = NONE;
        if shiki_host_v2_op_reply(op.0, view.as_mut_ptr(), &mut error) != OK {
            let why = std::slice::from_raw_parts(error.data, error.len as usize);
            panic!("{}", String::from_utf8_lossy(why));
        }
        assert_eq!(shiki_host_v2_op_rows(op.0, &mut cells, &mut rows), OK);
        if rows == 0 {
            return vec![];
        }
        let show = |c: &Cell| match c.kind {
            Cell::REAL => c.real.to_string(),
            Cell::TEXT if c.text.len == 0 => String::new(),
            Cell::TEXT => String::from_utf8_lossy(std::slice::from_raw_parts(
                c.text.data,
                c.text.len as usize,
            ))
            .into_owned(),
            _ => c.number.to_string(),
        };
        std::slice::from_raw_parts(cells, rows as usize * width)
            .chunks(width)
            .map(|row| row.iter().map(show).collect())
            .collect()
    }
}

#[test]
fn what_no_policy_names_is_refused_before_any_io() {
    let (_turn, world) = world();
    let other = || text(b"127.0.0.1:9");
    let empty = || items(&[]);
    let cases: Vec<(Begin, Vec<Arg>, &str)> = vec![
        (
            shiki_host_v2_http2_connect,
            vec![text(b"localhost"), text(world.address.as_bytes())],
            "TLS connection",
        ),
        (
            shiki_host_v2_http3_request,
            vec![
                text(b"localhost"),
                text(world.address.as_bytes()),
                text(b"GET"),
                text(b"/"),
                empty(),
                text(b""),
            ],
            "Http3.request",
        ),
        (
            shiki_host_v2_smtp_send,
            vec![
                text(b"mail.example"),
                text(world.address.as_bytes()),
                text(b"a@b.c"),
                items(&[raw(b"d@e.f")]),
                text(b"hi"),
            ],
            "Smtp.send",
        ),
        (
            shiki_host_v2_serial_open,
            vec![text(b"/dev/null"), number(9600), number(10)],
            "Serial.open",
        ),
        (
            shiki_host_v2_serial_open_with,
            vec![
                text(b"/dev/null"),
                number(9600),
                number(8),
                text(b"none"),
                number(1),
                number(10),
            ],
            "Serial.open_with",
        ),
        (
            shiki_host_v2_rpc_call_int,
            vec![other(), text(b"m"), text(b"[]"), text(b"")],
            "Rpc.call_int",
        ),
        // A value that has no JSON is no way to learn about a grant.
        (
            shiki_host_v2_rpc_call,
            vec![other(), text(b"m"), text(b""), text(b"no JSON")],
            "Rpc.call",
        ),
        (
            shiki_host_v2_rpc_call_json,
            vec![other(), text(b"m"), text(b""), text(b"no JSON")],
            "Rpc.call_json",
        ),
        (
            shiki_host_v2_webrtc_loopback,
            vec![other(), text(world.pair[0].as_bytes()), empty()],
            "WebRtc.loopback",
        ),
        (
            shiki_host_v2_webrtc_loopback_bytes,
            vec![other(), text(world.pair[0].as_bytes()), empty()],
            "WebRtc.loopback_bytes",
        ),
        (
            shiki_host_v2_ai_tool,
            vec![
                text(b"unknown"),
                text(b"q"),
                text(b"{}"),
                items(&[raw(b"days"), raw(b"Int"), raw(b"days")]),
            ],
            "Ai.tool",
        ),
        // The policy says Int.
        (
            shiki_host_v2_ai_tool,
            vec![
                text(b"forecast"),
                text(b"q"),
                text(b"{}"),
                items(&[raw(b"days"), raw(b"String"), raw(b"days")]),
            ],
            "Ai.tool",
        ),
    ];
    for (begin, args, name) in cases {
        let denied = format!("permission denied: {name}");
        assert_eq!(refused(begin, &args), denied);
    }
    untouched(&world.peer);
}

#[test]
fn a_message_is_checked_before_it_is_copied_or_sent() {
    let (_turn, world) = world();
    let mail = |name: &[u8], from: &[u8], to: &[Text], message: &[u8]| {
        let args = [
            text(name),
            text(world.address.as_bytes()),
            text(from),
            items(to),
            text(message),
        ];
        refused(shiki_host_v2_smtp_send, &args)
    };
    let (name, from, to) = (b"mail.test", b"a@b.c", [raw(b"d@e.f")]);
    let large = vec![b'x'; 10 * 1024 * 1024 + 1];
    // The grant comes first, whatever the message is.
    assert_eq!(
        mail(b"mail.example", from, &to, &large),
        "permission denied: Smtp.send"
    );
    assert_eq!(
        mail(name, b"x@b.c", &to, &large),
        "permission denied: SMTP sender"
    );
    assert_eq!(
        mail(name, from, &[], b"hi"),
        "expected 1..100 SMTP recipients"
    );
    assert_eq!(
        mail(name, from, &[raw(b"d@e.f>\r\nDATA")], b"hi"),
        "invalid SMTP envelope address"
    );
    assert_eq!(mail(name, from, &to, &large), "SMTP message exceeds 10 MiB");
    assert_eq!(mail(name, from, &to, b""), "empty SMTP message");
    // One that passes connects only once it is waited for.
    let op = start(
        shiki_host_v2_smtp_send,
        &[
            text(name),
            text(world.address.as_bytes()),
            text(from),
            items(&to),
            text(b"hi"),
        ],
    );
    assert_eq!(settled(&op), None);
    drop(op);
    untouched(&world.peer);
}

#[test]
fn every_entry_point_checks_its_pointers() {
    let (_turn, _) = world();
    let one = arg();
    let entries: [Begin; 32] = [
        shiki_host_v2_http2_connect,
        shiki_host_v2_http3_request,
        shiki_host_v2_event_append,
        shiki_host_v2_event_read,
        shiki_host_v2_event_subscribe,
        shiki_host_v2_event_save,
        shiki_host_v2_event_load,
        shiki_host_v2_event_put,
        shiki_host_v2_event_get,
        shiki_host_v2_event_remove,
        shiki_host_v2_event_keys,
        shiki_host_v2_smtp_send,
        shiki_host_v2_serial_open,
        shiki_host_v2_serial_open_with,
        shiki_host_v2_serial_read,
        shiki_host_v2_serial_write,
        shiki_host_v2_serial_close,
        shiki_host_v2_rpc_call_int,
        shiki_host_v2_rpc_call,
        shiki_host_v2_rpc_call_json,
        shiki_host_v2_webrtc_loopback,
        shiki_host_v2_webrtc_loopback_bytes,
        shiki_host_v2_ai_generate_int,
        shiki_host_v2_ai_generate,
        shiki_host_v2_ai_chat,
        shiki_host_v2_ai_tool,
        shiki_host_v2_ai_embed,
        shiki_host_v2_ai_embed_batch,
        shiki_host_v2_ai_rerank,
        shiki_host_v2_ai_stream,
        shiki_host_v2_ai_next,
        shiki_host_v2_ai_cancel,
    ];
    for (i, begin) in entries.into_iter().enumerate() {
        let mut op = null_mut();
        unsafe {
            assert_eq!(begin(0, null(), null(), 1, &mut op), ARGUMENT, "{i}");
            assert_eq!(begin(0, null(), &one, 1, null_mut()), ARGUMENT, "{i}");
            assert_eq!(begin(0, null(), &one, u64::MAX, &mut op), ARGUMENT, "{i}");
            let odd = std::ptr::without_provenance(1);
            assert_eq!(begin(0, null(), odd, 1, &mut op), ARGUMENT, "{i}");
        }
        assert!(op.is_null());
        // Without arguments, with empty ones and with impossible ones an
        // operation starts and fails.
        assert!(call(begin, &[]).is_err(), "{i}");
        let empty = [(); 8].map(|()| arg());
        assert!(call(begin, &empty).is_err(), "{i}");
        let bad = [(); 8].map(|()| Arg {
            text: huge(b"x"),
            items: null(),
            cells: null(),
            count: 3,
            ..arg()
        });
        assert!(call(begin, &bad).is_err(), "{i}");
    }
    for policy in POLICIES {
        let mut error = NONE;
        unsafe {
            assert_eq!(policy(raw(b"{"), raw(b"."), null_mut()), ARGUMENT);
            for bad in [Text { len: 1, ..NONE }, huge(&[0])] {
                assert_eq!(policy(bad, raw(b"."), &mut error), ARGUMENT);
                assert_eq!(policy(raw(b"{}"), bad, &mut error), ARGUMENT);
            }
        }
    }
    assert_eq!(live(), (0, 0));
}

#[test]
fn an_event_store_keeps_versions_and_documents() {
    let (_turn, world) = world();
    let _ = std::fs::remove_file(world.dir.join("events.db"));
    let append = |version, body: &[u8]| {
        let args = [text(b"s"), number(version), text(body)];
        start(shiki_host_v2_event_append, &args)
    };
    assert_eq!(cells(append(0, b"\"one\""), 2), [["1", "1"]]);
    assert_eq!(cells(append(1, "\"二\"".as_bytes()), 2), [["2", "2"]]);
    // A version that has passed, and a body that is not JSON.
    let late = finish(append(1, b"0")).map(|_| ()).unwrap_err();
    assert_eq!(late, "version conflict: expected 1, found 2");
    assert!(finish(append(2, b"one")).is_err());
    let page = start(
        shiki_host_v2_event_read,
        &[text(b"s"), number(0), number(9)],
    );
    let both = [["1", "s", "1", "\"one\""], ["2", "s", "2", "\"二\""]];
    assert_eq!(cells(page, 4), both);
    let rest = start(shiki_host_v2_event_subscribe, &[number(1), number(9)]);
    assert_eq!(cells(rest, 4), both[1..]);
    let load = || start(shiki_host_v2_event_load, &[text(b"s")]);
    assert!(cells(load(), 2).is_empty());
    let save = [text(b"s"), number(2), text(b"[2]")];
    call(shiki_host_v2_event_save, &save).unwrap();
    assert_eq!(cells(load(), 2), [["2", "[2]"]]);
    let put = [text(b"c"), text(b"k"), text(b"{}")];
    call(shiki_host_v2_event_put, &put).unwrap();
    let get = || call(shiki_host_v2_event_get, &[text(b"c"), text(b"k")]).unwrap();
    assert_eq!((get().some, get().body), (true, b"{}".to_vec()));
    let remove = || call(shiki_host_v2_event_remove, &[text(b"c"), text(b"k")]).unwrap();
    assert!(remove().some);
    assert!(!remove().some);
    assert!(!get().some);
    // A cancelled task stops inside the call.
    let flag = AtomicU32::new(1);
    let mut op = null_mut();
    let args = [text(b"s"), number(0), number(9)];
    let status = unsafe { shiki_host_v2_event_read(0, &flag, args.as_ptr(), 3, &mut op) };
    assert_eq!(status, OK);
    assert!(finish(Pending(op)).is_err());
    flag.store(0, SeqCst);
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_missing_device_and_a_stale_port_are_errors() {
    let (_turn, _) = world();
    let absent = [text(b"/dev/shiki-absent"), number(9600), number(10)];
    let failed = call(shiki_host_v2_serial_open, &absent).unwrap_err();
    assert!(!failed.starts_with("permission denied"), "{failed}");
    for (rate, ms) in [(0, 10), (9600, -1)] {
        let args = [text(b"/dev/shiki-absent"), number(rate), number(ms)];
        assert!(call(shiki_host_v2_serial_open, &args).is_err());
    }
    let stale = Err("invalid resource handle".to_owned());
    for begin in [
        shiki_host_v2_serial_read as Begin,
        shiki_host_v2_serial_write,
        shiki_host_v2_serial_close,
    ] {
        assert_eq!(call(begin, &[handle(77), number(1)]), stale);
    }
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_remote_call_sends_and_returns_json() {
    let (_turn, world) = world();
    let params = |params: &'static [u8]| {
        [
            text(world.address.as_bytes()),
            text(b"add"),
            text(params),
            text(b""),
        ]
    };
    let ask = |begin, given, body| asked(&world.peer, begin, &params(given), body);
    let sum = ask(
        shiki_host_v2_rpc_call_int,
        b"[40,2]",
        r#"{"jsonrpc":"2.0","result":42,"id":1}"#,
    );
    assert_eq!(sum.unwrap().number, 42);
    let value = ask(
        shiki_host_v2_rpc_call,
        b"[1]",
        r#"{"jsonrpc":"2.0","result":{"a":[1.0e2]},"id":1}"#,
    );
    // The digits stay as they came.
    assert_eq!(value.unwrap().body, br#"{"a":[1.0e2]}"#);
    let wrong = ask(
        shiki_host_v2_rpc_call_json,
        b"{\"x\":1}",
        r#"{"jsonrpc":"2.0","result":1,"id":2}"#,
    );
    assert_eq!(wrong, Err("invalid or failed JSON-RPC response".into()));
    let unencoded = [
        text(world.address.as_bytes()),
        text(b"add"),
        text(b""),
        text(b"no JSON"),
    ];
    assert_eq!(
        call(shiki_host_v2_rpc_call_json, &unencoded),
        Err("no JSON".into())
    );
    assert_eq!(live(), (0, 0));
}

#[test]
fn data_channels_carry_text_and_bytes() {
    let (_turn, world) = world();
    let pair = || {
        [
            text(world.pair[0].as_bytes()),
            text(world.pair[1].as_bytes()),
        ]
    };
    let send = |begin, messages: &[Text]| {
        let [left, right] = pair();
        let op = start(begin, &[left, right, items(messages)]);
        let mut view = std::mem::MaybeUninit::<ReplyView>::uninit();
        let mut error = NONE;
        unsafe {
            assert_eq!(shiki_host_v2_op_wait(op.0, 0, 0), OK);
            if shiki_host_v2_op_reply(op.0, view.as_mut_ptr(), &mut error) != OK {
                return Err(finish(op).unwrap_err());
            }
            let view = view.assume_init();
            let parts = std::slice::from_raw_parts(view.parts, view.count as usize);
            let owned = |t: &Text| match t.len {
                0 => vec![],
                n => std::slice::from_raw_parts(t.data, n as usize).to_vec(),
            };
            Ok(parts.iter().map(owned).collect::<Vec<_>>())
        }
    };
    let got = send(
        shiki_host_v2_webrtc_loopback,
        &[raw("東京".as_bytes()), raw(b"b")],
    );
    assert_eq!(got.unwrap(), ["東京".as_bytes(), b"b"]);
    let got = send(shiki_host_v2_webrtc_loopback_bytes, &[raw(&[0, 255])]);
    assert_eq!(got.unwrap(), [[0, 255]]);
    let bad = send(
        shiki_host_v2_webrtc_loopback_bytes,
        &[Text { len: 1, ..NONE }],
    );
    assert_eq!(bad, Err("WebRTC expects bytes in 0..255".into()));
    // Text is checked before the sockets are bound.
    let [left, right] = pair();
    let text = [raw(b"a"), raw(&[0xff])];
    let bad = refused(shiki_host_v2_webrtc_loopback, &[left, right, items(&text)]);
    assert!(bad.starts_with("invalid utf-8 sequence"), "{bad}");
    // An abandoned exchange releases both sockets.
    let [left, right] = pair();
    drop(start(
        shiki_host_v2_webrtc_loopback,
        &[left, right, items(&[raw(b"x")])],
    ));
    for address in &world.pair {
        UdpSocket::bind(address).unwrap();
    }
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_model_answers_json_numbers_and_tools() {
    let (_turn, world) = world();
    let ask = |begin, args: &[Arg], body: &str| asked(&world.peer, begin, args, body);
    let body = r#"{"data":[{"index":0,"embedding":[1.5,-2]}]}"#;
    let row = ask(shiki_host_v2_ai_embed, &[text(b"q")], body).unwrap();
    let reals = |body: &[u8]| {
        let (words, rest) = body.as_chunks::<8>();
        assert!(rest.is_empty());
        words
            .iter()
            .map(|w| f64::from_ne_bytes(*w))
            .collect::<Vec<_>>()
    };
    assert_eq!((row.number, reals(&row.body)), (2, vec![1.5, -2.0]));
    let body = r#"{"data":[{"index":1,"embedding":[3]},{"index":0,"embedding":[4]}]}"#;
    let texts = [raw(b"a"), raw(b"b")];
    let rows = ask(shiki_host_v2_ai_embed_batch, &[items(&texts)], body).unwrap();
    assert_eq!((rows.number, reals(&rows.body)), (1, vec![4.0, 3.0]));

    let tool = |arguments: &str| {
        let fields = [raw(b"days"), raw(b"Int"), raw(b"days")];
        let args = [text(b"forecast"), text(b"q"), text(b"{}"), items(&fields)];
        let quoted = serde_json::to_string(arguments).unwrap();
        let body = format!(
            r#"{{"choices":[{{"finish_reason":"tool_calls","message":{{"content":null,"tool_calls":[{{"type":"function","id":"a","function":{{"name":"forecast","arguments":{quoted}}}}}]}}}}]}}"#
        );
        std::thread::scope(|scope| {
            let server = scope.spawn(|| respond(&world.peer, "application/json", &body));
            let op = start(shiki_host_v2_ai_tool, &args);
            let row = cells(op, 2);
            server.join().unwrap();
            row
        })
    };
    assert_eq!(tool(r#"{"days":-1}"#), [[r#"{"days":-1}"#, "1"]]);
    assert_eq!(tool(r#"{"days":3}"#), [[r#"{"days":3}"#, "0"]]);
    // An escape is another spelling of the same key.
    let escaped = r#"{"\u0064ays":-1}"#;
    assert_eq!(tool(escaped), [[escaped, "1"]]);
    for refused in [
        r#"{"\u0064ays":3}"#,
        // What does not decode is for the program to report, but never allowed.
        "{}",
        "no JSON",
        "[-1]",
        r#"{"days":"-1"}"#,
        // Neither the first nor the last of two equal keys counts.
        r#"{"days":-1,"days":3}"#,
        r#"{"days":3,"days":-1}"#,
        r#"{"days":-1,"\u0064ays":-1}"#,
    ] {
        assert_eq!(tool(refused), [[refused, "0"]]);
    }
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_chat_history_has_a_text_for_every_role() {
    let (_turn, world) = world();
    let chat = |history: &[Text]| {
        [
            text(b""),
            items(history),
            text(b"q"),
            items(&[]),
            number(0),
            number(17),
            items(&[]),
            text(br#"{"type":"integer"}"#),
        ]
    };
    let history = [raw(b"user"), raw(b"a"), raw(b"assistant")];
    let odd = refused(shiki_host_v2_ai_chat, &chat(&history));
    assert_eq!(odd, "invalid host argument");
    untouched(&world.peer);
    let body = r#"{"choices":[{"finish_reason":"stop","message":{"content":"{\"value\":7}"}}]}"#;
    let reply = asked(
        &world.peer,
        shiki_host_v2_ai_chat,
        &chat(&history[..2]),
        body,
    );
    assert_eq!(reply.unwrap().body, b"7");
}

fn event(delta: &str, reason: &str) -> String {
    format!(
        "data: {{\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{reason}}}]}}\n\n"
    )
}

#[test]
fn a_stream_ends_with_its_reader_its_cancel_or_its_handle() {
    let (_turn, world) = world();
    let head =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
    let open = || {
        std::thread::scope(|scope| {
            let server = scope.spawn(|| {
                let (mut s, _) = receive(&world.peer);
                let first = event(r#"{"content":"雨"}"#, "null");
                write!(s, "{head}{:x}\r\n{first}\r\n", first.len()).unwrap();
                s
            });
            let made = call(shiki_host_v2_ai_stream, &[text(b"q")]).unwrap();
            (made.handle, server.join().unwrap())
        })
    };
    // The peer sees the end of the connection: a reset if the client left
    // bytes unread. A connection that stays open runs into the read timeout.
    let ended = |s: &mut TcpStream| match s.read_to_end(&mut vec![]) {
        Ok(_) => true,
        Err(e) => e.kind() == ErrorKind::ConnectionReset,
    };
    let next = |stream| call(shiki_host_v2_ai_next, &[handle(stream)]);
    let (stream, mut peer) = open();
    let token = next(stream).unwrap();
    assert_eq!((token.some, token.body), (true, "雨".into()));
    let last = event("{}", "\"stop\"") + "data: [DONE]\n\n";
    write!(peer, "{:x}\r\n{last}\r\n0\r\n\r\n", last.len()).unwrap();
    assert!(!next(stream).unwrap().some);
    assert!(!next(stream).unwrap().some, "the end stays the end");
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, OK);

    // A silent service ends in the deadline, and the stream with it.
    let (stream, mut peer) = open();
    next(stream).unwrap();
    assert_eq!(next(stream), Err("timeout or cancellation".into()));
    assert_eq!(next(stream), Err("AI stream closed".into()));
    assert!(ended(&mut peer));
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, OK);

    // Cancelled while it is read, and an abandoned read.
    let (stream, mut peer) = open();
    let reading = start(shiki_host_v2_ai_next, &[handle(stream)]);
    let second = next(stream);
    assert_eq!(second, Err("AI stream already being read".into()));
    call(shiki_host_v2_ai_cancel, &[handle(stream)]).unwrap();
    assert_eq!(finish(reading), Err("AI stream cancelled".into()));
    assert!(ended(&mut peer));
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, OK);
    let (stream, mut peer) = open();
    drop(start(shiki_host_v2_ai_next, &[handle(stream)]));
    assert_eq!(next(stream), Err("AI stream closed".into()));
    assert!(ended(&mut peer));
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, OK);

    // The last release alone.
    let (stream, mut peer) = open();
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, OK);
    assert!(ended(&mut peer));
    assert_eq!(live(), (0, 0));
}
