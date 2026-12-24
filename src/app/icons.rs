use crate::app::disk_lru::{self, DiskLru};
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

const CACHE_DIR: &str = "ux0:data/vitaforge/cache";
const MAX_CONCURRENT_FETCHES: usize = 6;
const MAX_CONCURRENT_DECODES: usize = 2;
const LIVE_RESERVED_SLOTS: usize = 2;
const MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);
pub const MAX_ICON_SIDE: u32 = 256;
pub const MAX_SCREENSHOT_SIDE: u32 = 480;
pub const HERO_SIDE: u32 = 320;
#[cfg(target_os = "vita")]
const MAX_RESIDENT_BYTES: usize = 14 * 1024 * 1024;
#[cfg(not(target_os = "vita"))]
const MAX_RESIDENT_BYTES: usize = 24 * 1024 * 1024;
const MAX_RESIDENT_READY: usize = 96;
const RECENT_USE_TICKS: u64 = 128;
const MAX_META_ENTRIES: usize = 2048;
// The painter caps its pending queue at MAX_PENDING_UPLOADS (16) and drops the oldest past
// that: a gate above it never fired, so icons were decoded, dropped, and decoded again.
const MAX_GPU_BACKLOG_FOR_SPAWN: usize = 8;
/// Hand finished icons to the GPU only while its queue is short (~1 icon fits per frame).
const MAX_GPU_BACKLOG_FOR_PUBLISH: usize = 3;
const RETRY_AFTER: Duration = Duration::from_secs(5);
const EXHAUSTED_RETRY_AFTER: Duration = Duration::from_secs(300);
const MAX_ATTEMPTS: u32 = 3;
const MAX_THROTTLE_ATTEMPTS: u32 = 80;
const REQUEST_SPACING: Duration = Duration::from_millis(15);
const MAX_QUEUE_AHEAD: Duration = Duration::from_millis(3000);
const DEFAULT_THROTTLE: Duration = Duration::from_secs(2);
const RETRY_DEFERRED: Duration = Duration::from_millis(80);
const BACKGROUND_PACING: Duration = Duration::from_millis(15);
const LIVE_PRIORITY_WINDOW: Duration = Duration::from_millis(100);
const SCROLL_SETTLE_DELAY: Duration = Duration::from_millis(150);
#[cfg(target_os = "vita")]
const READY_RESULTS_PER_FRAME: usize = 1;
#[cfg(not(target_os = "vita"))]
const READY_RESULTS_PER_FRAME: usize = 4;
#[cfg(target_os = "vita")]
const MAX_COMPLETED_RESULTS: usize = 4;
#[cfg(not(target_os = "vita"))]
const MAX_COMPLETED_RESULTS: usize = 12;
/// "<side> <url>" per line. A cut write only costs that launch its preload.
const HOME_ART_FILE: &str = "ux0:data/vitaforge/home_art.txt";
/// Most images preloaded from it, whatever the file says.
const MAX_HOME_ART: usize = 16;
fn parse_home_art(text: &str) -> impl Iterator<Item = (u32, &str)> {
    text.lines()
        .filter_map(|line| line.split_once(' '))
        .filter_map(|(side, url)| Some((side.parse().ok().filter(|s| matches!(*s, MAX_ICON_SIDE | HERO_SIDE))?, url)))
        .take(MAX_HOME_ART)
}
enum IconState {
    Loading,
    Ready { texture: egui::TextureHandle, last_used: u64, byte_size: usize },
    Failed { at: Instant, attempts: u32 },
    Throttled { until: Instant, attempts: u32 },
}
impl IconState {
    fn retriable(&self) -> bool {
        match self {
            IconState::Failed { attempts: GONE, .. } => false,
            IconState::Failed { at, attempts } => {
                let cooldown =
                    if *attempts >= MAX_ATTEMPTS { EXHAUSTED_RETRY_AFTER } else { RETRY_AFTER };
                at.elapsed() >= cooldown
            }
            IconState::Throttled { attempts, .. } => *attempts < MAX_THROTTLE_ATTEMPTS,
            _ => false,
        }
    }
}
type Bucket = HashMap<String, IconState>;
struct CompletedIcon {
    generation: usize,
    result: CompletedResult,
}
enum CompletedResult {
    Ready { url: String, max_side: u32, image: egui::ColorImage },
    Deferred { url: String, max_side: u32, retry_in: Duration, attempts: u32 },
    RateLimited { url: String, max_side: u32, after: Duration, attempts: u32 },
    Failed { url: String, max_side: u32, attempts: u32 },
}
fn texture_name(url: &str, max_side: u32) -> String {
    format!("{url}@{max_side}")
}
#[derive(Clone)]
pub struct IconCache {
    entries: Arc<Mutex<HashMap<u32, Bucket>>>,
    disk_index: Arc<Mutex<DiskLru>>,
    fetch_limit: Arc<Semaphore>,
    decode_limit: Arc<Semaphore>,
    clock: Arc<Mutex<u64>>,
    gate: Arc<Mutex<Instant>>,
    precache_gate: Arc<Mutex<Instant>>,
    rate_limited_until: Arc<Mutex<Option<Instant>>>,
    last_live_request: Arc<Mutex<Instant>>,
    ready_count: Arc<AtomicUsize>,
    resident_bytes: Arc<AtomicUsize>,
    in_flight: Arc<AtomicUsize>,
    disk_in_flight: Arc<AtomicUsize>,
    gpu_backlog: Arc<AtomicUsize>,
    completed: Arc<Mutex<VecDeque<CompletedIcon>>>,
    scrolling_until: Arc<Mutex<Instant>>,
    generation: Arc<AtomicUsize>,
    /// Wall clock of the last frame: a gap means the app was suspended (PS button).
    last_frame: Arc<Mutex<std::time::SystemTime>>,
}
impl IconCache {
    pub fn new() -> Self {
        let far_past = Instant::now() - LIVE_PRIORITY_WINDOW - Duration::from_secs(1);
        let mut lru = DiskLru::new(CACHE_DIR, disk_lru::MAX_BYTES);
        // One small file read, before the first frame: without it every visible icon went to
        // the network (and overwrote its cached file) until the directory walk below finished.
        lru.load(disk_lru::read_index(std::path::Path::new(CACHE_DIR))).run();
        let disk_index = Arc::new(Mutex::new(lru));
        let scan_into = disk_index.clone();
        std::thread::spawn(move || {
            crate::lower_background_priority();
            let found = disk_lru::scan(std::path::Path::new(CACHE_DIR));
            let pending = lock(&scan_into).load(found);
            pending.run();
        });
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            disk_index,
            fetch_limit: Arc::new(Semaphore::new(MAX_CONCURRENT_FETCHES)),
            decode_limit: Arc::new(Semaphore::new(MAX_CONCURRENT_DECODES)),
            clock: Arc::new(Mutex::new(0)),
            gate: Arc::new(Mutex::new(Instant::now())),
            precache_gate: Arc::new(Mutex::new(Instant::now())),
            rate_limited_until: Arc::new(Mutex::new(None)),
            last_live_request: Arc::new(Mutex::new(far_past)),
            ready_count: Arc::new(AtomicUsize::new(0)),
            resident_bytes: Arc::new(AtomicUsize::new(0)),
            in_flight: Arc::new(AtomicUsize::new(0)),
            disk_in_flight: Arc::new(AtomicUsize::new(0)),
            gpu_backlog: Arc::new(AtomicUsize::new(0)),
            completed: Arc::new(Mutex::new(VecDeque::new())),
            scrolling_until: Arc::new(Mutex::new(Instant::now())),
            generation: Arc::new(AtomicUsize::new(0)),
            last_frame: Arc::new(Mutex::new(std::time::SystemTime::now())),
        }
    }
    fn disk_has(&self, digest: &str) -> bool {
        self.disk_index
            .lock()
            .map(|g| g.contains(digest))
            .unwrap_or(false)
    }
    /// Call off the render thread: it may delete old files.
    fn disk_remember(&self, digest: String, size: u64) {
        let pending = lock(&self.disk_index).insert(digest, size);
        pending.run();
    }
    pub fn clear_disk_index(&self) {
        lock(&self.disk_index).clear();
    }
    pub fn set_gpu_backlog(&self, n: usize) {
        self.gpu_backlog.store(n, Ordering::Relaxed);
    }
    pub fn note_scrolling(&self) {
        *lock(&self.scrolling_until) = Instant::now() + SCROLL_SETTLE_DELAY;
    }
    pub fn is_scrolling(&self) -> bool {
        *lock(&self.scrolling_until) > Instant::now()
    }
    pub fn publish_completed(&self, ctx: &egui::Context) {
        self.forgive_after_suspend();
        if self.is_scrolling() || self.gpu_backlog.load(Ordering::Relaxed) >= MAX_GPU_BACKLOG_FOR_PUBLISH {
            if !lock(&self.completed).is_empty() {
                ctx.request_repaint_after(SCROLL_SETTLE_DELAY);
            }
            return; // results wait in `completed` until scrolling settles / GPU queue drains
        }
        let mut ready = Vec::with_capacity(READY_RESULTS_PER_FRAME);
        {
            let mut completed = lock(&self.completed);
            for _ in 0..READY_RESULTS_PER_FRAME {
                let Some(result) = completed.pop_front() else { break };
                ready.push(result);
            }
        }
        for CompletedIcon { generation, result } in ready {
            if generation != self.generation.load(Ordering::Relaxed) {
                continue;
            }
            let stamp = self.tick();
            let (url, max_side, state) = match result {
                CompletedResult::Ready { url, max_side, image } => {
                    let [w, h] = image.size;
                    let byte_size = gpu_slot_bytes(w, h);
                    static FIRST: std::sync::Once = std::sync::Once::new();
                    FIRST.call_once(|| crate::install::log_boot("first image on the GPU queue"));
                    let texture = ctx.load_texture(texture_name(&url, max_side), image, egui::TextureOptions::LINEAR);
                    (url, max_side, IconState::Ready { texture, last_used: stamp, byte_size })
                }
                CompletedResult::Deferred { url, max_side, retry_in, attempts } => {
                    (url, max_side, IconState::Throttled { until: Instant::now() + retry_in.max(RETRY_DEFERRED), attempts })
                }
                CompletedResult::RateLimited { url, max_side, after, attempts } => {
                    (url, max_side, IconState::Throttled { until: Instant::now() + after, attempts })
                }
                CompletedResult::Failed { url, max_side, attempts } => {
                    if attempts >= MAX_ATTEMPTS {
                        eprintln!("giving up on {url} after {attempts} attempts");
                    }
                    (url, max_side, IconState::Failed { at: Instant::now(), attempts })
                }
            };
            let added_bytes = match &state {
                IconState::Ready { byte_size, .. } => Some(*byte_size),
                _ => None,
            };
            let mut entries = lock(&self.entries);
            entries.entry(max_side).or_default().insert(url, state);
            if let Some(byte_size) = added_bytes {
                self.ready_count.fetch_add(1, Ordering::Relaxed);
                self.resident_bytes.fetch_add(byte_size, Ordering::Relaxed);
            }
            prune_meta(&mut entries);
            let protect = stamp.saturating_sub(RECENT_USE_TICKS);
            evict_stale(&mut entries, ctx, protect, &self.ready_count, &self.resident_bytes);
        }
        if !lock(&self.completed).is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
    /// Suspend kills the sockets: fetches in flight then fail at once and three failures parked
    /// each icon for 5 minutes, so icons stayed blank until the app was restarted. Wall clock,
    /// not Instant: process time may stop while suspended.
    fn forgive_after_suspend(&self) {
        let now = std::time::SystemTime::now();
        let gap = {
            let mut last = lock(&self.last_frame);
            let gap = now.duration_since(*last).unwrap_or_default();
            *last = now;
            gap
        };
        if gap < SUSPEND_GAP {
            return;
        }
        *lock(&self.rate_limited_until) = None;
        forgive(&mut lock(&self.entries));
    }
    fn tick(&self) -> u64 {
        let mut clock = lock(&self.clock);
        *clock += 1;
        *clock
    }
    pub fn rate_limited_for(&self) -> Option<Duration> {
        let mut guard = lock(&self.rate_limited_until);
        let left = (*guard)?.saturating_duration_since(Instant::now());
        if left.is_zero() {
            *guard = None;
            return None;
        }
        Some(left)
    }
    fn note_rate_limit(&self, after: Duration) {
        let until = Instant::now() + after.min(MAX_BACKOFF);
        let mut guard = lock(&self.rate_limited_until);
        if guard.is_none_or(|previous| previous < until) {
            *guard = Some(until);
        }
    }
    fn try_reserve_slot(&self) -> Result<Duration, Duration> {
        if let Some(left) = self.rate_limited_for() {
            return Err(left);
        }
        *lock(&self.last_live_request) = Instant::now();
        let mut gate = lock(&self.gate);
        let now = Instant::now();
        let start = (*gate).max(now);
        let wait = start - now;
        if wait > MAX_QUEUE_AHEAD {
            return Err(wait);
        }
        *gate = start + REQUEST_SPACING;
        Ok(wait)
    }
    fn back_off(&self, after: Duration) {
        self.note_rate_limit(after);
        let mut gate = lock(&self.gate);
        *gate = (*gate).max(Instant::now() + after.min(MAX_BACKOFF));
    }
    fn try_reserve_precache_slot(&self) -> Result<Duration, Duration> {
        if let Some(left) = self.rate_limited_for() {
            return Err(left);
        }
        if lock(&self.last_live_request).elapsed() < LIVE_PRIORITY_WINDOW {
            return Err(LIVE_PRIORITY_WINDOW);
        }
        let mut gate = lock(&self.precache_gate);
        let now = Instant::now();
        let start = (*gate).max(now);
        let wait = start - now;
        if wait > MAX_QUEUE_AHEAD {
            return Err(wait);
        }
        *gate = start + BACKGROUND_PACING;
        Ok(wait)
    }
    pub fn is_loading(&self, url: &str, max_side: u32) -> bool {
        let entries = lock(&self.entries);
        match entries.get(&max_side).and_then(|bucket| bucket.get(url)) {
            Some(IconState::Loading) => true,
            Some(IconState::Throttled { until, attempts }) => {
                *attempts < MAX_THROTTLE_ATTEMPTS && Instant::now() >= *until
            }
            Some(state) => state.retriable(),
            None => false,
        }
    }
    pub fn repaint_delay(&self, url: &str, max_side: u32) -> Option<Duration> {
        let entries = lock(&self.entries);
        match entries.get(&max_side).and_then(|bucket| bucket.get(url)) {
            // The load task asks for a frame itself when it lands (see get_sized).
            Some(IconState::Loading) => None,
            Some(IconState::Throttled { until, .. }) => {
                Some(until.saturating_duration_since(Instant::now()))
            }
            Some(state) if state.retriable() => Some(Duration::ZERO),
            _ => None,
        }
    }

    pub fn get(&self, ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
        self.get_sized(ctx, url, MAX_ICON_SIDE)
    }
    pub fn get_hero(&self, ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
        self.get_sized(ctx, url, HERO_SIDE)
    }
    pub fn get_sized(&self, ctx: &egui::Context, url: &str, max_side: u32) -> Option<egui::TextureHandle> {
        let mut entries = lock(&self.entries);
        let now = {
            let mut clock = lock(&self.clock);
            *clock += 1;
            *clock
        };
        // The same art is asked for at several sizes (tile, hero, frost, glow): while one size
        // is loading, the others wait for it to land in the disk cache instead of each
        // downloading the same file again.
        let other_size_loading = entries
            .iter()
            .any(|(side, b)| *side != max_side && matches!(b.get(url), Some(IconState::Loading)));
        let bucket = entries.entry(max_side).or_default();
        let mut attempts = 0;
        let mut skip_disk = false;
        if let Some(state) = bucket.get_mut(url) {
            match state {
                IconState::Ready { texture, last_used, .. } => {
                    *last_used = now;
                    return Some(texture.clone());
                }
                IconState::Loading => return None,
                IconState::Failed { at, attempts: tries } => {
                    if *tries == GONE {
                        return None;
                    }
                    let exhausted = *tries >= MAX_ATTEMPTS;
                    let cooldown = if exhausted { EXHAUSTED_RETRY_AFTER } else { RETRY_AFTER };
                    if at.elapsed() < cooldown {
                        return None;
                    }
                    attempts = if exhausted { 0 } else { *tries };
                }
                IconState::Throttled { until, attempts: tries } => {
                    if *tries >= MAX_THROTTLE_ATTEMPTS || Instant::now() < *until {
                        return None;
                    }
                    attempts = *tries;
                    skip_disk = true;
                }
            }
        }
        let from_disk = !skip_disk && cache_digest(url).is_some_and(|d| self.disk_has(&d));
        if !from_disk && other_size_loading {
            return None;
        }
        let busy = if from_disk {
            self.disk_in_flight.load(Ordering::Relaxed) >= MAX_CONCURRENT_DECODES * 2
        } else {
            self.in_flight.load(Ordering::Relaxed) >= MAX_CONCURRENT_FETCHES
        };
        if self.gpu_backlog.load(Ordering::Relaxed) >= MAX_GPU_BACKLOG_FOR_SPAWN
            || busy
            || lock(&self.completed).len() >= MAX_COMPLETED_RESULTS
        {
            return None;
        }
        bucket.insert(url.to_owned(), IconState::Loading);
        drop(entries);
        self.spawn_load(ctx, url, max_side, attempts, from_disk, skip_disk);
        None
    }

    /// Loads an image already marked `Loading`; the result waits in `completed`.
    fn spawn_load(&self, ctx: &egui::Context, url: &str, max_side: u32, attempts: u32, from_disk: bool, skip_disk: bool) {
        if from_disk {
            self.disk_in_flight.fetch_add(1, Ordering::Relaxed);
        } else {
            self.in_flight.fetch_add(1, Ordering::Relaxed);
        }
        let cache = self.clone();
        let ctx = ctx.clone();
        let url = url.to_owned();
        let generation = self.generation.load(Ordering::Relaxed);
        tokio::spawn(async move {
            let outcome = load_icon(&url, max_side, &cache, skip_disk).await;
            let completed = match outcome {
                LoadOutcome::Ready(image) => CompletedResult::Ready { url, max_side, image },
                LoadOutcome::Deferred { retry_in } => CompletedResult::Deferred { url, max_side, retry_in, attempts: attempts + 1 },
                LoadOutcome::RateLimited { after } => CompletedResult::RateLimited { url, max_side, after, attempts: attempts + 1 },
                LoadOutcome::Failed { gone } => {
                    CompletedResult::Failed { url, max_side, attempts: if gone { GONE } else { attempts + 1 } }
                }
            };
            lock(&cache.completed).push_back(CompletedIcon { generation, result: completed });
            if from_disk {
                cache.disk_in_flight.fetch_sub(1, Ordering::Relaxed);
            } else {
                cache.in_flight.fetch_sub(1, Ordering::Relaxed);
            }
            ctx.request_repaint_after(Duration::from_millis(16));
        });
    }

    /// Decodes last session's Home art while vitaGL starts, before there is a catalog or a frame.
    /// Only what is on the card: the network is left to the catalog.
    pub fn preload_home(&self, ctx: &egui::Context) {
        let (cache, ctx) = (self.clone(), ctx.clone());
        tokio::task::spawn_blocking(move || {
            let saved = std::fs::read_to_string(HOME_ART_FILE).unwrap_or_default();
            for (side, url) in parse_home_art(&saved) {
                if !cache_digest(url).is_some_and(|d| cache.disk_has(&d)) {
                    continue;
                }
                {
                    let mut entries = lock(&cache.entries);
                    let bucket = entries.entry(side).or_default();
                    if bucket.contains_key(url) {
                        continue;
                    }
                    bucket.insert(url.to_owned(), IconState::Loading);
                }
                cache.spawn_load(&ctx, url, side, 0, true, false);
            }
        });
    }
    /// Saves what Home shows first, for `preload_home` on the next launch.
    pub fn remember_home(&self, art: Vec<(u32, String)>) {
        let text: String = art.iter().map(|(side, url)| format!("{side} {url}\n")).collect();
        tokio::task::spawn_blocking(move || {
            if std::fs::read_to_string(HOME_ART_FILE).ok().as_deref() != Some(text.as_str()) {
                let _ = std::fs::write(HOME_ART_FILE, text);
            }
        });
    }

    /// Whether `prefetch_urls` would do anything now; lets callers skip building the URL list
    /// (a String per tile, every frame) while scrolling or while the GPU queue is full.
    pub fn can_prefetch(&self) -> bool {
        !self.is_scrolling() && self.gpu_backlog.load(Ordering::Relaxed) < MAX_GPU_BACKLOG_FOR_SPAWN
    }
    pub fn prefetch_urls(&self, ctx: &egui::Context, urls: Vec<String>) {
        if !self.can_prefetch() {
            return;
        }
        let mut net_budget = MAX_CONCURRENT_FETCHES
            .saturating_sub(LIVE_RESERVED_SLOTS)
            .saturating_sub(self.in_flight.load(Ordering::Relaxed))
            .min(4);
        let mut disk_budget = (MAX_CONCURRENT_DECODES * 2)
            .saturating_sub(self.disk_in_flight.load(Ordering::Relaxed));
        if net_budget == 0 && disk_budget == 0 {
            return;
        }
        for url in urls {
            if net_budget == 0 && disk_budget == 0 {
                break;
            }
            {
                let entries = lock(&self.entries);
                if entries
                    .get(&MAX_ICON_SIDE)
                    .is_some_and(|bucket| bucket.contains_key(&url))
                {
                    continue;
                }
            }
            let on_disk = cache_digest(&url).is_some_and(|d| self.disk_has(&d));
            if on_disk && disk_budget == 0 {
                continue;
            }
            if !on_disk && net_budget == 0 {
                continue;
            }
            let before_net = self.in_flight.load(Ordering::Relaxed);
            let before_disk = self.disk_in_flight.load(Ordering::Relaxed);
            let _ = self.get_sized(ctx, &url, MAX_ICON_SIDE);
            if self.disk_in_flight.load(Ordering::Relaxed) > before_disk {
                disk_budget = disk_budget.saturating_sub(1);
            } else if self.in_flight.load(Ordering::Relaxed) > before_net {
                net_budget = net_budget.saturating_sub(1);
            } else if self.gpu_backlog.load(Ordering::Relaxed) >= MAX_GPU_BACKLOG_FOR_SPAWN
                || lock(&self.completed).len() >= MAX_COMPLETED_RESULTS
            {
                break;
            }
        }
    }

    pub fn forget_textures(&self, ctx: &egui::Context, ids: &[egui::TextureId]) {
        if ids.is_empty() {
            return;
        }
        let mut entries = lock(&self.entries);
        let stale: Vec<(u32, String, usize)> = entries
            .iter()
            .flat_map(|(&max_side, bucket)| {
                bucket.iter().filter_map(move |(url, state)| match state {
                    IconState::Ready { texture, byte_size, .. } if ids.contains(&texture.id()) => {
                        Some((max_side, url.clone(), *byte_size))
                    }
                    _ => None,
                })
            })
            .collect();
        for (max_side, url, byte_size) in stale {
            if let Some(bucket) = entries.get_mut(&max_side) {
                bucket.remove(&url);
            }
            ctx.forget_image(&texture_name(&url, max_side));
            let mut count = self.ready_count.load(Ordering::Relaxed);
            while count > 0 {
                match self.ready_count.compare_exchange_weak(
                    count,
                    count - 1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => count = actual,
                }
            }
            let mut bytes = self.resident_bytes.load(Ordering::Relaxed);
            while bytes > 0 {
                match self.resident_bytes.compare_exchange_weak(
                    bytes,
                    bytes.saturating_sub(byte_size),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => bytes = actual,
                }
            }
        }
    }

    pub fn clear_resident(&self, ctx: &egui::Context) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        lock(&self.completed).clear();
        let mut entries = lock(&self.entries);
        for (&max_side, bucket) in entries.iter() {
            for (url, state) in bucket.iter() {
                if matches!(state, IconState::Ready { .. }) {
                    ctx.forget_image(&texture_name(url, max_side));
                }
            }
        }
        entries.clear();
        self.ready_count.store(0, Ordering::Relaxed);
        self.resident_bytes.store(0, Ordering::Relaxed);
    }

    pub fn maintain(&self, ctx: &egui::Context) {
        let ready = self.ready_count.load(Ordering::Relaxed);
        let bytes = self.resident_bytes.load(Ordering::Relaxed);
        if ready <= MAX_RESIDENT_READY && bytes <= MAX_RESIDENT_BYTES {
            return;
        }
        let protect = lock(&self.clock).saturating_sub(RECENT_USE_TICKS);
        let mut entries = lock(&self.entries);
        prune_meta(&mut entries);
        evict_stale(&mut entries, ctx, protect, &self.ready_count, &self.resident_bytes);
    }

    pub fn precache_background(&self, urls: Vec<String>) {
        let cache = self.clone();
        tokio::spawn(async move {
            let to_fetch: Vec<String> = urls
                .into_iter()
                .filter(|url| {
                    cache_digest(url)
                        .map(|d| !cache.disk_has(&d))
                        .unwrap_or(true)
                })
                .collect();
            for url in to_fetch {
                if cache.rate_limited_for().is_some() {
                    return;
                }
                if cache.is_loading(&url, MAX_ICON_SIDE) {
                    continue;
                }
                {
                    let entries = lock(&cache.entries);
                    if matches!(
                        entries.get(&MAX_ICON_SIDE).and_then(|bucket| bucket.get(&url)),
                        Some(IconState::Ready { .. })
                    ) {
                        continue;
                    }
                }
                loop {
                    match cache.try_reserve_precache_slot() {
                        Ok(wait) => {
                            if !wait.is_zero() {
                                tokio::time::sleep(wait).await;
                            }
                            break;
                        }
                        Err(retry_in) => tokio::time::sleep(retry_in.max(LIVE_PRIORITY_WINDOW)).await,
                    }
                }
                if let WarmOutcome::Backoff(after) = warm_disk_cache(&url, &cache).await {
                    eprintln!(
                        "precache stopping: server rate limit, {}s to go",
                        after.as_secs()
                    );
                    return;
                }
            }
        });
    }

}
enum WarmOutcome {
    Continue,
    Backoff(Duration),
}

/// Writes aside, then swaps in: a reader (or a second writer of the same art) must never see a
/// half-written file, which fails to decode, gets deleted, and is downloaded again.
fn write_cache_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let tmp = path.with_extension(format!("tmp{}", SEQ.fetch_add(1, Ordering::Relaxed)));
    if std::fs::write(&tmp, bytes).is_err() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&tmp, bytes)?;
    }
    // ux0 won't rename over an existing file
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

async fn warm_disk_cache(url: &str, cache: &IconCache) -> WarmOutcome {
    let Some(digest) = cache_digest(url) else { return WarmOutcome::Continue };
    if cache.disk_has(&digest) {
        return WarmOutcome::Continue;
    }
    let Some(path) = cache_path_for_digest(&digest) else { return WarmOutcome::Continue };
    let bytes = match fetch_bytes(url).await {
        FetchOutcome::Ok(bytes) => bytes,
        FetchOutcome::RateLimited { after } => {
            cache.back_off(after);
            return WarmOutcome::Backoff(after.min(MAX_BACKOFF));
        }
        FetchOutcome::Failed { .. } => return WarmOutcome::Continue,
    };
    let cache = cache.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if write_cache_file(&path, &bytes).is_ok() {
            cache.disk_remember(digest, bytes.len() as u64);
        }
    })
    .await;
    WarmOutcome::Continue
}
fn prune_meta(entries: &mut HashMap<u32, Bucket>) {
    let mut meta: Vec<(u32, String)> = Vec::new();
    for (&max_side, bucket) in entries.iter() {
        for (url, state) in bucket.iter() {
            if let IconState::Throttled { until, attempts } = state
                && (*attempts >= MAX_THROTTLE_ATTEMPTS
                    || Instant::now() > *until + Duration::from_secs(30))
            {
                meta.push((max_side, url.clone()));
            }
        }
    }
    for (max_side, url) in meta {
        if let Some(bucket) = entries.get_mut(&max_side) {
            bucket.remove(&url);
        }
    }
    let mut leftover: Vec<(u32, String, u64)> = Vec::new();
    for (&max_side, bucket) in entries.iter() {
        for (url, state) in bucket.iter() {
            let rank = match state {
                IconState::Ready { .. } | IconState::Loading => continue,
                IconState::Failed { at, .. } => at.elapsed().as_millis() as u64,
                IconState::Throttled { until, .. } => {
                    Instant::now().saturating_duration_since(*until).as_millis() as u64
                }
            };
            leftover.push((max_side, url.clone(), rank));
        }
    }
    if leftover.len() <= MAX_META_ENTRIES {
        return;
    }
    leftover.sort_unstable_by_key(|(_, _, age)| *age);
    for (max_side, url, _) in leftover.into_iter().skip(MAX_META_ENTRIES) {
        if let Some(bucket) = entries.get_mut(&max_side) {
            bucket.remove(&url);
        }
    }
}
fn evict_stale(
    entries: &mut HashMap<u32, Bucket>,
    ctx: &egui::Context,
    protect_after: u64,
    ready_count: &AtomicUsize,
    resident_bytes_atom: &AtomicUsize,
) {
    if ready_count.load(Ordering::Relaxed) <= MAX_RESIDENT_READY
        && resident_bytes_atom.load(Ordering::Relaxed) <= MAX_RESIDENT_BYTES
    {
        return;
    }
    let mut by_age: Vec<(u32, String, u64, usize)> = entries
        .iter()
        .flat_map(|(size, bucket)| {
            bucket.iter().filter_map(move |(url, state)| match state {
                IconState::Ready { last_used, byte_size, .. } => {
                    Some((*size, url.clone(), *last_used, *byte_size))
                }
                _ => None,
            })
        })
        .collect();
    let mut resident_bytes: usize = by_age.iter().map(|(_, _, _, size)| *size).sum();
    let mut ready = by_age.len();
    ready_count.store(ready, Ordering::Relaxed);
    resident_bytes_atom.store(resident_bytes, Ordering::Relaxed);
    if resident_bytes <= MAX_RESIDENT_BYTES && ready <= MAX_RESIDENT_READY {
        return;
    }

    by_age.sort_unstable_by_key(|(_, _, last_used, _)| *last_used);

    let mut to_remove = Vec::new();
    for (max_side, url, last_used, byte_size) in by_age {
        if resident_bytes <= MAX_RESIDENT_BYTES && ready <= MAX_RESIDENT_READY {
            break;
        }
        if last_used >= protect_after {
            continue;
        }
        ctx.forget_image(&texture_name(&url, max_side));
        resident_bytes = resident_bytes.saturating_sub(byte_size);
        ready = ready.saturating_sub(1);
        to_remove.push((max_side, url));
    }

    for (max_side, url) in to_remove {
        if let Some(bucket) = entries.get_mut(&max_side) {
            bucket.remove(&url);
        }
    }
    ready_count.store(ready, Ordering::Relaxed);
    resident_bytes_atom.store(resident_bytes, Ordering::Relaxed);
}
fn cache_digest(url: &str) -> Option<String> {
    use md5::Digest;
    // wsrv.nl serves every image from `/?url=...`, so the query is the identity there.
    let clean_url = if url.contains("wsrv.nl/") { url } else { url.split('?').next().unwrap_or(url) };
    if clean_url.rsplit('/').next().is_none_or(str::is_empty) {
        return None;
    }
    Some(format!("{:x}", md5::Md5::digest(clean_url.as_bytes())))
}
/// Disk key for `url` already decoded and shrunk to `max_side`.
fn scaled_digest(url: &str, max_side: u32) -> Option<String> {
    use md5::Digest;
    let digest = md5::Md5::digest(format!("{}@{max_side}", cache_digest(url)?).as_bytes());
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}
const SCALED_MAGIC: &[u8; 4] = b"VFR1";
/// `VFR1` + width + height (u32 LE) + premultiplied RGBA.
fn encode_scaled(image: &egui::ColorImage) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + image.pixels.len() * 4);
    out.extend_from_slice(SCALED_MAGIC);
    out.extend_from_slice(&(image.size[0] as u32).to_le_bytes());
    out.extend_from_slice(&(image.size[1] as u32).to_le_bytes());
    for px in &image.pixels {
        out.extend_from_slice(&px.to_array());
    }
    out
}
fn decode_scaled(bytes: &[u8]) -> Option<egui::ColorImage> {
    if bytes.get(..4)? != SCALED_MAGIC {
        return None;
    }
    let w = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let h = u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?) as usize;
    let body = &bytes[12..];
    if w == 0 || h == 0 || w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(body.len()) {
        return None;
    }
    let pixels = body.chunks_exact(4).map(|c| egui::Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3])).collect();
    Some(egui::ColorImage { size: [w, h], pixels })
}
/// Keeps the shrunk copy only when reading it moves fewer bytes than the original
/// (big PNG covers); small JPEGs stay on the faster hardware decoder.
fn remember_scaled(cache: &IconCache, url: &str, max_side: u32, original_len: usize, image: &egui::ColorImage) {
    if image.pixels.len() * 4 + 12 >= original_len {
        return;
    }
    let Some(digest) = scaled_digest(url, max_side) else { return };
    let Some(path) = cache_path_for_digest(&digest) else { return };
    let bytes = encode_scaled(image);
    if write_cache_file(&path, &bytes).is_ok() {
        cache.disk_remember(digest, bytes.len() as u64);
    }
}
/// The art for `url` if it is already in the disk cache (blocking read).
pub fn cached_bytes(url: &str) -> Option<Vec<u8>> {
    std::fs::read(cache_path_for_digest(&cache_digest(url)?)?).ok().filter(|b| !b.is_empty())
}
fn cache_path_for_digest(digest: &str) -> Option<PathBuf> {
    disk_lru::file_path(std::path::Path::new(CACHE_DIR), digest)
}
enum LoadOutcome {
    Ready(egui::ColorImage),
    RateLimited { after: Duration },
    Deferred { retry_in: Duration },
    Failed { gone: bool },
}
async fn load_icon(url: &str, max_side: u32, cache: &IconCache, skip_disk: bool) -> LoadOutcome {
    let digest = cache_digest(url);
    let path = digest.as_ref().and_then(|d| cache_path_for_digest(d));
    let try_disk = !skip_disk
        && digest
            .as_ref()
            .is_some_and(|d| cache.disk_has(d));
    if !skip_disk {
        if let Some(scaled) = scaled_digest(url, max_side).filter(|d| cache.disk_has(d)) {
            let reader = cache.clone();
            let hit = tokio::task::spawn_blocking(move || {
                let path = cache_path_for_digest(&scaled)?;
                let image = std::fs::read(&path).ok().as_deref().and_then(decode_scaled);
                if image.is_some() {
                    let pending = lock(&reader.disk_index).touch(&scaled);
                    pending.run();
                } else {
                    let _ = std::fs::remove_file(&path);
                    lock(&reader.disk_index).remove(&scaled);
                }
                image
            })
            .await;
            if let Ok(Some(image)) = hit {
                return LoadOutcome::Ready(image);
            }
        }
    }
    if try_disk {
        if let Some(path) = path.clone() {
            let Ok(_decode_permit) = cache.decode_limit.acquire().await else {
                return LoadOutcome::Deferred { retry_in: RETRY_DEFERRED };
            };
            let reader = cache.clone();
            let read_digest = digest.clone().unwrap_or_default();
            let scaled_url = url.to_owned();
            let cached = tokio::task::spawn_blocking(move || {
                let bytes = std::fs::read(&path).ok()?;
                if bytes.is_empty() {
                    let _ = std::fs::remove_file(&path);
                    return None;
                }
                let decoded = decode_image(&bytes, max_side);
                if decoded.is_none() {
                    eprintln!("cached image {} didn't decode, dropping it", path.display());
                    let _ = std::fs::remove_file(&path);
                } else {
                    let pending = lock(&reader.disk_index).touch(&read_digest);
                    pending.run();
                    if let Some(image) = decoded.as_ref() {
                        remember_scaled(&reader, &scaled_url, max_side, bytes.len(), image);
                    }
                }
                decoded
            })
            .await;
            match cached {
                Ok(Some(image)) => return LoadOutcome::Ready(image),
                Ok(None) => {
                    if let Some(d) = digest.as_ref() {
                        lock(&cache.disk_index).remove(d);
                    }
                }
                Err(err) => eprintln!("image cache worker crashed: {err}"),
            }
        }
    }
    // The vitaForge API's pacing doesn't apply to third-party hosts (psvt themes via wsrv.nl).
    let wait = if url.contains("wsrv.nl") {
        Duration::ZERO
    } else {
        match cache.try_reserve_slot() {
            Ok(wait) => wait,
            Err(retry_in) => return LoadOutcome::Deferred { retry_in },
        }
    };
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    let _permit = cache.fetch_limit.acquire().await;
    let bytes = match fetch_bytes(url).await {
        FetchOutcome::Ok(bytes) => bytes,
        FetchOutcome::RateLimited { after } => {
            cache.back_off(after);
            return LoadOutcome::RateLimited { after };
        }
        FetchOutcome::Failed { .. } if url.contains("drdecki.github.io/VitaDBtoo-db/") => {
            let fallback = url.replace(
                "drdecki.github.io/VitaDBtoo-db/",
                "raw.githubusercontent.com/DrDecki/VitaDBtoo-db/main/",
            );
            match fetch_bytes(&fallback).await {
                FetchOutcome::Ok(bytes) => bytes,
                FetchOutcome::RateLimited { after } => {
                    cache.back_off(after);
                    return LoadOutcome::RateLimited { after };
                }
                FetchOutcome::Failed { gone } => return LoadOutcome::Failed { gone },
            }
        }
        FetchOutcome::Failed { gone } => {
            if let Some(fallback) = hexflow_cover_fallback(url) {
                match fetch_bytes(&fallback).await {
                    FetchOutcome::Ok(bytes) => bytes,
                    FetchOutcome::RateLimited { after } => {
                        cache.back_off(after);
                        return LoadOutcome::RateLimited { after };
                    }
                    FetchOutcome::Failed { gone } => return LoadOutcome::Failed { gone },
                }
            } else {
                return LoadOutcome::Failed { gone };
            }
        }
    };
    let digest_for_write = digest.clone();
    let writer = cache.clone();
    let scaled_url = url.to_owned();
    let Ok(_decode_permit) = cache.decode_limit.acquire().await else {
        return LoadOutcome::Deferred { retry_in: RETRY_DEFERRED };
    };
    let decoded = tokio::task::spawn_blocking(move || {
        let Some(decoded) = decode_image(&bytes, max_side) else {
            eprintln!("couldn't decode the image ({} bytes)", bytes.len());
            return None;
        };
        if let Some(path) = path {
            if let Err(err) = write_cache_file(&path, &bytes) {
                eprintln!("couldn't cache {}: {err}", path.display());
            } else if let Some(d) = digest_for_write {
                writer.disk_remember(d, bytes.len() as u64);
            }
        }
        remember_scaled(&writer, &scaled_url, max_side, bytes.len(), &decoded);
        Some(decoded)
    })
    .await;
    match decoded {
        Ok(Some(image)) => LoadOutcome::Ready(image),
        Ok(None) => LoadOutcome::Failed { gone: false },
        Err(err) => {
            eprintln!("image decode worker crashed for {url}: {err}");
            LoadOutcome::Failed { gone: false }
        }
    }
}

fn hexflow_cover_fallback(url: &str) -> Option<String> {
    if url.contains("/api/v1/images/cover/") {
        return None;
    }
    let title_id = url
        .rsplit('/')
        .next()
        .and_then(|name| name.split('.').next())
        .filter(|id| {
            let id = id.trim();
            (9..=12).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric())
        })?;
    if !(url.contains("/assets/covers/") || url.contains("/covers/")) {
        return None;
    }
    Some(format!(
        "https://vitaforge.josephinoo.dev/api/v1/images/cover/{title_id}?size=medium&format=jpeg"
    ))
}
enum FetchOutcome {
    Ok(bytes::Bytes),
    RateLimited { after: Duration },
    /// `gone`: 404/410, the art doesn't exist; retrying every 5 minutes only wastes requests.
    Failed { gone: bool },
}
/// Largest image body accepted; a store icon or screenshot is far below this.
const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;
/// Marks a URL as permanently missing for this session (see `FetchOutcome::Failed::gone`).
const GONE: u32 = u32::MAX;
const SUSPEND_GAP: Duration = Duration::from_secs(3);

/// Drops failed/throttled icons (not 404s) so the next frame that shows them asks again.
fn forgive(entries: &mut HashMap<u32, Bucket>) {
    for bucket in entries.values_mut() {
        bucket.retain(|_, st| {
            !matches!(st, IconState::Throttled { .. })
                && !matches!(st, IconState::Failed { attempts, .. } if *attempts != GONE)
        });
    }
}
fn throttle_delay(headers: &reqwest::header::HeaderMap) -> Duration {
    headers
        .get("x-ratelimit-after")
        .or_else(|| headers.get(reqwest::header::RETRY_AFTER))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_THROTTLE)
}
async fn fetch_bytes(url: &str) -> FetchOutcome {
    let url = &*crate::data::api::rebase_url(url);
    let mut request = crate::net::client().get(url);
    if !url.contains("wsrv.nl") {
        request = request.header("X-Client-ID", crate::data::client_id::get());
    }
    let res = match request.send().await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("couldn't fetch {url}: {err}");
            return FetchOutcome::Failed { gone: false };
        }
    };
    if res.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return FetchOutcome::RateLimited { after: throttle_delay(res.headers()) };
    }
    if !res.status().is_success() {
        eprintln!("fetching {url} returned {}", res.status());
        let gone = matches!(res.status(), reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE);
        return FetchOutcome::Failed { gone };
    }
    if res.content_length().is_some_and(|n| n > MAX_IMAGE_BYTES) {
        eprintln!("{url} is too large for an image ({:?} bytes)", res.content_length());
        return FetchOutcome::Failed { gone: true };
    }
    // Chunked and gzip answers have no Content-Length, so the cap is applied to what arrives too.
    let mut res = res;
    let mut body = Vec::with_capacity(res.content_length().unwrap_or(0) as usize);
    loop {
        match res.chunk().await {
            Ok(Some(chunk)) if (body.len() + chunk.len()) as u64 > MAX_IMAGE_BYTES => {
                eprintln!("{url} is too large for an image");
                return FetchOutcome::Failed { gone: true };
            }
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) => return FetchOutcome::Ok(body.into()),
            Err(err) => {
                eprintln!("the body of {url} never arrived: {err}");
                return FetchOutcome::Failed { gone: false };
            }
        }
    }
}
#[cfg(target_os = "vita")]
unsafe extern "C" {
    fn vita_decode_jpeg_hw(
        jpeg_data: *const u8,
        size: usize,
        out_rgba: *mut u8,
        out_max_bytes: usize,
        out_w: *mut i32,
        out_h: *mut i32,
    ) -> i32;

    fn vita_decode_png_alloc(
        png_data: *const u8,
        size: usize,
        out_w: *mut i32,
        out_h: *mut i32,
    ) -> *mut u8;

    fn vita_free_png_pixels(pixels: *mut u8);

    #[allow(non_upper_case_globals)]
    // `mut`: the C decoder writes it on every call
    static mut vita_jpeg_last_used_hw: i32;
}

fn downsample_box_slice(src: &[u8], src_w: usize, src_h: usize, max_side: usize) -> (Vec<u8>, usize, usize) {
    let max_side = max_side.max(1);
    if src_w <= max_side && src_h <= max_side {
        return (src.to_vec(), src_w, src_h);
    }
    let (dst_w, dst_h) = if src_w >= src_h {
        (max_side, (src_h * max_side / src_w).max(1))
    } else {
        ((src_w * max_side / src_h).max(1), max_side)
    };
    let mut out = vec![0_u8; dst_w * dst_h * 4];
    for dy in 0..dst_h {
        let sy0 = dy * src_h / dst_h;
        let sy1 = ((dy + 1) * src_h).div_ceil(dst_h).max(sy0 + 1).min(src_h);
        for dx in 0..dst_w {
            let sx0 = dx * src_w / dst_w;
            let sx1 = ((dx + 1) * src_w).div_ceil(dst_w).max(sx0 + 1).min(src_w);
            let mut sums = [0_u32; 4];
            for sy in sy0..sy1 {
                let row = sy * src_w;
                for sx in sx0..sx1 {
                    let offset = (row + sx) * 4;
                    sums[0] += src[offset] as u32;
                    sums[1] += src[offset + 1] as u32;
                    sums[2] += src[offset + 2] as u32;
                    sums[3] += src[offset + 3] as u32;
                }
            }
            let count = ((sx1 - sx0) * (sy1 - sy0)) as u32;
            let offset = (dy * dst_w + dx) * 4;
            out[offset] = (sums[0] / count) as u8;
            out[offset + 1] = (sums[1] / count) as u8;
            out[offset + 2] = (sums[2] / count) as u8;
            out[offset + 3] = (sums[3] / count) as u8;
        }
    }
    (out, dst_w, dst_h)
}

fn color_image_from_rgba_slice(src: &[u8], width: u32, height: u32, max_side: u32) -> Option<egui::ColorImage> {
    let max_side = max_side.max(1);
    if width <= max_side && height <= max_side {
        return Some(egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], src));
    }
    let (pixels, dst_w, dst_h) = downsample_box_slice(src, width as usize, height as usize, max_side as usize);
    Some(egui::ColorImage::from_rgba_unmultiplied([dst_w, dst_h], &pixels))
}

#[cfg(target_os = "vita")]
fn try_decode_fast_native(bytes: &[u8], max_side: u32) -> Option<egui::ColorImage> {
    static HW_DECODE_BUF: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
    if bytes.len() < 4 {
        return None;
    }
    let mut w: i32 = 0;
    let mut h: i32 = 0;

    if bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let max_bytes = 960 * 544 * 4;
        let mut guard = HW_DECODE_BUF.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() < max_bytes {
            guard.resize(max_bytes, 0);
        }
        // SAFETY: `bytes` and `guard` are live slices passed with their real sizes, and the lock keeps the decoder and its buffer to one thread.
        let res = unsafe {
            vita_decode_jpeg_hw(
                bytes.as_ptr(),
                bytes.len(),
                guard.as_mut_ptr(),
                max_bytes,
                &mut w as *mut i32,
                &mut h as *mut i32,
            )
        };
        // One line per run: tells whether the sceJpegArm path ever works or everything falls to stb.
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            // SAFETY: written only by the decoder, which runs under the lock held here.
            let used_hw = unsafe { vita_jpeg_last_used_hw };
            crate::install::log_file(&format!("jpeg: first decode res={res} sceJpegArm={used_hw}"));
        });
        if res >= 0 && w > 0 && h > 0 {
            let size = (w as usize) * (h as usize) * 4;
            if size <= guard.len() {
                let img = color_image_from_rgba_slice(&guard[..size], w as u32, h as u32, max_side);
                drop(guard);
                return img;
            }
        }
    } else if bytes[0] == 0x89 && bytes[1] == b'P' && bytes[2] == b'N' && bytes[3] == b'G' {
        // SAFETY: `bytes` is a live slice passed with its size; `w` and `h` are only written to.
        let ptr = unsafe {
            vita_decode_png_alloc(
                bytes.as_ptr(),
                bytes.len(),
                &mut w as *mut i32,
                &mut h as *mut i32,
            )
        };
        if !ptr.is_null() && w > 0 && h > 0 {
            let size = (w as usize) * (h as usize) * 4;
            // SAFETY: on success the decoder returns w * h RGBA pixels (stb_image, 4 channels); freed below, after the last use.
            let slice = unsafe { std::slice::from_raw_parts(ptr, size) };
            let img = color_image_from_rgba_slice(slice, w as u32, h as u32, max_side);
            // SAFETY: `ptr` came from vita_decode_png_alloc and nothing uses it after this.
            unsafe { vita_free_png_pixels(ptr) };
            return img;
        }
    }
    None
}

/// Largest picture worth decoding (50 MB as RGBA). Same value as MAX_PIXELS in `vita_hw_img.c`.
const MAX_IMAGE_PIXELS: u64 = 4096 * 3072;

fn decode_image(bytes: &[u8], max_side: u32) -> Option<egui::ColorImage> {
    #[cfg(target_os = "vita")]
    if let Some(color_img) = try_decode_fast_native(bytes, max_side) {
        return Some(color_img);
    }

    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    // A tiny file can declare a huge picture; the default limit (512 MB) is past the whole heap.
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_IMAGE_PIXELS * 4);
    reader.limits(limits);
    let decoded = match reader.decode() {
        Ok(decoded) => decoded,
        Err(err) => {
            eprintln!("image decoder rejected {} bytes: {err}", bytes.len());
            return None;
        }
    };
    let rgba = decoded.into_rgba8();
    color_image_from_rgba_slice(rgba.as_raw(), rgba.width(), rgba.height(), max_side)
}
#[cfg(test)]
mod tests {
    #[test]
    fn scaled_copy_round_trips() {
        use super::*;

    #[test]
    fn home_art_skips_broken_lines_and_unknown_sizes() {
        let text = format!("{HERO_SIDE} https://h/a b.jpg\n999 https://h/huge.png\nrubbish\n{MAX_ICON_SIDE} https://h/c.png");
        let art: Vec<_> = parse_home_art(&text).collect();
        assert_eq!(art, [(HERO_SIDE, "https://h/a b.jpg"), (MAX_ICON_SIDE, "https://h/c.png")]);
        let many = format!("{MAX_ICON_SIDE} u\n").repeat(500);
        assert_eq!(parse_home_art(&many).count(), MAX_HOME_ART);
    }

        let image = egui::ColorImage::new([3, 2], egui::Color32::from_rgba_premultiplied(10, 20, 30, 40));
        let back = decode_scaled(&encode_scaled(&image)).unwrap();
        assert_eq!((back.size, back.pixels), (image.size, image.pixels));
        assert!(decode_scaled(b"VFR1\x03\0\0\0\x02\0\0\0short").is_none());
        assert_ne!(scaled_digest("http://a/b.png", 256), scaled_digest("http://a/b.png", 480));
    }
    #[test]
    fn forgive_keeps_404s_and_ready_but_retries_failures() {
        use super::*;
        let mut entries: HashMap<u32, Bucket> = HashMap::new();
        let b = entries.entry(1).or_default();
        b.insert("fail".into(), IconState::Failed { at: Instant::now(), attempts: MAX_ATTEMPTS });
        b.insert("gone".into(), IconState::Failed { at: Instant::now(), attempts: GONE });
        b.insert("slow".into(), IconState::Throttled { until: Instant::now(), attempts: 1 });
        b.insert("load".into(), IconState::Loading);
        forgive(&mut entries);
        let mut left: Vec<_> = entries[&1].keys().cloned().collect();
        left.sort();
        assert_eq!(left, ["gone", "load"]);
    }

    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};
    #[test]
    fn reads_the_servers_rate_limit_hint() {
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-after", HeaderValue::from_static("2"));
        assert_eq!(throttle_delay(&headers), Duration::from_secs(2));
    }
    #[test]
    fn falls_back_to_retry_after_then_to_a_default() {
        let mut headers = HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, HeaderValue::from_static("7"));
        assert_eq!(throttle_delay(&headers), Duration::from_secs(7));
        assert_eq!(throttle_delay(&HeaderMap::new()), DEFAULT_THROTTLE);
    }
    #[test]
    fn a_throttled_entry_stays_retriable() {
        let throttled = IconState::Throttled { until: Instant::now(), attempts: 0 };
        assert!(throttled.retriable());
        let exhausted = IconState::Failed { at: Instant::now() - RETRY_AFTER, attempts: MAX_ATTEMPTS };
        assert!(!exhausted.retriable());
    }
    #[test]
    fn requests_are_spaced_out() {
        let cache = IconCache::new();
        assert!(cache.try_reserve_slot().expect("first slot is free").is_zero());
        let second = cache.try_reserve_slot().expect("second slot is still within the queue");
        assert!(second >= REQUEST_SPACING - Duration::from_millis(5), "got {second:?}");
    }
    #[test]
    fn the_launch_queue_stops_growing_instead_of_parking_everyone() {
        let cache = IconCache::new();
        let mut granted = 0;
        for _ in 0..1000 {
            match cache.try_reserve_slot() {
                Ok(wait) => {
                    assert!(wait <= MAX_QUEUE_AHEAD, "queued {wait:?} into the future");
                    granted += 1;
                }
                Err(_) => break,
            }
        }
        assert!(granted < 1000, "the queue accepted every request");
        assert!(granted >= 2, "the queue should accept a burst first, got {granted}");
        assert!(cache.try_reserve_slot().is_err());
    }
    #[test]
    fn one_size_shares_the_cached_bytes_of_another() {
        let icon = cache_digest("https://x/api/v1/images/screenshot/abc.png?size=medium&format=jpeg");
        let hero = cache_digest("https://x/api/v1/images/screenshot/abc.png?size=thumb&format=png");
        assert_eq!(icon, hero);
    }
    #[test]
    fn two_games_first_screenshots_do_not_collide() {
        let gow = cache_digest("https://x/scraped_assets/psvita/god_of_war/screenshots/01.jpeg");
        let inc = cache_digest("https://x/scraped_assets/psvita/stealth_inc_2/screenshots/01.jpeg");
        assert!(gow.is_some());
        assert_ne!(gow, inc);
    }
    #[test]
    fn hero_and_icon_use_distinct_texture_name_sizes() {
        let a = texture_name("https://x/icon.png", MAX_ICON_SIDE);
        let b = texture_name("https://x/icon.png", HERO_SIDE);
        assert_ne!(a, b);
    }

    #[test]
    fn vitadeck_asset_cover_falls_back_to_hexflow() {
        let url = "https://vitadeck.josephinoo.dev/assets/covers/PCSB00170.png";
        let fb = hexflow_cover_fallback(url).expect("fallback");
        assert!(fb.contains("/images/cover/PCSB00170"), "{fb}");
        assert!(hexflow_cover_fallback(&fb).is_none());
    }

    #[test]
    fn a_huge_server_backoff_cannot_park_every_tile_for_minutes() {
        let cache = IconCache::new();
        cache.back_off(Duration::from_secs(600));
        let gate = *cache.gate.lock().unwrap();
        assert!(
            gate <= Instant::now() + MAX_BACKOFF + Duration::from_secs(1),
            "a single 429 pushed the gate past the clamp"
        );
    }

    fn cached(cache: &IconCache) -> bool {
        lock(&cache.entries).get(&MAX_ICON_SIDE).is_some_and(|b| b.contains_key("https://x/a.png"))
    }

    #[test]
    fn a_dropped_gpu_texture_is_forgotten_so_the_art_can_be_rebuilt() {
        let ctx = egui::Context::default();
        let cache = IconCache::new();
        let texture = ctx.load_texture(
            texture_name("https://x/a.png", MAX_ICON_SIDE),
            egui::ColorImage::new([2, 2], egui::Color32::RED),
            egui::TextureOptions::LINEAR,
        );
        let id = texture.id();
        cache
            .entries
            .lock()
            .unwrap()
            .entry(MAX_ICON_SIDE)
            .or_default()
            .insert("https://x/a.png".to_owned(), IconState::Ready { texture, last_used: 1, byte_size: 16 });
        assert!(cached(&cache));

        cache.forget_textures(&ctx, &[id]);
        assert!(!cached(&cache), "stale Ready entry survived");

        cache.forget_textures(&ctx, &[id]);
    }

    #[test]
    fn exhausted_failures_are_remembered_instead_of_being_refetched_forever() {
        let mut entries: HashMap<u32, Bucket> = HashMap::new();
        entries.entry(MAX_ICON_SIDE).or_default().insert(
            "https://x/missing.jpg".to_owned(),
            IconState::Failed { at: Instant::now(), attempts: MAX_ATTEMPTS },
        );
        prune_meta(&mut entries);
        assert!(
            entries[&MAX_ICON_SIDE].contains_key("https://x/missing.jpg"),
            "the record that suppresses the re-request was pruned"
        );

        let fresh = IconState::Failed { at: Instant::now(), attempts: MAX_ATTEMPTS };
        assert!(!fresh.retriable(), "an exhausted URL must cool down before being tried again");
        let cold = IconState::Failed {
            at: Instant::now() - EXHAUSTED_RETRY_AFTER,
            attempts: MAX_ATTEMPTS,
        };
        assert!(cold.retriable(), "the cooldown must eventually expire, not be permanent");
    }

    #[test]
    fn meta_eviction_forgets_the_oldest_records_not_the_freshest() {
        let mut entries: HashMap<u32, Bucket> = HashMap::new();
        let bucket = entries.entry(MAX_ICON_SIDE).or_default();
        for i in 0..(MAX_META_ENTRIES + 1) {
            bucket.insert(
                format!("https://x/{i}.jpg"),
                IconState::Failed {
                    at: Instant::now() - Duration::from_secs((MAX_META_ENTRIES - i) as u64),
                    attempts: MAX_ATTEMPTS,
                },
            );
        }
        prune_meta(&mut entries);
        let bucket = &entries[&MAX_ICON_SIDE];
        assert_eq!(bucket.len(), MAX_META_ENTRIES);
        assert!(!bucket.contains_key("https://x/0.jpg"), "the oldest record should be dropped");
        assert!(
            bucket.contains_key(&format!("https://x/{}.jpg", MAX_META_ENTRIES)),
            "the freshest record — the one still suppressing a re-request — was dropped"
        );
    }


    #[test]
    fn a_429_parks_both_lanes_and_reports_the_wait() {
        let cache = IconCache::new();
        assert!(cache.rate_limited_for().is_none());
        assert!(cache.try_reserve_slot().is_ok());

        cache.back_off(Duration::from_secs(300));

        let left = cache.rate_limited_for().expect("the window should be open");
        assert!(left > Duration::from_secs(290), "got {left:?}");

        let live = cache.try_reserve_slot().expect_err("the live lane must be closed");
        assert!(live > Duration::from_secs(290), "got {live:?}");
        let precache =
            cache.try_reserve_precache_slot().expect_err("the precache lane must be closed too");
        assert!(precache > Duration::from_secs(290), "got {precache:?}");
    }

    #[test]
    fn the_server_backoff_is_honoured_not_shortened() {
        let cache = IconCache::new();
        cache.back_off(Duration::from_secs(358));
        let left = cache.rate_limited_for().expect("window open");
        assert!(left > Duration::from_secs(350), "backoff was shortened to {left:?}");
    }

    #[test]
    fn a_throttled_tile_does_not_claim_to_be_loading() {
        let parked = IconState::Throttled {
            until: Instant::now() + Duration::from_secs(300),
            attempts: 1,
        };
        assert!(parked.retriable(), "it should still be retried eventually");

        let cache = IconCache::new();
        cache
            .entries
            .lock()
            .unwrap()
            .entry(MAX_ICON_SIDE)
            .or_default()
            .insert("https://x/a.png".to_owned(), parked);
        assert!(!cache.is_loading("https://x/a.png", MAX_ICON_SIDE));
    }

    #[test]
    fn downsampler_avoids_copying_smaller_images_and_scales_larger_ones() {
        let small = vec![128_u8; 64 * 64 * 4];
        let img = color_image_from_rgba_slice(&small, 64, 64, MAX_ICON_SIDE).unwrap();
        assert_eq!(img.size, [64, 64]);

        let large = vec![200_u8; 256 * 128 * 4];
        let scaled = color_image_from_rgba_slice(&large, 256, 128, 128).unwrap();
        assert_eq!(scaled.size, [128, 64]);
    }
}

/// VRAM a texture really takes: the GL painter pools icons in 256x256 and heroes in 320x320
/// slots, so a 24px frost or 3px glow still costs a full 256 KB slot.
fn gpu_slot_bytes(w: usize, h: usize) -> usize {
    let (icon, hero) = (MAX_ICON_SIDE as usize, HERO_SIDE as usize);
    let side = if w <= icon && h <= icon { icon } else if w <= hero && h <= hero { hero } else { return w * h * 4 };
    side * side * 4
}
