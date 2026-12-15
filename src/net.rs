use std::sync::OnceLock;
use std::time::Duration;
mod dns;
#[cfg(test)]
mod runtime_tests;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
pub const USER_AGENT: &str = concat!("VitaForge/", env!("CARGO_PKG_VERSION"));
pub fn client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .redirect(reqwest::redirect::Policy::limited(10))
                .connect_timeout(CONNECT_TIMEOUT)
                .read_timeout(READ_TIMEOUT)
                .pool_max_idle_per_host(8)
                .tcp_keepalive(Duration::from_secs(60))
                .dns_resolver(std::sync::Arc::new(dns::Dns))
                .use_preconfigured_tls(tls_config())
                .build()
                .expect("failed to build the shared http client")
        })
        .clone()
}

/// Brings SceNet up once, on the main thread, before any worker can race it: newlib's lazy
/// _vita_net_init marks itself done before sceNetInit returns, so a second thread opening a
/// socket meanwhile ran on an uninitialised stack.
#[cfg(target_os = "vita")]
pub fn init() {
    unsafe extern "C" {
        fn _vita_net_init() -> i32;
    }
    let r = unsafe { _vita_net_init() };
    if r < 0 {
        crate::install::log_file(&format!("net init failed: 0x{:08x}", r as u32));
    }
}

/// Receive buffer of the app's TCP sockets. Sized to cover rate x RTT of a far server
/// (~4 MB/s x 60 ms is 250 KB). Unmeasured on the Vita yet: compare `perf/download` with
/// and without NO_RCVBUF_FLAG before keeping it.
#[cfg(target_os = "vita")]
const APP_RCVBUF: i32 = 256 * 1024;
/// On-device A/B switch: when this file exists sockets keep the system default buffer.
#[cfg(target_os = "vita")]
const NO_RCVBUF_FLAG: &str = "ux0:data/vitaforge/no_rcvbuf";

/// reqwest can't set SO_RCVBUF, so `socket` is wrapped at link time (build.rs:
/// --wrap=socket) and every TCP socket gets APP_RCVBUF before it connects.
/// The first one logs the system default for comparison.
#[cfg(target_os = "vita")]
#[unsafe(no_mangle)]
extern "C" fn __wrap_socket(domain: i32, ty: i32, protocol: i32) -> i32 {
    // newlib's values, the BSD ones
    const SOL_SOCKET: i32 = 0xffff;
    const SO_RCVBUF: i32 = 0x1002;
    const SOCK_STREAM: i32 = 1;
    unsafe extern "C" {
        fn __real_socket(domain: i32, ty: i32, protocol: i32) -> i32;
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: u32) -> i32;
        fn getsockopt(fd: i32, level: i32, name: i32, value: *mut core::ffi::c_void, len: *mut u32) -> i32;
    }
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static LOGGED: std::sync::Once = std::sync::Once::new();
    let fd = unsafe { __real_socket(domain, ty, protocol) };
    if fd < 0 || ty & 0xf != SOCK_STREAM {
        return fd;
    }
    let enabled = *ENABLED.get_or_init(|| !std::path::Path::new(NO_RCVBUF_FLAG).exists());
    LOGGED.call_once(|| {
        let (mut default, mut len) = (0i32, 4u32);
        let rc = unsafe { getsockopt(fd, SOL_SOCKET, SO_RCVBUF, (&raw mut default).cast(), &mut len) };
        let what = if enabled { format!("setting {APP_RCVBUF}") } else { "kept (no_rcvbuf)".to_owned() };
        crate::install::log_file(&format!("net: SO_RCVBUF default {default} (rc {rc}), {what}"));
    });
    if enabled {
        let size = APP_RCVBUF;
        let rc = unsafe { setsockopt(fd, SOL_SOCKET, SO_RCVBUF, (&raw const size).cast(), 4) };
        if rc < 0 {
            static FAILED: std::sync::Once = std::sync::Once::new();
            FAILED.call_once(|| crate::install::log_file(&format!("net: setting SO_RCVBUF failed ({rc})")));
        }
    }
    fd
}

/// False only when the console says the link is down; any query failure counts as online.
#[cfg(target_os = "vita")]
pub fn is_online() -> bool {
    use vitasdk_sys::*;
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| unsafe {
        // Both report "already done" when someone else initialised them, which is fine.
        let _ = sceSysmoduleLoadModule(SCE_SYSMODULE_NET);
        let _ = sceNetCtlInit();
    });
    let mut state = 0;
    unsafe { sceNetCtlInetGetState(&mut state) < 0 || state == SCE_NETCTL_STATE_CONNECTED as i32 }
}
#[cfg(not(target_os = "vita"))]
pub fn is_online() -> bool {
    true
}

/// The Vita's Cortex-A9 has no AES instructions, so software ChaCha20 is
/// several times faster than AES-GCM; offer it first (archive.org honours it).
fn tls_config() -> rustls::ClientConfig {
    use rustls::CipherSuite::*;
    let mut provider = rustls::crypto::ring::default_provider();
    provider.cipher_suites.sort_by_key(|s| {
        !matches!(
            s.suite(),
            TLS13_CHACHA20_POLY1305_SHA256
                | TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256
                | TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256
        )
    });
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    rustls::ClientConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}
