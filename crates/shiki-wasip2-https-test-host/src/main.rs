//! ADR 0459 test fixture. Only the transport address is substituted. A child
//! process verifies the on-wire Host and SNI independently of the WASI hook.
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use http::{Request, Response, header::HOST};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use std::{
    io::{Read, Write},
    net::SocketAddr,
    pin::Pin,
    process::{Child, Command, Stdio},
    sync::Arc,
    task::{Context as TaskContext, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{ClientConfig, RootCertStore, ServerConfig, pki_types::PrivatePkcs8KeyDer},
};
use wasmtime::{
    Engine, Store,
    component::{Component, Linker, ResourceTable},
};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::{
    Error, RequestOptions, WasiBody, WasiHttpCtx, WasiHttpCtxView, WasiHttpHooks, WasiHttpView,
    io::TokioIo,
    p2::bindings::{Proxy, http::types::Scheme},
};

type Io = Box<dyn Future<Output = Result<(), Error>> + Send>;
type SendResult = Box<dyn Future<Output = Result<(Response<WasiBody>, Io), Error>> + Send>;

struct Hooks {
    tls: SocketAddr,
    plain: SocketAddr,
    trust: TlsConnector,
}

async fn send(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    req: Request<WasiBody>,
) -> Result<Response<WasiBody>, Error> {
    let (mut tx, driver) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(driver);
    let res = tx.send_request(req).await?;
    Ok(res.map(|b| b.map_err(Error::from).boxed_unsync()))
}

impl WasiHttpHooks for Hooks {
    fn send_request(
        &mut self,
        req: Request<WasiBody>,
        _: Option<RequestOptions>,
        io: Io,
    ) -> SendResult {
        let authority = req.uri().authority().unwrap().as_str().to_owned();
        let tls = req.uri().scheme_str() == Some("https");
        println!(
            "hook {} {authority} {}",
            req.uri().scheme_str().unwrap(),
            req.uri().path_and_query().unwrap()
        );
        let dst = if tls { self.tls } else { self.plain };
        let connector = self.trust.clone();
        Box::new(async move {
            let host = req.uri().host().unwrap();
            let port = req.uri().port_u16().unwrap_or(if tls { 443 } else { 80 });
            if !matches!(
                (tls, host, port),
                (
                    true,
                    "api.test" | "other.test" | "xn--bcher-kva.test",
                    443 | 8443
                ) | (false, "plain.example.org" | "127.0.0.1", 80 | 8080)
            ) {
                return Err(Error::HttpRequestUriInvalid);
            }
            // No timing dependency on the local TLS handshake. The guest must
            // drop the pending response future when its deadline fires.
            if req.uri().path() == "/stall" {
                return std::future::pending().await;
            }
            let socket = TcpStream::connect(dst).await.map_err(Error::Connect)?;
            let response = if tls {
                let name = host.to_owned().try_into().unwrap();
                // Observe verification at the client before the guest resumes.
                // The server can receive the TLS alert after the guest exits.
                let stream = connector.connect(name, socket).await.map_err(|e| {
                    if let Some(tokio_rustls::rustls::Error::InvalidCertificate(reason)) =
                        e.get_ref().and_then(|error| error.downcast_ref())
                    {
                        eprintln!("certificate rejected: {reason:?}");
                    }
                    Error::Tls(e)
                })?;
                send(stream, req).await?
            } else {
                send(socket, req).await?
            };
            Ok((response, io))
        })
    }
}

struct State {
    table: ResourceTable,
    wasi: WasiCtx,
    http: WasiHttpCtx,
    hooks: Hooks,
    limits: wasmtime::StoreLimits,
}
impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}
impl WasiHttpView for State {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: &mut self.hooks,
        }
    }
}

// No size hint and no whole-body allocation. Delayed frames put the CRLF
// and a UTF-8 scalar across separate network reads. The last event arrives
// before EOF, which is deliberately withheld.
const LARGE: usize = 20 * 1024 * 1024;
enum Frames {
    Bytes(Full<Bytes>),
    Large(usize),
    Events(usize, Pin<Box<tokio::time::Sleep>>),
    Stall,
}
impl Body for Frames {
    type Data = Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let data = match &mut *self {
            Self::Bytes(body) => return Pin::new(body).poll_frame(cx),
            Self::Large(0) => return Poll::Ready(None),
            Self::Large(left) => {
                *left -= 16384;
                Bytes::from_static(&[7; 16384])
            }
            Self::Events(index, delay) => {
                let parts: &[&[u8]] = &[
                    b"id: 42\r",
                    b"\nda",
                    b"ta: \xe9",
                    b"\x9b\xaa\r\n",
                    b"data: end\n\n",
                ];
                if *index == parts.len() || delay.as_mut().poll(cx).is_pending() {
                    return Poll::Pending;
                }
                let bytes = Bytes::from_static(parts[*index]);
                *index += 1;
                *delay = Box::pin(tokio::time::sleep(std::time::Duration::from_millis(12)));
                bytes
            }
            Self::Stall => return Poll::Pending,
        };
        Poll::Ready(Some(Ok(Frame::data(data))))
    }
    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            Self::Bytes(body) => body.size_hint(),
            _ => Default::default(),
        }
    }
}

async fn verify_large<B: Body<Data = Bytes> + Unpin>(mut body: B) -> Result<()>
where
    B::Error: std::fmt::Debug,
{
    let mut n = 0;
    while let Some(frame) = body.frame().await {
        let data = frame
            .map_err(|e| anyhow::anyhow!("{e:?}"))?
            .into_data()
            .unwrap();
        ensure!(data.iter().all(|&b| b == 7));
        n += data.len();
    }
    ensure!(n == LARGE, "received {n}");
    Ok(())
}

async fn respond(
    req: Request<hyper::body::Incoming>,
    sni: Option<String>,
) -> Result<Response<Frames>> {
    ensure!(req.headers().get_all(HOST).iter().count() == 1);
    let host = req.headers()[HOST].to_str()?;
    if let Some(name) = &sni {
        ensure!(host.split(':').next() == Some(name.as_str()));
    }
    let path = req.uri().path();
    let mut res = Response::builder();
    match path {
        "/large" => {
            ensure!(req.method() == "POST" && req.headers()["transfer-encoding"] == "chunked");
            verify_large(req.into_body()).await?;
            eprintln!("verified chunked upload {LARGE}");
            return Ok(res.status(201).body(Frames::Large(LARGE))?);
        }
        // #1128. An upload that declares its length, complete or aborted.
        "/sized" | "/short" => {
            ensure!(!req.headers().contains_key("transfer-encoding"));
            let length = req.headers()["content-length"].to_str()?.to_owned();
            let complete = path == "/sized";
            let body = req.into_body().collect().await;
            if body.is_ok() && !complete {
                eprintln!("accepted a short upload {length}");
            }
            let text = match body {
                Ok(body) => format!("{length} {}", body.to_bytes().len()),
                Err(_) => {
                    eprintln!("aborted sized upload {length}");
                    length
                }
            };
            return Ok(res.body(Frames::Bytes(Full::new(text.into())))?);
        }
        "/events" => {
            return Ok(res
                .header("content-type", "text/event-stream")
                .body(Frames::Events(
                    0,
                    Box::pin(tokio::time::sleep(std::time::Duration::ZERO)),
                ))?);
        }
        "/idle" => return Ok(res.body(Frames::Stall)?),
        "/no-read" => {
            eprintln!("stalled upload");
            std::future::pending::<()>().await;
        }
        "/lines" => {
            return Ok(res.body(Frames::Bytes(Full::new(Bytes::from_static(b"\r\nx\ny!z"))))?);
        }
        _ => (),
    }
    const LIMIT: usize = 16 * 1024 * 1024;
    let mut expected = vec![];
    let data = match path {
        "/full" | "/overflow" => vec![7; LIMIT + usize::from(path == "/overflow")],
        "/sink" => {
            ensure!(req.method() == "POST");
            expected = vec![7; LIMIT];
            vec![]
        }
        "/r301" | "/r302" | "/r303" | "/r307" | "/r308" => {
            let code = path[2..].parse::<u16>()?;
            ensure!(req.method() == "POST");
            ensure!(req.headers()["content-type"] == "application/octet-stream");
            expected = vec![0, 255];
            res = res.status(code).header("location", format!("/after{code}"));
            vec![]
        }
        "/after301" | "/after302" | "/after303" => {
            ensure!(req.method() == "GET");
            ensure!(!req.headers().contains_key("content-type"));
            vec![]
        }
        "/after307" | "/after308" => {
            ensure!(req.method() == "POST");
            ensure!(req.headers()["content-type"] == "application/octet-stream");
            expected = vec![0, 255];
            vec![]
        }
        "/no-location" | "/two-locations" | "/limit" | "/step" => {
            res = res.status(302);
            res = match path {
                "/two-locations" => res.header("location", "/one").header("location", "/two"),
                "/limit" => res.header("location", "/step"),
                "/step" => res.header("location", "/beyond-limit"),
                _ => res,
            };
            vec![]
        }
        "/first" => {
            ensure!(req.headers()["authorization"] == "Bearer first");
            ensure!(req.headers()["cookie"] == "user=first");
            res = res.header("set-cookie", "sid=first; Secure; Path=/");
            vec![]
        }
        "/next" => {
            ensure!(!req.headers().contains_key("authorization"));
            ensure!(!req.headers().contains_key("cookie"));
            vec![]
        }
        "/gzip" => {
            res = res.header("content-encoding", "gzip");
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(b"decoded")?;
            encoder.finish()?
        }
        "/post" => {
            ensure!(req.method() == "POST" && req.uri().query() == Some("a=1"));
            res = res.status(201).header("x-pair", "a").header("x-pair", "b");
            expected = vec![0, 255];
            expected.clone()
        }
        "/cookie" => {
            ensure!(req.headers()["cookie"] == "sid=ok");
            b"cookie".to_vec()
        }
        "/cross" | "/port" | "/down" | "/same" | "/loop" => {
            let location = match path {
                "/cross" => "//other.test/private",
                "/port" => "https://api.test:8443/private",
                "/down" => "http://plain.example.org/private",
                "/loop" => "/loop",
                _ => "/cookie",
            };
            res = res
                .status(302)
                .header("location", location)
                .header("set-cookie", "sid=ok; Secure; Path=/");
            vec![]
        }
        "/missing" => {
            res = res.status(404);
            vec![]
        }
        _ => host.as_bytes().to_vec(),
    };
    eprintln!(
        "wire {host} {} {}",
        req.method(),
        req.uri().path_and_query().unwrap()
    );
    let body = req.into_body().collect().await?.to_bytes();
    ensure!(body == expected);
    Ok(res.body(Frames::Bytes(Full::new(Bytes::from(data))))?)
}

async fn serve(stream: impl AsyncRead + AsyncWrite + Unpin, sni: Option<String>) -> Result<()> {
    hyper::server::conn::http1::Builder::new()
        .serve_connection(
            TokioIo::new(stream),
            hyper::service::service_fn(move |req| respond(req, sni.clone())),
        )
        .await?;
    Ok(())
}

async fn server() -> Result<()> {
    let tls = TcpListener::bind("127.0.0.1:0").await?;
    let plain = TcpListener::bind("127.0.0.1:0").await?;
    let mut ca = CertificateParams::new(Vec::<String>::new())?;
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let signing = KeyPair::generate()?;
    let root = ca.self_signed(&signing)?;
    let issuer = Issuer::new(ca, signing);
    let key = KeyPair::generate()?;
    let mut cert = CertificateParams::new(vec![
        "api.test".into(),
        "xn--bcher-kva.test".into(),
        "localhost".into(),
    ])?;
    let now = time::OffsetDateTime::now_utc();
    cert.not_before = now - time::Duration::hours(1);
    cert.not_after = now + time::Duration::hours(1);
    let leaf = cert.signed_by(&key, &issuer)?;
    let config = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.der().clone()],
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )?;
    let accept = TlsAcceptor::from(Arc::new(config));
    // Only the public root and ephemeral loopback ports cross this pipe.
    {
        let mut out = std::io::stdout().lock();
        for n in [
            tls.local_addr()?.port(),
            plain.local_addr()?.port(),
            root.der().len() as u16,
        ] {
            out.write_all(&n.to_be_bytes())?;
        }
        out.write_all(root.der())?;
        out.flush()?;
    }
    loop {
        tokio::select! {
            conn=tls.accept()=> {
                let sock=conn?.0;
                let accept=accept.clone();
                tokio::spawn(async move {
                    match accept.accept(sock).await {
                        Ok(stream)=>{
                            let name=stream.get_ref().1.server_name().unwrap().to_owned();
                            if let Err(e) = serve(stream,Some(name)).await {
                                // An aborted body intentionally closes HTTP/1 before EOF.
                                eprintln!("connection ended: {e}");
                            }
                        }
                        Err(e)=>eprintln!("TLS rejected: {e}"),
                    }
                });
            }
            conn=plain.accept()=>{let sock=conn?.0;tokio::spawn(serve(sock,None));}
        }
    }
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let world = args.next().context("cli, http or server")?;
    if world == "server" {
        return server().await;
    }
    let mut child = Server(
        Command::new(std::env::current_exe()?)
            .arg("server")
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let pipe = child.0.stdout.as_mut().unwrap();
    let mut read_num = || -> Result<u16> {
        let mut b = [0; 2];
        pipe.read_exact(&mut b)?;
        Ok(u16::from_be_bytes(b))
    };
    let tls = ([127, 0, 0, 1], read_num()?).into();
    let plain = ([127, 0, 0, 1], read_num()?).into();
    let mut root = vec![0; read_num()? as usize];
    pipe.read_exact(&mut root)?;
    let mut roots = RootCertStore::empty();
    let file = args.next().context("component path")?;
    let mode = args.next().unwrap_or_default();
    if mode != "untrusted" {
        roots.add(root.into())?;
    }
    let trust = TlsConnector::from(Arc::new(
        ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth(),
    ));
    let state = State {
        table: ResourceTable::new(),
        wasi: WasiCtx::builder().inherit_stdio().build(),
        http: WasiHttpCtx::new(),
        hooks: Hooks { tls, plain, trust },
        limits: wasmtime::StoreLimitsBuilder::new()
            .memory_size(8 << 20)
            .build(),
    };
    let mut config = wasmtime::Config::new();
    config.cranelift_opt_level(wasmtime::OptLevel::None);
    let engine = Engine::new(&config)?;
    let mut linker = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)?;
    let component = Component::from_file(&engine, file)?;
    let mut store = Store::new(&engine, state);
    if mode == "stream" || mode == "relay" {
        store.limiter(|s| &mut s.limits);
    }
    store.data_mut().table.set_max_capacity(40);
    store.set_max_component_handles(40);
    if world == "cli" {
        let cmd = wasmtime_wasi::p2::bindings::Command::instantiate_async(
            &mut store, &component, &linker,
        )
        .await?;
        let run = cmd.wasi_cli_run().call_run(&mut store);
        let result = if mode == "stream" {
            tokio::time::timeout(std::time::Duration::from_secs(30), run).await?
        } else {
            run.await
        };
        ensure!(result?.is_ok());
    } else {
        ensure!(world == "http");
        let proxy = Proxy::instantiate_async(&mut store, &component, &linker).await?;
        let paths: &[&str] = if mode == "relay" {
            &[
                "/large", "/events", "/abort", "/stalled", "/whole", "/large", "/events",
            ]
        } else if mode == "reuse" {
            &["/first", "/next", "/next"]
        } else {
            &["/"]
        };
        for &path in paths {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let mut req = Request::builder().uri(format!("http://incoming.test{path}"));
            if path == "/first" {
                req = req
                    .header("authorization", "Bearer first")
                    .header("cookie", "user=first");
            }
            let req = if path == "/large" {
                req.method("POST").body(Frames::Large(LARGE))?
            } else {
                req.body(Frames::Bytes(Full::new(Bytes::new())))?
            };
            let req = store
                .data_mut()
                .http()
                .new_incoming_request(Scheme::Http, req)?;
            let out = store.data_mut().http().new_response_outparam(tx)?;
            let handle = proxy
                .wasi_http_incoming_handler()
                .call_handle(&mut store, req, out);
            let receive = async {
                let res = rx.await??;
                ensure!(res.status() == 200, "response {}", res.status());
                match path {
                    "/large" => verify_large(res.into_body()).await?,
                    "/events" => {
                        ensure!(res.headers()["content-type"] == "text/event-stream");
                        let text = res.into_body().collect().await?.to_bytes();
                        ensure!(text == "data: hello\n\n", "event {text:?}");
                    }
                    "/abort" | "/stalled" => ensure!(res.into_body().collect().await.is_err()),
                    "/whole" => ensure!(res.into_body().collect().await?.to_bytes() == "whole"),
                    _ => {
                        res.into_body().collect().await?;
                    }
                }
                Ok::<_, anyhow::Error>(())
            };
            if path == "/stalled" {
                // Deliberately withhold all response credit until the handler
                // returns. Blocking drop would deadlock here.
                tokio::time::timeout(std::time::Duration::from_secs(3), handle).await??;
                receive.await?;
            } else {
                let (called, read) = tokio::join!(handle, receive);
                called?;
                read?;
            }
            ensure!(
                store.data().table.is_empty(),
                "live resources after {path}: {}",
                store.data().table.len()
            );
        }
    }
    ensure!(
        store.data().table.is_empty(),
        "live resources: {}",
        store.data().table.len()
    );
    Ok(())
}
