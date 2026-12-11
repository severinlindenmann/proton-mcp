//! A tiny SMTP client for Bridge. One call sends one message; the envelope sender is passed in by the gateway,
//! which only ever passes the configured send.from address.

use std::io::{self, BufRead, BufReader, Write};

use base64::Engine;

use crate::config::{Bridge, Security};
use crate::tls::{self, Conn};

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

/// Reads a (possibly multi-line) reply; returns its code and last line.
fn reply<R: BufRead>(r: &mut R) -> io::Result<(u16, String)> {
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Err(err("Bridge SMTP closed the connection"));
        }
        let line = line.trim_end().to_string();
        if line.len() < 3 {
            return Err(err("bad SMTP reply"));
        }
        let code: u16 = line[..3].parse().map_err(|_| err("bad SMTP reply"))?;
        if line.as_bytes().get(3) != Some(&b'-') {
            return Ok((code, line));
        }
    }
}

fn expect<R: BufRead>(r: &mut R, want: u16) -> io::Result<()> {
    let (code, line) = reply(r)?;
    if code / 100 != want / 100 {
        return Err(err(format!("SMTP refused: {line}")));
    }
    Ok(())
}

/// Lines starting with "." get another "."; bare LF becomes CRLF.
fn dot_stuff(msg: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(msg).replace("\r\n", "\n");
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split('\n') {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.into_bytes()
}

pub fn send(b: &Bridge, password: &str, from: &str, to: &[String], msg: &[u8]) -> io::Result<()> {
    let tcp = tls::tcp(&b.host, b.smtp_port)?;
    let pin = b.cert_sha256.as_deref().unwrap_or("");
    let mut s = match b.security {
        Security::Plain => BufReader::new(Conn::Plain(tcp)),
        Security::Tls => BufReader::new(tls::wrap(tcp, &b.host, pin)?),
        Security::Starttls => {
            let mut r = BufReader::new(tcp.try_clone()?);
            expect(&mut r, 220)?;
            let mut w = tcp.try_clone()?;
            w.write_all(b"EHLO proton-mcp\r\n")?;
            expect(&mut r, 250)?;
            w.write_all(b"STARTTLS\r\n")?;
            expect(&mut r, 220)?;
            if !r.buffer().is_empty() {
                return Err(err("unexpected data before TLS"));
            }
            BufReader::new(tls::wrap(tcp, &b.host, pin)?)
        }
    };
    if b.security != Security::Starttls {
        expect(&mut s, 220)?;
    }
    let cmd = |s: &mut BufReader<Conn>, line: &str, want: u16| -> io::Result<()> {
        s.get_mut().write_all(line.as_bytes())?;
        s.get_mut().write_all(b"\r\n")?;
        s.get_mut().flush()?;
        expect(s, want)
    };
    cmd(&mut s, "EHLO proton-mcp", 250)?;
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("\0{}\0{}", b.username, password));
    cmd(&mut s, &format!("AUTH PLAIN {auth}"), 235).map_err(|_| err("Bridge refused the SMTP login"))?;
    cmd(&mut s, &format!("MAIL FROM:<{from}>"), 250)?;
    for r in to {
        cmd(&mut s, &format!("RCPT TO:<{r}>"), 250)?;
    }
    cmd(&mut s, "DATA", 354)?;
    s.get_mut().write_all(&dot_stuff(msg))?;
    cmd(&mut s, ".", 250)?;
    let _ = cmd(&mut s, "QUIT", 221);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuffing() {
        assert_eq!(dot_stuff(b"a\n.b\r\n..c"), b"a\r\n..b\r\n...c\r\n");
        assert_eq!(dot_stuff(b"a\r\n"), b"a\r\n");
    }
}
