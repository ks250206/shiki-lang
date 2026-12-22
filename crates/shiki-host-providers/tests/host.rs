//! Drive the network and database entry points as the C adapter does. The
//! policy is one per process, so every test shares it.
#![cfg(all(feature = "http", feature = "sql"))]
// `Op` is opaque to the caller, as it is to C.
#![allow(improper_ctypes)]
use shiki_host_providers::op::{Arg, Op, ReplyView, Text};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    ptr::{null, null_mut},
    sync::{Mutex, MutexGuard, OnceLock, atomic::AtomicU32},
    time::Duration,
};

const OK: u32 = 0;
const ARGUMENT: u32 = 2;
const INVALID: u32 = 3;
const FAILED: u32 = 8;

type Begin = unsafe extern "C" fn(u64, *const AtomicU32, *const Arg, u64, *mut *mut Op) -> u32;
unsafe extern "C" {
    fn shiki_host_v2_net_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_op_wait(op: *mut Op, task: u64, suspend: u32) -> u32;
    fn shiki_host_v2_op_reply(op: *mut Op, out: *mut ReplyView, error: *mut Text) -> u32;
    fn shiki_host_v2_op_drop(op: *mut Op);
    fn shiki_host_v2_resource_release(handle: u64) -> u32;
    fn shiki_host_v2_resource_counters(resources: *mut u64, operations: *mut u64) -> u32;
}
macro_rules! begins {
    ($($name:ident),*) => {
        unsafe extern "C" { $(fn $name(task: u64, cancel: *const AtomicU32, args: *const Arg, count: u64, out: *mut *mut Op) -> u32;)* }
    };
}
begins!(
    shiki_host_v2_tcp_connect,
    shiki_host_v2_tcp_recv,
    shiki_host_v2_tcp_send,
    shiki_host_v2_tcp_close,
    shiki_host_v2_http_listen,
    shiki_host_v2_http_get,
    shiki_host_v2_dns_resolve,
    shiki_host_v2_udp_bind,
    shiki_host_v2_sql_query_int
);

const NONE: Text = Text {
    data: null(),
    len: 0,
};
fn raw(bytes: &[u8]) -> Text {
    Text {
        data: bytes.as_ptr(),
        len: bytes.len() as u64,
    }
}
fn arg() -> Arg {
    Arg {
        handle: 0,
        number: 0,
        text: NONE,
        items: null(),
        cells: null(),
        count: 0,
    }
}
fn text(s: &[u8]) -> Arg {
    Arg {
        text: raw(s),
        ..arg()
    }
}
fn handle(handle: u64) -> Arg {
    Arg { handle, ..arg() }
}
fn number(number: i64) -> Arg {
    Arg { number, ..arg() }
}

struct Pending(*mut Op);
impl Drop for Pending {
    fn drop(&mut self) {
        unsafe { shiki_host_v2_op_drop(self.0) };
    }
}

fn start(begin: Begin, args: &[Arg]) -> Pending {
    let mut op = null_mut();
    let status = unsafe { begin(0, null(), args.as_ptr(), args.len() as u64, &mut op) };
    assert_eq!(status, OK);
    Pending(op)
}

#[derive(Debug, PartialEq)]
struct Reply {
    some: bool,
    number: i64,
    handle: u64,
    body: Vec<u8>,
}

fn finish(op: Pending) -> Result<Reply, String> {
    let owned = |t: &Text| match t.len {
        0 => vec![],
        n => unsafe { std::slice::from_raw_parts(t.data, n as usize) }.to_vec(),
    };
    let mut view = std::mem::MaybeUninit::<ReplyView>::uninit();
    let mut error = NONE;
    unsafe {
        assert_eq!(shiki_host_v2_op_wait(op.0, 0, 0), OK);
        match shiki_host_v2_op_reply(op.0, view.as_mut_ptr(), &mut error) {
            OK => {
                let view = view.assume_init();
                Ok(Reply {
                    some: view.some != 0,
                    number: view.number,
                    handle: view.handle,
                    body: owned(&view.body),
                })
            }
            FAILED => Err(String::from_utf8(owned(&error)).unwrap()),
            status => panic!("status {status}"),
        }
    }
}

fn call(begin: Begin, args: &[Arg]) -> Result<Reply, String> {
    finish(start(begin, args))
}

fn live() -> (u64, u64) {
    let (mut resources, mut operations) = (9, 9);
    assert_eq!(
        unsafe { shiki_host_v2_resource_counters(&mut resources, &mut operations) },
        OK
    );
    (resources, operations)
}

/// The granted listener. Tests take turns, since they compare counters.
fn granted() -> (MutexGuard<'static, ()>, &'static TcpListener, String) {
    static TURN: Mutex<()> = Mutex::new(());
    static PEER: OnceLock<TcpListener> = OnceLock::new();
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let peer = PEER.get_or_init(|| {
        let peer = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = peer.local_addr().unwrap();
        let json = format!(r#"{{"network":["{address}"],"timeout_ms":300,"clock":true}}"#);
        let mut error = NONE;
        let load = |error: &mut Text| unsafe {
            shiki_host_v2_net_policy(raw(json.as_bytes()), raw(b"."), error)
        };
        assert_eq!(load(&mut error), OK);
        assert_eq!(load(&mut error), FAILED, "a policy is loaded once");
        peer
    });
    let address = peer.local_addr().unwrap().to_string();
    (turn, peer, address)
}

fn connect(peer: &TcpListener, address: &str) -> (u64, TcpStream) {
    let made = call(shiki_host_v2_tcp_connect, &[text(address.as_bytes())]).unwrap();
    let (other, _) = peer.accept().unwrap();
    other
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    (made.handle, other)
}

#[test]
fn only_granted_peers_are_reached() {
    let (_turn, _, _) = granted();
    let address = || text(b"127.0.0.1:9");
    for (begin, args, name) in [
        (
            shiki_host_v2_tcp_connect as Begin,
            vec![address()],
            "Tcp.connect",
        ),
        (
            shiki_host_v2_http_get,
            vec![address(), text(b"/")],
            "Http.get",
        ),
        (shiki_host_v2_http_listen, vec![address()], "Http.listen"),
        (
            shiki_host_v2_dns_resolve,
            vec![text(b"localhost"), number(9)],
            "Dns.resolve",
        ),
        (shiki_host_v2_udp_bind, vec![address()], "Udp.bind"),
        (
            shiki_host_v2_sql_query_int,
            vec![text(b"SELECT 1"), arg()],
            "Sql.query_int",
        ),
    ] {
        assert_eq!(
            call(begin, &args),
            Err(format!("permission denied: {name}"))
        );
    }
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_dropped_wait_leaves_no_borrow_or_registration() {
    let (_turn, peer, address) = granted();
    let (stream, mut other) = connect(peer, &address);
    // The buffer is gone before the operation runs.
    let mut data = b"first".to_vec();
    let send = start(shiki_host_v2_tcp_send, &[handle(stream), text(&data)]);
    data.fill(b'?');
    drop(data);
    finish(send).unwrap();
    let mut read = [0; 5];
    other.read_exact(&mut read).unwrap();
    assert_eq!(&read, b"first");
    // A cancelled read before its first poll keeps the stream usable.
    drop(start(shiki_host_v2_tcp_recv, &[handle(stream)]));
    assert_eq!(live(), (1, 0));
    other.write_all(b"later").unwrap();
    let got = call(shiki_host_v2_tcp_recv, &[handle(stream)]).unwrap();
    assert_eq!((got.some, got.body.as_slice()), (true, &b"later"[..]));
    // A read past the deadline fails and ends the stream.
    let late = call(shiki_host_v2_tcp_recv, &[handle(stream)]);
    assert_eq!(late, Err("timeout or cancellation".into()));
    assert_eq!(other.read(&mut read).unwrap(), 0);
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, OK);
    assert_eq!(live(), (0, 0));
}

#[test]
fn the_last_release_closes_and_a_stale_handle_fails() {
    let (_turn, peer, address) = granted();
    let (stream, mut other) = connect(peer, &address);
    let bad = Text { len: 3, ..NONE };
    let refused = call(
        shiki_host_v2_tcp_send,
        &[handle(stream), Arg { text: bad, ..arg() }],
    );
    assert_eq!(refused, Err("expected bytes in 0..255".into()));
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, OK);
    assert_eq!(other.read(&mut [0; 1]).unwrap(), 0);
    assert_eq!(unsafe { shiki_host_v2_resource_release(stream) }, INVALID);
    // The row is used again, but never under the old handle.
    let (next, _other) = connect(peer, &address);
    assert_ne!(next, stream);
    let stale = call(shiki_host_v2_tcp_recv, &[handle(stream)]);
    assert_eq!(stale, Err("invalid resource handle".into()));
    call(shiki_host_v2_tcp_close, &[handle(next)]).unwrap();
    let closed = call(shiki_host_v2_tcp_recv, &[handle(next)]);
    assert_eq!(closed, Err("stream closed".into()));
    assert_eq!(unsafe { shiki_host_v2_resource_release(next) }, OK);
    assert_eq!(live(), (0, 0));
}

#[test]
fn invalid_calls_return_a_status() {
    let (_turn, _, _) = granted();
    let mut op = null_mut();
    unsafe {
        assert_eq!(
            shiki_host_v2_tcp_connect(0, null(), null(), 1, &mut op),
            ARGUMENT
        );
        assert_eq!(
            shiki_host_v2_tcp_connect(0, null(), null(), 0, null_mut()),
            ARGUMENT
        );
        assert_eq!(shiki_host_v2_op_wait(null_mut(), 0, 0), ARGUMENT);
        shiki_host_v2_op_drop(null_mut());
    }
    let missing = call(shiki_host_v2_tcp_connect, &[]);
    assert_eq!(missing, Err("missing host argument".into()));
    // A reply before the end of an operation is no reply.
    let pending = start(shiki_host_v2_tcp_connect, &[text(b"127.0.0.1:x")]);
    assert!(finish(pending).is_err());
    assert_eq!(live(), (0, 0));
}
