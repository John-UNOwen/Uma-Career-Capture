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

struct PendingLine {
    /// The career the line belongs to, or `None` before a response named one.
    target: Option<Identity>,
    line: String,
}

struct State {
    base: PathBuf,
    output_dir: String,
    current: Option<Identity>,
    open_identity: Option<Identity>,
    folder: Option<PathBuf>,
    file: Option<File>,
    pending: Vec<PendingLine>,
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
            open_identity: None,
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
            // A failed write closes the file, so the same career has to be reopened.
            if self.file.is_none() || self.open_identity.as_ref() != Some(identity) {
                self.open(identity.clone());
            }
        }
        if self.file.is_some() {
            self.write(&line);
            return;
        }
        self.pending.push(PendingLine {
            target: identity,
            line,
        });
        // An unknown folder is only for records seen before any career is named. A known career
        // that cannot open its folder must keep its lines, not spill them into a stray folder.
        if self.pending.len() >= PENDING_BEFORE_IDENTITY && self.current.is_none() {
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
        // A record for this identity must never reach the file of the previous one.
        self.close();
        // The game is already in this career, so a response without an identity must fall back to
        // it even while its folder cannot be opened.
        if let Some(identity) = &identity {
            self.current = Some(identity.clone());
        }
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
                self.open_identity = identity.clone();
                self.current = identity;
                api::info(&format!("career_capture: writing {}", path.display()));
                self.flush_pending();
            }
            Err(error) => self.warn_once(&format!("cannot open {}: {error}", path.display())),
        }
    }

    fn close(&mut self) {
        self.file = None;
        self.folder = None;
        self.open_identity = None;
    }

    fn flush_pending(&mut self) {
        let open = self.open_identity.clone();
        let pending = std::mem::take(&mut self.pending);
        let mut deferred = Vec::with_capacity(pending.len());
        let mut ready = Vec::new();
        for entry in pending {
            let mine = match &entry.target {
                Some(target) => open.as_ref() == Some(target),
                None => true,
            };
            if self.file.is_some() && mine {
                ready.push(entry);
            } else {
                deferred.push(entry);
            }
        }
        for entry in ready {
            match self.file.as_mut().map(|file| write_all(file, &entry.line)) {
                Some(Ok(())) => {}
                Some(Err(error)) => {
                    self.close();
                    self.warn_once(&format!("write failed: {error}"));
                    deferred.push(PendingLine {
                        target: open.clone(),
                        line: entry.line,
                    });
                }
                None => deferred.push(PendingLine {
                    target: open.clone(),
                    line: entry.line,
                }),
            }
        }
        self.pending = deferred;
    }

    fn write(&mut self, line: &str) {
        let target = self.open_identity.clone();
        let Some(file) = self.file.as_mut() else {
            self.pending.push(PendingLine {
                target,
                line: line.to_owned(),
            });
            return;
        };
        let result = write_all(file, line);
        if let Err(error) = result {
            self.close();
            self.warn_once(&format!("write failed: {error}"));
            self.pending.push(PendingLine {
                target,
                line: line.to_owned(),
            });
        }
    }
}

fn write_all(file: &mut File, line: &str) -> std::io::Result<()> {
    file.write_all(line.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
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
    use std::path::Path;

    use super::*;

    fn pack(value: rmpv::Value) -> Vec<u8> {
        let mut body = Vec::new();
        rmpv::encode::write_value(&mut body, &value).unwrap();
        body
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "career-capture-{name}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn career(card_id: i64, start_time: &str) -> Identity {
        Identity {
            card_id,
            scenario_id: 1,
            start_time: start_time.to_owned(),
        }
    }

    fn job(identity: &Identity, turn: i64) -> Job {
        let request = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("current_turn"),
            rmpv::Value::from(turn),
        )]));
        let response = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("data"),
            rmpv::Value::Map(vec![(
                rmpv::Value::from("chara_info"),
                rmpv::Value::Map(vec![
                    (
                        rmpv::Value::from("card_id"),
                        rmpv::Value::from(identity.card_id),
                    ),
                    (
                        rmpv::Value::from("scenario_id"),
                        rmpv::Value::from(identity.scenario_id),
                    ),
                    (
                        rmpv::Value::from("start_time"),
                        rmpv::Value::from(identity.start_time.clone()),
                    ),
                    (rmpv::Value::from("turn"), rmpv::Value::from(turn)),
                ]),
            )]),
        )]));
        Job {
            url: "https://192.168.1.5:8080/umamusume/single_mode/exec_command".to_owned(),
            request: Some(request),
            response: Some(response),
            error: None,
            at_ms: 0,
        }
    }

    fn job_without_identity(turn: i64) -> Job {
        let request = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("current_turn"),
            rmpv::Value::from(turn),
        )]));
        let response = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("current_turn"),
            rmpv::Value::from(turn),
        )]));
        Job {
            url: "https://192.168.1.5:8080/umamusume/single_mode/exec_command".to_owned(),
            request: Some(request),
            response: Some(response),
            error: None,
            at_ms: 0,
        }
    }

    fn career_file(base: &Path, identity: &Identity) -> PathBuf {
        base.join("out").join(identity.folder()).join("api.jsonl")
    }

    fn records(path: &Path) -> Vec<(u64, i64)> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .map(|record| {
                (
                    record["seq"].as_u64().unwrap_or(0),
                    record["turn"].as_i64().unwrap_or(0),
                )
            })
            .collect()
    }

    fn folders(base: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(base.join("out"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| {
                assert!(entry.file_type().unwrap().is_dir(), "only career folders");
                entry.file_name().to_string_lossy().into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn reopens_the_same_career_after_a_failed_write() {
        let dir = scratch("write-failure");
        let first = career(100101, "2026-12-12T00:00:00");
        let second = career(100202, "2026-12-13T00:00:00");
        let mut state = State::new(dir.clone(), "out".to_owned());

        state.handle(job(&first, 1));
        let first_file = career_file(&dir, &first);

        // A read-only handle fails write_all the way a full or closed file would.
        state.file = Some(std::fs::File::open(&first_file).unwrap());
        state.handle(job(&first, 2));
        state.handle(job(&second, 3));
        state.handle(job(&first, 4));

        assert_eq!(
            records(&first_file),
            vec![(1, 1), (2, 2), (4, 4)],
            "the career that lost a write keeps its buffered line"
        );
        assert_eq!(
            records(&career_file(&dir, &second)),
            vec![(3, 3)],
            "the next career gets only its own line"
        );
        assert_eq!(
            folders(&dir),
            vec![first.folder(), second.folder()],
            "no unknown folder for a known career"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_a_new_careers_lines_out_of_the_previous_file() {
        let dir = scratch("open-failure");
        let first = career(100101, "2026-12-12T00:00:00");
        let second = career(100202, "2026-12-13T00:00:00");
        let mut state = State::new(dir.clone(), "out".to_owned());

        state.handle(job(&first, 1));

        // A regular file where the new career's folder must go fails create_dir_all.
        let blocked = dir.join("out").join(second.folder());
        std::fs::write(&blocked, b"blocked").unwrap();

        state.handle(job(&second, 2));
        state.handle(job(&first, 3));

        let first_file = career_file(&dir, &first);
        assert_eq!(
            records(&first_file),
            vec![(1, 1), (3, 3)],
            "the open career must not take a line for the failed career"
        );

        std::fs::remove_file(&blocked).unwrap();
        state.handle(job(&second, 4));

        assert_eq!(
            records(&career_file(&dir, &second)),
            vec![(2, 2), (4, 4)],
            "the buffered line lands in its own career once the folder opens"
        );
        assert_eq!(records(&first_file), vec![(1, 1), (3, 3)]);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_a_new_careers_lines_out_of_the_previous_file_when_the_file_fails() {
        let dir = scratch("file-open-failure");
        let first = career(100101, "2026-12-12T00:00:00");
        let second = career(100202, "2026-12-13T00:00:00");
        let mut state = State::new(dir.clone(), "out".to_owned());

        state.handle(job(&first, 1));

        // A directory where api.jsonl must go fails that open after the folder exists.
        let blocked = dir.join("out").join(second.folder());
        std::fs::create_dir_all(blocked.join("api.jsonl")).unwrap();

        state.handle(job(&second, 2));
        state.handle(job(&first, 3));

        let first_file = career_file(&dir, &first);
        assert_eq!(
            records(&first_file),
            vec![(1, 1), (3, 3)],
            "the open career must not take a line for the failed career"
        );

        std::fs::remove_dir_all(&blocked).unwrap();
        state.handle(job(&second, 4));

        assert_eq!(
            records(&career_file(&dir, &second)),
            vec![(2, 2), (4, 4)],
            "the buffered line lands in its own career once the file opens"
        );
        assert_eq!(records(&first_file), vec![(1, 1), (3, 3)]);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_identityless_record_falls_back_to_the_career_that_failed_to_open() {
        let dir = scratch("open-failure-fallback");
        let first = career(100101, "2026-12-12T00:00:00");
        let second = career(100202, "2026-12-13T00:00:00");
        let mut state = State::new(dir.clone(), "out".to_owned());

        state.handle(job(&first, 1));

        // A regular file where the new career's folder must go fails create_dir_all.
        let blocked = dir.join("out").join(second.folder());
        std::fs::write(&blocked, b"blocked").unwrap();
        state.handle(job(&second, 2));

        // No chara_info in this response, so the writer falls back to the career it last saw.
        state.handle(job_without_identity(3));

        let first_file = career_file(&dir, &first);
        assert_eq!(
            records(&first_file),
            vec![(1, 1)],
            "the fallback must follow the new career, not the open one"
        );

        std::fs::remove_file(&blocked).unwrap();
        state.handle(job(&second, 4));

        assert_eq!(
            records(&career_file(&dir, &second)),
            vec![(2, 2), (3, 3), (4, 4)],
            "the fallback line waits for the career it belongs to"
        );
        assert_eq!(records(&first_file), vec![(1, 1)]);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_many_buffered_lines_for_a_known_career_out_of_unknown() {
        let dir = scratch("pending-known");
        let first = career(100101, "2026-12-12T00:00:00");
        let second = career(100202, "2026-12-13T00:00:00");
        let mut state = State::new(dir.clone(), "out".to_owned());

        state.handle(job(&first, 1));

        // A regular file where the second career's folder must go fails create_dir_all.
        let blocked = dir.join("out").join(second.folder());
        std::fs::write(&blocked, b"blocked").unwrap();

        for turn in 2..=130 {
            state.handle(job(&second, turn));
        }

        let unknown: Vec<String> = std::fs::read_dir(dir.join("out"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("unknown-"))
            .collect();
        assert!(
            unknown.is_empty(),
            "a named career must not spill into {unknown:?}"
        );

        std::fs::remove_file(&blocked).unwrap();
        state.handle(job(&second, 131));

        let found = records(&career_file(&dir, &second));
        assert_eq!(found.len(), 130, "all buffered lines reach the career");
        assert_eq!(found.first(), Some(&(2, 2)));
        assert_eq!(found.last(), Some(&(131, 131)));
        assert_eq!(records(&career_file(&dir, &first)), vec![(1, 1)]);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn redacts_auth_keys_and_passwords_in_a_non_career_record() {
        let dir = scratch("credential-redaction");
        let identity = career(100101, "2026-12-12T00:00:00");
        let mut state = State::new(dir.clone(), "out".to_owned());

        // A career must be open for a capture_all login call to fall back to its identity.
        state.handle(job(&identity, 1));

        let request = pack(rmpv::Value::Map(vec![
            (
                rmpv::Value::from("auth_key"),
                rmpv::Value::from("account-auth-key"),
            ),
            (
                rmpv::Value::from("credential"),
                rmpv::Value::from("data-link-credential"),
            ),
            (
                rmpv::Value::from("password"),
                rmpv::Value::from("data-link-password"),
            ),
            (
                rmpv::Value::from("data_link_password"),
                rmpv::Value::from("prefixed-password"),
            ),
        ]));
        let response = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("result_code"),
            rmpv::Value::from(1i64),
        )]));
        state.handle(Job {
            url: "https://api.example/umamusume/login/login".to_owned(),
            request: Some(request),
            response: Some(response),
            error: None,
            at_ms: 1,
        });

        let line = std::fs::read_to_string(career_file(&dir, &identity)).unwrap();
        for secret in [
            "account-auth-key",
            "data-link-credential",
            "data-link-password",
            "prefixed-password",
        ] {
            assert!(!line.contains(secret), "{secret} reached api.jsonl: {line}");
        }
        assert_eq!(line.matches("[redacted]").count(), 4);
        assert!(line.contains("\"url\":\"/umamusume/login/login\""));
        assert!(line.contains("\"endpoint\":\"login\""));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redacts_personal_fields_in_a_load_index_record() {
        let dir = scratch("personal-redaction");
        let identity = career(100101, "2026-12-12T00:00:00");
        let mut state = State::new(dir.clone(), "out".to_owned());

        // capture_all records load/index, which needs an open career for its identity fallback.
        state.handle(job(&identity, 1));

        let request = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("adid"),
            rmpv::Value::from("example-ad-id"),
        )]));
        let response = pack(rmpv::Value::Map(vec![(
            rmpv::Value::from("data"),
            rmpv::Value::Map(vec![
                (
                    rmpv::Value::from("user_birth"),
                    rmpv::Value::from(19900102i64),
                ),
                (rmpv::Value::from("sex"), rmpv::Value::from(2i64)),
                (
                    rmpv::Value::from("chained_user_name"),
                    rmpv::Value::from("Chained Trainer"),
                ),
                (
                    rmpv::Value::from("request_user_name"),
                    rmpv::Value::from("Requesting Trainer"),
                ),
                (rmpv::Value::from("current_turn"), rmpv::Value::from(7i64)),
            ]),
        )]));
        state.handle(Job {
            url: "https://api.example/umamusume/load/index".to_owned(),
            request: Some(request),
            response: Some(response),
            error: None,
            at_ms: 2,
        });

        let line = std::fs::read_to_string(career_file(&dir, &identity)).unwrap();
        for leaked in [
            "example-ad-id",
            "19900102",
            "Chained Trainer",
            "Requesting Trainer",
        ] {
            assert!(!line.contains(leaked), "{leaked} reached api.jsonl: {line}");
        }
        assert!(line.contains("\"adid\":\"[redacted]\""));
        assert!(line.contains("\"user_birth\":null"));
        assert!(line.contains("\"sex\":null"));
        assert!(line.contains("\"chained_user_name\":\"[redacted]\""));
        assert!(line.contains("\"request_user_name\":\"[redacted]\""));
        assert!(line.contains("\"endpoint\":\"index\""));
        assert!(line.contains("\"url\":\"/umamusume/load/index\""));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
