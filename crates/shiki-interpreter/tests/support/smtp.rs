//! A mock SMTP server. The native tests of `shiki-cli` use it too.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

pub const SECRET: &str = "s3cr3t-Pa55";

#[derive(Clone, Copy, Default)]
pub struct Mock {
    pub implicit_tls: bool,
    pub starttls: bool,
    pub auth_ok: bool,
    /// Echo the decoded credentials in the rejection, like a careless server.
    pub echo_auth: bool,
    pub reject_rcpt: bool,
    /// Push plaintext bytes right after the STARTTLS reply.
    pub inject_after_starttls: bool,
    /// Accept DATA with a reply echoing credentials, an escape sequence and
    /// non-ASCII text.
    pub hostile_data_reply: bool,
}

pub type Log = Arc<Mutex<Vec<String>>>;

pub fn tls_config(
    cert: &rcgen::CertifiedKey<rcgen::KeyPair>,
) -> Arc<tokio_rustls::rustls::ServerConfig> {
    use tokio_rustls::rustls::{self, pki_types::PrivatePkcs8KeyDer};
    Arc::new(
        rustls::ServerConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap(),
    )
}

enum Next {
    Done,
    Upgrade,
}

fn b64(s: &str) -> String {
    use base64::prelude::*;
    String::from_utf8(BASE64_STANDARD.decode(s.trim()).unwrap_or_default()).unwrap_or_default()
}

fn talk<S: Read + Write>(io: &mut BufReader<S>, mock: Mock, secure: bool, log: &Log) -> Next {
    let mut line = String::new();
    let send = |io: &mut BufReader<S>, text: &str| {
        // The client may already have closed the connection.
        let _ = io.get_mut().write_all(text.as_bytes());
        let _ = io.get_mut().flush();
    };
    let read = |io: &mut BufReader<S>, line: &mut String| -> bool {
        line.clear();
        io.read_line(line).map(|n| n > 0).unwrap_or(false)
    };
    while read(io, &mut line) {
        let cmd = line.trim_end().to_owned();
        log.lock().unwrap().push(cmd.clone());
        let upper = cmd.to_ascii_uppercase();
        if upper.starts_with("EHLO") {
            let tls = if mock.starttls && !secure {
                "250-STARTTLS\r\n"
            } else {
                ""
            };
            send(
                io,
                &format!(
                    "250-mock.test\r\n{tls}250-AUTH PLAIN LOGIN\r\n250-8BITMIME\r\n250 SIZE 1000000\r\n"
                ),
            );
        } else if upper == "STARTTLS" {
            let extra = if mock.inject_after_starttls {
                "250 injected\r\n"
            } else {
                ""
            };
            send(io, &format!("220 ready\r\n{extra}"));
            return Next::Upgrade;
        } else if let Some(token) = cmd.strip_prefix("AUTH PLAIN ") {
            let decoded = b64(token).replace('\0', "|");
            log.lock().unwrap().push(format!("PLAIN:{decoded}"));
            if mock.auth_ok {
                send(io, "235 ok\r\n");
            } else if mock.echo_auth {
                send(
                    io,
                    &format!("535 5.7.8 bad credentials {decoded} {token}\r\n"),
                );
            } else {
                send(io, "535 5.7.8 bad credentials\r\n");
            }
        } else if upper == "AUTH LOGIN" {
            send(io, "334 VXNlcm5hbWU6\r\n");
            read(io, &mut line);
            let user = b64(&line);
            send(io, "334 UGFzc3dvcmQ6\r\n");
            read(io, &mut line);
            let pass = b64(&line);
            log.lock().unwrap().push(format!("LOGIN:{user}|{pass}"));
            if mock.auth_ok {
                send(io, "235 ok\r\n");
            } else {
                send(io, &format!("535 no {user} {pass}\r\n"));
            }
        } else if upper.starts_with("MAIL FROM:") {
            send(io, "250 ok\r\n");
        } else if upper.starts_with("RCPT TO:") {
            if mock.reject_rcpt && cmd.contains("blocked") {
                send(io, "550 5.1.1 mailbox \u{7}unavailable\r\n");
            } else {
                send(io, "250 ok\r\n");
            }
        } else if upper == "DATA" {
            send(io, "354 go\r\n");
            let mut data = Vec::new();
            while read(io, &mut line) {
                if line == ".\r\n" {
                    break;
                }
                data.push(line.clone());
            }
            log.lock().unwrap().push(format!("DATA:{}", data.concat()));
            if mock.hostile_data_reply {
                use base64::prelude::*;
                let token = BASE64_STANDARD.encode(SECRET);
                let tail = "é".repeat(300);
                send(
                    io,
                    &format!(
                        "250 2.0.0 queued \u{1b}[31m {SECRET} {token} user@example.com 日本 {tail}\r\n"
                    ),
                );
            } else {
                send(io, "250 2.0.0 Ok: queued as MOCK1\r\n");
            }
        } else if upper == "QUIT" {
            send(io, "221 bye\r\n");
            return Next::Done;
        } else {
            send(io, "502 unknown\r\n");
        }
    }
    Next::Done
}

/// One session of the next client.
pub fn serve(
    listener: &TcpListener,
    mock: Mock,
    tls: Arc<tokio_rustls::rustls::ServerConfig>,
    log: Log,
) {
    use tokio_rustls::rustls::{ServerConnection, StreamOwned};
    let Ok((socket, _)) = listener.accept() else {
        return;
    };
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    if mock.implicit_tls {
        let mut io = BufReader::new(StreamOwned::new(
            ServerConnection::new(tls).unwrap(),
            socket,
        ));
        let _ = io.get_mut().write_all(b"220 mock ESMTP\r\n");
        talk(&mut io, mock, true, &log);
        return;
    }
    let mut io = BufReader::new(socket);
    let _ = io.get_mut().write_all(b"220 mock ESMTP\r\n");
    if let Next::Upgrade = talk(&mut io, mock, false, &log) {
        let socket = io.into_inner();
        let mut io = BufReader::new(StreamOwned::new(
            ServerConnection::new(tls).unwrap(),
            socket,
        ));
        talk(&mut io, mock, true, &log);
    }
}

#[allow(dead_code)]
pub fn start(mock: Mock) -> (SocketAddr, Log, thread::JoinHandle<()>, Vec<u8>) {
    let cert = rcgen::generate_simple_self_signed(vec!["mail.test".into()]).unwrap();
    let config = tls_config(&cert);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Log = Arc::default();
    let worker = {
        let log = log.clone();
        thread::spawn(move || serve(&listener, mock, config, log))
    };
    (addr, log, worker, cert.cert.der().to_vec())
}
