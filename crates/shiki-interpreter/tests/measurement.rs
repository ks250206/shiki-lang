use serde_json::json;
use shiki_interpreter::{Policy, check};
use shiki_syntax::{Fallible, load};

fn run(src: &str, grants: serde_json::Value) -> Fallible<String> {
    let program = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into()))?;
    let policy: Policy = serde_json::from_value(grants).unwrap();
    let mut out = vec![];
    check(&program)?.run_with(&mut out, &policy)?;
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn fixed_milliseconds_keep_the_zone_and_cover_negative_instants() {
    run(
        r#"
import std.time
fn test_clock() -> Result[Bool, String] {
  let t = time.parse("2026-01-01T19:31:58.41Z")?
  assert time.format(t, "UTC")? == "2026-01-01T19:31:58.41Z"
  assert time.format_millis(t, "UTC")? == "2026-01-01T19:31:58.410Z"
  assert time.format_millis(t, "Asia/Tokyo")? == "2026-01-02T04:31:58.410+09:00"
  assert time.format_millis(time.from_millis(0)?, "UTC")? == "1970-01-01T00:00:00.000Z"
  assert time.format_millis(time.from_millis(-999)?, "UTC")? == "1969-12-31T23:59:59.001Z"
  assert time.format_millis(t,"Missing/Region").is_err()
  Ok(true)
}
fn main() { assert test_clock().unwrap_or(false) }
"#,
        json!({}),
    )
    .unwrap();
}

#[test]
fn serial_effect_and_exact_port_grants_are_independent() {
    let source = r#"async fn main() effects { Async, Console, Serial } {
  let result = await Serial.open("COM1", 9600, 50)
  match result {
    Ok(port) => println("unexpected"),
    Err(reason) => println(reason),
  }
}"#;
    for grants in [json!({}), json!({"serial_ports":["COM10"]})] {
        assert_eq!(
            run(source, grants).unwrap(),
            "permission denied: Serial.open\n"
        );
    }
    assert_eq!(
        run(&source.replace(", Serial", ""), json!({}))
            .unwrap_err()
            .code,
        "SHK-E001"
    );
    run(
        r#"
async fn main() effects { Async, Serial } {
  assert (await Serial.open("mock", 0, 1)).is_err()
  assert (await Serial.open("mock", 9600, -1)).is_err()
  assert (await Serial.open_with("mock", 9600, 8, "invalid", 1, 100)).is_err()
  assert (await Serial.open_with("mock", 9600, 9, "even", 1, 100)).is_err()
  assert (await Serial.open_with("mock", 9600, 7, "odd", 0, 100)).is_err()
}
"#,
        json!({"serial_ports":["mock"]}),
    )
    .unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn pseudo_terminal_exchanges_raw_bytes_and_obeys_timeouts() {
    use std::{os::fd::AsRawFd, time::Duration};
    let (mut master, peer) = serial2::SerialPort::pair().unwrap();
    let name = std::fs::read_link(format!("/proc/self/fd/{}", peer.as_raw_fd())).unwrap();
    master.set_read_timeout(Duration::from_secs(2)).unwrap();
    master.write_all(&[0, 10, 128, 255]).unwrap();
    let src = r#"
async fn probe() -> Result[Bool,String] effects { Async, Serial } {
  let p = (await Serial.open_with("PORT", 115200, 8, "none", 1, 30000))?
  assert (await Serial.read(p, 0)).is_err()
  assert (await Serial.read(p, 9)).is_err()
  let data = (await Serial.read(p, 8))?
  assert data == [0,10,128,255]
  assert (await Serial.write(p, [-1])).is_err()
  assert (await Serial.write(p, [256])).is_err()
  let _ = (await Serial.write(p, data))?
  assert (await Task.timeout(10, Serial.read(p, 1))) == Err("timeout")
  assert (await Serial.read(p, 1)) == Err("serial timeout")
  let _ = (await Serial.close(p))?
  assert (await Serial.read(p, 1)).is_err()
  assert (await Serial.write(p, [2])).is_err()
  Ok(true)
}
async fn main() effects { Async, Serial, Console } { println(await probe()) }
"#
    .replace("PORT", name.to_str().unwrap());
    let start = std::time::Instant::now();
    let result = run(
        &src,
        json!({"serial_ports":[name],"timeout_ms":100,"receive_limit":8}),
    )
    .unwrap();
    assert_eq!(result, "Ok(true)\n");
    assert!(start.elapsed() >= Duration::from_millis(40));
    assert!(start.elapsed() < Duration::from_secs(5));
    let mut bytes = [0; 4];
    master.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, [0, 10, 128, 255]);
}
