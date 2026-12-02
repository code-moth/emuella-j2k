// SPDX-License-Identifier: Apache-2.0
//! The little of HTTP/1.1 JPIP needs (T.808 Annex F): requests with a query or a form body,
//! responses with a length, read with bounds on every size.

use std::io::{BufRead, Read, Write};

use crate::{Error, Result};

/// The most bytes of a request's or response's head.
pub const MAX_HEAD: usize = 64 << 10;

fn read_line(r: &mut impl BufRead, budget: &mut usize) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(std::io::ErrorKind::UnexpectedEof.into())
            };
        }
        let (take, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        if take > *budget {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "a head past its limit",
            ));
        }
        *budget -= take;
        line.extend_from_slice(&buf[..take]);
        r.consume(take);
        if done {
            while line.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
                line.pop();
            }
            return String::from_utf8(line)
                .map(Some)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "not UTF-8"));
        }
    }
}

fn read_headers(
    r: &mut impl BufRead,
    budget: &mut usize,
) -> std::io::Result<Vec<(String, String)>> {
    let mut headers = Vec::new();
    loop {
        let line =
            read_line(r, budget)?.ok_or(std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
        if line.is_empty() {
            return Ok(headers);
        }
        if let Some((n, v)) = line.split_once(':') {
            headers.push((n.trim().to_ascii_lowercase(), v.trim().to_owned()));
        }
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// A request as the server reads it.
pub struct HttpRequest {
    pub method: String,
    pub query: String,
    pub close: bool,
}

/// Read one request; `None` at the end of the connection.
pub fn read_request(r: &mut impl BufRead, max_body: usize) -> std::io::Result<Option<HttpRequest>> {
    let mut budget = MAX_HEAD;
    let Some(line) = read_line(r, &mut budget)? else {
        return Ok(None);
    };
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target), version) = (parts.next(), parts.next(), parts.next()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "a bad request line",
        ));
    };
    let headers = read_headers(r, &mut budget)?;
    let mut query = target
        .split_once('?')
        .map_or(String::new(), |(_, q)| q.to_owned());
    let len: usize = header(&headers, "content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > max_body {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "a body past its limit",
        ));
    }
    if len > 0 {
        let mut body = vec![0; len];
        r.read_exact(&mut body)?;
        if method == "POST" {
            let body = String::from_utf8(body).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "a body not UTF-8")
            })?;
            if !query.is_empty() && !body.is_empty() {
                query.push('&');
            }
            query.push_str(body.trim());
        }
    }
    let close = header(&headers, "connection").is_some_and(|v| v.eq_ignore_ascii_case("close"))
        || version != Some("HTTP/1.1");
    Ok(Some(HttpRequest {
        method: method.to_owned(),
        query,
        close,
    }))
}

/// Write a response with its body.
pub fn write_response(
    w: &mut impl Write,
    status: u16,
    reason: &str,
    headers: &[(String, String)],
    body: &[u8],
    close: bool,
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (n, v) in headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    head.push_str("Cache-Control: no-cache\r\n");
    if close {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
    w.write_all(head.as_bytes())?;
    w.write_all(body)?;
    w.flush()
}

/// A response as the client reads it.
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

fn read_body(r: &mut impl BufRead, headers: &[(String, String)], max: usize) -> Result<Vec<u8>> {
    let too_long = || Error::Limit(format!("a response body past {max} bytes"));
    if header(headers, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        let mut body = Vec::new();
        loop {
            let mut budget = MAX_HEAD;
            let line = read_line(r, &mut budget)?
                .ok_or(std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
            let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| Error::Protocol("a bad chunk size".into()))?;
            if size == 0 {
                read_headers(r, &mut budget)?;
                return Ok(body);
            }
            if body.len().saturating_add(size) > max {
                return Err(too_long());
            }
            let start = body.len();
            body.resize(start + size, 0);
            r.read_exact(&mut body[start..])?;
            let mut crlf = [0; 2];
            r.read_exact(&mut crlf)?;
        }
    }
    if let Some(len) = header(headers, "content-length") {
        let len: usize = len
            .parse()
            .map_err(|_| Error::Protocol("a bad Content-Length".into()))?;
        if len > max {
            return Err(too_long());
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body)?;
        return Ok(body);
    }
    let mut body = Vec::new();
    r.take(max as u64 + 1).read_to_end(&mut body)?;
    if body.len() > max {
        return Err(too_long());
    }
    Ok(body)
}

/// Send a request and read its response.
pub fn exchange(
    stream: &mut std::net::TcpStream,
    host: &str,
    path: &str,
    query: &str,
    max_body: usize,
) -> Result<HttpResponse> {
    // Long queries go as a form body.
    let request = if query.len() > 4000 {
        format!(
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{query}",
            query.len()
        )
    } else {
        format!("GET {path}?{query} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
    };
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    let mut r = std::io::BufReader::new(stream);
    let mut budget = MAX_HEAD;
    let line = read_line(&mut r, &mut budget)?
        .ok_or(std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::Protocol(format!("a bad status line {line:?}")))?;
    let headers = read_headers(&mut r, &mut budget)?;
    let body = read_body(&mut r, &headers, max_body)?;
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}
