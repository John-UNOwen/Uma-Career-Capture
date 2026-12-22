//! Writes the overlay's session file from the game's current ViewId.
//! The present callback only schedules a main-thread read at four polls a second, so all IL2CPP
//! calls stay on the game thread and the render thread does no game lookups.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::api;
use crate::view_ids::{screen_for, Screen, TITLE};

const POLL_INTERVAL_MS: u64 = 250;
const NO_READING_TIMEOUT_MS: u64 = 60_000;
const IN_FLIGHT_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Update {
    pub in_career: Option<bool>,
    pub view: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrackerEvent {
    log_working: bool,
    warn_unavailable: bool,
    update: Option<Update>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackerTick {
    View(i32),
    NoReading { elapsed_ms: u64 },
}

#[derive(Debug)]
struct Tracker {
    answer: Option<bool>,
    last_written: Option<Option<bool>>,
    view: i32,
    ever_read: bool,
    timed_out: bool,
    permanent: bool,
    warned: bool,
    working_logged: bool,
}

impl Tracker {
    fn new() -> Self {
        Self {
            answer: Some(false),
            last_written: None,
            view: TITLE,
            ever_read: false,
            timed_out: false,
            permanent: false,
            warned: false,
            working_logged: false,
        }
    }

    fn desired(&self) -> Option<bool> {
        if self.timed_out || self.permanent {
            None
        } else {
            self.answer
        }
    }

    fn pending(&self) -> Option<Update> {
        let wanted = self.desired();
        if self.last_written == Some(wanted) {
            None
        } else {
            Some(Update {
                in_career: wanted,
                view: self.view,
            })
        }
    }

    fn mark_written(&mut self, update: Update) {
        if self.desired() == update.in_career {
            self.last_written = Some(update.in_career);
        }
    }

    fn step(&mut self, tick: TrackerTick) -> TrackerEvent {
        if self.permanent {
            return TrackerEvent {
                log_working: false,
                warn_unavailable: false,
                update: self.pending(),
            };
        }
        let mut log_working = false;
        let mut warn_unavailable = false;
        match tick {
            TrackerTick::View(view) => {
                self.view = view;
                match screen_for(view) {
                    Screen::Career => self.answer = Some(true),
                    Screen::Outside => self.answer = Some(false),
                    Screen::Shared | Screen::Unknown => {}
                }
                if !self.ever_read {
                    self.ever_read = true;
                    self.timed_out = false;
                    if !self.working_logged {
                        self.working_logged = true;
                        log_working = true;
                    }
                } else if self.timed_out {
                    self.timed_out = false;
                }
            }
            TrackerTick::NoReading { elapsed_ms } => {
                if !self.ever_read && !self.warned && elapsed_ms >= NO_READING_TIMEOUT_MS {
                    self.warned = true;
                    self.timed_out = true;
                    warn_unavailable = true;
                }
            }
        }
        TrackerEvent {
            log_working,
            warn_unavailable,
            update: self.pending(),
        }
    }

    fn fail_permanent(&mut self) -> TrackerEvent {
        if self.permanent {
            return TrackerEvent {
                log_working: false,
                warn_unavailable: false,
                update: self.pending(),
            };
        }
        self.permanent = true;
        let warn_unavailable = !self.warned;
        self.warned = true;
        TrackerEvent {
            log_working: false,
            warn_unavailable,
            update: self.pending(),
        }
    }
}

static OUTPUT_DIR: OnceLock<PathBuf> = OnceLock::new();
static TRACKER: Mutex<Option<Tracker>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);
static PERMANENT: AtomicBool = AtomicBool::new(false);
static STOPPED: AtomicBool = AtomicBool::new(false);
static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static SCENE_CLASS: AtomicUsize = AtomicUsize::new(0);
static VIEW_ADDR: AtomicUsize = AtomicUsize::new(0);
static MAIN_THREAD: AtomicUsize = AtomicUsize::new(0);
static START: OnceLock<Instant> = OnceLock::new();
static LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT_AT_MS: AtomicU64 = AtomicU64::new(0);
static WRITE_WARNED: AtomicBool = AtomicBool::new(false);
static SCREEN_WARNED: AtomicBool = AtomicBool::new(false);

fn tracker_lock() -> MutexGuard<'static, Option<Tracker>> {
    TRACKER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn begin(base: &Path, output_dir: &str) {
    let dir = base.join(output_dir);
    let _ = OUTPUT_DIR.set(dir);
    let mut tracker = Tracker::new();
    if let Some(update) = tracker.pending() {
        match write_update(update) {
            Ok(()) => tracker.mark_written(update),
            Err(error) => warn_write(&error),
        }
    }
    *tracker_lock() = Some(tracker);
}

pub(crate) fn start_monitor() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(setup_monitor));
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(reason)) => fail_screen(&reason),
        Err(_) => fail_screen("screen signal setup panicked"),
    }
}

fn setup_monitor() -> Result<(), String> {
    let api = api::api().ok_or_else(|| "plugin API missing".to_owned())?;
    let image = api.image(c"umamusume.dll");
    if image.is_null() {
        return Err("umamusume image not loaded".to_owned());
    }
    let class = api.class(image, c"Gallop", c"SceneManager");
    if class.is_null() {
        return Err("SceneManager class not found".to_owned());
    }
    let view_addr = api.method_addr(class, c"GetCurrentViewId", 0);
    if view_addr.is_null() {
        return Err("GetCurrentViewId method not found".to_owned());
    }
    if !api.has_schedule_on_thread() {
        return Err("main-thread scheduling API missing".to_owned());
    }
    if !api.has_singleton_like_instance() {
        return Err("singleton API missing".to_owned());
    }
    let main_thread = api
        .main_thread_checked()
        .ok_or_else(|| "main thread API missing".to_owned())?;

    SCENE_CLASS.store(class as usize, Ordering::Release);
    VIEW_ADDR.store(view_addr as usize, Ordering::Release);
    MAIN_THREAD.store(main_thread as usize, Ordering::Release);
    let _ = START.set(Instant::now());
    LAST_POLL_MS.store(0, Ordering::Release);
    IN_FLIGHT.store(false, Ordering::Release);
    IN_FLIGHT_AT_MS.store(0, Ordering::Release);
    PERMANENT.store(false, Ordering::Release);
    STOPPED.store(false, Ordering::Release);
    if !api.register_present_callback(present_tick) {
        return Err("present callback registration failed".to_owned());
    }
    Ok(())
}

fn fail_screen(reason: &str) {
    if PERMANENT.swap(true, Ordering::AcqRel) {
        flush_pending();
        if !has_pending() {
            STOPPED.store(true, Ordering::Release);
        }
        return;
    }
    let event = {
        let mut guard = tracker_lock();
        match guard.as_mut() {
            Some(tracker) => tracker.fail_permanent(),
            None => TrackerEvent {
                log_working: false,
                warn_unavailable: true,
                update: Some(Update {
                    in_career: None,
                    view: TITLE,
                }),
            },
        }
    };
    if event.warn_unavailable {
        SCREEN_WARNED.store(true, Ordering::Release);
        api::warn(&format!(
            "career_capture: screen signal unavailable: {reason}"
        ));
    }
    if let Some(update) = event.update {
        let _ = flush_update(update);
    }
    if !has_pending() {
        STOPPED.store(true, Ordering::Release);
    }
}

fn poll_due(now_ms: u64, last_ms: u64) -> bool {
    now_ms.saturating_sub(last_ms) >= POLL_INTERVAL_MS
}

fn in_flight_expired(now_ms: u64, started_ms: u64) -> bool {
    now_ms.saturating_sub(started_ms) >= IN_FLIGHT_TIMEOUT_MS
}

fn schedule_due(now_ms: u64, last_poll_ms: u64, in_flight_started_ms: Option<u64>) -> bool {
    match in_flight_started_ms {
        Some(started_ms) if !in_flight_expired(now_ms, started_ms) => false,
        _ => poll_due(now_ms, last_poll_ms),
    }
}

unsafe extern "C" fn present_tick(_swapchain: *mut c_void, _userdata: *mut c_void) {
    if STOPPED.load(Ordering::Acquire) {
        return;
    }
    let Some(start) = START.get() else {
        return;
    };
    let Some(api) = api::api() else {
        return;
    };
    let thread = MAIN_THREAD.load(Ordering::Acquire) as *mut c_void;
    if thread.is_null() {
        return;
    }
    let now_ms = start.elapsed().as_millis() as u64;
    let in_flight_started = if IN_FLIGHT.load(Ordering::Acquire) {
        Some(IN_FLIGHT_AT_MS.load(Ordering::Acquire))
    } else {
        None
    };
    if !schedule_due(
        now_ms,
        LAST_POLL_MS.load(Ordering::Relaxed),
        in_flight_started,
    ) {
        return;
    }
    if let Some(started_ms) = in_flight_started {
        if !in_flight_expired(now_ms, started_ms) {
            return;
        }
        IN_FLIGHT.store(false, Ordering::Release);
    }
    if IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    LAST_POLL_MS.store(now_ms, Ordering::Release);
    IN_FLIGHT_AT_MS.store(now_ms, Ordering::Release);
    if !api.schedule_on_thread(thread, main_tick) {
        IN_FLIGHT.store(false, Ordering::Release);
        IN_FLIGHT_AT_MS.store(0, Ordering::Release);
        fail_screen("main thread scheduling unavailable");
    }
}

unsafe extern "C" fn main_tick() {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(on_main_tick));
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(reason)) => fail_screen(&reason),
        Err(_) => fail_screen("screen read panicked"),
    }
    IN_FLIGHT.store(false, Ordering::Release);
    IN_FLIGHT_AT_MS.store(0, Ordering::Release);
    if PERMANENT.load(Ordering::Acquire) && !has_pending() {
        STOPPED.store(true, Ordering::Release);
    }
}

fn on_main_tick() -> Result<(), String> {
    if PERMANENT.load(Ordering::Acquire) {
        flush_pending();
        return Ok(());
    }
    let class = SCENE_CLASS.load(Ordering::Acquire) as *mut c_void;
    let view_addr = VIEW_ADDR.load(Ordering::Acquire);
    let api = api::api().ok_or_else(|| "plugin API missing".to_owned())?;
    if class.is_null() || view_addr == 0 {
        return Err("screen reader is not ready".to_owned());
    }
    let instance = api.singleton_like_instance(class);
    if instance.is_null() {
        let elapsed_ms = START
            .get()
            .map(|start| start.elapsed().as_millis() as u64)
            .unwrap_or(0);
        process_no_reading(elapsed_ms);
        return Ok(());
    }
    let get_view: extern "C" fn(*mut c_void) -> i32 = unsafe { std::mem::transmute(view_addr) };
    let view = get_view(instance);
    process_reading(view);
    Ok(())
}

fn process_reading(view: i32) {
    let event = {
        let mut guard = tracker_lock();
        let Some(tracker) = guard.as_mut() else {
            return;
        };
        tracker.step(TrackerTick::View(view))
    };
    if event.log_working {
        api::info("career_capture: screen signal working");
    }
    if event.warn_unavailable {
        SCREEN_WARNED.store(true, Ordering::Release);
        api::warn("career_capture: screen signal unavailable: no screen reading for 60 seconds");
    }
    if let Some(update) = event.update {
        let _ = flush_update(update);
    }
}

fn process_no_reading(elapsed_ms: u64) {
    let event = {
        let mut guard = tracker_lock();
        let Some(tracker) = guard.as_mut() else {
            return;
        };
        tracker.step(TrackerTick::NoReading { elapsed_ms })
    };
    if event.warn_unavailable {
        SCREEN_WARNED.store(true, Ordering::Release);
        api::warn("career_capture: screen signal unavailable: no screen reading for 60 seconds");
    }
    if let Some(update) = event.update {
        let _ = flush_update(update);
    }
}

fn flush_update(update: Update) -> bool {
    match write_update(update) {
        Ok(()) => {
            let mut guard = tracker_lock();
            if let Some(tracker) = guard.as_mut() {
                tracker.mark_written(update);
            }
            true
        }
        Err(error) => {
            warn_write(&error);
            false
        }
    }
}

fn flush_pending() {
    let update = {
        let guard = tracker_lock();
        guard.as_ref().and_then(Tracker::pending)
    };
    if let Some(update) = update {
        let _ = flush_update(update);
    }
}

fn has_pending() -> bool {
    tracker_lock()
        .as_ref()
        .is_some_and(|tracker| tracker.pending().is_some())
}

fn warn_write(error: &str) {
    if SCREEN_WARNED.load(Ordering::Acquire) {
        return;
    }
    if !WRITE_WARNED.swap(true, Ordering::AcqRel) {
        api::warn(&format!(
            "career_capture: session file write failed: {error}"
        ));
    }
}

fn write_update(update: Update) -> Result<(), String> {
    let Some(dir) = OUTPUT_DIR.get() else {
        return Err("output dir missing".to_owned());
    };
    let at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    write_session(dir, std::process::id(), update, at_ms)
}

pub(crate) fn write_session(
    dir: &Path,
    pid: u32,
    update: Update,
    at_ms: u64,
) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("create {}: {error}", dir.display()))?;
    let answer = match update.in_career {
        Some(true) => "true",
        Some(false) => "false",
        None => "null",
    };
    let text = format!(
        "{{\"schema\":1,\"pid\":{pid},\"in_career\":{answer},\"view\":{},\"at\":{at_ms}}}\n",
        update.view
    );
    let temp = dir.join("session.json.tmp");
    let target = dir.join("session.json");
    fs::write(&temp, text).map_err(|error| format!("write {}: {error}", temp.display()))?;
    fs::rename(&temp, &target).map_err(|error| format!("rename {}: {error}", target.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_ids::{
        HOME, RACE_MAIN, SINGLE_MODE_MAIN, SINGLE_MODE_PADDOCK, SINGLE_MODE_START, STORY, TITLE,
    };
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicUsize;

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let count = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "career-capture-session-{}-{}-{count}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn tracker_starts_false_at_title_and_keeps_last_answer_on_shared_or_unknown_views() {
        let mut tracker = Tracker::new();
        let initial = tracker.pending().unwrap();
        assert_eq!(
            initial,
            Update {
                in_career: Some(false),
                view: TITLE
            }
        );
        tracker.mark_written(initial);
        assert_eq!(tracker.pending(), None);

        let first = tracker.step(TrackerTick::View(TITLE));
        assert!(first.log_working);
        assert_eq!(first.update, None);
        let shared = tracker.step(TrackerTick::View(RACE_MAIN));
        assert!(!shared.log_working);
        assert_eq!(shared.update, None);

        let career = tracker.step(TrackerTick::View(SINGLE_MODE_MAIN));
        assert_eq!(
            career.update,
            Some(Update {
                in_career: Some(true),
                view: SINGLE_MODE_MAIN
            })
        );
        tracker.mark_written(career.update.unwrap());

        assert_eq!(tracker.step(TrackerTick::View(STORY)).update, None);
        assert_eq!(tracker.step(TrackerTick::View(123456)).update, None);

        let select = tracker.step(TrackerTick::View(SINGLE_MODE_START));
        assert_eq!(
            select.update,
            Some(Update {
                in_career: Some(false),
                view: SINGLE_MODE_START
            })
        );
        tracker.mark_written(select.update.unwrap());

        let paddock = tracker.step(TrackerTick::View(SINGLE_MODE_PADDOCK));
        assert_eq!(
            paddock.update,
            Some(Update {
                in_career: Some(true),
                view: SINGLE_MODE_PADDOCK
            })
        );
        tracker.mark_written(paddock.update.unwrap());

        let home = tracker.step(TrackerTick::View(HOME));
        assert_eq!(
            home.update,
            Some(Update {
                in_career: Some(false),
                view: HOME
            })
        );
        tracker.mark_written(home.update.unwrap());
        assert_eq!(tracker.step(TrackerTick::View(RACE_MAIN)).update, None);
    }

    #[test]
    fn tracker_no_reading_timeout_warns_once_and_recovers() {
        let mut tracker = Tracker::new();
        let initial = tracker.pending().unwrap();
        tracker.mark_written(initial);

        let before = tracker.step(TrackerTick::NoReading {
            elapsed_ms: NO_READING_TIMEOUT_MS - 1,
        });
        assert!(!before.warn_unavailable);
        assert_eq!(before.update, None);

        let timeout = tracker.step(TrackerTick::NoReading {
            elapsed_ms: NO_READING_TIMEOUT_MS,
        });
        assert!(timeout.warn_unavailable);
        assert_eq!(
            timeout.update,
            Some(Update {
                in_career: None,
                view: TITLE
            })
        );
        assert_eq!(tracker.pending(), timeout.update);
        tracker.mark_written(timeout.update.unwrap());
        assert_eq!(tracker.pending(), None);

        let still = tracker.step(TrackerTick::NoReading {
            elapsed_ms: NO_READING_TIMEOUT_MS + 500,
        });
        assert!(!still.warn_unavailable);
        assert_eq!(still.update, None);

        let recovered = tracker.step(TrackerTick::View(SINGLE_MODE_MAIN));
        assert!(recovered.log_working);
        assert_eq!(
            recovered.update,
            Some(Update {
                in_career: Some(true),
                view: SINGLE_MODE_MAIN
            })
        );
        tracker.mark_written(recovered.update.unwrap());

        let after = tracker.step(TrackerTick::NoReading {
            elapsed_ms: NO_READING_TIMEOUT_MS * 2,
        });
        assert!(!after.warn_unavailable);
        assert_eq!(after.update, None);
        let later = tracker.step(TrackerTick::View(SINGLE_MODE_PADDOCK));
        assert!(!later.log_working);
        assert_eq!(later.update, None);
    }

    #[test]
    fn answer_stays_pending_until_written() {
        let mut tracker = Tracker::new();
        let initial = tracker.pending().unwrap();
        tracker.mark_written(initial);

        let first = tracker.step(TrackerTick::View(SINGLE_MODE_MAIN));
        let update = first.update.unwrap();
        assert_eq!(tracker.pending(), Some(update));
        let duplicate = tracker.step(TrackerTick::View(SINGLE_MODE_MAIN));
        assert!(!duplicate.log_working);
        assert_eq!(duplicate.update, Some(update));
        tracker.mark_written(update);
        assert_eq!(tracker.pending(), None);
    }

    #[test]
    fn permanent_failure_warns_once_and_writes_null() {
        let mut tracker = Tracker::new();
        let initial = tracker.pending().unwrap();
        tracker.mark_written(initial);

        let first = tracker.fail_permanent();
        assert!(first.warn_unavailable);
        assert_eq!(
            first.update,
            Some(Update {
                in_career: None,
                view: TITLE
            })
        );
        tracker.mark_written(first.update.unwrap());
        let second = tracker.fail_permanent();
        assert!(!second.warn_unavailable);
        assert_eq!(second.update, None);
        assert_eq!(
            tracker.step(TrackerTick::View(SINGLE_MODE_MAIN)).update,
            None
        );
    }

    #[test]
    fn session_file_is_replaced_atomically() {
        let dir = temp_dir("write");
        let pid = 4242;

        write_session(
            &dir,
            pid,
            Update {
                in_career: Some(false),
                view: TITLE,
            },
            1000,
        )
        .unwrap();
        let first: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(
            first,
            json!({
                "schema": 1,
                "pid": pid,
                "in_career": false,
                "view": TITLE,
                "at": 1000
            })
        );
        assert!(!dir.join("session.json.tmp").exists());

        write_session(
            &dir,
            pid,
            Update {
                in_career: Some(true),
                view: SINGLE_MODE_MAIN,
            },
            2000,
        )
        .unwrap();
        let second: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(
            second,
            json!({
                "schema": 1,
                "pid": pid,
                "in_career": true,
                "view": SINGLE_MODE_MAIN,
                "at": 2000
            })
        );
        assert!(!dir.join("session.json.tmp").exists());

        write_session(
            &dir,
            pid,
            Update {
                in_career: None,
                view: SINGLE_MODE_MAIN,
            },
            3000,
        )
        .unwrap();
        let third: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(
            third,
            json!({
                "schema": 1,
                "pid": pid,
                "in_career": null,
                "view": SINGLE_MODE_MAIN,
                "at": 3000
            })
        );
        assert!(!dir.join("session.json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    fn open_without_delete_share(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;

        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0x1 | 0x2)
            .open(path)
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn failed_answer_rename_is_retried_after_handle_closes() {
        let dir = temp_dir("retry-answer");
        let pid = 4242;
        let mut tracker = Tracker::new();
        let initial = tracker.pending().unwrap();
        write_session(&dir, pid, initial, 1000).unwrap();
        tracker.mark_written(initial);

        let event = tracker.step(TrackerTick::View(SINGLE_MODE_MAIN));
        let update = event.update.unwrap();
        let blocker = open_without_delete_share(&dir.join("session.json"));
        assert!(write_session(&dir, pid, update, 2000).is_err());
        assert_eq!(tracker.pending(), Some(update));
        let on_disk: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(on_disk["in_career"], Value::Bool(false));

        drop(blocker);
        write_session(&dir, pid, update, 3000).unwrap();
        tracker.mark_written(update);
        assert_eq!(tracker.pending(), None);
        let on_disk: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(on_disk["in_career"], Value::Bool(true));
        assert_eq!(on_disk["at"], json!(3000));
        assert!(!dir.join("session.json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn failed_null_rename_is_retried_after_handle_closes() {
        let dir = temp_dir("retry-null");
        let pid = 4242;
        let mut tracker = Tracker::new();
        let initial = tracker.pending().unwrap();
        write_session(&dir, pid, initial, 1000).unwrap();
        tracker.mark_written(initial);

        let event = tracker.step(TrackerTick::NoReading {
            elapsed_ms: NO_READING_TIMEOUT_MS,
        });
        assert!(event.warn_unavailable);
        let update = event.update.unwrap();
        assert_eq!(update.in_career, None);
        let blocker = open_without_delete_share(&dir.join("session.json"));
        assert!(write_session(&dir, pid, update, 2000).is_err());
        assert_eq!(tracker.pending(), Some(update));
        let on_disk: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(on_disk["in_career"], Value::Bool(false));

        drop(blocker);
        write_session(&dir, pid, update, 3000).unwrap();
        tracker.mark_written(update);
        assert_eq!(tracker.pending(), None);
        let on_disk: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("session.json")).unwrap()).unwrap();
        assert_eq!(on_disk["in_career"], Value::Null);
        assert_eq!(on_disk["at"], json!(3000));
        assert!(!dir.join("session.json.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn polling_is_capped_and_in_flight_schedule_expires_after_five_seconds() {
        assert!(!poll_due(249, 0));
        assert!(poll_due(250, 0));
        let mut last = 0;
        let times: Vec<u64> = (0..=1000)
            .filter(|now| {
                if poll_due(*now, last) {
                    last = *now;
                    true
                } else {
                    false
                }
            })
            .collect();
        assert_eq!(times, vec![250, 500, 750, 1000]);

        assert!(!schedule_due(4_999, 0, Some(0)));
        assert!(schedule_due(5_000, 0, Some(0)));
        assert!(!schedule_due(100, 0, Some(0)));
        assert!(!schedule_due(5_249, 5_000, None));
        assert!(schedule_due(5_250, 5_000, None));
    }
}
