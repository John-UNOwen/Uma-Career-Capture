//! Managed object helpers: validated reads, byte arrays, strings and GC roots.
//!
//! The HTTP hooks run on the game thread and only ever hold game pointers there. A body copied out
//! of an array is owned by this module, and the writer thread sees only such owned bytes.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::api;

type GcHandleNewFn = unsafe extern "C" fn(obj: *mut c_void, pinned: bool) -> u32;
type GcHandleGetTargetFn = unsafe extern "C" fn(handle: u32) -> *mut c_void;
type GcHandleFreeFn = unsafe extern "C" fn(handle: u32);

struct Gc {
    new: GcHandleNewFn,
    target: GcHandleGetTargetFn,
    free: GcHandleFreeFn,
}

static GC: OnceLock<Option<Gc>> = OnceLock::new();
const MAX_BODY: usize = 32 * 1024 * 1024;

pub fn init() -> bool {
    let loaded = GC.get_or_init(|| {
        let api = api::api()?;
        let new = api.raw(c"il2cpp_gchandle_new");
        let target = api.raw(c"il2cpp_gchandle_get_target");
        let free = api.raw(c"il2cpp_gchandle_free");
        if new.is_null() || target.is_null() || free.is_null() {
            return None;
        }
        Some(Gc {
            new: unsafe { std::mem::transmute_copy(&new) },
            target: unsafe { std::mem::transmute_copy(&target) },
            free: unsafe { std::mem::transmute_copy(&free) },
        })
    });
    loaded.is_some()
}

#[repr(C)]
struct MemoryBasicInformation {
    base: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition_id: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn VirtualQuery(
        address: *const c_void,
        info: *mut MemoryBasicInformation,
        size: usize,
    ) -> usize;
}

#[cfg(target_os = "windows")]
pub fn readable(ptr: *const c_void, len: usize) -> bool {
    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_GUARD: u32 = 0x100;
    const READABLE: u32 = 0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80;
    let start = ptr as usize;
    if start < 0x1_0000 {
        return false;
    }
    let end = start.saturating_add(len);
    let mut cursor = start;
    while cursor < end {
        let mut info = std::mem::MaybeUninit::<MemoryBasicInformation>::zeroed();
        let got = unsafe {
            VirtualQuery(
                cursor as *const c_void,
                info.as_mut_ptr(),
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        if got == 0 {
            return false;
        }
        let info = unsafe { info.assume_init() };
        if info.state != MEM_COMMIT
            || info.protect & PAGE_GUARD != 0
            || info.protect & READABLE == 0
        {
            return false;
        }
        let region_end = info.base.saturating_add(info.region_size);
        if region_end <= cursor {
            return false;
        }
        cursor = region_end;
    }
    true
}

#[cfg(not(target_os = "windows"))]
pub fn readable(_ptr: *const c_void, _len: usize) -> bool {
    true
}

pub struct Root {
    handle: u32,
}

impl Root {
    pub fn pin(object: *mut c_void) -> Option<Self> {
        if object.is_null() || !readable(object, 8) {
            return None;
        }
        let gc = GC.get()?.as_ref()?;
        let handle = unsafe { (gc.new)(object, true) };
        (handle != 0).then_some(Self { handle })
    }

    pub fn address(&self) -> usize {
        let Some(Some(gc)) = GC.get() else { return 0 };
        unsafe { (gc.target)(self.handle) as usize }
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        if let Some(Some(gc)) = GC.get() {
            unsafe { (gc.free)(self.handle) };
        }
    }
}

/// A byte[] body copied out of a managed array.
pub fn array_bytes(array: *mut c_void) -> Option<Vec<u8>> {
    if array.is_null() {
        return None;
    }
    if !readable(array, 0x20) {
        return None;
    }
    let length = unsafe { *((array as *const u8).add(0x18) as *const u64) } as usize;
    if length == 0 || length > MAX_BODY {
        return None;
    }
    let data = unsafe { (array as *const u8).add(0x20) };
    if !readable(data as *const c_void, length) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(data, length) }.to_vec())
}

pub fn read_string(value: *mut c_void) -> Option<String> {
    if value.is_null() || !readable(value, 0x14) {
        return None;
    }
    let api = api::api()?;
    api.string(value)
}
