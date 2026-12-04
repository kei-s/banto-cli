//! A fake Agent SDK host: HTTP/1.1 over a unix socket that a thread of the test listens on.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// A unix socket the test listens on, placed right under the temp directory so the path fits the sun_path limit.
pub struct Sock {
    pub path: PathBuf,
    pub _l: UnixListener,
}

/// Keeps socket paths apart between tests that run side by side in one process.
static SOCK_SEQ: AtomicU32 = AtomicU32::new(0);

impl Sock {
    pub fn listen() -> Sock {
        Sock::at(&std::env::temp_dir().join(format!(
            "bnt-sdk-{}-{}-{}.sock",
            std::process::id(),
            SOCK_SEQ.fetch_add(1, Ordering::SeqCst),
            banto_cli::timefmt::now_ms()
        )))
    }

    pub fn at(path: &Path) -> Sock {
        let path = path.to_path_buf();
        let _ = std::fs::remove_file(&path);
        let l = UnixListener::bind(&path).unwrap();
        Sock { path, _l: l }
    }
}

impl Drop for Sock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Called on `POST /close` (a test that plays a claude that stopped).
pub type OnClose = Box<dyn FnMut() + Send>;

/// The fake host. `GET /state` is idle (working with `busy`); `POST /input` keeps the body and answers 202; `GET
/// /events` with `pass` sends one input_passed line (chunked) for the last input_id and closes. `POST /close` counts,
/// calls `on_close`, answers 200 with `close_reply` (default `{"ok":true}`), removes the socket and ends. `POST /hold`
/// keeps the body in `holds` and answers 200. With `stall`, `GET /events` sends no line and keeps the stream open until
/// the client closes it (a host that took an input but has not passed it). With `input_hold` set to a path, while that
/// file exists `POST /input` writes `<path>.ready` and waits until the file goes (up to 60 s) before it keeps the body
/// and answers (a slow input); the host answers nothing else meanwhile. The keys of `state_extra` are added to (or replace
/// those of) every `GET /state` answer, e.g. `session_id` and `turn`.
pub struct FakeHost {
    pub path: PathBuf,
    pub inputs: Arc<Mutex<Vec<Value>>>,
    pub holds: Arc<Mutex<Vec<Value>>>,
    pub close_reply: Arc<Mutex<String>>,
    pub pass: Arc<AtomicBool>,
    pub busy: Arc<AtomicBool>,
    pub stall: Arc<AtomicBool>,
    pub closes: Arc<AtomicU32>,
    pub input_hold: Arc<Mutex<Option<PathBuf>>>,
    pub state_extra: Arc<Mutex<serde_json::Map<String, Value>>>,
    stop: Arc<AtomicBool>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl FakeHost {
    pub fn start(pass: bool) -> FakeHost {
        FakeHost::serve(Sock::listen(), pass, None)
    }

    /// Listens at a fixed path (the new host after a take-over; pass).
    pub fn start_at(path: &Path) -> FakeHost {
        FakeHost::serve(Sock::at(path), true, None)
    }

    /// Calls `f` on `POST /close` (pass).
    pub fn start_with_close(f: OnClose) -> FakeHost {
        FakeHost::serve(Sock::listen(), true, Some(f))
    }

    fn serve(sock: Sock, pass: bool, mut on_close: Option<OnClose>) -> FakeHost {
        let path = sock.path.clone();
        let inputs = Arc::new(Mutex::new(Vec::<Value>::new()));
        let holds = Arc::new(Mutex::new(Vec::<Value>::new()));
        let close_reply = Arc::new(Mutex::new(r#"{"ok":true}"#.to_string()));
        let (h2, r2) = (holds.clone(), close_reply.clone());
        let pass = Arc::new(AtomicBool::new(pass));
        let busy = Arc::new(AtomicBool::new(false));
        let stall = Arc::new(AtomicBool::new(false));
        let st2 = stall.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let closes = Arc::new(AtomicU32::new(0));
        let input_hold = Arc::new(Mutex::new(None::<PathBuf>));
        let ih2 = input_hold.clone();
        let state_extra = Arc::new(Mutex::new(serde_json::Map::new()));
        let x2 = state_extra.clone();
        let (i2, p2, s2, b2, c2) = (
            inputs.clone(),
            pass.clone(),
            stop.clone(),
            busy.clone(),
            closes.clone(),
        );
        let th = std::thread::spawn(move || {
            let sock = sock;
            for conn in sock._l.incoming() {
                if s2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut c) = conn else { continue };
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut first = String::new();
                if r.read_line(&mut first).is_err() {
                    continue;
                }
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let mut parts = first.split_whitespace();
                let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let fixed = |c: &mut std::os::unix::net::UnixStream, code: &str, b: &str| {
                    let _ = write!(
                        c,
                        "HTTP/1.1 {code}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}",
                        b.len()
                    );
                };
                match (method, target.split('?').next().unwrap_or("")) {
                    ("GET", "/state") => {
                        let state = if b2.load(Ordering::SeqCst) {
                            "working"
                        } else {
                            "idle"
                        };
                        let mut v = serde_json::json!({"state": state, "pending": [], "queued": 0, "last_seq": 0});
                        if let Some(o) = v.as_object_mut() {
                            o.extend(x2.lock().unwrap().clone());
                        }
                        fixed(&mut c, "200 OK", &v.to_string());
                    }
                    ("POST", "/close") => {
                        c2.fetch_add(1, Ordering::SeqCst);
                        if let Some(f) = on_close.as_mut() {
                            f();
                        }
                        let reply = r2.lock().unwrap().clone();
                        fixed(&mut c, "200 OK", &reply);
                        break;
                    }
                    ("POST", "/hold") => {
                        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        h2.lock().unwrap().push(v);
                        fixed(&mut c, "200 OK", r#"{"hold":null}"#);
                    }
                    ("POST", "/input") => {
                        let hold = ih2.lock().unwrap().clone();
                        if let Some(hold) = hold.filter(|h| h.exists()) {
                            let _ = std::fs::write(hold.with_extension("ready"), "");
                            let end =
                                std::time::Instant::now() + std::time::Duration::from_secs(60);
                            while hold.exists() && std::time::Instant::now() < end {
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                        }
                        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let id = v["input_id"].as_str().unwrap_or("").to_string();
                        i2.lock().unwrap().push(v);
                        fixed(
                            &mut c,
                            "202 Accepted",
                            &format!(r#"{{"input_id":"{id}","queued":1}}"#),
                        );
                    }
                    ("GET", "/events") => {
                        let _ = write!(
                            c,
                            "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
                        );
                        if st2.load(Ordering::SeqCst) {
                            let _ = c.flush();
                            let _ = r.read(&mut [0u8; 1]);
                            continue;
                        }
                        let last = i2.lock().unwrap().last().cloned();
                        if p2.load(Ordering::SeqCst)
                            && let Some(v) = last
                        {
                            let line = format!(
                                "{}\n",
                                serde_json::json!({"seq": 1, "event": "input_passed", "input_id": v["input_id"]})
                            );
                            let _ = write!(c, "{:x}\r\n{line}\r\n", line.len());
                        }
                        let _ = write!(c, "0\r\n\r\n");
                    }
                    _ => fixed(&mut c, "404 Not Found", "{}"),
                }
            }
        });
        FakeHost {
            path,
            inputs,
            holds,
            close_reply,
            pass,
            busy,
            stall,
            closes,
            input_hold,
            state_extra,
            stop,
            th: Some(th),
        }
    }

    pub fn inputs(&self) -> Vec<Value> {
        self.inputs.lock().unwrap().clone()
    }

    /// Adds `key: value` to every later `GET /state` answer.
    pub fn set_state(&self, key: &str, value: Value) {
        self.state_extra.lock().unwrap().insert(key.into(), value);
    }

    pub fn holds(&self) -> Vec<Value> {
        self.holds.lock().unwrap().clone()
    }
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // wake up accept so the loop sees stop
        let _ = std::os::unix::net::UnixStream::connect(&self.path);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}
