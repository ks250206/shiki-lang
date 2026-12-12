use serde_json::{Value, json};
use shiki_interpreter::{Policy, check};
use shiki_syntax::load;
use std::{fs, net::TcpListener};

fn run(src: &str, policy: &Policy) -> String {
    let p = load(src, |_, _| Err(std::io::ErrorKind::NotFound.into())).unwrap();
    let mut out = vec![];
    check(&p).unwrap().run_with(&mut out, policy).unwrap();
    String::from_utf8(out).unwrap()
}

fn address() -> String {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}

fn grants(addr: &str) -> Value {
    json!({"listen":[addr],"network":[addr]})
}

#[test]
fn route_and_middleware_without_network() {
    assert_eq!(
        run(
            include_str!("../../../examples/http.shiki"),
            &Policy::default()
        ),
        "404\nOk({\"error\":\"missing\"})\n"
    );
}

fn exercise(is_tls: bool) {
    let addr = address();
    let mut rules = grants(&addr);
    let dir = tempfile::tempdir().unwrap();
    if is_tls {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        fs::write(dir.path().join("cert.der"), cert.cert.der()).unwrap();
        fs::write(dir.path().join("key.der"), cert.signing_key.serialize_der()).unwrap();
        rules["tls"] =
            json!([{"address":addr,"name":"localhost","ca_der":cert.cert.der().as_ref()}]);
        rules["tls_listen"] = json!([{"address":addr,"certificate":"cert.der","key":"key.der"}]);
    }
    let file = dir.path().join("policy.json");
    fs::write(&file, rules.to_string()).unwrap();
    let policy = Policy::load(file.to_str().unwrap()).unwrap();
    let src=r#"
import std.http
import std.web

fn handle(req: http.Request) -> http.Response {
  assert req.method == "PATCH" && req.path == "/samples?q=1"
  assert http.header_values(req.headers, "X-Count") == ["a", "b"]
  http.Response { status: 422, headers: [("x-reason", "one"), ("x-reason", "two")], body: req.body }
}

async fn server_task(s: HttpServer) -> Result[Unit, String] effects { Async, Network } {
  await web.serve(s, handle, 3)
}

async fn send(client: HttpClient, n: Int) -> Result[Unit, String] effects { Async, Network } {
  let input = http.Request { method: "PATCH", path: "/samples?q=1", headers: [("X-count","a"),("x-count","b")], body: [n,0,255] }
  let response = (await web.send(client, input))?
  assert response.status == 422 && response.body == input.body
  assert http.header_values(response.headers, "X-Reason") == ["one","two"]
  Ok(())
}

async fn client() -> Result[Unit, String] effects { Async, Network } {
  let c = (await OPEN)?
  assert (await Http.protocol(c))? == "PROTOCOL"
  let responses = await Task.join(send(c,10),send(c,20))
  assert responses[0].is_ok() && responses[1].is_ok()
  (await send(c, 30))?
  (await Http.disconnect(c))?
  assert (await send(c, 40)).is_err()
  Ok(())
}

async fn main() effects { Async, Network, Console } {
  let listening = await LISTEN("ADDR")
  match listening {
    Err(message) => println(message),
    Ok(server) => {
      let pair = await Task.join(server_task(server), client())
      println(pair)
      println(await Http.close(server))
      assert (await Http.accept(server)).is_err()
    },
  }
}
"#.replace("OPEN",if is_tls {r#"Http2.connect("localhost","ADDR")"#}else{r#"Http.connect("ADDR")"#})
.replace("LISTEN",if is_tls {"Https.listen"}else{"Http.listen"})
.replace("PROTOCOL",if is_tls {"HTTP/2"}else{"HTTP/1.1"}).replace("ADDR",&addr);
    assert_eq!(run(&src, &policy), "[Ok(()), Ok(())]\nOk(())\n");
    TcpListener::bind(addr).unwrap();
}

#[test]
fn keep_alive_and_repeated_headers() {
    exercise(false);
}
#[test]
fn tls_termination_http2_and_multiplexing() {
    exercise(true);
}

#[test]
fn grants_are_independent_and_http_callbacks_require_network() {
    let addr = address();
    let src = r#"async fn main() effects { Async, Network, Console } {
      println((await Https.listen("ADDR")).is_err())
      println((await Https.connect("localhost","ADDR")).is_err())
      println((await Http.listen("0.0.0.0:9999")).is_err())
      println((await Http.listen("127.0.0.1:0")).is_err())
    }"#
    .replace("ADDR", &addr);
    let policy = serde_json::from_value(grants(&addr)).unwrap();
    assert_eq!(run(&src, &policy), "true\ntrue\ntrue\ntrue\n");
    let p = shiki_syntax::parse(
        "async fn main() effects { Async } { let _ = await Http.listen(\"127.0.0.1:9999\") }",
    )
    .unwrap();
    assert_eq!(check(&p).err().unwrap().code, "SHK-E001");
}

#[test]
fn invalid_response_can_be_corrected_but_not_sent_twice() {
    let addr = address();
    let src = r#"
    import std.http
    import std.web
    async fn server(s: HttpServer) -> Result[Unit,String] effects { Async, Network } {
      let req = (await web.accept(s))?.ok_or("idle")?
      assert (await Http.respond(req.exchange, 600, [], [])).is_err()
      assert (await Http.respond(req.exchange, 204, [], [1])).is_err()
      assert (await Http.respond(req.exchange, 200, [("Content-Length","5")], [])).is_err()
      assert (await Http.respond(req.exchange, 200, [("x","a\nb")], [])).is_err()
      assert (await Http.respond(req.exchange, 200, [], [256])).is_err()
      (await Http.respond(req.exchange, 404, [], [255]))?
      assert (await Http.respond(req.exchange, 200, [], [])).is_err()
      Ok(())
    }
    async fn client() -> Result[Unit,String] effects { Async, Network } {
      let reply = (await web.request("ADDR", http.request("GET","/")))?
      assert reply.status == 404 && reply.body == [255]
      Ok(())
    }
    async fn main() -> Result[Unit, String] effects { Async, Network, Console } {
      let s = (await Http.listen("ADDR"))?
      assert (await Task.timeout(5, Http.accept(s))).is_err()
      println(await Task.join(server(s),client()))
      await Http.close(s)
    }"#
    .replace("ADDR", &addr);
    assert_eq!(
        run(&src, &serde_json::from_value(grants(&addr)).unwrap()),
        "[Ok(()), Ok(())]\n"
    );
}
