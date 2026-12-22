use std::ffi::c_void;

fn status_flag(action: impl FnOnce() -> Result<(), minhook::MH_STATUS>) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)) {
        Ok(Ok(())) => 1,
        _ => 0,
    }
}

/// # Safety
/// `target` and `detour` must be executable addresses.
#[no_mangle]
pub unsafe extern "system" fn helper_install(
    target: *mut c_void,
    detour: *mut c_void,
) -> *mut c_void {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let trampoline = minhook::MinHook::create_hook(target, detour)
            .map_err(|status| format!("create failed: {status:?}"))?;
        minhook::MinHook::enable_hook(target)
            .map_err(|status| format!("enable failed: {status:?}"))?;
        Ok::<*mut c_void, String>(trampoline)
    }));
    match outcome {
        Ok(Ok(trampoline)) => trampoline,
        Ok(Err(error)) => {
            eprintln!("minhook_helper: {error}");
            std::ptr::null_mut()
        }
        Err(_) => {
            eprintln!("minhook_helper: MinHook panicked");
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `target` must be an address passed to `helper_install`.
#[no_mangle]
pub unsafe extern "system" fn helper_enable(target: *mut c_void) -> i32 {
    status_flag(|| unsafe { minhook::MinHook::enable_hook(target) })
}

/// # Safety
/// `target` must be an address passed to `helper_install`.
#[no_mangle]
pub unsafe extern "system" fn helper_disable(target: *mut c_void) -> i32 {
    status_flag(|| unsafe { minhook::MinHook::disable_hook(target) })
}

/// # Safety
/// `target` must be an address passed to `helper_install`.
#[no_mangle]
pub unsafe extern "system" fn helper_remove(target: *mut c_void) -> i32 {
    status_flag(|| unsafe { minhook::MinHook::remove_hook(target) })
}
