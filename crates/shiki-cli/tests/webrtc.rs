use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
};

const EXAMPLE: &str = include_str!("../../../examples/webrtc.shiki");
const LOCAL: &str = "127.0.0.1:49020";
const PEER: &str = "127.0.0.1:49021";

fn cli(src: &str, grants: Option<Value>) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.shiki");
    fs::write(&file, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shiki"));
    if let Some(grants) = grants {
        let policy = dir.path().join("policy.json");
        fs::write(&policy, grants.to_string()).unwrap();
        cmd.arg("run").arg(&file).arg("--policy").arg(policy);
    } else {
        cmd.arg("check").arg(&file).args(["--format", "json"]);
    }
    cmd.output().unwrap()
}

fn run(src: &str, grants: Value) -> String {
    let output = cli(src, Some(grants));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn network_is_required_and_message_types_are_checked() {
    assert!(cli(EXAMPLE, None).status.success());
    let local = "struct Config { loopback: Bool }
        fn main() { let WebRtc = Config { loopback: true }; assert WebRtc.loopback }";
    assert!(cli(local, None).status.success());
    for (bad, code) in [
        (EXAMPLE.replace(", Network", ""), "SHK-E001"),
        (EXAMPLE.replace("Async, ", ""), "SHK-E001"),
        (EXAMPLE.replace("loopback_bytes", "loopback"), "SHK-T001"),
        (EXAMPLE.replace("loopback(", "loopback_bytes("), "SHK-T001"),
        (EXAMPLE.replace("(a, b, [", "(a, ["), "SHK-T002"),
    ] {
        let out = cli(&bad, None);
        assert_eq!(out.status.code(), Some(1), "{bad}");
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], code, "{bad}: {err}");
    }
}

#[test]
fn no_implicit_udp_rights_or_external_candidates() {
    let denied = "Err(\"permission denied: WebRtc.loopback\")\nErr(\"permission denied: WebRtc.loopback_bytes\")\n";
    for grants in [
        json!({}),
        json!({"network":[LOCAL,PEER],"listen":[LOCAL,PEER]}),
        json!({"webrtc":[[PEER,LOCAL]]}),
        json!({"webrtc":[[LOCAL,"127.0.0.1:1"],["127.0.0.1:1",PEER]]}),
    ] {
        assert_eq!(run(EXAMPLE, grants), denied);
    }
    for peer in [
        LOCAL,
        "127.0.0.1:0",
        "0.0.0.0:49021",
        "192.0.2.4:49021",
        "[::1]:49021",
    ] {
        let src = EXAMPLE.replace(PEER, peer);
        assert_eq!(run(&src, json!({"webrtc":[[LOCAL,peer]]})), denied);
    }
    let src = r#"async fn main() effects { Async, Network, Console } {
        println(await Tcp.exchange("127.0.0.1:49020", "hi"))
    }"#;
    assert_eq!(
        run(src, json!({"webrtc":[[LOCAL,PEER]]})),
        "Err(\"permission denied: Tcp.exchange\")\n"
    );
}

#[test]
#[cfg(not(feature = "webrtc"))]
fn an_authorized_call_on_the_default_build_reports_the_missing_feature() {
    let policy =
        serde_json::from_str(include_str!("../../../examples/webrtc-policy.json")).unwrap();
    assert_eq!(
        run(EXAMPLE, policy),
        "Err(\"WebRTC requires a CLI built with --features webrtc\")\n".repeat(2)
    );
}

#[cfg(feature = "webrtc")]
mod enabled {
    use super::*;
    use std::net::{SocketAddr, UdpSocket};

    // Each test releases an ephemeral pair, runs the CLI on those ports, then
    // checks that both can be rebound. Keep other tests from claiming the pair
    // between those steps.
    static PORTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn source(a: SocketAddr, b: SocketAddr) -> String {
        EXAMPLE
            .replace(LOCAL, "LOCAL")
            .replace(PEER, &b.to_string())
            .replace("LOCAL", &a.to_string())
    }
    fn sockets() -> (UdpSocket, UdpSocket) {
        (
            UdpSocket::bind("127.0.0.1:0").unwrap(),
            UdpSocket::bind("127.0.0.1:0").unwrap(),
        )
    }
    fn assert_released(a: SocketAddr, b: SocketAddr) {
        let _left = UdpSocket::bind(a).unwrap();
        let _right = UdpSocket::bind(b).unwrap();
    }

    #[test]
    fn real_ordered_data_channels_round_trip_unicode_and_binary_on_the_same_ports() {
        let _ports = PORTS.lock().unwrap_or_else(|e| e.into_inner());
        let (left, right) = sockets();
        let (a, b) = (left.local_addr().unwrap(), right.local_addr().unwrap());
        drop((left, right));
        let grants = json!({"webrtc":[[a,b]]});
        assert_eq!(
            run(&source(a, b), grants.clone()),
            "Ok([\"温度 23.5\", \"測定終了\"])\nOk([[0, 128, 255], [42]])\n"
        );
        assert_released(a, b);
        let payload = "x".repeat(16384);
        let series = (0..32)
            .map(|i| format!("\"{i}\""))
            .collect::<Vec<_>>()
            .join(",");
        let src = format!(
            r#"async fn main() effects {{ Async, Network, Console }} {{
            let s = "{payload}"
            let messages = [s,s,s,s]
            let received = await WebRtc.loopback("{a}", "{b}", messages)
            println(received == Ok(messages))
            let series = [{series}]
            let echo = await WebRtc.loopback("{a}", "{b}", series)
            println(echo == Ok(series))
            println(await WebRtc.loopback("{a}", "{b}", ["one", "", "three"]))
            println(await WebRtc.loopback_bytes("{a}", "{b}", [[], [42]]))
        }}"#
        );
        assert_eq!(
            run(&src, grants),
            "true\ntrue\nErr(\"WebRTC messages must not be empty\")\nErr(\"WebRTC messages must not be empty\")\n"
        );
        assert_released(a, b);
    }

    #[test]
    fn validation_precedes_binding_and_does_not_send_to_an_occupied_port() {
        let _ports = PORTS.lock().unwrap_or_else(|e| e.into_inner());
        let (left, right) = sockets();
        let (a, b) = (left.local_addr().unwrap(), right.local_addr().unwrap());
        let too_long = "界".repeat(5462);
        let too_many = ["\"a\""; 33].join(",");
        let src = format!(
            r#"async fn main() effects {{ Async, Network, Console }} {{
            let a = "{a}"
            let b = "{b}"
            let s = "{}"
            println(await WebRtc.loopback(a,b,[]))
            println(await WebRtc.loopback(a,b,[{too_many}]))
            println(await WebRtc.loopback(a,b,["{too_long}"]))
            println(await WebRtc.loopback(a,b,[s,s,s,s,"a"]))
            println(await WebRtc.loopback_bytes(a,b,[[1],[-1]]))
            println(await WebRtc.loopback_bytes(a,b,[[256]]))
        }}"#,
            "x".repeat(16384)
        );
        let grants = json!({"webrtc":[[a,b]]});
        let out = run(&src, grants.clone());
        assert_eq!(
            out.matches("Err(\"WebRTC expects 1..32 messages\")")
                .count(),
            2,
            "{out}"
        );
        assert_eq!(
            out.matches("Err(\"WebRTC exceeds 16 KiB per message or 64 KiB total\")")
                .count(),
            2,
            "{out}"
        );
        assert_eq!(
            out.matches("Err(\"WebRTC expects bytes in 0..255\")")
                .count(),
            2,
            "{out}"
        );
        drop(left);
        assert_eq!(run(&source(a, b), grants).matches("Err(").count(), 2);
        right.set_nonblocking(true).unwrap();
        let err = right.recv_from(&mut [0; 64]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
        // Only the first port could be held by the CLI after the second
        // bind failed. Keep our own socket bound throughout this assertion.
        let _left = UdpSocket::bind(a).unwrap();
    }

    #[test]
    fn expired_task_leaves_no_background_driver() {
        let _ports = PORTS.lock().unwrap_or_else(|e| e.into_inner());
        let (left, right) = sockets();
        let (a, b) = (left.local_addr().unwrap(), right.local_addr().unwrap());
        drop((left, right));
        let src = format!(
            r#"async fn main() effects {{ Async, Network, Console }} {{
            println(await Task.timeout(0, WebRtc.loopback("{a}", "{b}", ["cancel"])))
            println(await WebRtc.loopback("{a}", "{b}", ["reuse"]))
        }}"#
        );
        assert_eq!(
            run(&src, json!({"webrtc":[[a,b]]})),
            "Err(\"timeout\")\nOk([\"reuse\"])\n"
        );
        assert_released(a, b);
    }
}
