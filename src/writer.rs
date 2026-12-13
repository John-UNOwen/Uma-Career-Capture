//! The writer thread: decode one request/response pair, name the career it belongs to and append one
//! JSON line to that career's `api.jsonl`.
//!
//! Anything that needs a game pointer stays on the hook thread. This module only sees owned bytes,
//! so MessagePack decoding and file I/O never block the game.

use std::fs::{create_dir_all, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::api;
use crate::decode::{self, Identity};
use crate::privacy;

const PENDING_BEFORE_IDENTITY: usize = 128;

pub struct Job {
    pub url: String,
    pub request: Option<Vec<u8>>,
    pub response: Option<Vec<u8>>,
    pub error: Option<String>,
    pub at_ms: u64,
}

static SENDER: OnceLock<SyncSender<Job>> = OnceLock::new();

pub fn start(base: PathBuf, output_dir: String) -> bool {
    let (sender, receiver) = sync_channel(512);
    let spawned = std::thread::Builder::new()
        .name("career-capture-writer".to_owned())
        .spawn(move || run(receiver, base, output_dir));
    if spawned.is_err() {
        api::error("career_capture: could not start the writer thread");
        return false;
    }
    SENDER.set(sender).is_ok()
}

pub fn send(job: Job) {
    let Some(sender) = SENDER.get() else { return };
    match sender.try_send(job) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            api::warn("career_capture: writer queue full, one record dropped")
        }
        Err(TrySendError::Disconnected(_)) => {}
    }
}

fn run(receiver: Receiver<Job>, base: PathBuf, output_dir: String) {
    let mut state = State::new(base, output_dir);
    while let Ok(job) = receiver.recv() {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| state.handle(job)));
        if outcome.is_err() {
            api::error("career_capture: writer caught a panic while handling a record");
        }
    }
}

struct State {
    base: PathBuf,
    output_dir: String,
    current: Option<Identity>,
    folder: Option<PathBuf>,
    file: Option<File>,
    pending: Vec<String>,
    seq: u64,
    session: u64,
    warned: u32,
}

impl State {
    fn new(base: PathBuf, output_dir: String) -> Self {
        Self {
            base,
            output_dir,
            current: None,
            folder: None,
            file: None,
            pending: Vec::new(),
            seq: 0,
            session: now_ms(),
            warned: 0,
        }
    }

    fn handle(&mut self, job: Job) {
        let (mut request, request_error) = decode_side(job.request.as_deref());
        let (mut response, response_error) = decode_side(job.response.as_deref());
        privacy::scrub(&mut request);
        privacy::scrub(&mut response);
        let safe_url = privacy::safe_url(&job.url);
        let identity = decode::extract_identity(&response).or_else(|| self.current.clone());
        let turn = decode::extract_turn(&request, &response);
        self.seq += 1;

        let mut record = Map::new();
        record.insert("v".to_owned(), json!(1));
        record.insert("seq".to_owned(), json!(self.seq));
        record.insert("at".to_owned(), json!(job.at_ms));
        record.insert("endpoint".to_owned(), json!(decode::endpoint(&safe_url)));
        record.insert("url".to_owned(), json!(safe_url));
        record.insert("turn".to_owned(), json!(turn));
        record.insert("request".to_owned(), request);
        record.insert("response".to_owned(), response);
        if let Some(error) = job.error {
            record.insert("error".to_owned(), json!(error));
        }
        if let Some(error) = request_error {
            record.insert("request_error".to_owned(), json!(error));
            self.warn_once(&format!("request decode failed: {error}"));
        }
        if let Some(error) = response_error {
            record.insert("response_error".to_owned(), json!(error));
            self.warn_once(&format!("response decode failed: {error}"));
        }
        if let Some(identity) = &identity {
            record.insert(
                "career".to_owned(),
                json!({
                    "card_id": identity.card_id,
                    "scenario_id": identity.scenario_id,
                    "start_time": identity.start_time,
                }),
            );
        }

        let line = Value::Object(record).to_string();
        self.append(identity, line);
    }

    fn warn_once(&mut self, message: &str) {
        if self.warned < 4 {
            self.warned += 1;
            api::warn(&format!("career_capture: {message}"));
        }
    }

    fn append(&mut self, identity: Option<Identity>, line: String) {
        if let Some(identity) = &identity {
            if self.current.as_ref() != Some(identity) {
                self.open(identity.clone());
            }
        }
        if self.file.is_some() {
            self.write(&line);
            return;
        }
        self.pending.push(line);
        if self.pending.len() >= PENDING_BEFORE_IDENTITY {
            self.open_unknown();
        }
    }

    fn open(&mut self, identity: Identity) {
        let folder = self.base.join(&self.output_dir).join(identity.folder());
        self.open_folder(folder, Some(identity));
    }

    fn open_unknown(&mut self) {
        let folder = self
            .base
            .join(&self.output_dir)
            .join(format!("unknown-{}", self.session));
        self.open_folder(folder, None);
    }

    fn open_folder(&mut self, folder: PathBuf, identity: Option<Identity>) {
        if let Err(error) = create_dir_all(&folder) {
            self.warn_once(&format!("cannot create {}: {error}", folder.display()));
            return;
        }
        let manifest = folder.join("manifest.json");
        if !manifest.exists() {
            let created = json!({
                "format": "hachimi-career-capture",
                "version": 1,
                "card_id": identity.as_ref().map(|id| id.card_id),
                "scenario_id": identity.as_ref().map(|id| id.scenario_id),
                "start_time": identity.as_ref().map(|id| id.start_time.clone()),
                "created_at_ms": now_ms(),
            });
            if let Err(error) = std::fs::write(&manifest, created.to_string()) {
                self.warn_once(&format!("cannot write {}: {error}", manifest.display()));
            }
        }
        let path = folder.join("api.jsonl");
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => {
                self.file = Some(file);
                self.folder = Some(folder);
                self.current = identity;
                api::info(&format!("career_capture: writing {}", path.display()));
                self.flush_pending();
            }
            Err(error) => self.warn_once(&format!("cannot open {}: {error}", path.display())),
        }
    }

    fn flush_pending(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for line in pending {
            self.write(&line);
        }
    }

    fn write(&mut self, line: &str) {
        let Some(file) = self.file.as_mut() else {
            self.pending.push(line.to_owned());
            return;
        };
        if let Err(error) = file
            .write_all(line.as_bytes())
            .and_then(|_| file.write_all(b"\n"))
        {
            self.file = None;
            self.warn_once(&format!("write failed: {error}"));
            self.pending.push(line.to_owned());
        }
    }
}

fn decode_side(body: Option<&[u8]>) -> (Value, Option<String>) {
    match body {
        Some(body) => match decode::decode(body) {
            Ok(value) => (value, None),
            Err(error) => (Value::Null, Some(error)),
        },
        None => (Value::Null, Some("body missing".to_owned())),
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(value: rmpv::Value) -> Vec<u8> {
        let mut body = Vec::new();
        rmpv::encode::write_value(&mut body, &value).unwrap();
        body
    }

    #[test]
    fn writes_one_record_and_a_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "career-capture-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let request = pack(rmpv::Value::Map(vec![
            (rmpv::Value::from("command_id"), rmpv::Value::from(101i64)),
            (rmpv::Value::from("current_turn"), rmpv::Value::from(42i64)),
            (rmpv::Value::from("viewer_id"), rmpv::Value::from(123i64)),
            (rmpv::Value::from("sid"), rmpv::Value::from("ticket")),
        ]));
        let response = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("data"),
            rmpv::Value::Map(vec![(
                rmpv::Value::from("chara_info"),
                rmpv::Value::Map(vec![
                    (rmpv::Value::from("card_id"), rmpv::Value::from(100101i64)),
                    (rmpv::Value::from("scenario_id"), rmpv::Value::from(1i64)),
                    (
                        rmpv::Value::from("start_time"),
                        rmpv::Value::from("2026-12-12T00:00:00"),
                    ),
                    (rmpv::Value::from("turn"), rmpv::Value::from(43i64)),
                    (rmpv::Value::from("viewer_id"), rmpv::Value::from(456i64)),
                    (
                        rmpv::Value::from("owner_name"),
                        rmpv::Value::from("someone"),
                    ),
                    (
                        rmpv::Value::from("support_card_array"),
                        rmpv::Value::Array(vec![rmpv::Value::Map(vec![
                            (
                                rmpv::Value::from("support_card_id"),
                                rmpv::Value::from(30289i64),
                            ),
                            (
                                rmpv::Value::from("owner_viewer_id"),
                                rmpv::Value::from(0i64),
                            ),
                        ])]),
                    ),
                ]),
            )]),
        )]));
        let mut state = State::new(dir.clone(), "out".to_owned());
        state.handle(Job {
            url: "https://192.168.1.5:8080/umamusume/single_mode/exec_command?viewer_id=123"
                .to_owned(),
            request: Some(request),
            response: Some(response),
            error: None,
            at_ms: 123,
        });

        let folder = dir
            .join("out")
            .join("2026-12-12T00_00_00-card100101-scenario1");
        let line = std::fs::read_to_string(folder.join("api.jsonl")).unwrap();
        assert!(line.contains("\"endpoint\":\"exec_command\""));
        assert!(line.contains("\"url\":\"/umamusume/single_mode/exec_command\""));
        assert!(line.contains("\"turn\":42"));
        assert!(line.contains("\"card_id\":100101"));
        assert!(line.contains("\"seq\":1"));
        assert!(line.contains("\"viewer_id\":null"));
        assert!(line.contains("\"owner_name\":\"[redacted]\""));
        assert!(line.contains("\"sid\":\"[redacted]\""));
        assert!(line.contains("\"support_card_id\":30289"));
        assert!(line.contains("\"owner_viewer_id\":null"));
        assert!(!line.contains("ticket"));
        assert!(!line.contains("192.168"));
        assert!(!line.contains("_b64"));
        let manifest = std::fs::read_to_string(folder.join("manifest.json")).unwrap();
        assert!(manifest.contains("\"format\":\"hachimi-career-capture\""));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
