//! HTTP hooks: pair the compressed request array with its response array by managed identity, so a
//! record carries both the decision (request) and the state (response) of one API call.
//!
//! Five hooks are used. `CompressRequest` gives the uncompressed request body and returns the array
//! the game will post. `WWWRequest.Post` supplies the URL for that array. `get_bytes` returns the
//! compressed response array and binds it to the request object. `DecompressResponse` returns the
//! decompressed body for that array. `Dispose` closes a request that never got a response.
//! `CompressRequest` uses this plugin's own MinHook instance so another plugin can hook the same
//! address before or after this plugin and both detours still run.

use std::collections::VecDeque;
use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::api;
use crate::decode;
use crate::managed;
use crate::writer::{self, Job};

const MAX_PENDING_BODY: usize = 4 * 1024 * 1024;
const PENDING_LIMIT: usize = 64;
const ACTIVE_LIMIT: usize = 64;
const PENDING_TTL: Duration = Duration::from_secs(30);
const ACTIVE_TTL: Duration = Duration::from_secs(120);

type TransformFn = unsafe extern "C-unwind" fn(usize, usize) -> usize;
type PostFn = unsafe extern "C-unwind" fn(usize, usize, usize, usize, usize);
type GetBytesFn = unsafe extern "C-unwind" fn(usize, usize) -> usize;
type DisposeFn = unsafe extern "C-unwind" fn(usize, usize);

static ORIG_COMPRESS: AtomicUsize = AtomicUsize::new(0);
static ORIG_DECOMPRESS: AtomicUsize = AtomicUsize::new(0);
static ORIG_POST: AtomicUsize = AtomicUsize::new(0);
static ORIG_GET_BYTES: AtomicUsize = AtomicUsize::new(0);
static ORIG_DISPOSE: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static CAPTURE_ALL: AtomicBool = AtomicBool::new(false);

struct Pending {
    compressed: managed::Root,
    body: Vec<u8>,
    at: Instant,
}

struct Active {
    owner: managed::Root,
    response: Option<managed::Root>,
    body: Vec<u8>,
    url: String,
    body_missing: bool,
    at: Instant,
}

struct Pairing {
    pending: VecDeque<Pending>,
    active: VecDeque<Active>,
    warned: u32,
}

static PAIRING: OnceLock<Mutex<Pairing>> = OnceLock::new();

fn pairing() -> MutexGuard<'static, Pairing> {
    PAIRING
        .get_or_init(|| {
            Mutex::new(Pairing {
                pending: VecDeque::new(),
                active: VecDeque::new(),
                warned: 0,
            })
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn set_capture_all(value: bool) {
    CAPTURE_ALL.store(value, Ordering::Release);
}

pub fn set_enabled(value: bool) {
    ENABLED.store(value, Ordering::Release);
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

fn capture_all() -> bool {
    CAPTURE_ALL.load(Ordering::Acquire)
}

unsafe fn original<T: Copy>(slot: &AtomicUsize) -> Option<T> {
    let address = slot.load(Ordering::Acquire);
    (address != 0).then(|| std::mem::transmute_copy(&address))
}

pub fn install() -> bool {
    let Some(api) = api::api() else { return false };
    if !managed::init() {
        api::error("career_capture: il2cpp GCHandle entries missing, capture disabled");
        return false;
    }
    let umamusume = api.image(c"umamusume.dll");
    let cute_http = api.image(c"Cute.Http.Assembly.dll");
    if umamusume.is_null() || cute_http.is_null() {
        api::warn("career_capture: game assemblies not loaded yet");
        return false;
    }
    let helper = api.class(umamusume, c"Gallop", c"HttpHelper");
    let www = api.class(cute_http, c"Cute.Http", c"WWWRequest");
    let results = [
        install_own(
            api,
            helper,
            c"CompressRequest",
            1,
            compress_request as *const () as usize,
            &ORIG_COMPRESS,
        ),
        install_one(
            api,
            helper,
            c"DecompressResponse",
            1,
            decompress_response as *const () as usize,
            &ORIG_DECOMPRESS,
        ),
        install_one(api, www, c"Post", 3, post as *const () as usize, &ORIG_POST),
        install_one(
            api,
            www,
            c"get_bytes",
            0,
            get_bytes as *const () as usize,
            &ORIG_GET_BYTES,
        ),
        install_one(
            api,
            www,
            c"Dispose",
            0,
            dispose as *const () as usize,
            &ORIG_DISPOSE,
        ),
    ];
    let installed = results.iter().filter(|ok| **ok).count();
    if installed > 0 {
        set_enabled(true);
    }
    if results.iter().all(|ok| *ok) {
        api::info("career_capture: HTTP hooks installed");
        true
    } else {
        api::warn(&format!(
            "career_capture: {installed} of 5 HTTP hooks installed, capture is partial"
        ));
        false
    }
}

fn hook_failure_message(name: &str) -> String {
    format!(
        "career_capture: could not hook {name}: another loaded plugin already owns this hook address (Hachimi allows one hook per address)."
    )
}

fn install_own(
    api: &api::Api,
    class: *mut c_void,
    name: &CStr,
    argc: i32,
    detour: usize,
    slot: &AtomicUsize,
) -> bool {
    if class.is_null() {
        api::warn(&format!(
            "career_capture: class missing for {}",
            name.to_string_lossy()
        ));
        return false;
    }
    let address = api.method_addr(class, name, argc);
    if address.is_null() {
        api::warn(&format!(
            "career_capture: {} not found",
            name.to_string_lossy()
        ));
        return false;
    }
    match crate::own_hook::install(address, detour as *mut c_void, slot) {
        Ok(()) => {
            api::info(&format!(
                "career_capture: hooked {}",
                name.to_string_lossy()
            ));
            true
        }
        Err(error) => {
            api::warn(&format!(
                "career_capture: could not hook {}: {error}",
                name.to_string_lossy()
            ));
            false
        }
    }
}

fn install_one(
    api: &api::Api,
    class: *mut c_void,
    name: &CStr,
    argc: i32,
    detour: usize,
    slot: &AtomicUsize,
) -> bool {
    if class.is_null() {
        api::warn(&format!(
            "career_capture: class missing for {}",
            name.to_string_lossy()
        ));
        return false;
    }
    let address = api.method_addr(class, name, argc);
    if address.is_null() {
        api::warn(&format!(
            "career_capture: {} not found",
            name.to_string_lossy()
        ));
        return false;
    }
    let trampoline = api.hook(address, detour as *mut c_void);
    if trampoline.is_null() {
        api::warn(&hook_failure_message(&name.to_string_lossy()));
        return false;
    }
    slot.store(trampoline as usize, Ordering::Release);
    api::info(&format!(
        "career_capture: hooked {}",
        name.to_string_lossy()
    ));
    true
}

unsafe extern "C-unwind" fn compress_request(data: usize, method: usize) -> usize {
    let Some(original) = original::<TransformFn>(&ORIG_COMPRESS) else {
        return 0;
    };
    if !enabled() {
        return original(data, method);
    }
    let body =
        managed::array_bytes(data as *mut c_void).filter(|body| body.len() <= MAX_PENDING_BODY);
    let result = original(data, method);
    if result != 0 {
        if let Some(body) = body {
            remember_pending(result as *mut c_void, body);
        }
    }
    result
}

unsafe extern "C-unwind" fn post(
    this: usize,
    url: usize,
    post_data: usize,
    headers: usize,
    method: usize,
) {
    let Some(original) = original::<PostFn>(&ORIG_POST) else {
        return;
    };
    if enabled() {
        let url_text = managed::read_string(url as *mut c_void).unwrap_or_default();
        if decode::is_career_url(&url_text, capture_all()) {
            let body = take_pending(post_data);
            if let Some(job) = remember_active(this, body, url_text) {
                writer::send(job);
            }
        } else {
            drop_pending(post_data);
        }
    }
    original(this, url, post_data, headers, method);
}

unsafe extern "C-unwind" fn get_bytes(this: usize, method: usize) -> usize {
    let Some(original) = original::<GetBytesFn>(&ORIG_GET_BYTES) else {
        return 0;
    };
    let result = original(this, method);
    if enabled() && result != 0 {
        bind_response(this, result as *mut c_void);
    }
    result
}

unsafe extern "C-unwind" fn decompress_response(data: usize, method: usize) -> usize {
    let Some(original) = original::<TransformFn>(&ORIG_DECOMPRESS) else {
        return 0;
    };
    let result = original(data, method);
    if enabled() {
        if let Some(job) = take_response(data as *mut c_void, result as *mut c_void) {
            writer::send(job);
        }
    }
    result
}

unsafe extern "C-unwind" fn dispose(this: usize, method: usize) {
    let Some(original) = original::<DisposeFn>(&ORIG_DISPOSE) else {
        return;
    };
    if enabled() {
        if let Some(job) = take_active(this) {
            writer::send(job);
        }
    }
    original(this, method);
}

fn remember_pending(compressed: *mut c_void, body: Vec<u8>) {
    let mut pair = pairing();
    pair.pending
        .retain(|entry| entry.at.elapsed() < PENDING_TTL);
    if pair.pending.len() >= PENDING_LIMIT {
        pair.pending.pop_front();
        warn_once(
            &mut pair,
            "pending request queue full, dropping the oldest body",
        );
    }
    if let Some(root) = managed::Root::pin(compressed) {
        pair.pending.push_back(Pending {
            compressed: root,
            body,
            at: Instant::now(),
        });
    }
}

fn take_pending(post_data: usize) -> Option<Vec<u8>> {
    let mut pair = pairing();
    let index = pair
        .pending
        .iter()
        .position(|entry| entry.compressed.address() == post_data)?;
    pair.pending.remove(index).map(|entry| entry.body)
}

fn drop_pending(post_data: usize) {
    let mut pair = pairing();
    if let Some(index) = pair
        .pending
        .iter()
        .position(|entry| entry.compressed.address() == post_data)
    {
        pair.pending.remove(index);
    }
}

fn remember_active(owner: usize, body: Option<Vec<u8>>, url: String) -> Option<Job> {
    let mut pair = pairing();
    pair.active.retain(|entry| entry.at.elapsed() < ACTIVE_TTL);
    let replaced = pair
        .active
        .iter()
        .position(|entry| entry.owner.address() == owner)
        .and_then(|index| pair.active.remove(index));
    if pair.active.len() >= ACTIVE_LIMIT {
        pair.active.pop_front();
        warn_once(
            &mut pair,
            "active request queue full, dropping the oldest response",
        );
    }
    let body_missing = body.is_none();
    if body_missing {
        warn_once(
            &mut pair,
            "request body missing at Post: the CompressRequest hook is not active, so commands and event choices are missing",
        );
    }
    if let Some(root) = managed::Root::pin(owner as *mut c_void) {
        pair.active.push_back(Active {
            owner: root,
            response: None,
            body: body.unwrap_or_default(),
            url,
            body_missing,
            at: Instant::now(),
        });
    }
    replaced.map(|active| Job {
        url: active.url,
        request: (!active.body_missing).then_some(active.body),
        response: None,
        error: Some("request was retried before a response arrived".to_owned()),
        at_ms: writer::now_ms(),
    })
}

fn bind_response(owner: usize, response: *mut c_void) {
    let mut pair = pairing();
    if let Some(active) = pair
        .active
        .iter_mut()
        .find(|entry| entry.owner.address() == owner)
    {
        active.response = managed::Root::pin(response);
    }
}

fn take_response(data: *mut c_void, decompressed: *mut c_void) -> Option<Job> {
    let (body, url, body_missing) = {
        let mut pair = pairing();
        let index = pair.active.iter().position(|entry| {
            entry.response.as_ref().map(|root| root.address()) == Some(data as usize)
        })?;
        let active = pair.active.remove(index)?;
        let body_missing = active.body_missing;
        (active.body, active.url, body_missing)
    };
    let response = if decompressed.is_null() {
        None
    } else {
        managed::array_bytes(decompressed)
    };
    let error = if decompressed.is_null() {
        Some("DecompressResponse returned null".to_owned())
    } else if response.is_none() {
        Some("decompressed body unreadable".to_owned())
    } else {
        None
    };
    Some(Job {
        url,
        request: (!body_missing).then_some(body),
        response,
        error,
        at_ms: writer::now_ms(),
    })
}

fn take_active(owner: usize) -> Option<Job> {
    let mut pair = pairing();
    let index = pair
        .active
        .iter()
        .position(|entry| entry.owner.address() == owner)?;
    let active = pair.active.remove(index)?;
    let error = if active.response.is_some() {
        "disposed before the response was decompressed"
    } else {
        "disposed before a response arrived"
    };
    Some(Job {
        url: active.url,
        request: (!active.body_missing).then_some(active.body),
        response: None,
        error: Some(error.to_owned()),
        at_ms: writer::now_ms(),
    })
}

fn warn_once(pair: &mut Pairing, message: &str) {
    if pair.warned < 4 {
        pair.warned += 1;
        api::warn(&format!("career_capture: {message}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hachimi_conflict_warning_names_the_hook() {
        let text = hook_failure_message("DecompressResponse");
        assert!(text.starts_with("career_capture: could not hook DecompressResponse: "));
        assert!(text.contains("another loaded plugin already owns this hook address"));
        assert!(text.contains("Hachimi allows one hook per address"));
        assert!(!text.contains("Request bodies"));
    }
}
