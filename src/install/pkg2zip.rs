// Bindings to the vendored pkg2zip (public domain, from VegettoSan/PSVitaAlive).
use anyhow::{Result, bail};

/// Unpacks a PSP/PS1 pkg into `<root>pspemu/`: PS1 as a GAME folder, PSP as `ISO/<ID>.iso`.
/// `progress` returns true to cancel. Not reentrant: the C side keeps global state.
#[cfg(target_os = "vita")]
pub fn unpack(pkg: &str, root: &str, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<()> {
    use std::cell::Cell;
    use std::ffi::{CStr, CString, c_char, c_int, c_uint};
    type Callback = extern "C" fn(u64, u64) -> c_int;
    unsafe extern "C" {
        fn psp_pkg_unpack_to_pspemu(pkg: *const c_char, root: *const c_char, as_iso: c_int, out: *mut c_char, out_size: c_uint) -> c_int;
        fn pkg2zip_set_progress_callback(callback: Option<Callback>);
        fn pkg2zip_last_error() -> *const c_char;
    }
    thread_local!(static PROGRESS: Cell<Option<*mut dyn FnMut(u64, u64) -> bool>> = const { Cell::new(None) });
    extern "C" fn forward(done: u64, total: u64) -> c_int {
        // SAFETY: set below for the duration of the C call, on this same thread.
        PROGRESS.get().is_some_and(|f| unsafe { (*f)(done, total) }) as c_int
    }
    let pkg = CString::new(pkg)?;
    let root = CString::new(root)?;
    // SAFETY: the pointer is cleared before `progress` goes out of scope.
    let erased: *mut (dyn FnMut(u64, u64) -> bool + '_) = progress;
    PROGRESS.set(Some(unsafe { std::mem::transmute(erased) }));
    // SAFETY: `pkg` and `root` are live C strings, a null `out` skips the output path, and the callback is removed before returning.
    let code = unsafe {
        pkg2zip_set_progress_callback(Some(forward));
        let code = psp_pkg_unpack_to_pspemu(pkg.as_ptr(), root.as_ptr(), 1, std::ptr::null_mut(), 0);
        pkg2zip_set_progress_callback(None);
        code
    };
    PROGRESS.set(None);
    if code != 0 {
        // SAFETY: returns a static, nul-terminated buffer.
        let message = unsafe { CStr::from_ptr(pkg2zip_last_error()) }.to_string_lossy();
        bail!("couldn't unpack the pkg: {}", message.trim());
    }
    Ok(())
}

#[cfg(not(target_os = "vita"))]
pub fn unpack(_pkg: &str, _root: &str, _progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<()> {
    bail!("pkg unpacking only runs on the Vita")
}
