//! Stands in for a helper that misbehaves, for `tests/wit_call.rs`. The name
//! of the file selects how, because a helper gets no arguments.
use shiki_component_helper::wire;
use std::{io, process::Command, time::Duration};

fn main() {
    let me = std::env::current_exe().unwrap();
    let mode = me.file_stem().unwrap().to_str().unwrap().to_owned();
    let marker = me.with_file_name("started");
    let starts = std::fs::read(&marker).map_or(0, |b| b.len());
    std::fs::write(&marker, vec![b'x'; starts + 1]).unwrap();
    // From the second start on, `*-once` is the real helper.
    if mode.ends_with("-once") && starts > 0 {
        let real = std::fs::read_to_string(me.with_file_name("real")).unwrap();
        let status = Command::new(real).status().unwrap();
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
                reply(&[b"ok", wire::PROTOCOL.as_bytes()]);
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
