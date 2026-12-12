use serde_json::Value;
use std::{
    io::{BufRead, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

// Keep raw responses intact so malformed and duplicate JSON fields reach the decoder.
pub fn serve(
    listener: TcpListener,
    replies: Vec<String>,
    inspect: impl Fn(&str, &Value) + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for body in replies {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(&stream);
            let mut status = String::new();
            reader.read_line(&mut status).unwrap();
            let mut len = None;
            for line in reader.by_ref().lines() {
                let line = line.unwrap().to_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some(s) = line.strip_prefix("content-length: ") {
                    len = Some(s.parse().unwrap());
                }
            }
            let mut request = vec![0; len.unwrap()];
            reader.read_exact(&mut request).unwrap();
            inspect(status.trim(), &serde_json::from_slice(&request).unwrap());
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    })
}
