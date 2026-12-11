//! Deterministic mock transport and a loopback fake HTTP server.  The server
//! binds a fresh 127.0.0.1:0 listener and never accepts a user endpoint.

use crate::provider::{
    CancellationToken, ModelRequest, ModelTransport, ProviderInvocationContext, ProviderPermit,
    ProviderResult, ProviderSendReservation, ProviderUsage,
};
use crate::{Error, Result};
use serde_json::Value;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct FakeHttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub delay_ms: u64,
}

impl FakeHttpResponse {
    pub fn json(value: Value) -> Self {
        Self {
            status: 200,
            content_type: "application/json".into(),
            body: serde_json::to_vec(&value).expect("json"),
            delay_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum HttpFault {
    DuplicateJsonKey,
    Status(u16),
    InvalidJson,
    WrongContentType,
    Disconnect,
    Delay(u64),
}

pub struct FakeHttpServer {
    url: String,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FakeHttpServer {
    pub fn start(response: FakeHttpResponse) -> Self {
        Self::start_inner(move |_| Ok(response.clone()), None)
    }

    pub fn start_with_test_nonce(response: FakeHttpResponse, nonce: &str) -> Self {
        Self::start_inner(move |_| Ok(response.clone()), Some(nonce.into()))
    }

    pub fn start_with_fault(fault: HttpFault) -> Self {
        Self::start_inner(move |_| Err(fault), None)
    }

    /// Respond to the complete loopback HTTP request body. This supports
    /// request-sensitive synthetic fixtures without replacing provider admission.
    pub fn start_with_responder(
        responder: impl Fn(&[u8]) -> FakeHttpResponse + Send + 'static,
    ) -> Self {
        Self::start_inner(move |body| Ok(responder(body)), None)
    }

    /// Use the same loopback fault fixture for a selected role or request.
    pub fn start_with_fault_responder(
        responder: impl Fn(&[u8]) -> std::result::Result<FakeHttpResponse, HttpFault> + Send + 'static,
    ) -> Self {
        Self::start_inner(responder, None)
    }

    fn start_inner(
        responder: impl Fn(&[u8]) -> std::result::Result<FakeHttpResponse, HttpFault> + Send + 'static,
        expected_nonce: Option<String>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        listener.set_nonblocking(true).expect("nonblocking");
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().expect("addr")
        );
        let count = Arc::new(AtomicUsize::new(0));
        let count_thread = count.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !stop_thread.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        count_thread.fetch_add(1, Ordering::SeqCst);
                        if stream.set_nonblocking(true).is_err() {
                            continue;
                        }
                        let mut connection = FakeConnection {
                            stream,
                            stop: &stop_thread,
                            deadline: Instant::now() + Duration::from_secs(30),
                        };
                        let _ = handle(&mut connection, &responder, expected_nonce.as_deref());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            count,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> String {
        self.url.clone()
    }
    pub fn request_count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

impl Drop for FakeHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.thread.take() {
            let result = worker.join();
            if !thread::panicking() {
                result.expect("fake HTTP worker");
            }
        }
    }
}

struct FakeConnection<'a> {
    stream: TcpStream,
    stop: &'a AtomicBool,
    deadline: Instant,
}

fn retry_io<T>(
    stop: &AtomicBool,
    deadline: Instant,
    mut operation: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "fake stopped",
            ));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "fake request deadline",
            ));
        }
        match operation() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

impl Read for FakeConnection<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        retry_io(self.stop, self.deadline, || self.stream.read(buffer))
    }
}

impl Write for FakeConnection<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        retry_io(self.stop, self.deadline, || self.stream.write(buffer))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn handle(
    stream: &mut FakeConnection<'_>,
    responder: &impl Fn(&[u8]) -> std::result::Result<FakeHttpResponse, HttpFault>,
    expected_nonce: Option<&str>,
) -> Result<()> {
    let mut request = vec![0u8; 1_048_576];
    let mut size = stream
        .read(&mut request)
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    if size == 0 {
        return Err(Error::new("PROVIDER_TRANSPORT"));
    }
    // A blocking client may split the headers and body across writes.  The
    // fake must consume the declared request body before responding; otherwise
    // an early response can make the client report a transport error instead
    // of the protocol fault the test is exercising.
    let mut header_end = request[..size]
        .windows(4)
        .position(|window| window == b"\r\n\r\n");
    while header_end.is_none() {
        if size == request.len() {
            return Err(Error::new("PROVIDER_TRANSPORT"));
        }
        let read = stream
            .read(&mut request[size..])
            .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
        if read == 0 {
            return Err(Error::new("PROVIDER_TRANSPORT"));
        }
        size += read;
        header_end = request[..size]
            .windows(4)
            .position(|window| window == b"\r\n\r\n");
    }
    if let Some(header_end) = header_end {
        let header = String::from_utf8_lossy(&request[..header_end]);
        let content_length = header.lines().find_map(|line| {
            line.split_once(':').and_then(|(name, value)| {
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
        });
        if let Some(content_length) = content_length {
            let expected = (header_end + 4)
                .checked_add(content_length)
                .filter(|expected| *expected <= request.len())
                .ok_or_else(|| Error::new("PROVIDER_TRANSPORT"))?;
            while size < expected {
                let read = stream
                    .read(&mut request[size..])
                    .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
                if read == 0 {
                    return Err(Error::new("PROVIDER_TRANSPORT"));
                }
                size += read;
            }
            size = expected;
        }
    }
    if let Some(expected_nonce) = expected_nonce {
        let request_text = String::from_utf8_lossy(&request[..size]);
        let has_nonce = request_text.lines().any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("X-WP4AB-Test-Nonce") && value.trim() == expected_nonce
            })
        });
        if !has_nonce {
            return Ok(());
        }
    }
    let body_start = header_end.ok_or_else(|| Error::new("PROVIDER_TRANSPORT"))? + 4;
    let response = responder(&request[body_start..size]);
    match &response {
        Err(HttpFault::Disconnect) => return Ok(()),
        Err(HttpFault::Delay(ms)) => {
            let start = Instant::now();
            retry_io(stream.stop, stream.deadline, || {
                if start.elapsed() >= Duration::from_millis(*ms) {
                    Ok(())
                } else {
                    Err(io::ErrorKind::WouldBlock.into())
                }
            })
            .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
        }
        _ => {}
    }
    let (status, content_type, body) = match response {
        Ok(value) => (value.status, value.content_type, value.body),
        Err(HttpFault::DuplicateJsonKey) => (200, "application/json".into(), br#"{"id":"a","id":"b","model":"fake-model","choices":[{"message":{"role":"assistant","content":"{}"},"finish_reason":"stop"}]}"#.to_vec()),
        Err(HttpFault::Status(status)) => (status, "application/json".into(), br#"{"error":"fault"}"#.to_vec()),
        Err(HttpFault::InvalidJson) => (200, "application/json".into(), b"not-json".to_vec()),
        Err(HttpFault::WrongContentType) => (200, "text/plain".into(), b"{}".to_vec()),
        Err(HttpFault::Disconnect | HttpFault::Delay(_)) => (200, "application/json".into(), b"{}".to_vec()),
    };
    let header = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
        body.len(),
        expected_nonce
            .map(|nonce| format!("X-WP4AB-Test-Nonce: {nonce}\r\n"))
            .unwrap_or_default()
    );
    stream
        .write_all(header.as_bytes())
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    stream
        .write_all(&body)
        .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?;
    Ok(())
}

pub struct ScriptedProviderTransport {
    results: Mutex<Vec<ProviderResult>>,
}

impl ScriptedProviderTransport {
    pub fn new(results: Vec<ProviderResult>) -> Self {
        Self {
            results: Mutex::new(results),
        }
    }
}

impl ModelTransport for ScriptedProviderTransport {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> Result<ProviderResult> {
        permit.validate_for_request(context, request)?;
        reservation.consume_for_request(&request.request_digest)?;
        if cancel.is_cancelled() {
            return Err(Error::new("CANCELLED"));
        }
        self.results
            .lock()
            .map_err(|_| Error::new("PROVIDER_TRANSPORT"))?
            .pop()
            .ok_or_else(|| Error::new("PROVIDER_TRANSPORT"))
    }
}

pub fn mock_usage(input: u64, completion: u64) -> ProviderUsage {
    ProviderUsage {
        input_total: Some(input),
        completion_total: Some(completion),
        ..ProviderUsage::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_server_drop_releases_listener_without_connection() {
        let server = FakeHttpServer::start(FakeHttpResponse::json(serde_json::json!({})));
        let address = server
            .url()
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap()
            .parse::<std::net::SocketAddr>()
            .unwrap();
        drop(server);
        assert!(TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err());
    }

    #[test]
    fn fake_server_drop_reaps_stalled_connection() {
        let server = FakeHttpServer::start(FakeHttpResponse::json(serde_json::json!({})));
        let address = server
            .url()
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap()
            .parse::<std::net::SocketAddr>()
            .unwrap();
        let mut peer = TcpStream::connect(address).expect("connect");
        let deadline = Instant::now() + Duration::from_secs(5);
        while server.request_count() == 0 {
            assert!(Instant::now() < deadline, "server did not accept peer");
            thread::sleep(Duration::from_millis(2));
        }
        drop(server);
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        match peer.read(&mut [0_u8; 1]) {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            result => panic!("expected closed socket, got {result:?}"),
        }
    }
}
