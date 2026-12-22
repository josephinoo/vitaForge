use std::sync::OnceLock;
use std::time::Duration;
mod dns;
#[cfg(test)]
mod runtime_tests;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
pub const USER_AGENT: &str = concat!("VitaForge/", env!("CARGO_PKG_VERSION"));
fn build_client() -> reqwest::Client {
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
}

/// Separate pools for the main multi-thread runtime and bg_engine's parked current_thread
/// runtime: idle hyper connections from a parked reactor hang when reused by the other.
pub fn client() -> reqwest::Client {
    static MAIN_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    static BG_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    let is_bg = matches!(
        tokio::runtime::Handle::try_current().map(|h| h.runtime_flavor()),
        Ok(tokio::runtime::RuntimeFlavor::CurrentThread)
    );
    if is_bg {
        BG_CLIENT.get_or_init(build_client).clone()
    } else {
        MAIN_CLIENT.get_or_init(build_client).clone()
    }
}

/// Brings SceNet up once, on the main thread, before any worker can race it: newlib's lazy
/// _vita_net_init marks itself done before sceNetInit returns, so a second thread opening a
/// socket meanwhile ran on an uninitialised stack.
#[cfg(target_os = "vita")]
pub fn init() {
    unsafe extern "C" {
        fn _vita_net_init() -> i32;
    }
    // SAFETY: newlib's own initialiser, declared with its real signature; takes no pointers.
    let r = unsafe { _vita_net_init() };
    if r < 0 {
        crate::install::log_file(&format!("net init failed: 0x{:08x}", r as u32));
    }
}

/// False only when the console says the link is down; any query failure counts as online.
#[cfg(target_os = "vita")]
pub fn is_online() -> bool {
    use vitasdk_sys::*;
    static INIT: std::sync::Once = std::sync::Once::new();
    // SAFETY: plain system call, takes no pointers.
    INIT.call_once(|| unsafe {
        // Both report "already done" when someone else initialised them, which is fine.
        let _ = sceSysmoduleLoadModule(SCE_SYSMODULE_NET);
        let _ = sceNetCtlInit();
    });
    let mut state = 0;
    // SAFETY: `state` is a live i32 the call only writes to.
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
