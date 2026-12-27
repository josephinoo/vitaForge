use std::sync::{Arc, OnceLock};
use std::time::Duration;
use rustls::DigitallySignedStruct;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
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
        .dns_resolver(Arc::new(dns::Dns))
        .use_preconfigured_tls(tls_config(Arc::new(rustls::time_provider::DefaultTimeProvider)))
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
fn tls_config(clock: Arc<dyn rustls::time_provider::TimeProvider>) -> rustls::ClientConfig {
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
    let provider = Arc::new(provider);
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(roots.into(), provider.clone())
        .build()
        .expect("the bundled root certificates are valid");
    rustls::ClientConfig::builder_with_details(provider, clock)
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(WrongClockVerifier(verifier)))
        .with_no_client_auth()
}

fn build_epoch() -> u64 {
    env!("BUILD_EPOCH").parse().unwrap_or(0)
}
/// The console's date is before this build was made, so it is certainly wrong.
pub fn clock_is_wrong() -> bool {
    UnixTime::now().as_secs() < build_epoch()
}

/// The normal verifier, except on a console whose clock is impossible (before this build): a Vita
/// with a dead clock battery boots in 2015, where every certificate is "not valid yet" and nothing
/// downloads (reports 360, 372). The signature chain and the host name are still checked.
#[derive(Debug)]
struct WrongClockVerifier(Arc<rustls::client::WebPkiServerVerifier>);

impl rustls::client::danger::ServerCertVerifier for WrongClockVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let built = build_epoch();
        if now.as_secs() >= built {
            return self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp, now);
        }
        // Certificates issued after this build move the date forward, once per link of the chain.
        let mut now = UnixTime::since_unix_epoch(Duration::from_secs(built));
        for _ in 0..intermediates.len() + 1 {
            match self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp, now) {
                Err(rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidYetContext {
                    not_before, ..
                })) => now = not_before,
                verdict => return verdict,
            }
        }
        self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[derive(Debug)]
    struct Year2015;
    impl rustls::time_provider::TimeProvider for Year2015 {
        fn current_time(&self) -> Option<UnixTime> {
            Some(UnixTime::since_unix_epoch(Duration::from_secs(1_420_072_009)))
        }
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn a_clock_stuck_in_2015_still_checks_the_chain_and_the_name() {
        let client = reqwest::Client::builder().use_preconfigured_tls(tls_config(Arc::new(Year2015))).build().unwrap();
        for url in ["https://github.com", "https://archive.org", "https://vitaforge.josephinoo.dev"] {
            client.head(url).send().await.unwrap_or_else(|e| panic!("{url}: {e:?}"));
        }
        for url in ["https://wrong.host.badssl.com", "https://self-signed.badssl.com", "https://expired.badssl.com"] {
            let err = client.head(url).send().await.expect_err(url);
            assert!(format!("{err:?}").contains("InvalidCertificate"), "{url}: {err:?}");
        }
    }
}
