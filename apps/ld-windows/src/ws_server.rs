//! Built-in realtime ASR WebSocket server ("server mode" in settings).
//!
//! Protocol-compatible with the Python bridge (`asr_realtime_server.py`) so
//! existing clients (e.g. the Cindy custom-realtime-asr provider) can use
//! this Rust server instead of the Python one without changes:
//!
//! * `GET /health` or `GET /healthz` → `{"ok": true, "model": MODEL_ID}`
//! * `GET /v1/models` (or `/models`) → OpenAI-style model list
//! * `ws://<host>:<port>/v1/realtime` → WebSocket upgrade (any path with an
//!   `Upgrade: websocket` header is accepted, like the Python bridge).
//!   Client messages are JSON text frames (OpenAI Realtime subset):
//!   `session.update` (sets input sample rate), `input_audio_buffer.append`
//!   (`audio` = base64 PCM16 little-endian, many frames allowed),
//!   `input_audio_buffer.commit` (end of utterance), `session.finish`.
//!   Server events: `session.updated`,
//!   `conversation.item.input_audio_transcription.delta` (`delta`/`snapshot`),
//!   `input_audio_buffer.committed` +
//!   `conversation.item.input_audio_transcription.completed` (`transcript`),
//!   `session.finished`. Audio is PCM16; the native rate is 16000 Hz and any
//!   supported rate is resampled to 16 kHz. Loopback only. Each connection
//!   has a separate stream on the shared, thread-safe recognizer. No socket
//!   operation can monopolize recognition.
//! * /v1/audio/stream accepts 16 kHz mono PCM16LE binary messages and
//!   the CyIME finish/cancel controls. No full transcript or audio is logged.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use ld_asr_sherpa::{EngineConfig, XasrEngine, XasrSession};
use ld_core::{RecognizerStream, DEFAULT_HOTWORD_SCORE, DEFAULT_THREADS};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::app::{note, note_error};
use crate::audio::MonoResampler;

pub const MODEL_ID: &str = "localdictation-x-asr-480ms";
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const NATIVE_RATE: u32 = 16_000;
const MAX_FRAME_PAYLOAD: u64 = 2 * 1024 * 1024;
const MAX_CLIENTS: usize = 8;
const MAX_HEAD_BYTES: usize = 64 * 1024;

const WRITE_BUDGET: Duration = Duration::from_secs(2);

#[cfg(test)]
#[derive(Default)]
struct Probe {
    model: Mutex<std::sync::Weak<XasrEngine>>,
    loads: AtomicU64,
    bind_failed: AtomicBool,
    blocked: AtomicBool,
    timeout_ms: std::sync::atomic::AtomicU64,
}

/// Only a successful upgrade can acquire a lease. HTTP requests never start
/// model loading. The accept loop only tries the lock and never waits for a
/// cold load. Neither stream decoding nor socket I/O holds this mutex.
#[derive(Default)]
struct EngineSlot {
    model: Option<Arc<XasrEngine>>,
    idle_since: Option<Instant>,
    retry_after: Option<Instant>,
}

struct EngineCache {
    dir: PathBuf,
    slot: Mutex<EngineSlot>,
    idle_seconds: Arc<AtomicU64>,
    #[cfg(test)]
    probe: Arc<Probe>,
}

impl EngineCache {
    fn acquire(&self, stop: &AtomicBool) -> Option<Arc<XasrEngine>> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if stop.load(Ordering::Acquire) {
            return None;
        }
        slot.idle_since = None;
        if let Some(model) = &slot.model {
            return Some(Arc::clone(model));
        }
        let start = Instant::now();
        if slot.retry_after.is_some_and(|t| t > start) {
            return None;
        }
        let result = XasrEngine::new(&EngineConfig {
            model_dir: self.dir.clone(),
            threads: DEFAULT_THREADS,
            hotwords_score: DEFAULT_HOTWORD_SCORE,
            bpe_vocab: None,
        });
        let model = match result {
            Ok(model) => Arc::new(model),
            Err(error) => {
                slot.retry_after = Some(Instant::now() + Duration::from_secs(2));
                drop(slot);
                note_error(&format!("diag ws server model load failed: {error}"));
                return None;
            }
        };
        if stop.load(Ordering::Acquire) {
            return None;
        }
        #[cfg(test)]
        {
            *self.probe.model.lock().unwrap() = Arc::downgrade(&model);
            self.probe.loads.fetch_add(1, Ordering::Release);
        }
        slot.model = Some(Arc::clone(&model));
        slot.retry_after = None;
        drop(slot);
        note(&format!(
            "diag ws model loaded on first connection elapsed_ms={}",
            start.elapsed().as_millis()
        ));
        Some(model)
    }

    fn evict_idle(&self) {
        let Ok(mut slot) = self.slot.try_lock() else {
            return;
        };
        let Some(model) = slot.model.as_ref() else {
            return;
        };
        // All strong leases originate under this lock. A client dropping
        // its lease after this check can only postpone eviction by one tick.
        if Arc::strong_count(model) != 1 {
            slot.idle_since = None;
            return;
        }
        let since = slot.idle_since.get_or_insert_with(Instant::now);
        if since.elapsed() < Duration::from_secs(self.idle_seconds.load(Ordering::Acquire)) {
            return;
        }
        slot.idle_since = None;
        let old = slot.model.take();
        drop(slot);
        drop(old);
        note("diag ws idle model released");
    }
}

pub struct WsServerHandle {
    listening: Arc<AtomicBool>,
    idle_seconds: Arc<AtomicU64>,
    #[cfg(test)]
    probe: Arc<Probe>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    port: u16,
}

impl WsServerHandle {
    pub fn listening_port(&self) -> Option<u16> {
        (self.listening.load(Ordering::Acquire)
            && self.thread.as_ref().is_some_and(|job| !job.is_finished())
            && !self.shutdown.load(Ordering::Relaxed))
        .then_some(self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn set_idle_seconds(&self, seconds: u64) {
        self.idle_seconds.store(seconds, Ordering::Release);
    }

    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                #[cfg(test)]
                panic!("server panicked");
                #[cfg(not(test))]
                note_error("diag ws server stopped unexpectedly");
            }
        }
    }
}

impl Drop for WsServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the server on a background thread. Bind/model failures are logged
/// (diag log) from that thread; this call itself never blocks the caller on
/// model loading.
pub fn spawn(model_dir: PathBuf, port: u16) -> WsServerHandle {
    let shutdown = Arc::new(AtomicBool::new(false));
    let listening = Arc::new(AtomicBool::new(false));
    let bound = listening.clone();
    let flag = Arc::clone(&shutdown);
    let idle_seconds = Arc::new(AtomicU64::new(
        ld_core::voice_settings::DEFAULT_SERVER_IDLE_SECONDS,
    ));
    let idle = Arc::clone(&idle_seconds);
    #[cfg(test)]
    let probe = Arc::new(Probe::default());
    #[cfg(test)]
    let monitor = probe.clone();
    let thread = thread::spawn(move || {
        run_server(
            bound,
            model_dir,
            port,
            flag,
            idle,
            #[cfg(test)]
            monitor,
        )
    });
    WsServerHandle {
        listening,
        idle_seconds,
        #[cfg(test)]
        probe,
        shutdown,
        thread: Some(thread),
        port,
    }
}

/// One ownership boundary for settings changes. Drop the old listener
/// and finish its connection drain before loading a replacement model.
pub fn reconfigure(
    current: &mut Option<WsServerHandle>,
    model_dir: &std::path::Path,
    desired: Option<u16>,
) {
    if current.as_ref().map(WsServerHandle::port) == desired {
        return;
    }
    drop(current.take());
    *current = desired.map(|port| spawn(model_dir.to_path_buf(), port));
}

fn run_server(
    bound: Arc<AtomicBool>,
    model_dir: PathBuf,
    port: u16,
    shutdown: Arc<AtomicBool>,
    idle_seconds: Arc<AtomicU64>,
    #[cfg(test)] probe: Arc<Probe>,
) {
    if shutdown.load(Ordering::Relaxed) {
        return;
    }
    let listener = loop {
        match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => break listener,
            Err(error) => {
                #[cfg(test)]
                probe.bind_failed.store(true, Ordering::Release);
                note_error(&format!(
                    "diag ws bind failed port={port}: {error}; retry in 5s"
                ));
                for _ in 0..50 {
                    if shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    };
    #[cfg(test)]
    assert_eq!(
        listener.local_addr().unwrap().ip(),
        std::net::Ipv4Addr::LOCALHOST
    );
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    bound.store(true, Ordering::Release);
    note(&format!(
        "diag ws server listening port={port} model={MODEL_ID}"
    ));
    let cache = Arc::new(EngineCache {
        dir: model_dir,
        slot: Mutex::default(),
        idle_seconds,
        #[cfg(test)]
        probe: probe.clone(),
    });
    let mut clients: Vec<(TcpStream, JoinHandle<()>)> = Vec::new();
    while !shutdown.load(Ordering::Relaxed) {
        // Close the control duplicate even if no new client ever connects.
        clients.retain(|(_, job)| !job.is_finished());
        cache.evict_idle();
        match listener.accept() {
            Ok((stream, _)) => {
                if clients.len() >= MAX_CLIENTS || stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let Ok(control) = stream.try_clone() else {
                    continue;
                };
                let cache = Arc::clone(&cache);
                let stop = shutdown.clone();
                #[cfg(test)]
                let monitor = probe.clone();
                let job = thread::spawn(move || {
                    handle_connection(
                        stream,
                        cache,
                        stop,
                        #[cfg(test)]
                        monitor,
                    )
                });
                clients.push((control, job));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(error) => {
                note_error(&format!("diag ws server accept failed: {error}"));
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    drop(listener);
    for (control, _) in &clients {
        let _ = control.shutdown(std::net::Shutdown::Both);
    }
    let deadline = std::time::Instant::now() + WRITE_BUDGET + Duration::from_secs(1);
    while clients.iter().any(|(_, job)| !job.is_finished()) && std::time::Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    for (_, job) in clients {
        if job.is_finished() {
            let _ = job.join();
        } else {
            note_error("diag ws native decode still draining");
        }
    }
    #[cfg(test)]
    assert_eq!(
        Arc::strong_count(&cache),
        1,
        "client retained old recognizer"
    );
    note(&format!("diag ws server stopped port={port}"));
}

/// Minimal buffered reader over a client socket: HTTP head first, then
/// WebSocket frames, with any bytes past the head kept for frame parsing.
struct BufferedSocket {
    stream: TcpStream,
    buf: Vec<u8>,
    shutdown: Arc<AtomicBool>,
}

impl BufferedSocket {
    fn fill(&mut self, deadline: std::time::Instant) -> bool {
        let mut chunk = [0u8; 16 * 1024];
        // shutdown() on a duplicate Winsock handle can leave a blocking
        // recv pending. Poll cancellation without shortening the idle limit.
        while !self.shutdown.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    return true;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue
                }
                Err(_) => break,
            }
        }
        false
    }

    fn read_head(&mut self) -> Option<(String, HashMap<String, String>)> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pos) = find_subslice(&self.buf, b"\r\n\r\n") {
                if pos + 4 > MAX_HEAD_BYTES {
                    return None;
                }
                let head: Vec<u8> = self.buf.drain(..pos + 4).collect();
                let text = String::from_utf8_lossy(&head);
                let mut lines = text.lines();
                let request_line = lines.next()?.to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if let Some((key, value)) = line.split_once(':') {
                        headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
                    }
                }
                return Some((request_line, headers));
            }
            if self.buf.len() >= MAX_HEAD_BYTES || !self.fill(deadline) {
                return None;
            }
        }
    }

    fn read_frame(&mut self, partial: &mut Option<PartialMessage>) -> Option<(u8, Vec<u8>)> {
        // Preserve one read budget across fragments, including intervening
        // control frames. A completed message gets a fresh budget.
        let deadline = partial
            .as_ref()
            .map(|p| p.deadline)
            .unwrap_or_else(|| std::time::Instant::now() + Duration::from_secs(30));
        loop {
            if std::time::Instant::now() >= deadline {
                return None;
            }
            if let Some((opcode, _, size, _)) = frame_header(&self.buf) {
                let used = if opcode == 0 {
                    partial.as_ref()?.data.len()
                } else {
                    0
                };
                if size > MAX_FRAME_PAYLOAD - used as u64 || (opcode >= 8 && size > 125) {
                    return None;
                }
            }
            if let Some((opcode, payload, consumed)) = decode_frame(&self.buf) {
                let fin = self.buf[0] & 0x80 != 0;
                self.buf.drain(..consumed);
                match opcode {
                    0 => {
                        let data = &mut partial.as_mut()?.data;
                        if data.len() + payload.len() > MAX_FRAME_PAYLOAD as usize {
                            return None;
                        }
                        data.extend(payload);
                        if fin {
                            return partial.take().map(|p| (p.opcode, p.data));
                        }
                    }
                    1 | 2 if partial.is_none() && !fin => {
                        *partial = Some(PartialMessage {
                            opcode,
                            data: payload,
                            deadline,
                        })
                    }
                    1 | 2 if partial.is_none() => return Some((opcode, payload)),
                    8..=10 if fin && payload.len() <= 125 => return Some((opcode, payload)),
                    _ => return None,
                }
                continue;
            }
            if self.buf.len() > MAX_FRAME_PAYLOAD as usize + 18 || !self.fill(deadline) {
                return None;
            }
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    Health,
    Models,
    WebSocket,
    NotFound,
}

fn classify_route(path: &str, headers: &HashMap<String, String>) -> Route {
    match path {
        "/health" | "/healthz" => Route::Health,
        "/v1/models" | "/models" => Route::Models,
        _ => {
            let upgrade = headers.get("upgrade").map(|v| v.to_ascii_lowercase());
            if upgrade.as_deref().is_some_and(|v| v.contains("websocket")) {
                Route::WebSocket
            } else {
                Route::NotFound
            }
        }
    }
}

fn websocket_accept(key: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(WS_GUID.as_bytes());
    BASE64.encode(hasher.finalize())
}

fn encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x80 | opcode];
    let len = payload.len();
    if len < 126 {
        frame.push(len as u8);
    } else if len < 65_536 {
        frame.push(126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    frame
}

struct PartialMessage {
    opcode: u8,
    data: Vec<u8>,
    deadline: std::time::Instant,
}

// Inspect the declared size before waiting for or allocating the payload.
fn frame_header(buf: &[u8]) -> Option<(u8, bool, u64, usize)> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let mut len = u64::from(buf[1] & 0x7f);
    let mut idx = 2usize;
    if len == 126 {
        if buf.len() < idx + 2 {
            return None;
        }
        len = u64::from(u16::from_be_bytes([buf[idx], buf[idx + 1]]));
        idx += 2;
    } else if len == 127 {
        if buf.len() < idx + 8 {
            return None;
        }
        len = u64::from_be_bytes(buf[idx..idx + 8].try_into().ok()?);
        idx += 8;
    }
    Some((opcode, masked, len, idx))
}

fn decode_frame(buf: &[u8]) -> Option<(u8, Vec<u8>, usize)> {
    let (opcode, masked, len, mut idx) = frame_header(buf)?;
    if len > MAX_FRAME_PAYLOAD {
        return None;
    }
    let mut mask = [0u8; 4];
    if masked {
        if buf.len() < idx + 4 {
            return None;
        }
        mask.copy_from_slice(&buf[idx..idx + 4]);
        idx += 4;
    }
    let len = len as usize;
    if buf.len() < idx + len {
        return None;
    }
    let mut payload = vec![0u8; len];
    for (i, out) in payload.iter_mut().enumerate() {
        let byte = buf[idx + i];
        *out = if masked { byte ^ mask[i % 4] } else { byte };
    }
    Some((opcode, payload, idx + len))
}

// SO_SNDTIMEO applies to one send, not an entire response. Bound the
// total elapsed time even when a reader frees a few bytes at a time.
struct Replies {
    stream: TcpStream,
    stop: Arc<AtomicBool>,
    #[cfg(test)]
    probe: Arc<Probe>,
}

impl Replies {
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        #[cfg(test)]
        if bytes.len() >= 256 * 1024 {
            tests::limit_buffer(
                &self.stream,
                windows_sys::Win32::Networking::WinSock::SO_SNDBUF,
            );
            self.probe.blocked.store(true, Ordering::Release);
        }
        let start = std::time::Instant::now();
        let mut pending = bytes;
        let result = (|| {
            while !pending.is_empty() {
                if self.stop.load(Ordering::Acquire) {
                    return Err(Error::from(ErrorKind::Interrupted));
                }
                let remaining = WRITE_BUDGET.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    return Err(Error::from(ErrorKind::TimedOut));
                }
                self.stream.set_write_timeout(Some(remaining))?;
                // Cap each send as well. Winsock can enqueue an entire
                // oversized first write even with a very small send buffer.
                match self.stream.write(&pending[..pending.len().min(16 * 1024)]) {
                    Ok(0) => return Err(Error::from(ErrorKind::WriteZero)),
                    Ok(n) => pending = &pending[n..],
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })();
        #[cfg(test)]
        if bytes.len() >= 256 * 1024 {
            eprintln!(
                "large_response bytes={} remaining={} elapsed_ms={} result={:?}",
                bytes.len(),
                pending.len(),
                start.elapsed().as_millis(),
                result
            );
            if result
                .as_ref()
                .is_err_and(|e| matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock))
            {
                self.probe
                    .timeout_ms
                    .store(start.elapsed().as_millis() as u64, Ordering::Release);
            }
            self.probe.blocked.store(false, Ordering::Release);
        }
        result
    }
}

fn write_http_json(writer: &mut Replies, code: u16, reason: &str, obj: &Value) {
    let body = obj.to_string();
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = writer.write_all(head.as_bytes());
    let _ = writer.write_all(body.as_bytes());
}

fn send_json(writer: &mut Replies, obj: &Value) -> bool {
    writer
        .write_all(&encode_frame(0x1, obj.to_string().as_bytes()))
        .is_ok()
}

fn short_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!("{:08x}", (nanos ^ (nanos >> 32)) & 0xffff_ffff)
}

fn parse_rate(msg: &Value) -> Option<u32> {
    match msg.pointer("/session/audio/input/format/rate") {
        None => Some(NATIVE_RATE),
        Some(value) => u32::try_from(value.as_u64()?)
            .ok()
            .filter(|rate| (8000..=192000).contains(rate)),
    }
}

fn next_item_id(item_id: &mut Option<String>, item_seq: &mut u64) -> String {
    if item_id.is_none() {
        *item_seq += 1;
        *item_id = Some(format!("item_{}_{}", *item_seq, short_id()));
    }
    item_id.clone().unwrap_or_default()
}

/// Commit the current utterance: pad+finish (via the recognizer session),
/// emit committed/completed, then open a fresh session stream.
fn commit_session<'a>(
    session: &mut Option<XasrSession<'a>>,
    engine: &'a XasrEngine,
    item_id: &mut Option<String>,
    item_seq: &mut u64,
    last_partial: &mut String,
    writer: &mut Replies,
) -> bool {
    if session.is_none() {
        *session = Some(engine.open(&[]));
    }
    let Some(final_text) = session.as_mut().and_then(|s| s.finish().ok()) else {
        send_json(
            writer,
            &json!({"type":"error","error":{"message":"transcription failed"}}),
        );
        return false;
    };
    let item = next_item_id(item_id, item_seq);
    *item_id = None;
    if !send_json(
        writer,
        &json!({"type": "input_audio_buffer.committed", "item_id": item}),
    ) {
        return false;
    }
    if !send_json(
        writer,
        &json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "item_id": item,
            "transcript": final_text
        }),
    ) {
        return false;
    }
    last_partial.clear();
    *session = Some(engine.open(&[]));
    true
}

fn handle_connection(
    stream: TcpStream,
    cache: Arc<EngineCache>,
    shutdown: Arc<AtomicBool>,
    #[cfg(test)] probe: Arc<Probe>,
) {
    if stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .is_err()
        || stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .is_err()
    {
        return;
    }
    let mut socket = BufferedSocket {
        stream,
        buf: Vec::new(),
        shutdown,
    };
    let Ok(stream) = socket.stream.try_clone() else {
        return;
    };
    let mut writer = Replies {
        stream,
        stop: socket.shutdown.clone(),
        #[cfg(test)]
        probe,
    };
    let Some((request_line, headers)) = socket.read_head() else {
        return;
    };
    let path_full = request_line.split_whitespace().nth(1).unwrap_or("/");
    let path = path_full.split('?').next().unwrap_or("/");
    match classify_route(path, &headers) {
        Route::Health => {
            write_http_json(
                &mut writer,
                200,
                "OK",
                &json!({"ok": true, "model": MODEL_ID}),
            );
            return;
        }
        Route::Models => {
            write_http_json(
                &mut writer,
                200,
                "OK",
                &json!({"object": "list", "data": [{"id": MODEL_ID, "object": "model", "owned_by": "localdictation", "mode": "audio_transcription"}]}),
            );
            return;
        }
        Route::NotFound => {
            write_http_json(
                &mut writer,
                404,
                "Not Found",
                &json!({"error": {"message": "not found"}}),
            );
            return;
        }
        Route::WebSocket => {
            let key = headers
                .get("sec-websocket-key")
                .map(String::as_str)
                .unwrap_or("");
            if key.is_empty() {
                write_http_json(
                    &mut writer,
                    400,
                    "Bad Request",
                    &json!({"error":"missing websocket key"}),
                );
                return;
            }
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                websocket_accept(key)
            );
            if writer.write_all(response.as_bytes()).is_err() {
                return;
            }
        }
    }
    let Some(engine) = cache.acquire(&socket.shutdown) else {
        if !socket.shutdown.load(Ordering::Acquire) {
            send_json(
                &mut writer,
                &json!({"type":"error","message":"ASR model unavailable","error":{"message":"ASR model unavailable"}}),
            );
        }
        return;
    };
    let binary_pcm = path == "/v1/audio/stream";
    note(if binary_pcm {
        "diag ws client stream"
    } else {
        "diag ws client realtime"
    });
    let mut partial = None;
    let mut session: Option<XasrSession<'_>> = None;
    let mut resampler: Option<MonoResampler> = None;
    let mut item_id: Option<String> = None;
    let mut item_seq: u64 = 0;
    let mut last_partial = String::new();

    'frames: while !socket.shutdown.load(Ordering::Acquire) {
        let Some((opcode, payload)) = socket.read_frame(&mut partial) else {
            break;
        };
        match opcode {
            0x8 => {
                let _ = writer.write_all(&encode_frame(0x8, &[]));
                break;
            }
            0x9 => {
                if writer.write_all(&encode_frame(0xA, &payload)).is_err() {
                    break;
                }
            }
            0x2 if binary_pcm => {
                if payload.is_empty() {
                    continue;
                }
                if !payload.len().is_multiple_of(2) {
                    send_json(
                        &mut writer,
                        &json!({"type":"error","message":"expected PCM16LE"}),
                    );
                    break;
                }
                let samples = payload
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect::<Vec<_>>();
                let sess = session.get_or_insert_with(|| engine.open(&[]));
                let update = match sess.feed_changed(&samples) {
                    Ok(Some(update)) => update,
                    Ok(None) => continue,
                    Err(_) => {
                        send_json(
                            &mut writer,
                            &json!({"type":"error","message":"audio processing failed"}),
                        );
                        break;
                    }
                };
                if !update.preview.is_empty() && update.preview != last_partial {
                    last_partial = update.preview;
                    if !send_json(&mut writer, &json!({"type":"partial","text":last_partial})) {
                        break;
                    }
                }
            }
            0x1 if binary_pcm => {
                let msg = serde_json::from_slice::<Value>(&payload).unwrap_or_default();
                match msg["type"].as_str() {
                    Some("finish") => {
                        let result = session.get_or_insert_with(|| engine.open(&[])).finish();
                        let reply = match result {
                            Ok(text) => json!({"type":"final","text":text}),
                            Err(_) => json!({"type":"error","message":"transcription failed"}),
                        };
                        send_json(&mut writer, &reply);
                    }
                    Some("cancel") => {}
                    _ => {
                        send_json(
                            &mut writer,
                            &json!({"type":"error","message":"expected finish or cancel"}),
                        );
                    }
                }
                break;
            }
            0x1 => {
                let Ok(msg) = serde_json::from_slice::<Value>(&payload) else {
                    continue;
                };
                let msg_type = msg
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match msg_type.as_str() {
                    "session.update" => {
                        let Some(rate) = parse_rate(&msg) else {
                            send_json(
                                &mut writer,
                                &json!({"type":"error","error":{"message":"expected PCM rate 8000..192000"}}),
                            );
                            break;
                        };
                        resampler = if rate == NATIVE_RATE {
                            None
                        } else {
                            let Ok(r) = MonoResampler::new(rate) else {
                                break;
                            };
                            Some(r)
                        };
                        session = Some(engine.open(&[]));
                        item_id = None;
                        last_partial.clear();
                        let model = msg
                            .pointer("/session/audio/input/transcription/model")
                            .and_then(Value::as_str)
                            .unwrap_or(MODEL_ID)
                            .to_string();
                        let obj = json!({
                            "type": "session.updated",
                            "session": {
                                "id": format!("sess_{}", short_id()),
                                "model": model,
                                "audio": {"input": {"format": {"type": "audio/pcm", "rate": rate}}}
                            }
                        });
                        if !send_json(&mut writer, &obj) {
                            break 'frames;
                        }
                    }
                    "input_audio_buffer.append" => {
                        if session.is_none() {
                            session = Some(engine.open(&[]));
                            resampler = None;
                            let obj = json!({
                                "type": "session.updated",
                                "session": {"id": "sess_boot", "model": MODEL_ID}
                            });
                            if !send_json(&mut writer, &obj) {
                                break 'frames;
                            }
                        }
                        let audio_b64 = msg.get("audio").and_then(Value::as_str).unwrap_or("");
                        let cleaned: String =
                            audio_b64.chars().filter(|c| !c.is_whitespace()).collect();
                        let Some(bytes) = BASE64
                            .decode(cleaned)
                            .ok()
                            .filter(|b| b.len().is_multiple_of(2))
                        else {
                            send_json(
                                &mut writer,
                                &json!({"type":"error","error":{"message":"expected base64 PCM16"}}),
                            );
                            break;
                        };
                        let pcm16: Vec<i16> = bytes
                            .chunks_exact(2)
                            .map(|c| i16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        let samples: Vec<i16> = match resampler.as_mut() {
                            Some(r) => {
                                let floats: Vec<f32> =
                                    pcm16.iter().map(|s| *s as f32 / 32768.0).collect();
                                r.push(&floats, 1)
                            }
                            None => pcm16,
                        };
                        let Some(sess) = session.as_mut() else {
                            continue;
                        };
                        let update = match sess.feed_changed(&samples) {
                            Ok(Some(update)) => update,
                            Ok(None) => continue,
                            Err(_) => {
                                send_json(
                                    &mut writer,
                                    &json!({"type":"error","error":{"message":"audio processing failed"}}),
                                );
                                break;
                            }
                        };
                        let snapshot = update.preview;
                        if !snapshot.is_empty() && snapshot != last_partial {
                            let item = next_item_id(&mut item_id, &mut item_seq);
                            let delta = snapshot
                                .strip_prefix(&last_partial)
                                .unwrap_or(&snapshot)
                                .to_string();
                            let obj = json!({
                                "type": "conversation.item.input_audio_transcription.delta",
                                "item_id": item,
                                "delta": delta,
                                "snapshot": snapshot
                            });
                            last_partial = snapshot;
                            if !send_json(&mut writer, &obj) {
                                break 'frames;
                            }
                        }
                    }
                    "input_audio_buffer.commit" => {
                        if !commit_session(
                            &mut session,
                            &engine,
                            &mut item_id,
                            &mut item_seq,
                            &mut last_partial,
                            &mut writer,
                        ) {
                            break 'frames;
                        }
                    }
                    "session.finish" => {
                        if item_id.is_some()
                            && !commit_session(
                                &mut session,
                                &engine,
                                &mut item_id,
                                &mut item_seq,
                                &mut last_partial,
                                &mut writer,
                            )
                        {
                            break 'frames;
                        }
                        if !send_json(&mut writer, &json!({"type": "session.finished"})) {
                            break 'frames;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    drop(session);
    drop(engine);
    note("diag ws client disconnect");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_limits_include_the_delimiter_and_all_fragments() {
        use std::time::Instant;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut socket = BufferedSocket {
            stream,
            buf: vec![b'x'; MAX_HEAD_BYTES - 3],
            shutdown: Arc::new(AtomicBool::new(false)),
        };
        socket.buf.extend_from_slice(b"\r\n\r\n");
        assert!(socket.read_head().is_none());
        socket.buf = client_frame(1, b"one");
        socket.buf[0] &= 0x7f;
        socket.buf.extend(client_frame(9, b"ping"));
        socket.buf.extend(client_frame(0, b"two"));
        let mut partial = None;
        assert_eq!(socket.read_frame(&mut partial).unwrap().0, 9);
        partial.as_mut().unwrap().deadline = Instant::now();
        assert!(socket.read_frame(&mut partial).is_none());
        let part = partial.as_mut().unwrap();
        part.deadline = Instant::now() + Duration::from_secs(30);
        socket.buf = vec![0x80, 0xff];
        socket.buf.extend(MAX_FRAME_PAYLOAD.to_be_bytes());
        let start = Instant::now();
        assert!(socket.read_frame(&mut partial).is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(peer);
    }

    #[test]
    fn websocket_accept_matches_rfc6455_example() {
        assert_eq!(
            websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn frame_encode_decode_roundtrip_unmasked() {
        let frame = encode_frame(0x1, b"hello");
        let (opcode, payload, consumed) = decode_frame(&frame).unwrap();
        assert_eq!(opcode, 0x1);
        assert_eq!(payload, b"hello");
        assert_eq!(consumed, frame.len());
    }

    #[test]
    fn frame_decode_masked_client_frame() {
        // "hi" masked with 01 02 03 04: 'h'^01='i', 'i'^02='k'
        let frame = [0x81u8, 0x82, 1, 2, 3, 4, b'i', b'k'];
        let (opcode, payload, consumed) = decode_frame(&frame).unwrap();
        assert_eq!(opcode, 0x1);
        assert_eq!(payload, b"hi");
        assert_eq!(consumed, frame.len());
    }

    #[test]
    fn frame_decode_incomplete_returns_none() {
        assert!(decode_frame(&[]).is_none());
        assert!(decode_frame(&[0x81]).is_none());
        assert!(decode_frame(&[0x81, 5, b'a']).is_none());
        assert!(decode_frame(&[0x81, 126, 0]).is_none());
    }

    #[test]
    fn route_classification_matches_python_bridge() {
        let mut headers = HashMap::new();
        assert_eq!(classify_route("/health", &headers), Route::Health);
        assert_eq!(classify_route("/v1/models", &headers), Route::Models);
        assert_eq!(classify_route("/models", &headers), Route::Models);
        assert_eq!(classify_route("/v1/realtime", &headers), Route::NotFound);
        headers.insert("upgrade".to_string(), "WebSocket".to_string());
        assert_eq!(classify_route("/v1/realtime", &headers), Route::WebSocket);
    }

    #[test]
    fn parse_rate_defaults_to_native() {
        let msg = json!({"session": {"audio": {"input": {"format": {"rate": 48000}}}}});
        assert_eq!(parse_rate(&msg), Some(48000));
        let msg = json!({"session": {"audio": {"input": {"format": {"rate": 0}}}}});
        assert_eq!(parse_rate(&msg), None);
        assert_eq!(parse_rate(&json!({})), Some(NATIVE_RATE));
    }

    fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [9u8, 8, 7, 6];
        let mut frame = vec![0x80 | opcode];
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | len as u8);
        } else if len < 65_536 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        frame
    }

    fn read_json_msg(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Value> {
        loop {
            if let Some((_, payload, consumed)) = decode_frame(buf) {
                buf.drain(..consumed);
                return serde_json::from_slice(&payload).ok();
            }
            let mut chunk = [0u8; 16 * 1024];
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    pub(super) fn limit_buffer(socket: &TcpStream, opt: i32) {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET};
        let size = 4096i32;
        assert_eq!(
            unsafe {
                setsockopt(
                    socket.as_raw_socket() as _,
                    SOL_SOCKET,
                    opt,
                    (&size as *const i32).cast(),
                    4,
                )
            },
            0
        );
    }

    fn process_memory() -> (usize, usize) {
        use windows_sys::Win32::System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::GetCurrentProcess,
        };
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        counters.cb = std::mem::size_of_val(&counters) as u32;
        assert_ne!(
            unsafe {
                K32GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                    counters.cb,
                )
            },
            0
        );
        (counters.WorkingSetSize / 1024, counters.PrivateUsage / 1024)
    }

    fn connect_local(port: u16, path: &str) -> TcpStream {
        let start = std::time::Instant::now();
        let mut peer = loop {
            match TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)) {
                Ok(s) => break s,
                Err(_) if start.elapsed() < Duration::from_secs(60) => {
                    thread::sleep(Duration::from_millis(100))
                }
                Err(err) => panic!("listener never became ready: {err}"),
            }
        };
        peer.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        peer.set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        if path == "/healthz" {
            peer.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut body = String::new();
            peer.read_to_string(&mut body).unwrap();
            assert!(body.starts_with("HTTP/1.1 200 "));
            assert_eq!(
                serde_json::from_str::<Value>(body.split_once("\r\n\r\n").unwrap().1).unwrap()
                    ["ok"],
                true
            );
            return peer;
        }
        write!(peer,"GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            peer.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        assert!(head.starts_with(b"HTTP/1.1 101 "));
        peer
    }

    #[test]
    #[ignore = "isolated loopback listener and real model"]
    fn occupied_port_retries_and_full_client_pool_recovers() {
        use std::time::Instant;
        let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = reservation.local_addr().unwrap();
        let mut server = spawn(
            std::env::var("LD_WS_TEST_MODEL_DIR").unwrap().into(),
            addr.port(),
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        while !server.probe.bind_failed.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(server.listening_port(), None);
        drop(reservation);
        let mut peers: Vec<_> = (0..MAX_CLIENTS)
            .map(|_| connect_local(addr.port(), "/v1/realtime"))
            .collect();
        assert_eq!(server.listening_port(), Some(addr.port()));
        while server.probe.model.lock().unwrap().strong_count() < MAX_CLIENTS + 1 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        let mut extra = TcpStream::connect(addr).unwrap();
        extra
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        match extra.read(&mut [0]) {
            Ok(0) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                ) => {}
            other => panic!("expected prompt refusal when full: {other:?}"),
        }
        peers
            .pop()
            .unwrap()
            .shutdown(std::net::Shutdown::Both)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while server.probe.model.lock().unwrap().strong_count() > MAX_CLIENTS {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        // Allow the nonblocking accept loop to reap the completed thread.
        thread::sleep(Duration::from_millis(250));
        drop(connect_local(addr.port(), "/healthz"));
        server.stop();
        assert_eq!(server.probe.model.lock().unwrap().strong_count(), 0);
    }

    #[test]
    #[ignore = "requires real model; measure process memory in isolation"]
    fn server_mode_zero_clients_does_not_load_a_second_model() {
        let dir = PathBuf::from(std::env::var("LD_WS_TEST_MODEL_DIR").unwrap());
        let baseline = XasrEngine::new(&EngineConfig {
            model_dir: dir.clone(),
            threads: DEFAULT_THREADS,
            hotwords_score: DEFAULT_HOTWORD_SCORE,
            bpe_vocab: None,
        })
        .unwrap();
        let before = process_memory();
        let port = isolated_port();
        let mut server = spawn(dir, port);
        for _ in 0..3 {
            drop(connect_local(port, "/healthz"));
        }
        let idle = process_memory();
        eprintln!("zero_ws: baseline_kib={before:?} listening_kib={idle:?}");
        assert!(idle.0.abs_diff(before.0) < 20 * 1024);
        assert!(server.probe.model.lock().unwrap().upgrade().is_none());
        server.stop();
        std::hint::black_box(&baseline);
    }

    #[test]
    #[ignore = "requires isolated loopback and LD_WS_TEST_MODEL_DIR"]
    fn lazy_load_preserves_inflight_audio_and_reloads_after_idle() {
        fn finish(mut peer: TcpStream, pcm: &[u8]) -> String {
            peer.set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            peer.write_all(&client_frame(2, pcm)).unwrap();
            peer.write_all(&client_frame(1, br#"{"type":"finish"}"#))
                .unwrap();
            let mut replies = Vec::new();
            loop {
                let v = read_json_msg(&mut peer, &mut replies).unwrap();
                if v["type"] == "partial" {
                    continue;
                }
                assert_eq!(v["type"], "final");
                let text = v["text"].as_str().unwrap();
                assert!(!text.trim().is_empty());
                return text.to_owned();
            }
        }
        let dir = PathBuf::from(std::env::var("LD_WS_TEST_MODEL_DIR").unwrap());
        let pcm: Vec<_> = ld_core::load_wav(&dir.join("test_wavs").join("0.wav"))
            .unwrap()
            .samples
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let port = isolated_port();
        let mut server = spawn(dir, port);
        let probe = server.probe.clone();
        server.set_idle_seconds(1);
        let cold = Instant::now();
        let mut first = connect_local(port, "/v1/audio/stream");
        let half = pcm.len() / 4 * 2;
        first.write_all(&client_frame(2, &pcm[..half])).unwrap();
        let second = connect_local(port, "/v1/audio/stream");
        drop(connect_local(port, "/healthz"));
        let text = finish(second, &pcm);
        eprintln!(
            "cold_to_final_ms={} active_kib={:?}",
            cold.elapsed().as_millis(),
            process_memory()
        );
        let old = probe.model.lock().unwrap().clone();
        thread::sleep(Duration::from_millis(1500));
        assert!(old.strong_count() >= 2);
        assert_eq!(text, finish(first, &pcm[half..]));
        assert_eq!(probe.loads.load(Ordering::Acquire), 1);
        let start = Instant::now();
        while old.strong_count() > 0 {
            assert!(start.elapsed() < Duration::from_secs(6));
            thread::sleep(Duration::from_millis(20));
        }
        drop(connect_local(port, "/healthz"));
        assert_eq!(probe.loads.load(Ordering::Acquire), 1);
        eprintln!(
            "idle_unloaded_ms={} released_kib={:?}",
            start.elapsed().as_millis(),
            process_memory()
        );
        let reload = Instant::now();
        assert_eq!(text, finish(connect_local(port, "/v1/audio/stream"), &pcm));
        assert_eq!(probe.loads.load(Ordering::Acquire), 2);
        assert!(old.upgrade().is_none());
        eprintln!(
            "reload_to_final_ms={} equal_finals=3 loads=2",
            reload.elapsed().as_millis()
        );
        server.stop();
        assert_eq!(probe.model.lock().unwrap().strong_count(), 0);
    }

    fn isolated_port() -> u16 {
        loop {
            let held = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = held.local_addr().unwrap().port();
            if !matches!(port, 8766 | 8767 | 9881) {
                return port;
            }
        }
    }

    #[test]
    #[ignore = "run in isolation with LD_WS_TEST_MODEL_DIR for process memory"]
    fn slow_reader_times_out_while_other_streams_and_rebind_releases_model() {
        use std::time::Instant;
        use windows_sys::Win32::Networking::WinSock::SO_RCVBUF;
        let dir = PathBuf::from(std::env::var("LD_WS_TEST_MODEL_DIR").unwrap());
        let baseline = XasrEngine::new(&EngineConfig {
            model_dir: dir.clone(),
            threads: DEFAULT_THREADS,
            hotwords_score: DEFAULT_HOTWORD_SCORE,
            bpe_vocab: None,
        })
        .unwrap();
        let audio = ld_core::load_wav(&dir.join("test_wavs").join("0.wav")).unwrap();
        let mut local = baseline.open(&[]);
        local.feed(&audio.samples).unwrap();
        assert!(!local.finish().unwrap().is_empty());
        drop(local);
        let before = process_memory();
        eprintln!("single_model ws_kib={} private_kib={}", before.0, before.1);
        let mut current = None;
        let mut previous: Option<(u16, Arc<Probe>, TcpStream)> = None;
        let mut used = Vec::new();
        for round in 1..=3 {
            let port = loop {
                let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
                let port = listener.local_addr().unwrap().port();
                assert!(listener.local_addr().unwrap().ip().is_loopback());
                if !used.contains(&port) && !matches!(port, 8766 | 8767 | 9881) {
                    break port;
                }
            };
            used.push(port);
            let start = Instant::now();
            reconfigure(&mut current, &dir, Some(port));
            if let Some((old, proof, _connected)) = previous.take() {
                assert!(proof.model.lock().unwrap().upgrade().is_none());
                assert!(TcpStream::connect_timeout(
                    &([127, 0, 0, 1], old).into(),
                    Duration::from_millis(100)
                )
                .is_err());
                eprintln!(
                    "drain round={} old_model_refs=0 stop_and_rebind_ms={}",
                    round - 1,
                    start.elapsed().as_millis()
                );
            }
            let probe = current.as_ref().unwrap().probe.clone();
            let mut slow = connect_local(port, "/v1/realtime");
            // Measure the slow writer independently of the one-time cold load.
            let loading = Instant::now();
            while probe.loads.load(Ordering::Acquire) == 0 {
                assert!(loading.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(10));
            }
            limit_buffer(&slow, SO_RCVBUF);
            let mut fast = connect_local(port, "/v1/realtime");
            let mut buf = Vec::new();
            // Legitimate session.updated response larger than both TCP buffers.
            // Do not read the reply. Observe the actual write timeout, not idle expiry.
            let update = json!({"type":"session.update","session":{"audio":{"input":{"transcription":{"model":"x".repeat(512*1024)}}}}});
            slow.write_all(&client_frame(1, update.to_string().as_bytes()))
                .unwrap();
            let started = Instant::now();
            while !probe.blocked.load(Ordering::Acquire) {
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "large reply was not blocked"
                );
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(120));
            assert!(probe.blocked.load(Ordering::Acquire));
            let now = Instant::now();
            fast.write_all(&client_frame(1, br#"{"type":"session.update"}"#))
                .unwrap();
            assert_eq!(
                read_json_msg(&mut fast, &mut buf).unwrap()["type"],
                "session.updated"
            );
            let pcm = audio
                .samples
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect::<Vec<_>>();
            let append = json!({"type":"input_audio_buffer.append","audio":BASE64.encode(&pcm)});
            fast.write_all(&client_frame(1, append.to_string().as_bytes()))
                .unwrap();
            fast.write_all(&client_frame(1, br#"{"type":"input_audio_buffer.commit"}"#))
                .unwrap();
            let text = loop {
                let response = read_json_msg(&mut fast, &mut buf).unwrap();
                assert_ne!(response["type"], "error");
                if response["type"] == "conversation.item.input_audio_transcription.completed" {
                    break response["transcript"].as_str().unwrap().to_string();
                }
            };
            let elapsed = now.elapsed();
            assert!(!text.trim().is_empty());
            eprintln!(
                "fast round={round} elapsed_ms={} blocked={}",
                elapsed.as_millis(),
                probe.blocked.load(Ordering::Acquire)
            );
            assert!(elapsed < WRITE_BUDGET && probe.blocked.load(Ordering::Acquire));
            while probe.blocked.load(Ordering::Acquire) {
                assert!(started.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(20));
            }
            let timeout = probe.timeout_ms.load(Ordering::Acquire);
            assert!(
                (1500..=3500).contains(&timeout),
                "unexpected timeout {timeout}"
            );
            drop(slow);
            drop(connect_local(port, "/healthz"));
            let mut mobile =
                connect_local(port, "/v1/audio/stream?app_id=cyime-android&language=zh");
            let mut fragment = client_frame(2, &pcm[..31]);
            fragment[0] &= 0x7f;
            mobile.write_all(&fragment).unwrap();
            mobile.write_all(&client_frame(0, &pcm[31..])).unwrap();
            mobile
                .write_all(&client_frame(1, br#"{"type":"finish"}"#))
                .unwrap();
            let mut replies = Vec::new();
            loop {
                let response = read_json_msg(&mut mobile, &mut replies).unwrap();
                if response["type"] == "partial" {
                    continue;
                }
                assert_eq!(response["type"], "final");
                assert_eq!(response["text"], text);
                break;
            }
            let memory = process_memory();
            eprintln!("active round={round} timeout_ms={timeout} ws_kib={} private_kib={} equal_protocol_text=true",memory.0,memory.1);
            previous = Some((port, probe, fast));
        }
        let (old, proof, _connected) = previous.unwrap();
        reconfigure(&mut current, &dir, None);
        assert!(proof.model.lock().unwrap().upgrade().is_none());
        assert!(TcpStream::connect_timeout(
            &([127, 0, 0, 1], old).into(),
            Duration::from_millis(100)
        )
        .is_err());
        let after = process_memory();
        eprintln!(
            "stopped old_model_refs=0 ws_kib={} private_kib={}",
            after.0, after.1
        );
        // Allow allocator noise, but fail if another model-sized working
        // set or private allocation remains. Never trim the OS working set.
        assert!(after.0 < before.0 + 64 * 1024 && after.1 < before.1 + 64 * 1024);
        std::hint::black_box(&baseline);
    }

    /// Live protocol smoke test: real model + real socket on a scratch port.
    /// Ignored by default (needs the sherpa DLLs next to the test binary and
    /// a model dir; override with LD_WS_TEST_MODEL_DIR).
    #[test]
    #[ignore = "needs sherpa runtime DLLs and a real model directory"]
    fn live_server_speaks_protocol_and_commits() {
        for polish in [false, true] {
            verify_raw_server(polish);
        }
    }

    fn verify_raw_server(polish: bool) {
        use std::io::{Read as _, Write as _};
        use std::net::{SocketAddr, TcpStream};

        let model_dir = std::env::var("LD_WS_TEST_MODEL_DIR").unwrap();
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let model_dir = PathBuf::from(model_dir);
        let wav = ld_core::load_wav(&model_dir.join("test_wavs").join("0.wav")).unwrap();
        // Pin the direct decoder, including input boundaries. Only the
        // listener switch can enable the raw WS path.
        let settings = std::env::temp_dir().join(format!(
            "{}.toml",
            ld_core::utterance_store::next_uuid_hex()
        ));
        std::fs::write(
            &settings,
            format!("server_enabled = true\nserver_port = {port}\npolish_enabled = {polish}\nspeech_repair = {polish}\npause_precompute = {polish}\n"),
        )
        .unwrap();
        let voice = ld_core::voice_settings::read_voice_settings(&settings).unwrap();
        assert_eq!(crate::app::server_port(&voice), Some(port));
        std::fs::remove_file(settings).unwrap();
        let direct = {
            let engine = XasrEngine::new(&EngineConfig {
                model_dir: model_dir.clone(),
                threads: DEFAULT_THREADS,
                hotwords_score: DEFAULT_HOTWORD_SCORE,
                bpe_vocab: None,
            })
            .unwrap();
            let mut session = engine.open(&[]);
            for part in wav.samples.chunks(16_000) {
                session.feed(part).unwrap();
            }
            session.finish().unwrap()
        };
        assert!(!direct.is_empty());
        let mut server = spawn(model_dir, port);
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        // The server thread loads the model before binding; poll until ready.
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut stream = loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
                Ok(s) => break s,
                Err(_) if std::time::Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(200));
                }
                Err(e) => panic!("server never bound port {port}: {e}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        // Handshake (RFC example key → known accept value).
        stream
            .write_all(b"GET /v1/realtime HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head);
        assert!(head.contains("101"), "handshake failed: {head}");
        assert!(
            head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
            "bad accept: {head}"
        );

        let mut buf: Vec<u8> = Vec::new();
        let send = |stream: &mut TcpStream, obj: &Value| {
            stream
                .write_all(&client_frame(0x1, obj.to_string().as_bytes()))
                .unwrap();
        };
        send(
            &mut stream,
            &json!({"type": "session.update", "session": {"audio": {"input": {"format": {"rate": 16000}}}}}),
        );
        let msg = read_json_msg(&mut stream, &mut buf).expect("session.updated");
        assert_eq!(msg["type"], "session.updated");

        // The first client stays idle with an open recognition stream.
        let mut second = TcpStream::connect(addr).unwrap();
        second
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        second.write_all(b"GET /v1/realtime HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: bXkga2V5\r\n\r\n").unwrap();
        let mut response = Vec::new();
        while !response.ends_with(b"\r\n\r\n") {
            second.read_exact(&mut byte).unwrap();
            response.push(byte[0]);
        }
        let mut first = client_frame(1, br#"{"type":"session."#);
        first[0] &= 0x7f;
        second.write_all(&first).unwrap();
        second.write_all(&client_frame(0, br#"update"}"#)).unwrap();
        assert_eq!(
            read_json_msg(&mut second, &mut Vec::new()).unwrap()["type"],
            "session.updated"
        );
        // The idle peer must not starve a real transcription on this socket.
        second
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut replies = Vec::new();
        for block in wav.samples.chunks(16_000) {
            let pcm = block
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect::<Vec<_>>();
            send(
                &mut second,
                &json!({"type":"input_audio_buffer.append","audio":BASE64.encode(pcm)}),
            );
        }
        send(&mut second, &json!({"type":"input_audio_buffer.commit"}));
        loop {
            let response =
                read_json_msg(&mut second, &mut replies).expect("second client progress");
            assert_ne!(response["type"], "error");
            if response["type"] == "conversation.item.input_audio_transcription.completed" {
                assert!(
                    response["transcript"].as_str() == Some(direct.as_str()),
                    "WS transcript differs from the raw decoder"
                );
                break;
            }
        }
        // 0.5 s of silence as PCM16/base64, then commit.
        let pcm = vec![0u8; 16_000];
        send(
            &mut stream,
            &json!({"type": "input_audio_buffer.append", "audio": BASE64.encode(pcm)}),
        );
        send(&mut stream, &json!({"type": "input_audio_buffer.commit"}));
        let mut completed = None;
        for _ in 0..16 {
            let msg = read_json_msg(&mut stream, &mut buf).expect("commit events");
            if msg["type"] == "conversation.item.input_audio_transcription.completed" {
                completed = Some(msg);
                break;
            }
        }
        let completed = completed.expect("completed event");
        assert!(completed["transcript"].is_string());

        send(&mut stream, &json!({"type": "session.finish"}));
        let msg = read_json_msg(&mut stream, &mut buf).expect("session.finished");
        assert_eq!(msg["type"], "session.finished");
        server.stop();
        assert!(matches!(second.read(&mut byte), Ok(0) | Err(_)));
        assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_err());
    }
}
