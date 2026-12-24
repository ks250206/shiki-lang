//! Stands in for a helper that misbehaves, for `tests/wit_call.rs`. The name
//! of the file selects how, because a helper gets no arguments.
use shiki_component_helper::wire;
use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn append(path: &Path, line: &str) {
    let file = OpenOptions::new().create(true).append(true).open(path);
    file.unwrap().write_all(line.as_bytes()).unwrap();
}

/// Passes everything on to the real helper and writes down what it saw.
fn trace(real: &str, log: &Path) -> ! {
    append(log, "start\n");
    let mut child = Command::new(real)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = child.stdin.take().unwrap();
    let mut from = child.stdout.take().unwrap();
    let replies = log.to_owned();
    std::thread::spawn(move || {
        let mut out = io::stdout().lock();
        while let Ok(Some(reply)) = wire::read(&mut from) {
            append(
                &replies,
                &format!("{}\n", String::from_utf8_lossy(&reply[0])),
            );
            let fields: Vec<_> = reply.iter().map(Vec::as_slice).collect();
            wire::write(&mut out, &wire::frame(&fields)).unwrap();
        }
    });
    let mut input = io::stdin().lock();
    while let Ok(Some(request)) = wire::read(&mut input) {
        append(log, &format!("{}\n", String::from_utf8_lossy(&request[0])));
        let fields: Vec<_> = request.iter().map(Vec::as_slice).collect();
        wire::write(&mut to, &wire::frame(&fields)).unwrap();
    }
    drop(to);
    child.wait().unwrap();
    std::process::exit(0);
}

fn close_output() {
    // SAFETY: this program does not use the output again.
    #[cfg(windows)]
    unsafe {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        drop(std::fs::File::from_raw_handle(io::stdout().as_raw_handle()));
    }
    // SAFETY: as above.
    #[cfg(unix)]
    unsafe {
        use std::os::fd::FromRawFd;
        drop(std::fs::File::from_raw_fd(1));
    }
}

fn main() {
    let me = std::env::current_exe().unwrap();
    // The process that `orphan` leaves behind.
    if std::env::args_os().len() > 1 {
        let start = Instant::now();
        while !me.with_file_name("release").exists() && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        return;
    }
    let mode = me.file_stem().unwrap().to_str().unwrap().to_owned();
    let marker = me.with_file_name("started");
    let starts = std::fs::read(&marker).map_or(0, |b| b.len());
    std::fs::write(&marker, vec![b'x'; starts + 1]).unwrap();
    let real = || std::fs::read_to_string(me.with_file_name("real")).unwrap();
    if mode == "trace" {
        trace(&real(), &me.with_file_name("trace.log"));
    }
    // From the second start on, `*-once` is the real helper.
    if mode.ends_with("-once") && starts > 0 {
        let status = Command::new(real()).status().unwrap();
        std::process::exit(status.code().unwrap_or(1));
    }
    let forever = || loop {
        std::thread::sleep(Duration::from_secs(60));
    };
    let (mut input, mut out) = (io::stdin().lock(), io::stdout().lock());
    while let Some(request) = wire::read(&mut input).unwrap() {
        let mut reply = |fields: &[&[u8]]| {
            wire::write(&mut out, &wire::frame(fields)).unwrap();
        };
        match (request[0].as_slice(), mode.as_str()) {
            (b"hello", "old") => reply(&[b"ok", b"shiki-component-helper/0"]),
            (b"hello", "mute") => forever(),
            (b"hello", _) => {
                let memory = match mode.as_str() {
                    "unlimited" => 0,
                    "generous" => wire::MEMORY as u64 + 1,
                    _ => wire::MEMORY as u64,
                };
                reply(&[
                    b"ok",
                    wire::PROTOCOL.as_bytes(),
                    wire::ENGINE.as_bytes(),
                    &memory.to_le_bytes(),
                ]);
                // Never reads the module, so the pipe fills up.
                if mode == "deaf" {
                    forever();
                }
            }
            (b"load", _) => reply(&[b"ok"]),
            (b"call", "crash-once") => {
                eprintln!("out of luck");
                std::process::exit(70);
            }
            // Ends, but leaves a process that keeps all three pipes open.
            (b"call", "orphan") => {
                Command::new(&me).arg("wait").spawn().unwrap();
                std::process::exit(71);
            }
            // Closes the output 200 ms after the deadline, and stays. The file
            // says how long it lived after the deadline.
            (b"call", "linger") => {
                let left = u64::from_le_bytes(request[4].as_slice().try_into().unwrap());
                let deadline = Instant::now() + Duration::from_micros(left);
                std::thread::sleep(Duration::from_micros(left) + Duration::from_millis(200));
                close_output();
                let beats = me.with_file_name("beats");
                loop {
                    append(&beats, &format!("{}\n", deadline.elapsed().as_millis()));
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            // Never answers. The file has the time of day of every sign of life.
            (b"call", "pulse") => loop {
                let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
                append(
                    &me.with_file_name("beats"),
                    &format!("{}\n", now.as_millis()),
                );
                std::thread::sleep(Duration::from_millis(5));
            },
            // Answers 100 ms after the deadline, with a valid result.
            (b"call", "late") => {
                let left = u64::from_le_bytes(request[4].as_slice().try_into().unwrap());
                std::thread::sleep(Duration::from_micros(left) + Duration::from_millis(100));
                reply(&[b"ok", &7i64.to_le_bytes()]);
            }
            (b"call", "garbage") => reply(&[b"ok", b"abc"]),
            _ => {}
        }
    }
}
