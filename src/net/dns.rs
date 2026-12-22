//! DNS for reqwest. On the Vita, newlib's getaddrinfo goes through gethostbyname, which writes
//! every answer into one static buffer (threads overwrite each other's address) and calls
//! sceNetResolverStartNtoa with no deadline: a lost reply held the lookup until reqwest's 15 s
//! connect timeout, three times per download, then "couldn't reach the download server"
//! (2026-12-11/12, only for host names; the IP fallback server kept working).
//! Here every lookup has its own buffer and resolver, gives up after DEADLINE, and the last good
//! address of a host is reused when the DNS server doesn't answer.
use std::collections::HashMap;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(5);
const ATTEMPTS: usize = 2;
const TTL: Duration = Duration::from_secs(600);

type Cache = Mutex<HashMap<String, (Ipv4Addr, Instant)>>;
type InFlight = Mutex<HashMap<String, tokio::sync::watch::Receiver<Option<Result<Ipv4Addr, String>>>>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn inflight() -> &'static InFlight {
    static INFLIGHT: OnceLock<InFlight> = OnceLock::new();
    INFLIGHT.get_or_init(Default::default)
}

/// The lookup others wait on. Dropping it, finished or cancelled, frees the host for the next one;
/// the entry goes before `tx` does, so a woken waiter never finds it again.
struct Leader<'a> {
    inflight: &'a InFlight,
    host: &'a str,
    tx: tokio::sync::watch::Sender<Option<Result<Ipv4Addr, String>>>,
}
impl Drop for Leader<'_> {
    fn drop(&mut self) {
        self.inflight.lock().unwrap_or_else(|e| e.into_inner()).remove(self.host);
    }
}

/// Fresh cache hit, else singleflight lookup (up to ATTEMPTS), else stale address, else error.
async fn resolve_with<F, Fut>(cache: &Cache, inflight: &InFlight, host: &str, lookup: F) -> Result<Ipv4Addr, String>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Ipv4Addr, String>>,
{
    let known = cache.lock().unwrap_or_else(|e| e.into_inner()).get(host).copied();
    if let Some((ip, at)) = known
        && at.elapsed() < TTL
    {
        return Ok(ip);
    }
    // Join the lookup already running for this host, or lead one. A leader that is cancelled wakes
    // its waiters with no answer, and one of them leads next.
    let leader = loop {
        let mut rx = {
            let mut map = inflight.lock().unwrap_or_else(|e| e.into_inner());
            match map.get(host) {
                Some(rx) => rx.clone(),
                None => {
                    let (tx, rx) = tokio::sync::watch::channel(None);
                    map.insert(host.to_owned(), rx);
                    break Leader { inflight, host, tx };
                }
            }
        };
        if let Ok(answer) = rx.wait_for(Option::is_some).await
            && let Some(result) = answer.clone()
        {
            return result;
        }
    };
    let started = Instant::now();
    let mut why = String::new();
    let mut outcome = None;
    for _ in 0..ATTEMPTS {
        match lookup(host.to_owned()).await {
            Ok(ip) => {
                cache.lock().unwrap_or_else(|e| e.into_inner()).insert(host.to_owned(), (ip, Instant::now()));
                outcome = Some(Ok(ip));
                break;
            }
            Err(e) => why = e,
        }
    }
    let final_res = outcome.unwrap_or_else(|| {
        let stale = if known.is_some() { ", using the last address" } else { "" };
        crate::install::log_file(&format!("dns: {host} failed after {:.1}s ({why}){stale}", started.elapsed().as_secs_f32()));
        known.map(|(ip, _)| ip).ok_or_else(|| format!("dns lookup for {host} failed: {why}"))
    });
    let _ = leader.tx.send(Some(final_res.clone()));
    final_res
}

pub struct Dns;

impl reqwest::dns::Resolve for Dns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let ip = resolve_with(cache(), inflight(), &host, lookup).await?;
            let addrs: reqwest::dns::Addrs = Box::new(std::iter::once(SocketAddr::from((ip, 0))));
            Ok(addrs)
        })
    }
}

/// One lookup on its own thread (never a tokio blocking slot), aborted at DEADLINE.
#[cfg(target_os = "vita")]
async fn lookup(host: String) -> Result<Ipv4Addr, String> {
    use std::sync::Arc;
    use vitasdk_sys::*;
    // (live resolver id, aborted): holding the lock prevents aborting a destroyed id.
    let state = Arc::new(Mutex::new((None::<i32>, false)));
    let name = std::ffi::CString::new(host).map_err(|_| "bad host name".to_owned())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let cell = state.clone();
    std::thread::Builder::new()
        .name("dns".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            // SAFETY: `name` and `addr` outlive the blocking lookup, and `id` is taken out of the shared state (under its lock) before it is
            // destroyed, so the timeout can't abort a dead resolver.
            let result = unsafe {
                let id = sceNetResolverCreate(c"vitaforge_dns".as_ptr(), std::ptr::null_mut(), 0);
                if id < 0 {
                    Err(format!("create 0x{:08x}", id as u32))
                } else {
                    let aborted = {
                        let mut st = cell.lock().unwrap_or_else(|e| e.into_inner());
                        if st.1 {
                            true
                        } else {
                            st.0 = Some(id);
                            false
                        }
                    };
                    if aborted {
                        sceNetResolverDestroy(id);
                        Err("aborted".to_owned())
                    } else {
                        let mut addr = SceNetInAddr { s_addr: 0 };
                        let r = sceNetResolverStartNtoa(id, name.as_ptr(), &mut addr, 0, 0, 0);
                        {
                            let mut st = cell.lock().unwrap_or_else(|e| e.into_inner());
                            st.0 = None;
                        }
                        sceNetResolverDestroy(id);
                        if r < 0 {
                            Err(format!("0x{:08x}", r as u32))
                        } else {
                            Ok(Ipv4Addr::from(u32::from_be(addr.s_addr)))
                        }
                    }
                }
            };
            let _ = tx.send(result);
        })
        .map_err(|e| format!("thread: {e}"))?;
    match tokio::time::timeout(DEADLINE, rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("lookup thread died".to_owned()),
        Err(_) => {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.1 = true;
            if let Some(id) = st.0 {
                // SAFETY: `id` is still in the state, whose lock is held here, so its thread hasn't destroyed it.
                unsafe { sceNetResolverAbort(id, 0) };
            }
            Err(format!("no answer in {}s", DEADLINE.as_secs()))
        }
    }
}

#[cfg(not(target_os = "vita"))]
async fn lookup(host: String) -> Result<Ipv4Addr, String> {
    tokio::net::lookup_host((host.as_str(), 0))
        .await
        .map_err(|e| e.to_string())?
        .find_map(|a| match a.ip() {
            std::net::IpAddr::V4(ip) => Some(ip),
            _ => None,
        })
        .ok_or_else(|| "no IPv4 address".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn caches_retries_and_falls_back_to_the_last_address() {
        let cache = Cache::default();
        let inflight = InFlight::default();
        let ip = Ipv4Addr::new(1, 2, 3, 4);
        let calls = AtomicUsize::new(0);
        let ok = |_: String| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move { Ok(ip) }
        };
        assert_eq!(resolve_with(&cache, &inflight, "h", ok).await, Ok(ip));
        assert_eq!(resolve_with(&cache, &inflight, "h", ok).await, Ok(ip)); // fresh: no second lookup
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let fail = |_: String| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err::<Ipv4Addr, _>("timeout".to_owned()) }
        };
        cache.lock().unwrap().get_mut("h").unwrap().1 = Instant::now() - TTL;
        assert_eq!(resolve_with(&cache, &inflight, "h", fail).await, Ok(ip)); // stale beats nothing
        assert_eq!(calls.load(Ordering::SeqCst), 1 + ATTEMPTS);
        assert!(resolve_with(&cache, &inflight, "other", fail).await.is_err());
    }

    #[tokio::test]
    async fn concurrent_lookups_for_same_host_share_one_resolve() {
        let cache = Cache::default();
        let inflight = InFlight::default();
        let ip = Ipv4Addr::new(5, 6, 7, 8);
        let calls = AtomicUsize::new(0);
        let slow = |_: String| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(ip)
            }
        };
        let (a, b, c) = tokio::join!(
            resolve_with(&cache, &inflight, "same.example", slow),
            resolve_with(&cache, &inflight, "same.example", slow),
            resolve_with(&cache, &inflight, "same.example", slow),
        );
        assert_eq!((a, b, c), (Ok(ip), Ok(ip), Ok(ip)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_cancelled_lookup_hands_over_to_its_waiters() {
        let cache = Cache::default();
        let inflight = InFlight::default();
        let ip = Ipv4Addr::new(9, 9, 9, 9);
        let stuck = |_: String| std::future::pending::<Result<Ipv4Addr, String>>();
        let ok = |_: String| async move { Ok(ip) };
        let (cancelled, waiter) = tokio::join!(
            tokio::time::timeout(Duration::from_millis(20), resolve_with(&cache, &inflight, "h", stuck)),
            tokio::time::timeout(Duration::from_secs(2), resolve_with(&cache, &inflight, "h", ok)),
        );
        assert!(cancelled.is_err());
        assert_eq!(waiter.expect("the waiter takes over"), Ok(ip));
        assert!(inflight.lock().unwrap().is_empty());
    }
}
