//! A second statically linked MinHook instance for hooks that other plugins also install.
//! Hachimi's interceptor keeps one hook per target address, so CompressRequest uses this
//! instance to chain its detour with another plugin's detour on the same function.

use std::ffi::c_void;
use std::sync::atomic::AtomicUsize;

#[cfg(windows)]
pub(crate) fn install(
    target: *mut c_void,
    detour: *mut c_void,
    slot: &AtomicUsize,
) -> Result<(), String> {
    install_observed(target, detour, slot, || {})
}

#[cfg(windows)]
fn install_observed(
    target: *mut c_void,
    detour: *mut c_void,
    slot: &AtomicUsize,
    before_enable: impl FnOnce(),
) -> Result<(), String> {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let trampoline = minhook::MinHook::create_hook(target, detour)
            .map_err(|status| format!("MinHook create failed: {status:?}"))?;
        // Store before enabling so a call arriving right after the patch finds the trampoline.
        slot.store(trampoline as usize, std::sync::atomic::Ordering::Release);
        before_enable();
        if let Err(status) = minhook::MinHook::enable_hook(target) {
            slot.store(0, std::sync::atomic::Ordering::Release);
            let _ = minhook::MinHook::remove_hook(target);
            return Err(format!("MinHook enable failed: {status:?}"));
        }
        Ok(())
    }));
    match outcome {
        Ok(result) => result,
        Err(_) => {
            slot.store(0, std::sync::atomic::Ordering::Release);
            Err("MinHook panicked while creating the hook".to_owned())
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn install(
    _target: *mut c_void,
    _detour: *mut c_void,
    _slot: &AtomicUsize,
) -> Result<(), String> {
    Err("MinHook is only available on Windows".to_owned())
}

#[cfg(all(test, windows))]
pub(crate) fn disable(target: *mut c_void) -> Result<(), String> {
    status_result("disable", || unsafe {
        minhook::MinHook::disable_hook(target)
    })
}

#[cfg(all(test, windows))]
pub(crate) fn remove(target: *mut c_void) -> Result<(), String> {
    status_result("remove", || unsafe {
        minhook::MinHook::remove_hook(target)
    })
}

#[cfg(all(test, windows))]
fn status_result(
    action: &str,
    call: impl FnOnce() -> Result<(), minhook::MH_STATUS>,
) -> Result<(), String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(status)) => Err(format!("MinHook {action} failed: {status:?}")),
        Err(_) => Err(format!(
            "MinHook panicked while trying to {action} the hook"
        )),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::ffi::{CString, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    type InstallFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void;
    type FlagFn = unsafe extern "system" fn(*mut c_void) -> i32;

    struct Helper {
        install: InstallFn,
        enable: FlagFn,
        disable: FlagFn,
        remove: FlagFn,
    }

    fn cargo_path() -> OsString {
        std::env::var_os("CARGO")
            .or_else(|| option_env!("CARGO").map(OsString::from))
            .unwrap_or_else(|| OsString::from("cargo"))
    }

    fn build_helper() -> std::path::PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = root.join("tests").join("minhook_helper").join("Cargo.toml");
        let target_dir = root.join("target").join("minhook-helper-test");
        let output = Command::new(cargo_path())
            .arg("build")
            .arg("--manifest-path")
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target_dir)
            .output()
            .expect("failed to start cargo for the helper DLL");
        assert!(
            output.status.success(),
            "helper build failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let dll = target_dir.join("debug").join("minhook_helper.dll");
        assert!(dll.is_file(), "helper DLL missing at {}", dll.display());
        dll
    }

    fn load_helper() -> Helper {
        let dll = build_helper();
        let wide: Vec<u16> = dll.as_os_str().encode_wide().chain(Some(0)).collect();
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        assert!(
            !module.is_null(),
            "LoadLibraryW failed: {}",
            std::io::Error::last_os_error()
        );
        unsafe fn export(module: *mut c_void, name: &str) -> *mut c_void {
            let name = CString::new(name).expect("export name");
            let address = unsafe { GetProcAddress(module, name.as_ptr() as *const u8) };
            assert!(!address.is_null(), "missing helper export");
            address
        }
        unsafe {
            let install: InstallFn =
                std::mem::transmute::<*mut c_void, InstallFn>(export(module, "helper_install"));
            let enable: FlagFn =
                std::mem::transmute::<*mut c_void, FlagFn>(export(module, "helper_enable"));
            let disable: FlagFn =
                std::mem::transmute::<*mut c_void, FlagFn>(export(module, "helper_disable"));
            let remove: FlagFn =
                std::mem::transmute::<*mut c_void, FlagFn>(export(module, "helper_remove"));
            Helper {
                install,
                enable,
                disable,
                remove,
            }
        }
    }

    fn fn_ptr(function: extern "C" fn(u32, u32) -> u32) -> *mut c_void {
        function as *const () as *mut c_void
    }

    macro_rules! scenario {
        ($name:ident, $seed:expr) => {
            mod $name {
                use super::fn_ptr;
                use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
                use std::sync::Mutex;

                pub static ORIGINAL_CALLS: AtomicUsize = AtomicUsize::new(0);
                pub static OURS_CALLS: AtomicUsize = AtomicUsize::new(0);
                pub static OTHER_CALLS: AtomicUsize = AtomicUsize::new(0);
                pub static OURS_ARGS: AtomicU64 = AtomicU64::new(0);
                pub static OTHER_ARGS: AtomicU64 = AtomicU64::new(0);
                pub static OURS_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
                #[allow(dead_code)]
                pub static OTHER_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
                static ORDER: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
                const SEED: u32 = $seed;

                fn compute(a: u32, b: u32) -> u32 {
                    let mixed = a
                        .wrapping_mul(0x9e37_79b1)
                        .wrapping_add(SEED)
                        .rotate_left(b & 31);
                    mixed.wrapping_add(b)
                }

                #[inline(never)]
                pub extern "C" fn target(a: u32, b: u32) -> u32 {
                    ORIGINAL_CALLS.fetch_add(1, Ordering::SeqCst);
                    compute(a, b)
                }

                fn record(name: &'static str) {
                    if let Ok(mut order) = ORDER.lock() {
                        order.push(name);
                    }
                }

                fn call_trampoline(slot: &AtomicUsize, a: u32, b: u32) -> u32 {
                    let address = slot.load(Ordering::SeqCst);
                    if address == 0 {
                        return 0;
                    }
                    let original: extern "C" fn(u32, u32) -> u32 =
                        unsafe { std::mem::transmute(address) };
                    original(a, b)
                }

                #[inline(never)]
                pub extern "C" fn detour_ours(a: u32, b: u32) -> u32 {
                    OURS_CALLS.fetch_add(1, Ordering::SeqCst);
                    OURS_ARGS.store(pack(a, b), Ordering::SeqCst);
                    record("ours");
                    call_trampoline(&OURS_TRAMPOLINE, a, b)
                }

                #[allow(dead_code)]
                #[inline(never)]
                pub extern "C" fn detour_other(a: u32, b: u32) -> u32 {
                    OTHER_CALLS.fetch_add(1, Ordering::SeqCst);
                    OTHER_ARGS.store(pack(a, b), Ordering::SeqCst);
                    record("other");
                    call_trampoline(&OTHER_TRAMPOLINE, a, b)
                }

                pub fn pack(a: u32, b: u32) -> u64 {
                    (u64::from(a) << 32) | u64::from(b)
                }

                pub fn expected(a: u32, b: u32) -> u32 {
                    compute(a, b)
                }

                pub fn pointer(function: extern "C" fn(u32, u32) -> u32) -> *mut std::ffi::c_void {
                    fn_ptr(function)
                }

                pub fn clear() {
                    ORIGINAL_CALLS.store(0, Ordering::SeqCst);
                    OURS_CALLS.store(0, Ordering::SeqCst);
                    OTHER_CALLS.store(0, Ordering::SeqCst);
                    OURS_ARGS.store(0, Ordering::SeqCst);
                    OTHER_ARGS.store(0, Ordering::SeqCst);
                    if let Ok(mut order) = ORDER.lock() {
                        order.clear();
                    }
                }

                pub fn calls() -> (usize, usize, usize) {
                    (
                        ORIGINAL_CALLS.load(Ordering::SeqCst),
                        OURS_CALLS.load(Ordering::SeqCst),
                        OTHER_CALLS.load(Ordering::SeqCst),
                    )
                }

                pub fn order() -> Vec<&'static str> {
                    match ORDER.lock() {
                        Ok(order) => order.clone(),
                        Err(_) => Vec::new(),
                    }
                }
            }
        };
    }

    scenario!(other_then_ours, 0x11);
    scenario!(ours_then_other, 0x22);
    scenario!(other_first_disabled, 0x33);
    scenario!(other_first_removed, 0x44);
    scenario!(ours_first_disabled, 0x55);
    scenario!(ours_first_removed, 0x66);
    scenario!(slot_before_enable, 0x77);

    const A: u32 = 0x1234_5678;
    const B: u32 = 0x9abc_def1;

    static MINHOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn chains_two_independent_minhook_instances() {
        let _guard = MINHOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let helper = load_helper();

        {
            use other_then_ours as s;
            let target = s::pointer(s::target);
            let other = unsafe { (helper.install)(target, s::pointer(s::detour_other)) };
            assert!(!other.is_null(), "helper hook failed");
            s::OTHER_TRAMPOLINE.store(other as usize, Ordering::SeqCst);
            install(target, s::pointer(s::detour_ours), &s::OURS_TRAMPOLINE)
                .expect("own hook failed");
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 1, 1));
            assert_eq!(s::order(), vec!["ours", "other"]);
            assert_eq!(s::OURS_ARGS.load(Ordering::SeqCst), s::pack(A, B));
            assert_eq!(s::OTHER_ARGS.load(Ordering::SeqCst), s::pack(A, B));

            s::clear();
            disable(target).expect("disable second-installed own hook failed");
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 0, 1));
            assert_eq!(s::order(), vec!["other"]);
        }

        {
            use ours_then_other as s;
            let target = s::pointer(s::target);
            install(target, s::pointer(s::detour_ours), &s::OURS_TRAMPOLINE)
                .expect("own hook failed");
            let other = unsafe { (helper.install)(target, s::pointer(s::detour_other)) };
            assert!(!other.is_null(), "helper hook failed");
            s::OTHER_TRAMPOLINE.store(other as usize, Ordering::SeqCst);
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 1, 1));
            assert_eq!(s::order(), vec!["other", "ours"]);
            assert_eq!(s::OURS_ARGS.load(Ordering::SeqCst), s::pack(A, B));
            assert_eq!(s::OTHER_ARGS.load(Ordering::SeqCst), s::pack(A, B));

            s::clear();
            assert_eq!(unsafe { (helper.disable)(target) }, 1);
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 1, 0));
            assert_eq!(s::order(), vec!["ours"]);
        }

        {
            use other_first_disabled as s;
            let target = s::pointer(s::target);
            let other = unsafe { (helper.install)(target, s::pointer(s::detour_other)) };
            assert!(!other.is_null(), "helper hook failed");
            s::OTHER_TRAMPOLINE.store(other as usize, Ordering::SeqCst);
            install(target, s::pointer(s::detour_ours), &s::OURS_TRAMPOLINE)
                .expect("own hook failed");
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 1, 1));
            assert_eq!(s::order(), vec!["ours", "other"]);

            s::clear();
            assert_eq!(unsafe { (helper.disable)(target) }, 1);
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 0, 0));
            assert!(s::order().is_empty());

            s::clear();
            assert_eq!(unsafe { (helper.enable)(target) }, 1);
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 0, 1));
            assert_eq!(s::order(), vec!["other"]);
        }

        {
            use other_first_removed as s;
            let target = s::pointer(s::target);
            let other = unsafe { (helper.install)(target, s::pointer(s::detour_other)) };
            assert!(!other.is_null(), "helper hook failed");
            s::OTHER_TRAMPOLINE.store(other as usize, Ordering::SeqCst);
            install(target, s::pointer(s::detour_ours), &s::OURS_TRAMPOLINE)
                .expect("own hook failed");
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 1, 1));

            s::clear();
            assert_eq!(unsafe { (helper.remove)(target) }, 1);
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 0, 0));
            assert!(s::order().is_empty());
        }

        {
            use ours_first_disabled as s;
            let target = s::pointer(s::target);
            install(target, s::pointer(s::detour_ours), &s::OURS_TRAMPOLINE)
                .expect("own hook failed");
            let other = unsafe { (helper.install)(target, s::pointer(s::detour_other)) };
            assert!(!other.is_null(), "helper hook failed");
            s::OTHER_TRAMPOLINE.store(other as usize, Ordering::SeqCst);
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 1, 1));
            assert_eq!(s::order(), vec!["other", "ours"]);

            s::clear();
            disable(target).expect("disable first-installed own hook failed");
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 0, 0));
            assert!(s::order().is_empty());
        }

        {
            use ours_first_removed as s;
            let target = s::pointer(s::target);
            install(target, s::pointer(s::detour_ours), &s::OURS_TRAMPOLINE)
                .expect("own hook failed");
            let other = unsafe { (helper.install)(target, s::pointer(s::detour_other)) };
            assert!(!other.is_null(), "helper hook failed");
            s::OTHER_TRAMPOLINE.store(other as usize, Ordering::SeqCst);
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 1, 1));

            s::clear();
            remove(target).expect("remove first-installed own hook failed");
            assert_eq!(s::target(A, B), s::expected(A, B));
            assert_eq!(s::calls(), (1, 0, 0));
            assert!(s::order().is_empty());
        }
    }

    #[test]
    fn stores_the_trampoline_before_enabling_the_hook() {
        let _guard = MINHOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        use slot_before_enable as s;
        let target = s::pointer(s::target);
        let observed_slot = AtomicUsize::new(0);
        let calls_before_enable = AtomicUsize::new(0);
        install_observed(
            target,
            s::pointer(s::detour_ours),
            &s::OURS_TRAMPOLINE,
            || {
                observed_slot.store(s::OURS_TRAMPOLINE.load(Ordering::Acquire), Ordering::SeqCst);
                s::target(A, B);
                calls_before_enable.store(s::OURS_CALLS.load(Ordering::SeqCst), Ordering::SeqCst);
            },
        )
        .expect("own hook failed");
        assert_ne!(observed_slot.load(Ordering::SeqCst), 0);
        assert_eq!(calls_before_enable.load(Ordering::SeqCst), 0);

        s::clear();
        assert_eq!(s::target(A, B), s::expected(A, B));
        assert_eq!(s::calls(), (1, 1, 0));
        assert_eq!(s::order(), vec!["ours"]);
    }
}
