//! A tiny loopback HTTP server for adapter tests: canned replies by path
//! prefix, and a record of what was asked. One request per connection.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

pub struct Reply {
    status: u16,
    body: String,
}

impl Reply {
    pub fn ok(body: &str) -> Reply {
        Reply { status: 200, body: body.to_owned() }
    }
    pub fn with(status: u16, body: &str) -> Reply {
        Reply { status, body: body.to_owned() }
    }
    pub fn status(status: u16) -> Reply {
        Reply { status, body: r#"{"error":{"code":0,"message":"mock"}}"#.to_owned() }
    }
}

pub struct Server {
    pub origin: String,
    seen: Arc<Mutex<Vec<(String, String)>>>,
    bodies: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// Request targets (path + query), in arrival order.
    pub fn paths(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(|(p, _)| p.clone()).collect()
    }
    /// Request bodies (POST), in arrival order.
    pub fn bodies(&self) -> Vec<String> {
        self.bodies.lock().unwrap().clone()
    }
    pub fn auth_headers(&self) -> Vec<String> {
        let mut v: Vec<String> = self.seen.lock().unwrap().iter().map(|(_, a)| a.clone()).collect();
        v.dedup();
        v
    }
}

pub fn serve(routes: Vec<(&'static str, Reply)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let body_log = bodies.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let target = line.split_whitespace().nth(1).unwrap_or("").to_owned();
            let mut auth = String::new();
            let mut length = 0usize;
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                let lower = h.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length: ") {
                    length = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization: ") || lower.starts_with("x-api-key: ") || lower.starts_with("xi-api-key: ") {
                    auth = h.trim().split_once(": ").map(|(_, v)| v.to_owned()).unwrap_or_default();
                }
            }
            if length > 0 {
                let mut buf = vec![0u8; length];
                if reader.read_exact(&mut buf).is_ok() {
                    body_log.lock().unwrap().push(String::from_utf8_lossy(&buf).into_owned());
                }
            }
            log.lock().unwrap().push((target.clone(), auth));
            let path = target.split('?').next().unwrap_or("");
            let (status, body) = routes
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, r)| (r.status, r.body.clone()))
                .unwrap_or((404, "{}".to_owned()));
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Server { origin, seen, bodies }
}
