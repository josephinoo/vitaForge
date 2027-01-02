#[cfg(target_os = "vita")]
use vita_newlib_shims as _;
mod app;
mod audio;
pub mod bg_engine;
mod data;
mod input;
mod install;
mod net;
pub mod roms;
mod shell;
use app::App;
#[cfg(target_os = "vita")]
mod vita_runtime {
    #[used]
    #[unsafe(export_name = "sceUserMainThreadStackSize")]
    pub static SCE_USER_MAIN_THREAD_STACK_SIZE: u32 = 512 * 1024;
    #[used]
    #[unsafe(export_name = "sceLibcHeapSize")]
    pub static SCE_LIBC_HEAP_SIZE: u32 = 4 * 1024 * 1024;
    #[used]
    #[unsafe(export_name = "_newlib_heap_size_user")]
    pub static NEWLIB_HEAP_SIZE_USER: u32 = 192 * 1024 * 1024;
}
#[cfg(target_os = "vita")]
fn install_panic_hook() {
    const PANIC_LOG: &str = "ux0:data/vitaforge/panic.log";
    // Drop stale panics from older builds so uploaded logs only carry current-version crashes.
    if let Ok(first) = std::fs::read_to_string(PANIC_LOG) {
        if !first.lines().next().is_some_and(|l| l.contains(concat!("v", env!("CARGO_PKG_VERSION")))) {
            let _ = std::fs::remove_file(PANIC_LOG);
        }
    }
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::create_dir_all("ux0:data/vitaforge");
        use std::io::Write;
        if let Ok(mut file) =
            std::fs::OpenOptions::new().create(true).append(true).open(PANIC_LOG)
        {
            let thread = std::thread::current();
            let _ = writeln!(
                file,
                "=== panic v{} {} (thread: {}) ===\n{info}",
                env!("CARGO_PKG_VERSION"),
                crate::app::sysinfo::log_stamp(),
                thread.name().unwrap_or("unnamed"),
            );
        }
    }));
}
#[cfg(target_os = "vita")]
fn preload_ime_module() {
    // SAFETY: plain system call, takes no pointers.
    unsafe {
        let _ = vitasdk_sys::sceSysmoduleLoadModule(vitasdk_sys::SCE_SYSMODULE_IME);
    }
}
/// User-mode maximums (500 MHz ARM needs a kernel plugin).
#[cfg(target_os = "vita")]
pub(crate) fn boost_clocks() {
    // SAFETY: plain system call, takes no pointers.
    unsafe {
        vitasdk_sys::scePowerSetArmClockFrequency(444);
        vitasdk_sys::scePowerSetBusClockFrequency(222);
        vitasdk_sys::scePowerSetGpuClockFrequency(222);
        vitasdk_sys::scePowerSetGpuXbarClockFrequency(166);
    }
}
#[cfg(not(target_os = "vita"))]
pub(crate) fn boost_clocks() {}
/// Behind LiveArea nothing is drawn: drop to the system defaults to save battery.
#[cfg(target_os = "vita")]
pub(crate) fn idle_clocks() {
    // SAFETY: plain system call, takes no pointers.
    unsafe {
        vitasdk_sys::scePowerSetArmClockFrequency(333);
        vitasdk_sys::scePowerSetGpuClockFrequency(111);
        vitasdk_sys::scePowerSetGpuXbarClockFrequency(111);
    }
}
#[cfg(not(target_os = "vita"))]
pub(crate) fn idle_clocks() {}
/// Network, decoding and file work runs one step below the UI thread (the way
/// VitaOS runs its image loader), so a burst of icon decodes cannot take the
/// CPU from a frame that is about to be drawn.
/// Valid VitaOS user thread priority range is 64..=191 (lower = higher priority; default is 160).
/// 0x1000_0100 is a creation sentinel, not a base mask for sceKernelChangeThreadPriority.
const BELOW_UI_PRIORITY: i32 = 176;
#[cfg(target_os = "vita")]
pub(crate) fn lower_background_priority() {
    // SAFETY: plain system call; 0 means the calling thread.
    unsafe {
        vitasdk_sys::sceKernelChangeThreadPriority(0, BELOW_UI_PRIORITY);
    }
}
#[cfg(not(target_os = "vita"))]
pub(crate) fn lower_background_priority() {}

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "vita")]
    install_panic_hook();
    let result = run();
    if let Err(error) = &result {
        install::log_file(&format!("FATAL: {error:#}"));
        eprintln!("VitaForge: {error:#}");
    }
    result
}

fn run() -> anyhow::Result<()> {
    boost_clocks();
    install::log_boot("launched"); // starts the clock for the other marks
    #[cfg(target_os = "vita")]
    preload_ime_module();
    install::log_file(&format!(
        "=== VitaForge {} (built {}) starting ===",
        env!("CARGO_PKG_VERSION"),
        env!("BUILD_STAMP"),
    ));
    #[cfg(target_os = "vita")]
    install::log_file("runtime: native wakeups (no loopback sockets)");
    #[cfg(target_os = "vita")]
    net::init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        // 2 decode permits used both; cache writes, cache clears and other blocking work
        // queued behind icon decodes
        .max_blocking_threads(if cfg!(target_os = "vita") { 3 } else { 4 })
        .thread_stack_size(256 * 1024)
        .on_thread_start(lower_background_priority)
        .build()?;
    let _guard = runtime.enter();
    // Emulators expect their ROM folder to exist before the first launch, not before our first frame.
    runtime.spawn_blocking(|| {
        // Home may show before the installed scan, which used to be what filled this in.
        app::sysinfo::storage_fresh("ux0:");
        for console in &roms::ROM_CONSOLES {
            let _ = std::fs::create_dir_all(roms::storage_dir_for(console.code));
        }
        install::purge_leftovers();
    });
    data::settings::reset_bg_mode_once();
    install::log_file("boot: creating app");
    let app = App::new()?;
    install::log_file("boot: entering shell");
    shell::run(app)
}

#[cfg(test)]
mod tests {
    use super::BELOW_UI_PRIORITY;

    #[test]
    fn background_priority_is_valid_vita_user_priority_below_default() {
        assert!((64..=191).contains(&BELOW_UI_PRIORITY));
        assert!(BELOW_UI_PRIORITY > 160);
    }
}
