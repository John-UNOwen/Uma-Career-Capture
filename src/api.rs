//! Minimal Hachimi Edge plugin API (v3) bindings for the career capture plugin.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::OnceLock;

pub type GetApiFn = extern "C" fn(name: *const c_char) -> *mut c_void;
pub type GameInitializedCallback = unsafe extern "C" fn(userdata: *mut c_void);
pub type PresentCallback = unsafe extern "C" fn(swapchain: *mut c_void, userdata: *mut c_void);

type LogFn = unsafe extern "C" fn(level: i32, target: *const c_char, message: *const c_char);
type InstanceFn = unsafe extern "C" fn() -> *const c_void;
type GetInterceptorFn = unsafe extern "C" fn(hachimi: *const c_void) -> *const c_void;
type HookFn = unsafe extern "C" fn(
    interceptor: *const c_void,
    orig: *mut c_void,
    hook: *mut c_void,
) -> *mut c_void;
type ResolveSymbolFn = unsafe extern "C" fn(name: *const c_char) -> *mut c_void;
type GetImageFn = unsafe extern "C" fn(assembly: *const c_char) -> *const c_void;
type GetClassFn = unsafe extern "C" fn(
    image: *const c_void,
    namespace: *const c_char,
    name: *const c_char,
) -> *mut c_void;
type GetMethodAddrFn =
    unsafe extern "C" fn(class: *mut c_void, name: *const c_char, argc: i32) -> *mut c_void;
type StringCharsFn = unsafe extern "C" fn(s: *mut c_void) -> *mut u16;
type StringLengthFn = unsafe extern "C" fn(s: *mut c_void) -> i32;
type BaseDirFn = unsafe extern "C" fn() -> *const c_char;
type RegisterGameInitFn =
    unsafe extern "C" fn(callback: Option<GameInitializedCallback>, userdata: *mut c_void) -> bool;
type RegisterPresentFn =
    unsafe extern "C" fn(callback: Option<PresentCallback>, userdata: *mut c_void) -> bool;
type GetMainThreadFn = unsafe extern "C" fn() -> *mut c_void;
type ScheduleOnThreadFn =
    unsafe extern "C" fn(thread: *mut c_void, callback: unsafe extern "C" fn());
type GetSingletonLikeInstanceFn = unsafe extern "C" fn(class: *mut c_void) -> *mut c_void;

pub struct Api {
    log: LogFn,
    instance: Option<InstanceFn>,
    get_interceptor: Option<GetInterceptorFn>,
    hook: Option<HookFn>,
    resolve_symbol: Option<ResolveSymbolFn>,
    get_image: Option<GetImageFn>,
    get_class: Option<GetClassFn>,
    get_method_addr: Option<GetMethodAddrFn>,
    string_chars: Option<StringCharsFn>,
    string_length: Option<StringLengthFn>,
    base_dir: Option<BaseDirFn>,
    register_game_init: Option<RegisterGameInitFn>,
    register_present_callback: Option<RegisterPresentFn>,
    get_main_thread: Option<GetMainThreadFn>,
    schedule_on_thread: Option<ScheduleOnThreadFn>,
    get_singleton_like_instance: Option<GetSingletonLikeInstanceFn>,
}

static API: OnceLock<Api> = OnceLock::new();

pub fn api() -> Option<&'static Api> {
    API.get()
}

unsafe fn entry(get_api: GetApiFn, name: &CStr) -> *const c_void {
    get_api(name.as_ptr()) as *const c_void
}

unsafe fn optional<T: Copy>(ptr: *const c_void) -> Option<T> {
    (!ptr.is_null()).then(|| std::mem::transmute_copy(&ptr))
}

pub unsafe fn init(get_api: GetApiFn) -> bool {
    let log = entry(get_api, c"log");
    if log.is_null() {
        return false;
    }
    let api = Api {
        log: std::mem::transmute_copy(&log),
        instance: optional(entry(get_api, c"hachimi_instance")),
        get_interceptor: optional(entry(get_api, c"hachimi_get_interceptor")),
        hook: optional(entry(get_api, c"interceptor_hook")),
        resolve_symbol: optional(entry(get_api, c"il2cpp_resolve_symbol")),
        get_image: optional(entry(get_api, c"il2cpp_get_assembly_image")),
        get_class: optional(entry(get_api, c"il2cpp_get_class")),
        get_method_addr: optional(entry(get_api, c"il2cpp_get_method_addr")),
        string_chars: optional(entry(get_api, c"il2cpp_string_chars")),
        string_length: optional(entry(get_api, c"il2cpp_string_length")),
        base_dir: optional(entry(get_api, c"hachimi_get_base_dir")),
        register_game_init: optional(entry(get_api, c"hachimi_register_on_game_initialized")),
        register_present_callback: optional(entry(get_api, c"hachimi_register_present_callback")),
        get_main_thread: optional(entry(get_api, c"il2cpp_get_main_thread")),
        schedule_on_thread: optional(entry(get_api, c"il2cpp_schedule_on_thread")),
        get_singleton_like_instance: optional(entry(
            get_api,
            c"il2cpp_get_singleton_like_instance",
        )),
    };
    let _ = API.set(api);
    API.get().is_some()
}

pub fn log(level: i32, message: &str) {
    let Some(api) = api() else { return };
    let text = CString::new(message.replace('\0', "?")).unwrap_or_default();
    unsafe { (api.log)(level, c"career_capture".as_ptr(), text.as_ptr()) };
}

pub fn info(message: &str) {
    log(3, message);
}

pub fn warn(message: &str) {
    log(2, message);
}

pub fn error(message: &str) {
    log(1, message);
}

impl Api {
    pub fn base_dir(&self) -> Option<String> {
        let get = self.base_dir?;
        let ptr = unsafe { get() };
        if ptr.is_null() {
            return None;
        }
        let dir = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        (!dir.is_empty()).then_some(dir)
    }

    pub fn image(&self, assembly: &CStr) -> *const c_void {
        match self.get_image {
            Some(get) => unsafe { get(assembly.as_ptr()) },
            None => std::ptr::null(),
        }
    }

    pub fn class(&self, image: *const c_void, namespace: &CStr, name: &CStr) -> *mut c_void {
        match self.get_class {
            Some(get) if !image.is_null() => unsafe {
                get(image, namespace.as_ptr(), name.as_ptr())
            },
            _ => std::ptr::null_mut(),
        }
    }

    pub fn method_addr(&self, class: *mut c_void, name: &CStr, argc: i32) -> *mut c_void {
        match self.get_method_addr {
            Some(get) if !class.is_null() => unsafe { get(class, name.as_ptr(), argc) },
            _ => std::ptr::null_mut(),
        }
    }

    pub fn hook(&self, orig: *mut c_void, detour: *mut c_void) -> *mut c_void {
        let (Some(instance), Some(get_interceptor), Some(hook)) =
            (self.instance, self.get_interceptor, self.hook)
        else {
            return std::ptr::null_mut();
        };
        let hachimi = unsafe { instance() };
        if hachimi.is_null() {
            return std::ptr::null_mut();
        }
        let interceptor = unsafe { get_interceptor(hachimi) };
        if interceptor.is_null() {
            return std::ptr::null_mut();
        }
        unsafe { hook(interceptor, orig, detour) }
    }

    pub fn raw(&self, name: &CStr) -> *mut c_void {
        match self.resolve_symbol {
            Some(resolve) => unsafe { resolve(name.as_ptr()) },
            None => std::ptr::null_mut(),
        }
    }

    pub fn string(&self, value: *mut c_void) -> Option<String> {
        let (Some(length), Some(chars)) = (self.string_length, self.string_chars) else {
            return None;
        };
        if value.is_null() {
            return None;
        }
        let len = unsafe { length(value) };
        if len <= 0 {
            return Some(String::new());
        }
        if len > 1_000_000 {
            return None;
        }
        let ptr = unsafe { chars(value) };
        if ptr.is_null() {
            return None;
        }
        if !crate::managed::readable(ptr as *const c_void, (len as usize).saturating_mul(2)) {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        Some(String::from_utf16_lossy(slice))
    }

    pub fn register_game_init(&self, callback: GameInitializedCallback) -> bool {
        let Some(register) = self.register_game_init else {
            return false;
        };
        unsafe { register(Some(callback), std::ptr::null_mut()) }
    }

    pub fn register_present_callback(&self, callback: PresentCallback) -> bool {
        let Some(register) = self.register_present_callback else {
            return false;
        };
        unsafe { register(Some(callback), std::ptr::null_mut()) }
    }

    pub fn has_schedule_on_thread(&self) -> bool {
        self.schedule_on_thread.is_some()
    }

    pub fn has_singleton_like_instance(&self) -> bool {
        self.get_singleton_like_instance.is_some()
    }

    pub fn main_thread_checked(&self) -> Option<*mut c_void> {
        let get = self.get_main_thread?;
        let thread = unsafe { get() };
        (!thread.is_null()).then_some(thread)
    }

    pub fn schedule_on_thread(
        &self,
        thread: *mut c_void,
        callback: unsafe extern "C" fn(),
    ) -> bool {
        let Some(schedule) = self.schedule_on_thread else {
            return false;
        };
        if thread.is_null() {
            return false;
        }
        unsafe { schedule(thread, callback) };
        true
    }

    pub fn singleton_like_instance(&self, class: *mut c_void) -> *mut c_void {
        match self.get_singleton_like_instance {
            Some(get) if !class.is_null() => unsafe { get(class) },
            _ => std::ptr::null_mut(),
        }
    }
}
