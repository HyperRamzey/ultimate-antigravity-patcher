//! Optional HTTP CONNECT proxy for TLS probes that cannot reach a SmartDNS
//! front from the direct route. Direct dialing is always tried first; the
//! proxy is only a fallback, so an ordinary connection is never redirected.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HEADER: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
    /// Already-formatted `Proxy-Authorization` value, when credentials exist.
    pub authorization: Option<String>,
}

/// The first usable proxy from the conventional environment variables.
/// `NO_PROXY` is deliberately ignored: a probe that already failed directly
/// must not skip its only remaining route because the host is in that list.
pub fn from_env() -> Option<Proxy> {
    ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().and_then(|value| parse(&value)))
}

pub fn parse(raw: &str) -> Option<Proxy> {
    let rest = raw.trim();
    if rest.is_empty() {
        return None;
    }
    let rest = rest.split_once("://").map_or(rest, |(_, tail)| tail);
    let (credentials, authority) = match rest.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, rest),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()?),
        None => (authority, 80),
    };
    if host.is_empty() {
        return None;
    }
    Some(Proxy {
        host: host.to_string(),
        port,
        authorization: credentials.map(|value| format!("Basic {}", base64(value.as_bytes()))),
    })
}

/// Open a TCP tunnel to `target` through the proxy and return the raw stream.
/// The caller performs TLS with the original hostname, exactly as on a direct
/// connection — the proxy only carries bytes and never sees the certificate
/// decision.
pub fn connect_tunnel(
    proxy: &Proxy,
    target: SocketAddr,
    deadline: Instant,
) -> Result<TcpStream, String> {
    let left = remaining(deadline)?;
    let address = (proxy.host.as_str(), proxy.port)
        .to_socket_addrs()
        .map_err(|e| format!("PROXY DNS: {e}"))?
        .next()
        .ok_or("PROXY: адрес не найден")?;
    let mut stream = TcpStream::connect_timeout(&address, left.min(CONNECT_TIMEOUT))
        .map_err(|e| format!("PROXY TCP: {e}"))?;

    let left = remaining(deadline)?;
    stream
        .set_read_timeout(Some(left))
        .and_then(|_| stream.set_write_timeout(Some(left)))
        .map_err(|e| format!("PROXY timeout: {e}"))?;

    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(authorization) = &proxy.authorization {
        request.push_str(&format!("Proxy-Authorization: {authorization}\r\n"));
    }
    request.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("PROXY write: {e}"))?;

    let mut header = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while header.len() < MAX_HEADER {
        if Instant::now() >= deadline {
            return Err("PROXY CONNECT: срок проверки истёк".into());
        }
        stream
            .read_exact(&mut byte)
            .map_err(|e| format!("PROXY read: {e}"))?;
        header.push(byte[0]);
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let status = String::from_utf8_lossy(&header)
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or("PROXY CONNECT: неверный ответ")?;
    if !(200..300).contains(&status) {
        return Err(format!("PROXY CONNECT: HTTP {status}"));
    }
    stream
        .set_read_timeout(None)
        .and_then(|_| stream.set_write_timeout(None))
        .map_err(|e| format!("PROXY timeout: {e}"))?;
    Ok(stream)
}

fn remaining(deadline: Instant) -> Result<Duration, String> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| "PROXY: общий срок проверки истёк".into())
}

fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let value = ((chunk[0] as u32) << 16)
            | ((chunk.get(1).copied().unwrap_or(0) as u32) << 8)
            | chunk.get(2).copied().unwrap_or(0) as u32;
        out.push(TABLE[((value >> 18) & 63) as usize] as char);
        out.push(TABLE[((value >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_scheme_credentials_and_default_port() {
        assert_eq!(
            parse("http://127.0.0.1:2080").unwrap(),
            Proxy {
                host: "127.0.0.1".into(),
                port: 2080,
                authorization: None
            }
        );
        assert_eq!(
            parse("user:pass@proxy.example:3128").unwrap().authorization,
            Some(format!("Basic {}", base64(b"user:pass")))
        );
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert!(parse("").is_none());
    }

    #[test]
    fn connect_tunnel_sends_connect_and_hands_over_the_stream() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with("CONNECT 203.0.113.7:443 HTTP/1.1\r\n"));
            stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\nPONG")
                .unwrap();
        });
        let proxy = Proxy {
            host: address.ip().to_string(),
            port: address.port(),
            authorization: None,
        };
        let mut stream = connect_tunnel(
            &proxy,
            "203.0.113.7:443".parse().unwrap(),
            Instant::now() + Duration::from_secs(3),
        )
        .unwrap();
        let mut answer = [0u8; 4];
        stream.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"PONG");
        worker.join().unwrap();
    }

    #[test]
    fn connect_tunnel_rejects_a_failed_connect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 512];
            let _ = stream.read(&mut buffer);
            stream.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").unwrap();
        });
        let proxy = Proxy {
            host: address.ip().to_string(),
            port: address.port(),
            authorization: None,
        };
        let error = connect_tunnel(
            &proxy,
            "203.0.113.7:443".parse().unwrap(),
            Instant::now() + Duration::from_secs(3),
        )
        .unwrap_err();
        assert!(error.contains("403"), "{error}");
        worker.join().unwrap();
    }
}
