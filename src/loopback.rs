//! ComfyUI HTTP/1.1 over IPv4 loopback only. No proxies, redirects or retries.
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    time::{Duration, Instant},
};

struct Socket(TcpStream, Instant);
impl Socket {
    fn left(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}
impl Read for Socket {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.left()?))?;
        self.0.read(b)
    }
}

fn target(route: &str, params: &[(&str, &str)]) -> Result<String, String> {
    if route.is_empty()
        || route.len() > 256
        || !route
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-".contains(&b))
    {
        return Err("Geçersiz ComfyUI yolu".into());
    }
    let mut path = format!("/{route}");
    for (i, &(key, value)) in params.iter().enumerate() {
        if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') || value.len() > 512 {
            return Err("Geçersiz ComfyUI parametresi".into());
        }
        path.push(if i == 0 { '?' } else { '&' });
        path.push_str(key);
        path.push('=');
        for b in value.bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                path.push(b as char)
            } else {
                path.push_str(&format!("%{b:02X}"))
            }
        }
    }
    Ok(path)
}

fn line(reader: &mut impl BufRead, budget: &mut usize) -> Result<String, String> {
    let mut bytes = Vec::new();
    reader
        .take((*budget).min(8192) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(|e| e.to_string())?;
    *budget -= bytes.len();
    if !bytes.ends_with(b"\r\n") {
        return Err("Eksik veya çok uzun HTTP başlığı".into());
    }
    bytes.truncate(bytes.len() - 2);
    String::from_utf8(bytes).map_err(|_| "Geçersiz HTTP başlığı".into())
}

fn response(mut reader: impl BufRead, limit: usize) -> Result<Vec<u8>, String> {
    let mut budget = 32768;
    let status = line(&mut reader, &mut budget)?;
    let mut parts = status.split_whitespace();
    if !matches!(parts.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err("HTTP yanıtı bekleniyor".into());
    }
    let code = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("Geçersiz durum kodu")?;
    if !(200..300).contains(&code) {
        return Err(format!("ComfyUI · HTTP {code}"));
    }
    let mut len = None;
    let mut chunked = false;
    loop {
        let h = line(&mut reader, &mut budget)?;
        if h.is_empty() {
            break;
        }
        let (key, value) = h.split_once(':').ok_or("Geçersiz HTTP başlığı")?;
        match key.to_ascii_lowercase().as_str() {
            "content-length" if len.is_none() && !chunked => {
                len = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| "Geçersiz içerik uzunluğu")?,
                );
            }
            "transfer-encoding"
                if !chunked && len.is_none() && value.trim().eq_ignore_ascii_case("chunked") =>
            {
                chunked = true
            }
            "transfer-encoding" | "content-length" => return Err("Belirsiz HTTP uzunluğu".into()),
            "content-encoding" if !value.trim().eq_ignore_ascii_case("identity") => {
                return Err("Sıkıştırılmış yanıt desteklenmiyor".into());
            }
            _ => {}
        }
    }
    let mut bytes = Vec::new();
    let too_large = "ComfyUI yanıt boyutu sınırı aşıldı";
    let err = |e: io::Error| e.to_string();
    if !chunked && len.is_none() {
        reader
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        if bytes.len() > limit {
            return Err(too_large.into());
        }
        return Ok(bytes);
    }
    let mut overhead = 1024 * 1024;
    loop {
        let size = match len {
            Some(n) => n,
            None => {
                let text = line(&mut reader, &mut overhead)?;
                let n = usize::from_str_radix(text.split(';').next().unwrap_or(""), 16)
                    .map_err(|_| "Geçersiz HTTP parçası")?;
                if n == 0 {
                    while !line(&mut reader, &mut budget)?.is_empty() {}
                    break;
                }
                n
            }
        };
        if size > limit - bytes.len() {
            return Err(too_large.into());
        }
        let offset = bytes.len();
        bytes.resize(offset + size, 0);
        reader.read_exact(&mut bytes[offset..]).map_err(err)?;
        if !chunked {
            break;
        }
        if !line(&mut reader, &mut overhead)?.is_empty() {
            return Err("Eksik HTTP parça sonu".into());
        }
    }
    Ok(bytes)
}

fn request(
    port: u16,
    path: &str,
    body: Option<&str>,
    limit: usize,
    seconds: u64,
) -> Result<Vec<u8>, String> {
    if port == 0 || limit > 32 << 20 || body.is_some_and(|b| b.len() > 4 << 20) {
        return Err("Geçersiz port veya istek boyutu".into());
    }
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let address = (Ipv4Addr::LOCALHOST, port).into();
    let error = |e: io::Error| format!("ComfyUI · 127.0.0.1:{port} · {e}");
    let mut socket = Socket(
        TcpStream::connect_timeout(&address, Duration::from_secs(2)).map_err(error)?,
        deadline,
    );
    let method = if body.is_some() { "POST" } else { "GET" };
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept-Encoding: identity\r\n"
    );
    if let Some(payload) = body {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ))
    }
    head.push_str("\r\n");
    for mut bytes in [head.as_bytes(), body.unwrap_or("").as_bytes()] {
        while !bytes.is_empty() {
            socket
                .0
                .set_write_timeout(Some(socket.left().map_err(error)?))
                .map_err(error)?;
            let n = socket.0.write(bytes).map_err(error)?;
            if n == 0 {
                return Err("ComfyUI bağlantısı kapandı".into());
            }
            bytes = &bytes[n..];
        }
    }
    response(BufReader::new(socket), limit)
}

pub fn get(
    port: u16,
    route: &str,
    query: &[(&str, &str)],
    limit: usize,
) -> Result<Vec<u8>, String> {
    request(port, &target(route, query)?, None, limit, 15)
}

pub fn health(port: u16) -> Result<(), String> {
    let raw = request(port, "/system_stats", None, 1 << 20, 3)?;
    let data: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| "ComfyUI yanıtı geçersiz")?;
    if !data["system"].is_object() {
        return Err("ComfyUI sistem bilgisi yok".into());
    }
    Ok(())
}

pub fn prompt(port: u16, body: &str) -> Result<String, String> {
    let raw = request(port, "/prompt", Some(body), 1 << 20, 30)?;
    let data: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| "ComfyUI yanıtı geçersiz")?;
    data["prompt_id"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
        .map(str::to_owned)
        .ok_or("ComfyUI prompt_id geçersiz".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_http() {
        let read = |s: &str| response(s.as_bytes(), 4);
        assert_eq!(
            read("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntest").unwrap(),
            b"test"
        );
        assert_eq!(read("HTTP/1.0 200 OK\r\n\r\ntest").unwrap(), b"test");
        assert_eq!(read("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nte\r\n2;ext=x\r\nst\r\n0\r\n\r\n").unwrap(),b"test");
        for data in [
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntes",
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\ntests",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\ntests\r\n0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n0\r\n\r\n",
            "HTTP/1.1 302 Redirect\r\nLocation: http://evil/\r\n\r\n",
            "HTTP/1.1 200 OK\r\n\r\ntests",
        ] {
            assert!(read(data).is_err());
        }
    }
    #[test]
    fn encode_query_and_reject_header_injection() {
        assert_eq!(
            target("view", &[("filename", "a b&ü.png")]).unwrap(),
            "/view?filename=a%20b%26%C3%BC.png"
        );
        assert!(target("history/x\r\n", &[]).is_err());
        assert!(target("view", &[("a\r\n", "v")]).is_err());
    }
}
