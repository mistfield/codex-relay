//! macOS power properties and built-in display brightness. No window
//! management or Accessibility permission. Brightness support is optional.
use std::{
    ffi::{CStr, c_float, c_int, c_void},
    ptr,
    sync::LazyLock,
};

type Object = *const c_void;
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const libc::c_char) -> Object;
    fn IOServiceGetMatchingService(port: u32, matcher: Object) -> u32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: Object,
        allocator: Object,
        options: u32,
    ) -> Object;
    fn IOObjectRelease(object: u32) -> c_int;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        allocator: Object,
        chars: *const libc::c_char,
        encoding: u32,
    ) -> Object;
    fn CFBooleanGetValue(value: Object) -> u8;
    fn CFBooleanGetTypeID() -> usize;
    fn CFGetTypeID(value: Object) -> usize;
    fn CFRelease(value: Object);
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetOnlineDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> c_int;
    fn CGDisplayIsBuiltin(display: u32) -> u32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
}

pub fn property(name: &CStr) -> Option<bool> {
    // SAFETY: the matching dictionary is consumed by GetMatchingService.
    // All remaining objects returned by create/get-matching are released here.
    unsafe {
        let matcher = IOServiceMatching(c"IOPMrootDomain".as_ptr());
        if matcher.is_null() {
            return None;
        }
        let service = IOServiceGetMatchingService(0, matcher);
        if service == 0 {
            return None;
        }
        let key = CFStringCreateWithCString(ptr::null(), name.as_ptr(), 0x08000100);
        let value = if key.is_null() {
            ptr::null()
        } else {
            let v = IORegistryEntryCreateCFProperty(service, key, ptr::null(), 0);
            CFRelease(key);
            v
        };
        IOObjectRelease(service);
        if value.is_null() {
            return None;
        }
        let result =
            (CFGetTypeID(value) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(value) != 0);
        CFRelease(value);
        result
    }
}
pub fn displays() -> (Option<u32>, bool) {
    let mut ids = [0u32; 32];
    let mut count = 0;
    // SAFETY: the buffer has room for the stated capacity. Only online display
    // IDs returned by CoreGraphics are passed to the display queries.
    unsafe {
        if CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) != 0 {
            return (None, true);
        }
        let list = &ids[..(count as usize).min(ids.len())];
        let builtin = list.iter().copied().find(|&d| CGDisplayIsBuiltin(d) != 0);
        (builtin, list.iter().any(|d| Some(*d) != builtin))
    }
}
pub fn asleep(id: u32) -> bool {
    // SAFETY: the ID is a value returned by CGGetOnlineDisplayList.
    unsafe { CGDisplayIsAsleep(id) != 0 }
}

type GetBrightness = unsafe extern "C" fn(u32, *mut c_float) -> c_int;
type SetBrightness = unsafe extern "C" fn(u32, c_float) -> c_int;
struct DisplayServices {
    get: GetBrightness,
    set: SetBrightness,
}
static SERVICES: LazyLock<Option<DisplayServices>> = LazyLock::new(|| {
    // SAFETY: the handle is deliberately kept open for the lifetime of the
    // process. Only resolve these two functions and verify both pointers.
    unsafe {
        let handle = libc::dlopen(
            c"/System/Library/PrivateFrameworks/DisplayServices.framework/DisplayServices".as_ptr(),
            libc::RTLD_LOCAL | libc::RTLD_LAZY,
        );
        if handle.is_null() {
            return None;
        }
        let get = libc::dlsym(handle, c"DisplayServicesGetBrightness".as_ptr());
        let set = libc::dlsym(handle, c"DisplayServicesSetBrightness".as_ptr());
        if get.is_null() || set.is_null() {
            libc::dlclose(handle);
            return None;
        }
        Some(DisplayServices {
            get: std::mem::transmute::<*mut c_void, GetBrightness>(get),
            set: std::mem::transmute::<*mut c_void, SetBrightness>(set),
        })
    }
});
pub fn brightness(id: u32) -> Option<f32> {
    let services = SERVICES.as_ref()?;
    let mut v = 0.;
    // SAFETY: the call writes one float into our stack variable.
    let ok = unsafe { (services.get)(id, &mut v) == 0 };
    (ok && (0.0..=1.0).contains(&v)).then_some(v)
}
pub fn set(id: u32, level: f32) {
    if let Some(services) = SERVICES.as_ref()
        && (0.0..=1.0).contains(&level)
    {
        // SAFETY: bounded value and an online display ID. No pointers escape.
        unsafe {
            (services.set)(id, level);
        }
    }
}
