//! Drive the network and database entry points as the C adapter does. The
//! policy is one per process, so every test shares it.
#![cfg(all(feature = "http", feature = "sql"))]
// `Op` is opaque to the caller, as it is to C.
#![allow(improper_ctypes)]
#[macro_use]
mod ffi;
use ffi::*;
use shiki_host_providers::op::{Arg, Cell, Op, ReplyView, Text};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    ptr::{null, null_mut},
    sync::{Mutex, MutexGuard, OnceLock, atomic::AtomicU32},
    time::Duration,
};

unsafe extern "C" {
    fn shiki_host_v2_net_policy(json: Text, base: Text, error: *mut Text) -> u32;
    fn shiki_host_v2_sql_policy(json: Text, base: Text, error: *mut Text) -> u32;
    #[cfg(feature = "tls")]
    fn shiki_host_v2_tls_policy(json: Text, base: Text, error: *mut Text) -> u32;
    #[cfg(feature = "db")]
    fn shiki_host_v2_db_policy(json: Text, base: Text, error: *mut Text) -> u32;
}
begins!(
    shiki_host_v2_tcp_connect,
    shiki_host_v2_tcp_recv,
    shiki_host_v2_tcp_send,
    shiki_host_v2_tcp_close,
    shiki_host_v2_tcp_listen,
    shiki_host_v2_tcp_accept,
    shiki_host_v2_tcp_address,
    shiki_host_v2_tcp_unlisten,
    shiki_host_v2_tcp_read_exact,
    shiki_host_v2_http_listen,
    shiki_host_v2_http_get,
    shiki_host_v2_http_request,
    shiki_host_v2_dns_resolve,
    shiki_host_v2_udp_bind,
    shiki_host_v2_sql_query_int,
    shiki_host_v2_sql_transaction,
    shiki_host_v2_sql_transaction_params
);

/// The granted listener. Tests take turns, since they compare counters.
fn granted() -> (MutexGuard<'static, ()>, &'static TcpListener, String) {
    static TURN: Mutex<()> = Mutex::new(());
    static PEER: OnceLock<TcpListener> = OnceLock::new();
    let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let peer = PEER.get_or_init(|| {
        let peer = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = peer.local_addr().unwrap();
        let json = format!(
            r#"{{"network":["{address}"],"timeout_ms":300,"clock":true,"tcp_listen":[
                {{"address":"127.0.0.1:0","max_connections":2}},{{"address":"0.0.0.0:0"}}]}}"#
        );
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
        (shiki_host_v2_tcp_listen, vec![address()], "Tcp.listen"),
        (
            shiki_host_v2_tcp_listen,
            vec![text(b"0.0.0.0:0")],
            "Tcp.listen",
        ),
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

/// A listener and the address that the system chose.
fn listen() -> (u64, String) {
    let made = call(shiki_host_v2_tcp_listen, &[text(b"127.0.0.1:0")]).unwrap();
    let at = call(shiki_host_v2_tcp_address, &[handle(made.handle)]).unwrap();
    (made.handle, String::from_utf8(at.body).unwrap())
}

fn release(resource: u64) {
    assert_eq!(unsafe { shiki_host_v2_resource_release(resource) }, OK);
}

#[test]
fn a_listener_accepts_and_reads_exact_counts() {
    let (_turn, _, _) = granted();
    let (listener, at) = listen();
    let mut peer = TcpStream::connect(&at).unwrap();
    let stream = call(shiki_host_v2_tcp_accept, &[handle(listener)]);
    let stream = stream.unwrap().handle;
    let read = |count| {
        call(
            shiki_host_v2_tcp_read_exact,
            &[handle(stream), number(count)],
        )
    };
    let writer = std::thread::spawn(move || {
        for byte in 0..6 {
            peer.write_all(&[byte]).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        peer
    });
    assert_eq!(read(4).unwrap().body, [0, 1, 2, 3]);
    assert!(read(0).unwrap().body.is_empty());
    for count in [-1, 16_777_217] {
        let range = Err("expected a byte count of 0..16777216".into());
        assert_eq!(read(count), range);
    }
    drop(writer.join().unwrap());
    let end = Err("unexpected end of stream: 2 of 3 bytes".into());
    assert_eq!(read(3), end);
    assert_eq!(read(1), Err("stream closed".into()));
    release(stream);
    release(listener);
    assert!(TcpStream::connect(&at).is_err());
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_close_frees_the_place_of_a_stream_that_is_read() {
    let (_turn, _, _) = granted();
    let (listener, at) = listen();
    let _peers = [(); 3].map(|()| TcpStream::connect(&at).unwrap());
    let accept = || call(shiki_host_v2_tcp_accept, &[handle(listener)]);
    let [one, two] = [(); 2].map(|()| accept().unwrap().handle);
    let read = |stream, count| {
        let args = [handle(stream), number(count)];
        call(shiki_host_v2_tcp_read_exact, &args)
    };
    let full = Err("TCP connection limit exceeded".into());
    let three = std::thread::scope(|scope| {
        let reader = scope.spawn(|| read(one, 8));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(read(one, 1), Err("TCP reader busy".into()));
        assert!(read(one, 0).unwrap().body.is_empty());
        assert_eq!(accept(), full);
        call(shiki_host_v2_tcp_close, &[handle(one)]).unwrap();
        let three = accept().unwrap().handle;
        let end = Err("unexpected end of stream: 0 of 8 bytes".into());
        assert_eq!(reader.join().unwrap(), end);
        three
    });
    // The end of the read freed no second place.
    assert_eq!(accept(), full);
    assert!(read(one, 0).unwrap().body.is_empty());
    assert_eq!(read(one, 1), Err("stream closed".into()));
    assert!(read(one, -1).unwrap_err().starts_with("expected a byte"));
    [one, two, three, listener].into_iter().for_each(release);
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_dropped_accept_loses_neither_the_listener_nor_a_client() {
    let (_turn, _, _) = granted();
    let (listener, at) = listen();
    let accept = || call(shiki_host_v2_tcp_accept, &[handle(listener)]);
    drop(start(shiki_host_v2_tcp_accept, &[handle(listener)]));
    assert_eq!(accept(), Err("timeout or cancellation".into()));
    // Two places: a stream keeps its place until it closes or is released.
    let _peers = [(); 3].map(|()| TcpStream::connect(&at).unwrap());
    let [one, two] = [(); 2].map(|()| accept().unwrap().handle);
    let full = || Err("TCP connection limit exceeded".into());
    assert_eq!(accept(), full());
    call(shiki_host_v2_tcp_close, &[handle(one)]).unwrap();
    let three = accept().unwrap().handle;
    assert_eq!(accept(), full());
    // A close frees the address at once and leaves the streams.
    call(shiki_host_v2_tcp_unlisten, &[handle(listener)]).unwrap();
    call(shiki_host_v2_tcp_unlisten, &[handle(listener)]).unwrap();
    assert_eq!(accept(), Err("listener closed".into()));
    TcpListener::bind(&at).unwrap();
    call(shiki_host_v2_tcp_send, &[handle(two), text(b"x")]).unwrap();
    [one, two, three, listener].into_iter().for_each(release);
    assert_eq!(live(), (0, 0));
}

#[test]
fn open_listeners_are_limited() {
    let (_turn, _, _) = granted();
    let open: Vec<_> = (0..16).map(|_| listen().0).collect();
    let more = || call(shiki_host_v2_tcp_listen, &[text(b"127.0.0.1:0")]);
    assert_eq!(more(), Err("TCP listener limit exceeded".into()));
    release(open[0]);
    call(shiki_host_v2_tcp_unlisten, &[handle(open[1])]).unwrap();
    let [a, b] = [(); 2].map(|()| more().unwrap().handle);
    assert_eq!(more(), Err("TCP listener limit exceeded".into()));
    open[1..].iter().copied().chain([a, b]).for_each(release);
    assert_eq!(live(), (0, 0));
}

#[test]
fn every_close_of_a_listener_returns_with_its_place_free() {
    let (_turn, _, _) = granted();
    let open: Vec<_> = (0..15).map(|_| listen().0).collect();
    for _ in 0..1000 {
        let (last, _) = listen();
        let start = std::sync::Barrier::new(2);
        let close = || {
            start.wait();
            call(shiki_host_v2_tcp_unlisten, &[handle(last)]).unwrap();
        };
        let next = std::thread::scope(|scope| {
            scope.spawn(close);
            close();
            call(shiki_host_v2_tcp_listen, &[text(b"127.0.0.1:0")])
        });
        release(next.unwrap().handle);
        release(last);
    }
    open.into_iter().for_each(release);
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

#[test]
fn missing_outputs_are_refused_and_lose_nothing() {
    let (_turn, peer, address) = granted();
    let op = start(shiki_host_v2_tcp_connect, &[text(address.as_bytes())]);
    let mut view = std::mem::MaybeUninit::<ReplyView>::uninit();
    let mut error = NONE;
    unsafe {
        assert_eq!(shiki_host_v2_op_wait(op.0, 0, 0), OK);
        for (out, error) in [
            (null_mut(), &raw mut error),
            (view.as_mut_ptr(), null_mut()),
            (null_mut(), null_mut()),
        ] {
            assert_eq!(shiki_host_v2_op_reply(op.0, out, error), ARGUMENT);
        }
        let (mut cells, mut rows) = (null(), 0);
        assert_eq!(shiki_host_v2_op_rows(op.0, null_mut(), &mut rows), ARGUMENT);
        assert_eq!(
            shiki_host_v2_op_rows(op.0, &mut cells, null_mut()),
            ARGUMENT
        );
        assert_eq!(shiki_host_v2_op_rows(op.0, &mut cells, &mut rows), INVALID);
        // The refused replies left the handle in the operation.
        assert_eq!(live(), (1, 1));
        type Policy = unsafe extern "C" fn(Text, Text, *mut Text) -> u32;
        let policies: &[Policy] = &[
            shiki_host_v2_net_policy,
            shiki_host_v2_sql_policy,
            #[cfg(feature = "tls")]
            shiki_host_v2_tls_policy,
            #[cfg(feature = "db")]
            shiki_host_v2_db_policy,
        ];
        for policy in policies {
            // Even one that fails has nowhere to say why.
            assert_eq!(policy(raw(b"{"), raw(b"."), null_mut()), ARGUMENT);
            for bad in [Text { len: 1, ..NONE }, huge(&[0])] {
                assert_eq!(policy(bad, raw(b"."), &mut error), ARGUMENT);
                assert_eq!(policy(raw(b"{}"), bad, &mut error), ARGUMENT);
            }
        }
    }
    drop(op);
    drop(peer.accept().unwrap());
    assert_eq!(live(), (0, 0));
}

#[test]
fn impossible_pointers_and_lengths_are_refused() {
    let (_turn, _, address) = granted();
    let one = arg();
    let most = |size: usize| isize::MAX as u64 / size as u64;
    let mut op = null_mut();
    for (args, count) in [
        (null(), 1),
        (&raw const one, most(size_of::<Arg>()) + 1),
        (&raw const one, u64::MAX),
        (std::ptr::without_provenance(1), 1),
    ] {
        let status = unsafe { shiki_host_v2_tcp_connect(0, null(), args, count, &mut op) };
        assert_eq!(status, ARGUMENT, "{count}");
        assert!(op.is_null());
    }
    let long = Arg {
        text: huge(b"x"),
        ..arg()
    };
    assert_eq!(
        call(shiki_host_v2_tcp_connect, &[long]),
        Err("expected bytes in 0..255".into())
    );
    let refused = Err("invalid host argument".to_owned());
    let (name, cell) = (raw(b"x"), null_cell());
    for (items, count) in [
        (null(), 2),
        (&raw const name, most(size_of::<Text>()) + 1),
        (&raw const name, u64::MAX),
    ] {
        let headers = Arg {
            items,
            count,
            ..arg()
        };
        let args = [
            text(address.as_bytes()),
            text(b"GET"),
            text(b"/"),
            headers,
            arg(),
        ];
        assert_eq!(call(shiki_host_v2_http_request, &args), refused, "{count}");
    }
    for (cells, count) in [
        (null(), 1),
        (&raw const cell, most(size_of::<Cell>()) + 1),
        (&raw const cell, u64::MAX),
    ] {
        let values = Arg {
            cells,
            count,
            ..arg()
        };
        let args = [text(b"name"), values, text(b"Row")];
        let made = call(shiki_host_v2_sql_transaction, &args);
        assert_eq!(made, refused, "{count}");
    }
    assert_eq!(live(), (0, 0));
}

#[test]
fn a_parameter_list_without_its_end_is_refused() {
    let (_turn, _, _) = granted();
    let end = Cell {
        kind: Cell::END,
        ..null_cell()
    };
    let run = |begin: Begin, cells: &[Cell]| {
        let values = Arg {
            cells: cells.as_ptr(),
            count: cells.len() as u64,
            number: 1,
            ..arg()
        };
        call(begin, &[text(b"name"), values, text(b"Row")])
    };
    for begin in [
        shiki_host_v2_sql_transaction as Begin,
        shiki_host_v2_sql_transaction_params,
    ] {
        for cells in [&[null_cell()][..], &[null_cell(), end, null_cell()]] {
            assert_eq!(run(begin, cells), Err("invalid SQL parameter list".into()));
        }
        // A complete one goes on to the grants.
        let denied = run(begin, &[null_cell(), end]).unwrap_err();
        assert!(denied.starts_with("permission denied: "), "{denied}");
    }
}

#[test]
fn an_invalid_target_connects_to_nobody() {
    let (_turn, peer, address) = granted();
    for path in ["/a b", "/\u{7f}", "/<>\\^`"] {
        let args = [text(address.as_bytes()), text(path.as_bytes())];
        let op = start(shiki_host_v2_http_get, &args);
        // It failed before anyone waited.
        let mut view = std::mem::MaybeUninit::<ReplyView>::uninit();
        let mut error = NONE;
        let status = unsafe { shiki_host_v2_op_reply(op.0, view.as_mut_ptr(), &mut error) };
        assert_eq!(status, FAILED, "{path:?}");
        assert_eq!(finish(op), Err("invalid uri character".into()), "{path:?}");
    }
    peer.set_nonblocking(true).unwrap();
    let nobody = peer.accept().map(drop).unwrap_err();
    peer.set_nonblocking(false).unwrap();
    assert_eq!(nobody.kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(live(), (0, 0));
}
