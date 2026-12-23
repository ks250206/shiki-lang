//! SMTP submission (ADR 0076). The policy names the server, its certificate
//! identity, the transport security and the environment variables holding
//! credentials. The program supplies only the envelope and the message, so
//! it can neither choose another server nor read or log the password. The
//! native host provider compiles this file too (ADR 0349).
use super::{Endpoint, dns_name};
use crate::host::{Error, LIMIT, Result};
use base64::prelude::*;
use serde::Deserialize;
use std::{future::Future, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

/// Formatted messages are at most 10 MiB, like std.email.format_message.
const MESSAGE_LIMIT: usize = 10 * 1024 * 1024;
const MAX_RECIPIENTS: usize = 100;
const REPLY_LINE: u64 = 1024;
const REPLY_LINES: usize = 64;

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Security {
    /// Implicit TLS from the first byte (submissions, usually port 465).
    Tls,
    /// Plain EHLO, then a mandatory STARTTLS upgrade (usually port 587).
    Starttls,
    /// No encryption. Only for a loopback address, such as a local relay.
    None,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mechanism {
    Plain,
    Login,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Grant {
    address: SocketAddr,
    name: String,
    security: Security,
    #[serde(default)]
    ca_der: Option<Vec<u8>>,
    #[serde(default)]
    username_env: Option<String>,
    #[serde(default)]
    password_env: Option<String>,
    #[serde(default)]
    auth: Option<Mechanism>,
    #[serde(default)]
    ehlo: Option<String>,
    /// If not empty, the only envelope senders the program may use.
    #[serde(default)]
    senders: Vec<String>,
}

struct Credentials {
    user: Zeroizing<String>,
    password: Zeroizing<String>,
}

impl Credentials {
    /// Every form of a credential that could reach an error message.
    fn secrets(&self) -> Vec<Zeroizing<String>> {
        let mut plain = Zeroizing::new(Vec::new());
        plain.push(0);
        plain.extend_from_slice(self.user.as_bytes());
        plain.push(0);
        plain.extend_from_slice(self.password.as_bytes());
        vec![
            self.password.clone(),
            self.user.clone(),
            Zeroizing::new(BASE64_STANDARD.encode(self.password.as_bytes())),
            Zeroizing::new(BASE64_STANDARD.encode(self.user.as_bytes())),
            Zeroizing::new(BASE64_STANDARD.encode(&plain[..])),
        ]
    }
}

fn read_secret(var: &str) -> Result<Zeroizing<String>> {
    if var.is_empty() || var.contains(['=', '\0']) {
        return Err("invalid SMTP credential configuration".into());
    }
    let value = Zeroizing::new(std::env::var(var).map_err(|_| "missing SMTP credential")?);
    if value.is_empty() || value.len() > 1024 || value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("invalid SMTP credential".into());
    }
    Ok(value)
}

impl Grant {
    fn credentials(&self) -> Result<Option<Credentials>> {
        match (&self.username_env, &self.password_env) {
            (None, None) if self.auth.is_none() => Ok(None),
            (Some(user), Some(password)) => Ok(Some(Credentials {
                user: read_secret(user)?,
                password: read_secret(password)?,
            })),
            _ => Err("invalid SMTP credential configuration".into()),
        }
    }

    fn ehlo(&self) -> Result<&str> {
        let name = self.ehlo.as_deref().unwrap_or("localhost");
        if name.is_empty()
            || name.len() > 255
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-[]:".contains(&b))
        {
            return Err("invalid SMTP EHLO name".into());
        }
        Ok(name)
    }
}

/// An ASCII addr-spec without spaces, brackets or controls. std.email checks
/// the full RFC 5322 syntax; this guards raw envelopes from send_raw.
fn envelope(addr: &str) -> Result<()> {
    let at = addr.rfind('@').unwrap_or(0);
    if addr.is_empty()
        || addr.find('@') != Some(at)
        || addr.len() > 254
        || at == 0
        || at + 1 == addr.len()
        || !addr
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"<>()\\,;\"".contains(&b))
    {
        return Err("invalid SMTP envelope address".into());
    }
    Ok(())
}

/// CRLF lines with SMTP dot-stuffing (RFC 5321 §4.5.2) and the final dot.
fn payload(data: &str) -> Result<Vec<u8>> {
    if data.is_empty() {
        return Err("empty SMTP message".into());
    }
    if data.len() > MESSAGE_LIMIT {
        return Err("SMTP message exceeds 10 MiB".into());
    }
    if data.contains('\0') {
        return Err("SMTP message contains NUL".into());
    }
    let body = data
        .strip_suffix("\r\n")
        .or_else(|| data.strip_suffix('\n'))
        .unwrap_or(data);
    let mut out = Vec::with_capacity(data.len() + data.len() / 64 + 8);
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.contains('\r') {
            return Err("SMTP message contains a bare CR".into());
        }
        if line.len() > 998 {
            return Err("SMTP message line exceeds 998 characters".into());
        }
        if line.starts_with('.') {
            out.push(b'.');
        }
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    Ok(out)
}

/// A message that its grant allows: the envelope and the dot-stuffed text.
pub(in crate::host) struct Mail<'a> {
    grant: &'a Grant,
    ehlo: &'a str,
    from: String,
    recipients: Vec<String>,
    data: Vec<u8>,
    eight_bit: bool,
}

/// Printable ASCII only, at most 200 characters: the server is untrusted, and
/// its text must not carry terminal escapes or line breaks to the program.
fn sanitize(text: &str) -> String {
    let mut out: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .take(200)
        .collect();
    if text.chars().nth(200).is_some() {
        out.push('…');
    }
    out
}

/// Replaces every complete occurrence of a secret. Callers redact before
/// truncating, so a secret cannot be cut into a still-visible prefix.
fn redact(mut text: String, secrets: &[Zeroizing<String>]) -> String {
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret.as_str(), "[redacted]");
        }
    }
    text
}

struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    fn text(&self) -> String {
        let joined = self
            .lines
            .iter()
            .map(|l| l.get(4..).unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ");
        sanitize(&joined)
    }

    fn expect(&self, codes: &[u16], step: &str) -> Result<()> {
        if codes.contains(&self.code) {
            Ok(())
        } else {
            Err(format!("SMTP {step} rejected: {} {}", self.code, self.text()).into())
        }
    }
}

#[derive(Default)]
struct Capabilities {
    starttls: bool,
    plain: bool,
    login: bool,
    eight_bit: bool,
    size: Option<usize>,
}

struct Session<'a, S> {
    io: BufReader<S>,
    /// Credentials in every encoded form, redacted from replies on receipt.
    secrets: &'a [Zeroizing<String>],
}

/// Runs `fut` until `stop` ends: the timeout or cancellation of the caller.
async fn with_interrupt<T, S: Future<Output = ()>>(
    stop: &impl Fn() -> S,
    fut: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = stop() => Err("timeout or cancellation".into()),
        result = fut => result,
    }
}

impl<'a, S: AsyncRead + AsyncWrite + Unpin> Session<'a, S> {
    fn new(stream: S, secrets: &'a [Zeroizing<String>]) -> Self {
        Self {
            io: BufReader::new(stream),
            secrets,
        }
    }

    async fn reply(&mut self) -> Result<Reply> {
        let mut lines = Vec::new();
        let mut code = None;
        loop {
            let mut line = Vec::new();
            (&mut self.io)
                .take(REPLY_LINE)
                .read_until(b'\n', &mut line)
                .await?;
            if line.is_empty() {
                return Err("SMTP connection closed".into());
            }
            if !line.ends_with(b"\n") {
                return Err("SMTP reply line too long".into());
            }
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            let bytes = line.as_bytes();
            let n = (bytes.len() >= 3 && bytes[..3].iter().all(u8::is_ascii_digit))
                .then(|| line[..3].parse::<u16>().ok())
                .flatten()
                .filter(|n| (200..600).contains(n))
                .ok_or("malformed SMTP reply")?;
            if *code.get_or_insert(n) != n {
                return Err("malformed SMTP reply".into());
            }
            let more = match bytes.get(3) {
                None | Some(b' ') => false,
                Some(b'-') => true,
                _ => return Err("malformed SMTP reply".into()),
            };
            lines.push(redact(line.to_owned(), self.secrets));
            if lines.len() > REPLY_LINES {
                return Err("SMTP reply too long".into());
            }
            if !more {
                return Ok(Reply { code: n, lines });
            }
        }
    }

    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let stream = self.io.get_mut();
        stream.write_all(data).await?;
        stream.flush().await?;
        Ok(())
    }

    async fn command(&mut self, line: &str) -> Result<Reply> {
        self.write(format!("{line}\r\n").as_bytes()).await?;
        self.reply().await
    }

    async fn ehlo(&mut self, name: &str) -> Result<Capabilities> {
        let reply = self.command(&format!("EHLO {name}")).await?;
        reply.expect(&[250], "EHLO")?;
        let mut caps = Capabilities::default();
        for line in reply.lines.iter().skip(1) {
            let words: Vec<String> = line
                .get(4..)
                .unwrap_or("")
                .split_ascii_whitespace()
                .map(str::to_ascii_uppercase)
                .collect();
            match words.first().map(String::as_str) {
                Some("STARTTLS") => caps.starttls = true,
                Some("8BITMIME") => caps.eight_bit = true,
                Some("SIZE") => {
                    caps.size = words.get(1).and_then(|n| n.parse().ok()).filter(|n| *n > 0)
                }
                Some("AUTH") => {
                    caps.plain |= words.iter().any(|w| w == "PLAIN");
                    caps.login |= words.iter().any(|w| w == "LOGIN");
                }
                _ => {}
            }
        }
        Ok(caps)
    }

    async fn authenticate(
        &mut self,
        caps: &Capabilities,
        wanted: Option<Mechanism>,
        credentials: &Credentials,
    ) -> Result<()> {
        // Never include the server's text after a credential was sent:
        // some servers echo the decoded input.
        let failed = |code: u16| -> Error { format!("SMTP authentication failed ({code})").into() };
        let mechanism = match wanted {
            Some(m) => m,
            None if caps.plain => Mechanism::Plain,
            None if caps.login => Mechanism::Login,
            None => return Err("SMTP server offers neither AUTH PLAIN nor AUTH LOGIN".into()),
        };
        match mechanism {
            Mechanism::Plain => {
                if !caps.plain {
                    return Err("SMTP server does not offer AUTH PLAIN".into());
                }
                let mut raw = Zeroizing::new(Vec::new());
                raw.push(0);
                raw.extend_from_slice(credentials.user.as_bytes());
                raw.push(0);
                raw.extend_from_slice(credentials.password.as_bytes());
                let line = Zeroizing::new(format!(
                    "AUTH PLAIN {}\r\n",
                    Zeroizing::new(BASE64_STANDARD.encode(&raw[..])).as_str()
                ));
                self.write(line.as_bytes()).await?;
                let reply = self.reply().await?;
                if reply.code != 235 {
                    return Err(failed(reply.code));
                }
            }
            Mechanism::Login => {
                if !caps.login {
                    return Err("SMTP server does not offer AUTH LOGIN".into());
                }
                let reply = self.command("AUTH LOGIN").await?;
                if reply.code != 334 {
                    return Err(failed(reply.code));
                }
                for (secret, expected) in [(&credentials.user, 334), (&credentials.password, 235)] {
                    let line = Zeroizing::new(format!(
                        "{}\r\n",
                        Zeroizing::new(BASE64_STANDARD.encode(secret.as_bytes())).as_str()
                    ));
                    self.write(line.as_bytes()).await?;
                    let reply = self.reply().await?;
                    if reply.code != expected {
                        return Err(failed(reply.code));
                    }
                }
            }
        }
        Ok(())
    }

    /// AUTH (when configured), MAIL, RCPT and DATA on an established session.
    /// Returns the server's sanitized reply to the end of DATA.
    async fn deliver(
        &mut self,
        caps: &Capabilities,
        credentials: Option<&Credentials>,
        mail: &Mail<'_>,
    ) -> Result<String> {
        if let Some(credentials) = credentials {
            self.authenticate(caps, mail.grant.auth, credentials)
                .await?;
        }
        if caps.size.is_some_and(|limit| mail.data.len() > limit) {
            return Err("SMTP message exceeds the server's SIZE limit".into());
        }
        let mut command = format!("MAIL FROM:<{}>", mail.from);
        if mail.eight_bit {
            if !caps.eight_bit {
                return Err(
                    "SMTP message contains 8-bit data but the server lacks 8BITMIME".into(),
                );
            }
            command.push_str(" BODY=8BITMIME");
        }
        self.command(&command).await?.expect(&[250], "MAIL FROM")?;
        for rcpt in &mail.recipients {
            self.command(&format!("RCPT TO:<{rcpt}>"))
                .await?
                .expect(&[250, 251], "RCPT TO")?;
        }
        self.command("DATA").await?.expect(&[354], "DATA")?;
        self.write(&mail.data).await?;
        let done = self.reply().await?;
        done.expect(&[250], "message")?;
        Ok(sanitize(&done.lines.last().cloned().unwrap_or_default()))
    }

    /// Runs delivery until `stop` ends and then sends a best-effort QUIT whose
    /// timeout or cancellation cannot undo an accepted DATA reply.
    async fn transact<I: Future<Output = ()>>(
        &mut self,
        stop: &impl Fn() -> I,
        caps: &Capabilities,
        credentials: Option<&Credentials>,
        mail: &Mail<'_>,
    ) -> Result<String> {
        let reply = with_interrupt(stop, self.deliver(caps, credentials, mail)).await?;
        // The message is accepted. A slow, failing or timed-out QUIT must not
        // replace the 250 outcome and trigger duplicate retries.
        tokio::select! {
            biased;
            _ = stop() => (),
            _ = tokio::time::timeout(Duration::from_millis(250), self.command("QUIT")) => (),
        }
        Ok(reply)
    }
}

/// Checks one message against the grant of `address` and `name`. Copies only
/// what passes, and does no I/O.
pub(in crate::host) fn authorize<'a>(
    grants: &'a [Grant],
    network: &[SocketAddr],
    [name, address, from]: [&str; 3],
    recipients: &[&str],
    message: &str,
) -> Result<Mail<'a>> {
    let denied = || -> Error { "permission denied: Smtp.send".into() };
    let addr = address
        .parse::<SocketAddr>()
        .map_err(|_| "invalid SMTP server address")?;
    let grant = grants
        .iter()
        .find(|g| g.address == addr && g.name == name && network.contains(&addr))
        .ok_or_else(denied)?;
    envelope(from)?;
    if !grant.senders.is_empty() && !grant.senders.iter().any(|s| s.eq_ignore_ascii_case(from)) {
        return Err("permission denied: SMTP sender".into());
    }
    if recipients.is_empty() || recipients.len() > MAX_RECIPIENTS {
        return Err(format!("expected 1..{MAX_RECIPIENTS} SMTP recipients").into());
    }
    for rcpt in recipients {
        envelope(rcpt)?;
    }
    let data = payload(message)?;
    let eight_bit = !message.is_ascii();
    if grant.security == Security::None && !addr.ip().is_loopback() {
        return Err("unencrypted SMTP requires a loopback address".into());
    }
    Ok(Mail {
        grant,
        ehlo: grant.ehlo()?,
        from: from.to_owned(),
        recipients: recipients.iter().map(|r| r.to_string()).collect(),
        data,
        eight_bit,
    })
}

impl Mail<'_> {
    /// Sends the message and answers the server's reply. `stop` bounds every
    /// step up to the accepted message.
    pub(in crate::host) async fn send<S: Future<Output = ()>>(
        &self,
        stop: &impl Fn() -> S,
    ) -> Result<String> {
        let credentials = self.grant.credentials()?;
        let secrets = credentials
            .as_ref()
            .map(Credentials::secrets)
            .unwrap_or_default();
        let result = smtp_session(stop, credentials.as_ref(), &secrets, self).await;
        // Replies were redacted on receipt. Redact both outcomes again before
        // they reach the program (defense in depth), then bound the length
        // on a character boundary.
        let bound = |text: String| -> String {
            let text = redact(text, &secrets);
            if text.len() > LIMIT {
                text.chars().take(256).collect()
            } else {
                text
            }
        };
        match result {
            Ok(reply) => Ok(bound(reply)),
            Err(e) => Err(bound(e.to_string()).into()),
        }
    }
}

async fn smtp_session<S: Future<Output = ()>>(
    stop: &impl Fn() -> S,
    credentials: Option<&Credentials>,
    secrets: &[Zeroizing<String>],
    mail: &Mail<'_>,
) -> Result<String> {
    let Mail { grant, ehlo, .. } = *mail;
    let addr = grant.address;
    let tls = || -> Result<TlsConnector> {
        let endpoint = Endpoint {
            address: addr,
            name: grant.name.clone(),
            ca_der: grant.ca_der.clone(),
        };
        Ok(TlsConnector::from(Arc::new(endpoint.config()?)))
    };
    let socket = with_interrupt(stop, async {
        TcpStream::connect(addr).await.map_err(Into::into)
    })
    .await?;
    match grant.security {
        Security::Tls => {
            let (mut session, caps) = with_interrupt(stop, async {
                let id = dns_name(&grant.name)?;
                let stream = tls()?.connect(id, socket).await?;
                let mut session = Session::new(stream, secrets);
                session.reply().await?.expect(&[220], "greeting")?;
                let caps = session.ehlo(ehlo).await?;
                Ok((session, caps))
            })
            .await?;
            session.transact(stop, &caps, credentials, mail).await
        }
        Security::Starttls => {
            let (mut session, caps) = with_interrupt(stop, async {
                let id = dns_name(&grant.name)?;
                let mut plain = Session::new(socket, secrets);
                plain.reply().await?.expect(&[220], "greeting")?;
                if !plain.ehlo(ehlo).await?.starttls {
                    // Never fall back to plaintext.
                    return Err("SMTP server does not offer STARTTLS".into());
                }
                plain
                    .command("STARTTLS")
                    .await?
                    .expect(&[220], "STARTTLS")?;
                // Bytes received before the handshake were not protected by
                // TLS. Reject them instead of reading them as TLS replies.
                if !plain.io.buffer().is_empty() {
                    return Err("unexpected SMTP data after STARTTLS".into());
                }
                let stream = tls()?.connect(id, plain.io.into_inner()).await?;
                let mut session = Session::new(stream, secrets);
                let caps = session.ehlo(ehlo).await?;
                Ok((session, caps))
            })
            .await?;
            session.transact(stop, &caps, credentials, mail).await
        }
        Security::None => {
            let (mut session, caps) = with_interrupt(stop, async {
                let mut session = Session::new(socket, secrets);
                session.reply().await?.expect(&[220], "greeting")?;
                let caps = session.ehlo(ehlo).await?;
                Ok((session, caps))
            })
            .await?;
            session.transact(stop, &caps, credentials, mail).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_dot_stuffs_and_normalizes_line_endings() {
        let out = payload("A: b\r\n\r\n.hidden\n..two\nlast\r\n").unwrap();
        assert_eq!(out, b"A: b\r\n\r\n..hidden\r\n...two\r\nlast\r\n.\r\n");
        assert!(payload("a\rb").is_err());
        assert!(payload("").is_err());
        assert!(payload(&"x".repeat(999)).is_err());
    }

    #[test]
    fn envelope_rejects_injection() {
        for bad in [
            "a@b\r\nRCPT TO:<x@y>",
            "a b@c",
            "<a@b>",
            "@b",
            "a@",
            "a",
            "a@b@c.com",
            "a\x1b@b.com",
        ] {
            assert!(envelope(bad).is_err(), "{bad:?}");
        }
        envelope("first.last+tag@example.com").unwrap();
        envelope("user@[192.0.2.1]").unwrap();
    }
}
