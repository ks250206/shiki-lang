//! One bounded exchange at a time. The event loop owns the process handle
//! even while the pipe thread is blocked writing a large request.
use super::*;
use shiki_compiler::stage2_query::{self, AnalysisRequest, AnalysisResponse};
use std::{
    env,
    io::BufReader,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
};

pub(super) enum Event {
    Input(io::Result<Option<Vec<u8>>>),
    Reply(i64, io::Result<Box<Analysis>>),
    Answer(i64, Response),
    Deadline(i64),
    Diagnostics(i64, BTreeMap<String, Vec<Value>>),
}

pub(super) struct Analysis {
    pub request: AnalysisRequest,
    pub response: AnalysisResponse,
    pub index: semantic::Index,
}

pub(super) struct Packet {
    request: AnalysisRequest,
    /// What `body` asks instead of `request` if a module uses `Simd`.
    view: Option<stage2_query::simd::View>,
    body: Vec<u8>,
}

impl Packet {
    pub fn new(id: i64, request: AnalysisRequest) -> Result<Self, String> {
        Self::encode(id, request, None)
    }

    pub fn encode(id: i64, request: AnalysisRequest, lookup: Option<&str>) -> Result<Self, String> {
        // The host frame reader caps the encoded payload, including JSON
        // escapes. Reject it locally before starting or touching a child.
        let mut names = std::collections::BTreeSet::new();
        for m in &request.modules {
            let name = m.key.split('\0').next().unwrap();
            if !names.insert(name) {
                return Err(format!("ambiguous module key: {name}"));
            }
        }
        let view = stage2_query::simd::View::new(&request);
        let sent = view.as_ref().map_or(&request, |v| v.request());
        let mut payload = json!({
            "schemaVersion":stage2_query::QUERY_SCHEMA_VERSION, "requestId":id,
            "documentVersion":request.document_version, "graphGeneration":request.graph_generation,
            "modules":sent.modules, "editor":true,
        });
        if let Some(name) = lookup {
            payload["lookup"] = json!(view.as_ref().map_or(name.into(), |v| v.name(name)));
        }
        let body = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        if body.len() > 16 << 20 {
            return Err("analysis snapshot exceeds 16 MiB".into());
        }
        Ok(Self {
            request,
            view,
            body,
        })
    }
}

pub(super) struct Worker {
    child: Child,
    requests: Option<mpsc::Sender<(i64, Packet)>>,
    pipes: Option<thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(events: mpsc::Sender<Event>, lookup: bool) -> io::Result<Self> {
        let binary = match env::var_os("SHIKI_STAGE2_BIN") {
            Some(path) => PathBuf::from(path),
            None => env::current_exe()?,
        };
        let mut cmd = Command::new(binary);
        cmd.arg("analysis");
        if !lookup {
            cmd.arg("--worker");
        }
        let child = cmd
            .env_remove("SHIKI_STAGE2_BIN")
            .env_remove("SHIKI_STAGE2_HANDOFF")
            .env("SHIKI_STAGE2_OFFLINE", "1")
            .env("SHIKI_NO_CACHE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (tx, rx) = mpsc::channel();
        let mut worker = Self {
            child,
            requests: Some(tx),
            pipes: None,
        };
        let mut input = worker.child.stdin.take().unwrap();
        let mut output = BufReader::new(worker.child.stdout.take().unwrap());
        worker.pipes = Some(thread::Builder::new().name("shiki-analysis".into()).spawn(
            move || {
                // ADR 0421 is a single JSON request over stdin. Never use
                // the command-line host handoff (it writes the inputs to disk).
                if lookup {
                    if let Ok((id, packet)) = rx.recv() {
                        let result = (|| {
                            input.write_all(&packet.body)?;
                            drop(input);
                            let mut bytes = Vec::new();
                            use std::io::Read;
                            output.take((128 << 20) + 1).read_to_end(&mut bytes)?;
                            if bytes.len() > 128 << 20 {
                                return Err(io::Error::other("oversized lookup reply"));
                            }
                            let response = parse(&bytes, packet.view.as_ref())?;
                            checked(packet.request, packet.view, response)
                        })();
                        let _ = events.send(Event::Reply(id, result));
                    }
                    return;
                }
                for (id, request) in rx {
                    let result = exchange(id, request, &mut input, &mut output);
                    let failed = result.is_err();
                    if events.send(Event::Reply(id, result)).is_err() || failed {
                        break;
                    }
                }
            },
        )?);
        Ok(worker)
    }

    pub fn send(&self, id: i64, request: Packet) -> io::Result<()> {
        self.requests
            .as_ref()
            .unwrap()
            .send((id, request))
            .map_err(|_| io::Error::other("analysis pipe closed"))
    }

    pub fn close_idle(&mut self) {
        // Let an idle child consume EOF. Drop remains the bounded fallback
        // for a child which stops reading between two exchanges.
        self.requests.take();
        for _ in 0..10 {
            if !matches!(self.child.try_wait(), Ok(None)) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.requests.take();
        // Kill before joining: a compiler stuck in either read or write
        // cannot observe EOF. Always reap, even after an independent crash.
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(thread) = self.pipes.take() {
            let _ = thread.join();
        }
    }
}

fn exchange(
    id: i64,
    packet: Packet,
    input: &mut impl Write,
    output: &mut impl io::BufRead,
) -> io::Result<Box<Analysis>> {
    let mut analysis = exchange_once(id, packet, input, output)?;
    if let Some(end) = analysis.layout_prefix() {
        let mut request = analysis.request.clone();
        request.modules[0].source.truncate(end);
        let packet = Packet::new(id, request).map_err(io::Error::other)?;
        let prefix = exchange_once(id, packet, input, output)?;
        for d in prefix.response.diagnostics {
            if d.code == "SHK-T001"
                && d.span.is_some_and(|s| s.file == 0 && s.end <= end)
                && !analysis.response.diagnostics.contains(&d)
            {
                analysis.response.diagnostics.push(d);
            }
        }
    }
    analysis
        .response
        .diagnostics
        .extend(analysis.missing_defaults());
    Ok(analysis)
}

fn exchange_once(
    id: i64,
    Packet {
        request,
        view,
        body,
    }: Packet,
    input: &mut impl Write,
    output: &mut impl io::BufRead,
) -> io::Result<Box<Analysis>> {
    write!(input, "Content-Length: {}\r\n\r\n", body.len())?;
    input.write_all(&body)?;
    input.flush()?;
    let bytes =
        read_frame(output, 128 << 20)?.ok_or_else(|| io::Error::other("analysis worker exited"))?;
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Reply {
        request_id: i64,
        result: AnalysisResponse,
    }
    let envelope: Reply = parse(&bytes, view.as_ref())?;
    if envelope.request_id != id {
        return Err(io::Error::other("analysis requestId mismatch"));
    }
    checked(request, view, envelope.result)
}

/// An answer as JSON, with the names that the user knows.
fn parse<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    view: Option<&stage2_query::simd::View>,
) -> io::Result<T> {
    let Some(view) = view else {
        return Ok(serde_json::from_slice(bytes)?);
    };
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    Ok(serde_json::from_str(&view.reply(text))?)
}

fn checked(
    request: AnalysisRequest,
    view: Option<stage2_query::simd::View>,
    response: AnalysisResponse,
) -> io::Result<Box<Analysis>> {
    let mut response = stage2_query::validate_analysis_response(
        response,
        request.document_version,
        request.graph_generation,
    )
    .map_err(|e| io::Error::other(e.to_string()))?;
    if let Some(view) = view {
        view.restore(&mut response);
    }
    if response.files.len() != request.modules.len()
        || response.files.iter().enumerate().any(|(i, f)| {
            f.file != i || f.path != request.modules[i].path || f.key != request.modules[i].key
        })
    {
        return Err(io::Error::other("analysis file map mismatch"));
    }
    scoped_imports::restore(&request.modules, &mut response);
    let mut analysis = Analysis {
        request,
        response,
        index: Default::default(),
    };
    analysis.index = analysis.build_index();
    Ok(Box::new(analysis))
}
