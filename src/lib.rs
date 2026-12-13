//! Hachimi Edge career capture plugin.
//!
//! Every single-mode API call is recorded as one JSONL record: the request body (the decision the
//! player sent) and the response body (the state the game returned). The HTTP layer is used instead
//! of polling game objects, so no turn is missed while the game is running and the chosen event
//! option is present in the request as `choice_number`.

mod api;
mod decode;
mod http;
mod managed;
mod privacy;
mod writer;

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use serde_json::Value;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CONFIG_FILE: &str = "career_capture.json";
const DEFAULT_OUTPUT_DIR: &str = "career_capture";

#[repr(i32)]
pub enum InitResult {
    Error = 0,
    Ok = 1,
}

static PANICS: AtomicU32 = AtomicU32::new(0);
static INSTALL: OnceLock<bool> = OnceLock::new();

#[no_mangle]
pub extern "C" fn hachimi_init_v3(get_api: api::GetApiFn, version: i32) -> InitResult {
    match std::panic::catch_unwind(|| init(get_api, version)) {
        Ok(true) => InitResult::Ok,
        Ok(false) => InitResult::Error,
        Err(_) => {
            api::error("career_capture: init panicked");
            InitResult::Error
        }
    }
}

fn init(get_api: api::GetApiFn, version: i32) -> bool {
    if !unsafe { api::init(get_api) } {
        eprintln!("career_capture: Hachimi log entry missing, plugin disabled");
        return false;
    }
    install_panic_hook();
    api::info(&format!(
        "career_capture {VERSION}: loading (plugin API v{version}, built for v3)"
    ));

    let base = base_dir();
    let config = Config::load(&base);
    api::info(&format!(
        "career_capture: base={}, output={}, capture_all={}, enabled={}",
        base.display(),
        config.output_dir,
        config.capture_all,
        config.enabled
    ));
    if !config.enabled {
        api::info("career_capture: disabled by config");
        return true;
    }

    http::set_capture_all(config.capture_all);
    if !writer::start(base, config.output_dir) {
        api::error("career_capture: writer did not start, capture disabled");
        return false;
    }
    install_or_defer();
    true
}

fn base_dir() -> PathBuf {
    if let Some(dir) = api::api().and_then(|api| api.base_dir()) {
        return PathBuf::from(dir);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            return parent.join("hachimi");
        }
    }
    PathBuf::from("hachimi")
}

fn install_or_defer() {
    let Some(api) = api::api() else { return };
    if api.image(c"umamusume.dll").is_null() || api.image(c"Cute.Http.Assembly.dll").is_null() {
        if api.register_game_init(late_init) {
            api::info("career_capture: game assemblies not loaded yet, hooks deferred");
        } else {
            api::warn("career_capture: game assemblies missing and no game-init callback");
        }
        return;
    }
    install_once();
}

unsafe extern "C" fn late_init(_userdata: *mut c_void) {
    install_once();
}

fn install_once() {
    INSTALL.get_or_init(|| {
        if http::install() {
            api::info("career_capture: ready, every single-mode call will be recorded");
            true
        } else {
            api::warn("career_capture: hooks are incomplete, capture may be partial");
            false
        }
    });
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if PANICS.fetch_add(1, Ordering::Relaxed) < 5 {
            api::error(&format!("career_capture: panic: {info}"));
        }
        previous(info);
    }));
}

struct Config {
    enabled: bool,
    output_dir: String,
    capture_all: bool,
}

impl Config {
    fn load(base: &Path) -> Self {
        let path = base.join(CONFIG_FILE);
        let mut config = Self {
            enabled: true,
            output_dir: DEFAULT_OUTPUT_DIR.to_owned(),
            capture_all: false,
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return config;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            api::warn(&format!(
                "career_capture: {} is not valid JSON, using defaults",
                path.display()
            ));
            return config;
        };
        if let Some(value) = value.get("enabled").and_then(Value::as_bool) {
            config.enabled = value;
        }
        if let Some(value) = value
            .get("output_dir")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            config.output_dir = value.to_owned();
        }
        if let Some(value) = value.get("capture_all").and_then(Value::as_bool) {
            config.capture_all = value;
        }
        config
    }
}
