//! Bounded Content-Length transport shared by the CLI and bootstrap host.
use std::io::{self, BufRead};

pub fn read(input: impl BufRead) -> io::Result<String> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length frame");
    let mut header = input.take(8192);
    let mut size = None;
    loop {
        let mut line = String::new();
        if header.read_line(&mut line)? == 0 && header.limit() == 8192 {
            return Ok(String::new());
        }
        let line = line.strip_suffix("\r\n").ok_or_else(bad)?;
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("Content-Length")
        {
            size = value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=16 << 20).contains(n));
        }
    }
    let mut body = vec![0; size.ok_or_else(bad)?];
    header.into_inner().read_exact(&mut body)?;
    String::from_utf8(body).map_err(|_| bad())
}
