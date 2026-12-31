//! Small fake HTTP server for tests. Only compiled with `cargo test`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};

/// Starts a local HTTP server that answers each request with the next `(status, body)` pair.
/// Returns its base URL and a handle that joins to the captured request texts.
pub fn serve(responses: Vec<(&str, &str)>) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let responses: Vec<(String, String)> = responses
        .into_iter()
        .map(|(s, b)| (s.to_string(), b.to_string()))
        .collect();
    let h = thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in responses {
            let (mut sock, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = sock.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some(idx) = text.find("\r\n\r\n") {
                    let len = text[..idx]
                        .to_lowercase()
                        .lines()
                        .find_map(|l| {
                            l.strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if got.len() >= idx + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            requests.push(String::from_utf8_lossy(&got).to_string());
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
        }
        requests
    });
    (url, h)
}

/// Convenience wrapper for a single request. Returns the captured request text.
pub fn serve_one(status: &str, body: &str) -> (String, JoinHandle<String>) {
    let (url, h) = serve(vec![(status, body)]);
    let wrapper = thread::spawn(move || h.join().unwrap().into_iter().next().unwrap());
    (url, wrapper)
}
