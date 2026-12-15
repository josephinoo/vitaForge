use anyhow::{Context, Result, bail};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use tokio::sync::watch;
pub trait ByteSink: Send {
    fn resume_offset(&self) -> u64;
    fn write(&mut self, chunk: &[u8]) -> Result<()>;
    fn reset(&mut self) -> Result<()>;
}
pub struct FileSink {
    file: std::io::BufWriter<std::fs::File>,
    written: u64,
}
impl FileSink {
    pub fn open(dest: &Path) -> Result<Self> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .open(dest)
            .with_context(|| format!("couldn't open {}", dest.display()))?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        file.seek(SeekFrom::End(0))?;
        let file = std::io::BufWriter::with_capacity(512 * 1024, file);
        Ok(Self { file, written })
    }
}
impl ByteSink for FileSink {
    fn resume_offset(&self) -> u64 {
        self.written
    }
    fn write(&mut self, chunk: &[u8]) -> Result<()> {
        self.file
            .write_all(chunk)
            .context("couldn't write the download")?;
        self.written += chunk.len() as u64;
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        self.file.flush()?;
        let inner = self.file.get_mut();
        inner.set_len(0)?;
        inner.seek(SeekFrom::Start(0))?;
        self.written = 0;
        Ok(())
    }
}
impl Drop for FileSink {
    fn drop(&mut self) {
        let _ = self.file.flush();
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum ResumePlan {
    Continue { from: u64, total: Option<u64> },
    Restart { total: Option<u64> },
    AlreadyDone,
}
pub fn plan_resume(
    existing: u64,
    status: reqwest::StatusCode,
    content_range: Option<&str>,
    content_length: Option<u64>,
) -> Result<ResumePlan> {
    use reqwest::StatusCode;
    match status {
        StatusCode::PARTIAL_CONTENT => {
            let total = content_range
                .and_then(|range| range.rsplit('/').next())
                .and_then(|total| total.parse::<u64>().ok());
            Ok(ResumePlan::Continue {
                from: existing,
                total,
            })
        }
        StatusCode::OK => {
            if existing > 0 {
                eprintln!("server ignored the Range request, restarting the download from zero");
            }
            Ok(ResumePlan::Restart {
                total: content_length,
            })
        }
        StatusCode::RANGE_NOT_SATISFIABLE => {
            let total = content_range
                .and_then(|range| range.rsplit('/').next())
                .and_then(|total| total.parse::<u64>().ok());
            if total.is_some_and(|total| total == existing) {
                Ok(ResumePlan::AlreadyDone)
            } else {
                Ok(ResumePlan::Restart { total })
            }
        }
        other => bail!("download server returned {other}"),
    }
}
pub struct ProgressReporter<'a> {
    tx: &'a watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    last_sent: Instant,
    interval: Duration,
    started_at: Instant,
    base: Option<u64>,
}
impl<'a> ProgressReporter<'a> {
    pub fn new(
        tx: &'a watch::Sender<crate::install::Progress>,
        make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    ) -> Self {
        Self {
            tx,
            make,
            last_sent: Instant::now() - Duration::from_secs(1),
            interval: Duration::from_millis(250),
            started_at: Instant::now(),
            base: None,
        }
    }
    pub fn record(&mut self, received: u64, total: Option<u64>) {
        if self.last_sent.elapsed() >= self.interval {
            self.last_sent = Instant::now();
            let base = *self.base.get_or_insert(received);
            let elapsed = eta_elapsed(self.started_at.elapsed().as_secs_f64(), received, base);
            let _ = self.tx.send((self.make)(received, total, elapsed));
        }
    }
}
/// Elapsed time to report so the UI's `remaining = left * elapsed / received`
/// ETA reflects this session's speed, not bytes resumed from an earlier run.
fn eta_elapsed(elapsed_secs: f64, received: u64, base: u64) -> u32 {
    let fresh = received.saturating_sub(base).max(1) as f64;
    (elapsed_secs * received as f64 / fresh) as u32
}
const MAX_ATTEMPTS: u32 = 5;
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const STALL_TIMEOUT: Duration = Duration::from_secs(10);
pub const PARALLEL_PARTS: usize = 4;
const MIN_PARALLEL_BYTES: u64 = 1024 * 1024;
const MID_PARALLEL_BYTES: u64 = 8 * 1024 * 1024;
/// Game data is fetched as in-order segments of this size, PARALLEL_PARTS at a time, so the
/// front of the zip is complete early and extraction can follow the download.
pub const SEGMENT_BYTES: u64 = 16 * 1024 * 1024;
/// A retry after this much new data starts a fresh attempt budget: 5 cuts spread over a
/// 3 GB download are not the same as 5 failures in a row.
const RETRY_RESET_BYTES: u64 = 1024 * 1024;

/// Attempt number after a failure; `progressed` is what arrived since the last one.
fn next_attempt(attempt: u32, progressed: u64) -> u32 {
    if progressed >= RETRY_RESET_BYTES { 1 } else { attempt + 1 }
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(2u64.saturating_pow(attempt)).min(MAX_BACKOFF)
}

/// `[start, end]` segments of SEGMENT_BYTES covering `total`, in file order.
fn segment_ranges(total: u64) -> Vec<(u64, u64)> {
    (0..total).step_by(SEGMENT_BYTES as usize).map(|s| (s, (s + SEGMENT_BYTES).min(total) - 1)).collect()
}

/// Picks 1 / 2 / PARALLEL_PARTS streams based on remote size so small files avoid range overhead.
pub fn adaptive_parts(total: u64) -> usize {
    if total < MIN_PARALLEL_BYTES {
        1
    } else if total < MID_PARALLEL_BYTES {
        2.min(PARALLEL_PARTS)
    } else {
        PARALLEL_PARTS
    }
}

/// Extracts a strong `If-Range` validator (`ETag` without weak `W/` prefix, else `Last-Modified`).
fn extract_validator(headers: &reqwest::header::HeaderMap) -> Option<String> {
    if let Some(etag) = headers.get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()) {
        let etag = etag.trim();
        if !etag.is_empty() && !etag.starts_with("W/") {
            return Some(etag.to_owned());
        }
    }
    headers
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn split_ranges(total: u64, parts: usize) -> Vec<(u64, u64)> {
    if total == 0 || parts == 0 {
        return Vec::new();
    }
    let parts = (parts as u64).min(total);
    let chunk = total / parts;
    (0..parts)
        .map(|i| {
            let start = i * chunk;
            let end = if i + 1 == parts { total - 1 } else { (i + 1) * chunk - 1 };
            (start, end)
        })
        .collect()
}

struct ParallelProbe {
    final_url: String,
    total: u64,
    validator: Option<String>,
}

async fn probe_parallel(url: &str) -> Option<ParallelProbe> {
    // One hiccup here used to leave a 200 MB download on a single connection (~3x slower), so retry and say why.
    for attempt in 1..=3u32 {
        match probe_parallel_once(url).await {
            Ok(probe) => return Some(probe),
            Err((retryable, why)) => {
                crate::install::log_file(&format!("parallel: probe attempt {attempt} failed: {why}"));
                if !retryable {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(600)).await;
            }
        }
    }
    None
}

/// Err((retryable, reason)): a server that answers without Range support won't change its mind.
async fn probe_parallel_once(url: &str) -> std::result::Result<ParallelProbe, (bool, String)> {
    // shortcut: 1-byte Range probe instead of HEAD because GitHub/Archive redirects strip Accept-Ranges on HEAD, upgrade if custom CDN added
    let resp = crate::net::client()
        .get(url)
        .header("Range", "bytes=0-0")
        .send()
        .await
        .map_err(|e| (true, format!("request error: {e}")))?;
    let status = resp.status();
    if status != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err((status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS, format!("status {status}")));
    }
    let total = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|r| r.rsplit('/').next())
        .and_then(|t| t.parse::<u64>().ok())
        .ok_or((false, "no usable Content-Range".to_owned()))?;
    if total < MIN_PARALLEL_BYTES {
        return Err((false, format!("only {total} bytes, not worth splitting")));
    }
    let validator = extract_validator(resp.headers());
    Ok(ParallelProbe {
        final_url: resp.url().as_str().to_owned(),
        total,
        validator,
    })
}

async fn fetch_range_part(
    url: &str,
    validator: Option<&str>,
    dest: &Path,
    start: u64,
    end: u64,
    received_total: &std::sync::atomic::AtomicU64,
    last_sent_ms: &std::sync::atomic::AtomicU64,
    tx: &watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    started_at: Instant,
    total: u64,
    base: u64,
    cancel: &AtomicBool,
) -> Result<()> {
    use futures_util::StreamExt;
    use std::sync::atomic::Ordering;
    let mut last_err = anyhow::anyhow!("range part not attempted");
    let done = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    let file = if done <= end - start + 1 {
        std::fs::OpenOptions::new().create(true).append(true).open(dest)
    } else {
        std::fs::File::create(dest)
    }
    .with_context(|| format!("couldn't open {}", dest.display()))?;
    let mut pos = start + file.metadata()?.len();
    let mut writer = std::io::BufWriter::with_capacity(512 * 1024, file);
    let (mut attempt, mut mark) = (0u32, pos);
    for round in 0u32.. {
        if cancel.load(Ordering::Relaxed) {
            bail!(crate::install::CANCELLED_MESSAGE);
        }
        if round > 0 {
            attempt = next_attempt(attempt, pos - mark);
            if attempt >= MAX_ATTEMPTS {
                break;
            }
            mark = pos;
            tokio::time::sleep(backoff(attempt)).await;
        }
        if pos > end {
            writer.flush()?;
            return Ok(());
        }
        wait_for_network(tx, cancel, crate::net::is_online).await?;
        let mut req = crate::net::client()
            .get(url)
            .header("Range", format!("bytes={pos}-{end}"));
        if let Some(v) = validator {
            req = req.header(reqwest::header::IF_RANGE, v);
        }
        let resp = match req.send().await {
            Ok(r) if r.status() == reqwest::StatusCode::PARTIAL_CONTENT => r,
            Ok(r) if r.status() == reqwest::StatusCode::OK && validator.is_some() => {
                bail!("remote file changed during download (If-Range rejected)");
            }
            Ok(r) => {
                if r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
                    let wait = r.headers().get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok()).and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(1).clamp(1, 10);
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
                last_err = anyhow::anyhow!("range server returned {}", r.status());
                continue;
            }
            Err(err) => {
                last_err = anyhow::Error::new(err).context("range connection failed");
                continue;
            }
        };
        // A 206 must start where we asked, or the bytes land at the wrong offset.
        let range_start = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("bytes "))
            .and_then(|v| v.split('-').next())
            .and_then(|v| v.parse::<u64>().ok());
        if range_start.is_some_and(|s| s != pos) {
            last_err = anyhow::anyhow!("range server answered from the wrong offset");
            continue;
        }
        let mut stream = resp.bytes_stream();
        let mut failed = false;
        loop {
            // Same stall guard as the single stream: a stuck part otherwise waits the 30 s read timeout per retry.
            let chunk = match tokio::time::timeout(STALL_TIMEOUT, stream.next()).await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => {
                    last_err = anyhow::anyhow!("range part stalled");
                    failed = true;
                    break;
                }
            };
            if cancel.load(Ordering::Relaxed) {
                bail!(crate::install::CANCELLED_MESSAGE);
            }
            let chunk = match chunk {
                Ok(c) => c,
                Err(err) => {
                    last_err = anyhow::Error::new(err).context("range stream interrupted");
                    failed = true;
                    break;
                }
            };
            let remaining = (end - pos + 1) as usize;
            let slice = &chunk[..chunk.len().min(remaining)];
            writer.write_all(slice)?;
            pos += slice.len() as u64;
            let cur = received_total.fetch_add(slice.len() as u64, Ordering::Relaxed)
                + slice.len() as u64;
            let elapsed_ms = started_at.elapsed().as_millis() as u64;
            let prev_ms = last_sent_ms.load(Ordering::Relaxed);
            if elapsed_ms.saturating_sub(prev_ms) >= 250
                && last_sent_ms
                    .compare_exchange(prev_ms, elapsed_ms, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                let elapsed = eta_elapsed(elapsed_ms as f64 / 1000.0, cur, base);
                let _ = tx.send(make(cur, Some(total), elapsed));
            }
            if pos > end {
                break;
            }
        }
        // Flush what arrived so a retry resumes from the right spot instead of losing the buffer.
        writer.flush()?;
        if !failed && pos > end {
            return Ok(());
        }
        if !failed {
            last_err = anyhow::anyhow!("range part cut short at {pos} of {end}");
        }
    }
    Err(last_err)
}

/// `https://archive.org/download/<id>/<file>` -> (`id`, `<file>` still percent-encoded).
fn archive_parts(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("https://archive.org/download/")
        .or_else(|| url.strip_prefix("http://archive.org/download/"))?;
    let (id, file) = rest.split_once('/')?;
    // "pack.zip/game.nds" is unzipped on the fly by archive.org: no node, md5 or Range for it.
    let inside_zip = file.to_ascii_lowercase().contains(".zip/");
    (!id.is_empty() && !file.is_empty() && !inside_zip).then(|| (id.to_owned(), file.to_owned()))
}

/// archive.org's redirect picks one storage node, often a slow one; its mirrors
/// can differ 8x: list the item's nodes, time a 256 KB range
/// from each, and return them fastest first (the rest are the failover list).
/// None keeps the original url. Nodes are fetched over plain http (TLS decrypt
/// was the Vita's CPU ceiling); the md5 from the https metadata is returned so
/// the file can be verified. Files under ARCHIVE_PROBE_MIN_BYTES skip the
/// probes (they cost more than the download) and keep the original url.
pub(crate) async fn fastest_archive_node(url: &str) -> Option<(Vec<String>, Option<String>)> {
    use futures_util::StreamExt;
    const PROBE_BYTES: usize = 256 * 1024;
    const ARCHIVE_PROBE_MIN_BYTES: u64 = 16 * 1024 * 1024;
    let (id, file) = archive_parts(url)?;
    let meta: serde_json::Value = crate::net::client()
        .get(format!("https://archive.org/metadata/{id}"))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let dir = meta["dir"].as_str()?;
    let name = percent_encoding::percent_decode_str(&file).decode_utf8().ok()?;
    let listed_file = meta["files"].as_array().into_iter().flatten().find(|f| f["name"].as_str() == Some(&*name));
    let md5 = listed_file.and_then(|f| f["md5"].as_str()).map(str::to_owned);
    // archive.org writes sizes as strings
    let size = listed_file.and_then(|f| f["size"].as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| f["size"].as_u64()));
    if size.is_some_and(|s| s < ARCHIVE_PROBE_MIN_BYTES) {
        return Some((vec![url.to_owned()], md5));
    }
    let mut hosts: Vec<&str> = Vec::new();
    let listed = meta["workable_servers"].as_array().into_iter().flatten();
    for host in listed.chain([&meta["d1"], &meta["d2"], &meta["server"]]).filter_map(|v| v.as_str()) {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    // shortcut: plain http only when the md5 can vouch for the bytes.
    let scheme = if md5.is_some() { "http" } else { "https" };
    // Batches of 3 probes at once: more would split the Vita's bandwidth and skew the timings.
    let (dir, file) = (&dir, &file);
    let mut results: Vec<(f64, String)> = Vec::new();
    for batch in hosts.chunks(3) {
        results.extend(futures_util::future::join_all(batch.iter().map(|&host| async move {
            let candidate = format!("{scheme}://{host}{dir}/{file}");
            let probe = async {
                let resp = crate::net::client()
                    .get(&candidate)
                    .header("Range", format!("bytes=0-{}", PROBE_BYTES - 1))
                    .send()
                    .await
                    .ok()?;
                if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                    return None;
                }
                // body speed only: connect + TLS + first byte say little about a node's throughput
                let started = Instant::now();
                let mut got = 0usize;
                let mut stream = resp.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    got += chunk.ok()?.len();
                }
                (got > 0).then(|| got as f64 / started.elapsed().as_secs_f64().max(0.001))
            };
            let Ok(Some(speed)) = tokio::time::timeout(Duration::from_secs(12), probe).await else {
                crate::install::log_file(&format!("archive node {host}: probe failed"));
                return None;
            };
            crate::install::log_file(&format!("archive node {host}: {:.0} KB/s", speed / 1024.0));
            Some((speed, candidate))
        }))
        .await
        .into_iter()
        .flatten());
    }
    let nodes = rank_nodes(results);
    (!nodes.is_empty()).then_some((nodes, md5))
}

/// Node urls fastest first.
fn rank_nodes(mut timed: Vec<(f64, String)>) -> Vec<String> {
    timed.sort_by(|a, b| b.0.total_cmp(&a.0));
    timed.into_iter().map(|(_, url)| url).collect()
}

/// Range part `i` of `dest`. Vita's ux0 can't grow a file past its end
/// (EINVAL from ftruncate and from seek+write), so each range streams into its
/// own file; part 0 is `dest` itself, so a single-stream partial is its prefix.
/// Part i starts at i * len(part 0): the equal ranges of a VPK, or the
/// SEGMENT_BYTES segments of game data.
pub fn part_path(dest: &Path, i: usize) -> std::path::PathBuf {
    if i == 0 {
        dest.to_path_buf()
    } else {
        std::path::PathBuf::from(format!("{}.part{i}", dest.display()))
    }
}
/// Present while `dest`'s parts are segments: the same part names sit at other
/// offsets in the equal-range layout, so switching layouts starts the parts over.
fn segments_marker(dest: &Path) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.seg", dest.display()))
}
/// Part files 1.. of `dest`, in order, up to the first missing one.
fn extra_parts(dest: &Path) -> impl Iterator<Item = std::path::PathBuf> + '_ {
    (1..).map(move |i| part_path(dest, i)).take_while(|p| p.exists())
}
/// Deletes every `.partN` of `dest` (any N: game data has one per segment) and the layout marker.
pub fn remove_parts(dest: &Path) {
    let _ = std::fs::remove_file(segments_marker(dest));
    let Some(name) = dest.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let prefix = format!("{name}.part");
    let dir = dest.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let is_part = entry.file_name().to_str().and_then(|n| n.strip_prefix(&prefix)).is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()));
        if is_part {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
/// Bytes on disk for `dest` across all its parts.
fn downloaded_len_of(dest: &Path, i: usize) -> u64 {
    std::fs::metadata(part_path(dest, i)).map(|m| m.len()).unwrap_or(0)
}
pub fn downloaded_len(dest: &Path) -> u64 {
    downloaded_len_of(dest, 0) + extra_parts(dest).map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum::<u64>()
}

/// Where a game-data download's bytes will be, published once its zip index is in hand.
pub struct Layout {
    total: u64,
    starts: Vec<u64>,
    /// The zip's central directory and end record, fetched ahead: the parts deliver them last.
    tail: (u64, std::sync::Arc<Vec<u8>>),
}

const RUNNING: u8 = 0;
const SUCCEEDED: u8 = 1;
const FAILED: u8 = 2;

/// Shared by a game-data download and the extraction that follows it.
#[derive(Default)]
pub struct Overlap {
    layout: std::sync::Mutex<Option<std::sync::Arc<Layout>>>,
    state: std::sync::atomic::AtomicU8,
    md5: std::sync::Mutex<Option<String>>,
}
impl Overlap {
    fn publish(&self, layout: Layout) {
        let mut slot = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        // a failover node serves the same file: the first layout stands
        if slot.is_none() {
            *slot = Some(std::sync::Arc::new(layout));
        }
    }
    fn finish(&self, result: &Result<Option<String>>) {
        if let Ok(md5) = result {
            *self.md5.lock().unwrap_or_else(|e| e.into_inner()) = md5.clone();
        }
        let state = if result.is_ok() { SUCCEEDED } else { FAILED };
        self.state.store(state, std::sync::atomic::Ordering::Release);
    }
    pub fn running(&self) -> bool {
        self.state.load(std::sync::atomic::Ordering::Acquire) == RUNNING
    }
    pub fn succeeded(&self) -> bool {
        self.state.load(std::sync::atomic::Ordering::Acquire) == SUCCEEDED
    }
    /// The md5 the download vouched for, once it succeeded.
    pub fn md5(&self) -> Option<String> {
        self.md5.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Blocks until the layout is out (Some) or the download ended or was cancelled without one (None).
    pub fn wait_layout(&self, cancel: &AtomicBool) -> Option<std::sync::Arc<Layout>> {
        loop {
            if let Some(layout) = self.layout.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return Some(layout);
            }
            if !self.running() || cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return None;
            }
            std::thread::sleep(OVERLAP_POLL);
        }
    }
    /// Blocks until the download ends (or a cancel); then `succeeded` has the answer.
    pub fn wait_done(&self, cancel: &AtomicBool) {
        while self.running() && !cancel.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(OVERLAP_POLL);
        }
    }
}
/// How often an extraction that caught up with the download looks again.
const OVERLAP_POLL: Duration = Duration::from_millis(100);
/// A central directory bigger than this is not fetched ahead: extraction waits for the download.
const MAX_ZIP_TAIL: u64 = 8 * 1024 * 1024;

/// The end-of-central-directory record in `tail` (a zip's last bytes): (entries, cd size, cd offset)
/// as stored, so 0xFFFF / u32::MAX mean zip64. None when there is no record.
pub(crate) fn eocd(tail: &[u8]) -> Option<(u16, u32, u32)> {
    let u16_at = |i: usize| u16::from_le_bytes([tail[i], tail[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([tail[i], tail[i + 1], tail[i + 2], tail[i + 3]]);
    let at = (0..tail.len().saturating_sub(21)).rev().find(|&i| u32_at(i) == 0x0605_4b50)?;
    Some((u16_at(at + 10), u32_at(at + 12), u32_at(at + 16)))
}

async fn fetch_bytes(url: &str, validator: Option<&str>, start: u64, end: u64) -> Option<Vec<u8>> {
    let mut req = crate::net::client().get(url).header("Range", format!("bytes={start}-{end}"));
    if let Some(v) = validator {
        req = req.header(reqwest::header::IF_RANGE, v);
    }
    let resp = tokio::time::timeout(Duration::from_secs(30), req.send()).await.ok()?.ok()?;
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return None;
    }
    let body = tokio::time::timeout(Duration::from_secs(60), resp.bytes()).await.ok()?.ok()?;
    (body.len() as u64 == end - start + 1).then(|| body.to_vec())
}

/// The zip's central directory and end record, from `total`'s last bytes: (offset, bytes).
/// None (no record, zip64, too big, or a failed request) leaves the extraction to wait.
async fn fetch_zip_tail(url: &str, validator: Option<&str>, total: u64) -> Option<(u64, Vec<u8>)> {
    let from = total.saturating_sub(64 * 1024 + 22);
    let tail = fetch_bytes(url, validator, from, total - 1).await?;
    let (count, cd_size, cd_offset) = eocd(&tail)?;
    if count == 0xFFFF || cd_size == u32::MAX || cd_offset == u32::MAX {
        return None;
    }
    let cd_offset = cd_offset as u64;
    if cd_offset >= from {
        return Some((from, tail));
    }
    if total - cd_offset > MAX_ZIP_TAIL {
        return None;
    }
    Some((cd_offset, fetch_bytes(url, validator, cd_offset, total - 1).await?))
}

/// Streams `paths` in order through `sink`, reporting whole-percent progress.
fn stream_files(
    paths: &[(std::path::PathBuf, u64)],
    mut sink: impl FnMut(&[u8]) -> std::io::Result<()>,
    mut on_percent: impl FnMut(u32),
) -> Result<()> {
    use std::io::Read;
    let total: u64 = paths
        .iter()
        .filter_map(|(p, skip)| std::fs::metadata(p).ok().map(|m| m.len().saturating_sub(*skip)))
        .sum();
    let mut done = 0u64;
    let mut last = u32::MAX;
    let mut buf = vec![0u8; 1024 * 1024];
    for (path, skip) in paths {
        let mut src = std::fs::File::open(path).with_context(|| format!("couldn't read {}", path.display()))?;
        src.seek(SeekFrom::Start(*skip))?;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sink(&buf[..n])?;
            done += n as u64;
            let pct = (done * 100 / total.max(1)) as u32;
            if pct != last {
                last = pct;
                on_percent(pct);
            }
        }
    }
    Ok(())
}
/// Appends parts 1.. onto `dest`. `starts[i]` is part i's byte offset; a join
/// cut short leaves `dest` a valid prefix, so it resumes from `dest`'s length.
fn join_parts(dest: &Path, starts: &[u64], on_percent: impl FnMut(u32)) -> Result<()> {
    let out = std::fs::OpenOptions::new().append(true).open(dest)?;
    let joined = out.metadata()?.len();
    let parts: Vec<_> = (1..starts.len())
        .filter(|&i| joined < starts[i] + std::fs::metadata(part_path(dest, i)).map(|m| m.len()).unwrap_or(0))
        .map(|i| (part_path(dest, i), joined.saturating_sub(starts[i])))
        .collect();
    let mut out_buffered = std::io::BufWriter::with_capacity(256 * 1024, out);
    stream_files(&parts, |b| out_buffered.write_all(b), on_percent)?;
    out_buffered.flush()?;
    remove_parts(dest);
    Ok(())
}

/// Reads `dest` and its `.partN` files as the one file they make up. Part i
/// sits at byte i * len(dest); `dest` is always exactly part 0 here, because
/// fetch_file_from finishes any half-done join before handing parts over.
/// `live` reads a download still in progress: a read past what is on disk waits for it.
pub struct PartsReader {
    dest: std::path::PathBuf,
    starts: Vec<u64>,
    /// Bytes known to be on disk per part; refreshed when a read gets past them.
    lens: Vec<u64>,
    total: u64,
    pos: u64,
    /// The open part: index, file, and where its cursor is.
    open: Option<(usize, std::fs::File, u64)>,
    tail: Option<(u64, std::sync::Arc<Vec<u8>>)>,
    live: Option<(std::sync::Arc<Overlap>, std::sync::Arc<AtomicBool>)>,
}
impl PartsReader {
    pub fn open(dest: &Path) -> std::io::Result<Self> {
        let mut lens = vec![std::fs::metadata(dest)?.len()];
        lens.extend(extra_parts(dest).map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)));
        // dest is exactly part 0 (fetch_file_from finishes half-done joins), so its length is the chunk;
        // the last part may be longer (split_ranges gives it the remainder) or shorter (segments).
        let chunk = lens[0];
        if chunk == 0 {
            lens.truncate(1);
        }
        let starts: Vec<u64> = (0..lens.len() as u64).map(|i| i * chunk).collect();
        let total = starts[starts.len() - 1] + lens[lens.len() - 1];
        Ok(Self { dest: dest.to_path_buf(), starts, lens, total, pos: 0, open: None, tail: None, live: None })
    }
    /// Reads the download behind `overlap` as it arrives; `cancel` ends a wait.
    pub fn live(dest: &Path, layout: &Layout, overlap: std::sync::Arc<Overlap>, cancel: std::sync::Arc<AtomicBool>) -> Self {
        Self {
            dest: dest.to_path_buf(),
            starts: layout.starts.clone(),
            lens: vec![0; layout.starts.len()],
            total: layout.total,
            pos: 0,
            open: None,
            tail: Some(layout.tail.clone()),
            live: Some((overlap, cancel)),
        }
    }
    /// True once byte `off` of part `i` is on disk. Live, it waits for the download.
    fn available(&mut self, i: usize, off: u64) -> std::io::Result<bool> {
        loop {
            if off < self.lens[i] {
                return Ok(true);
            }
            // the state first: a download that ends right after the refresh still counts as running
            let running = self.live.as_ref().map(|(ov, _)| ov.running());
            self.lens[i] = downloaded_len_of(&self.dest, i);
            if off < self.lens[i] {
                return Ok(true);
            }
            let Some((overlap, cancel)) = &self.live else {
                return Ok(false);
            };
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(std::io::Error::other(crate::install::CANCELLED_MESSAGE));
            }
            if running != Some(true) {
                return Err(std::io::Error::other(if overlap.succeeded() {
                    "the downloaded game data is shorter than expected"
                } else {
                    "the game data download stopped"
                }));
            }
            std::thread::sleep(OVERLAP_POLL);
        }
    }
}
impl std::io::Read for PartsReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::Read;
        let pos = self.pos;
        if pos >= self.total || buf.is_empty() {
            return Ok(0);
        }
        if let Some((at, bytes)) = &self.tail
            && pos >= *at
        {
            let from = (pos - at) as usize;
            let n = buf.len().min(bytes.len().saturating_sub(from));
            buf[..n].copy_from_slice(&bytes[from..from + n]);
            self.pos += n as u64;
            return Ok(n);
        }
        let i = self.starts.partition_point(|&s| s <= pos) - 1;
        let end = self.starts.get(i + 1).copied().unwrap_or(self.total);
        let off = pos - self.starts[i];
        if !self.available(i, off)? {
            return Ok(0);
        }
        if self.open.as_ref().is_none_or(|(open, _, _)| *open != i) {
            self.open = Some((i, std::fs::File::open(part_path(&self.dest, i))?, 0));
        }
        let Some((_, file, cursor)) = self.open.as_mut() else {
            return Ok(0);
        };
        if *cursor != off {
            file.seek(SeekFrom::Start(off))?;
        }
        let want = (buf.len() as u64).min(self.lens[i] - off).min(end - pos) as usize;
        let n = file.read(&mut buf[..want])?;
        *cursor = off + n as u64;
        self.pos += n as u64;
        Ok(n)
    }
}
impl std::io::Seek for PartsReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let next = match to {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(n) => self.total as i128 + n as i128,
            SeekFrom::Current(n) => self.pos as i128 + n as i128,
        };
        if next < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

/// Md5s every byte of the stream exactly once, in order, while the zip reader
/// reads it in roughly that order; `finish` hashes whatever it skipped
/// (the central directory, any gaps) from the first unhashed byte to the end.
///
/// Uses inline incremental hashing with a bounded 64 KiB scratch buffer instead
/// of spawning a dedicated OS thread per extraction.
pub struct HashingReader<R> {
    inner: R,
    pos: u64,
    pub(crate) hashed: u64,
    hasher: md5::Md5,
    scratch: Vec<u8>,
}
const HASH_BUF_SIZE: usize = 64 * 1024;
impl<R: std::io::Read + std::io::Seek> HashingReader<R> {
    pub fn new(inner: R) -> Self {
        use md5::Digest;
        Self {
            inner,
            pos: 0,
            hashed: 0,
            hasher: md5::Md5::new(),
            scratch: vec![0u8; HASH_BUF_SIZE],
        }
    }
    pub fn finish(
        mut self,
        mut on_progress: impl FnMut(u32) -> std::io::Result<()>,
    ) -> std::io::Result<String> {
        use md5::Digest;
        let total = self.inner.seek(SeekFrom::End(0))?;
        self.inner.seek(SeekFrom::Start(self.hashed))?;
        on_progress((self.hashed.saturating_mul(100) / total.max(1)).min(100) as u32)?;
        loop {
            let n = self.inner.read(&mut self.scratch)?;
            if n == 0 {
                break;
            }
            self.hasher.update(&self.scratch[..n]);
            self.hashed += n as u64;
            on_progress((self.hashed.saturating_mul(100) / total.max(1)).min(100) as u32)?;
        }
        on_progress(100)?;
        Ok(format!("{:x}", self.hasher.finalize()))
    }
}
impl<R: std::io::Read> std::io::Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use md5::Digest;
        let n = self.inner.read(buf)?;
        let end = self.pos + n as u64;
        if self.pos <= self.hashed && self.hashed < end {
            self.hasher.update(&buf[(self.hashed - self.pos) as usize..n]);
            self.hashed = end;
        }
        self.pos = end;
        Ok(n)
    }
}
impl<R: std::io::Read + std::io::Seek> std::io::Seek for HashingReader<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        use md5::Digest;
        let target = self.inner.seek(to)?;
        // zip skips each entry's name/extra field with a seek; hash that small gap
        // now, or `hashed` stalls at the first entry and finish() re-reads the whole file.
        if target > self.hashed && target - self.hashed <= HASH_BUF_SIZE as u64 && self.pos >= self.hashed {
            self.inner.seek(SeekFrom::Start(self.hashed))?;
            let gap_len = (target - self.hashed) as usize;
            self.inner.read_exact(&mut self.scratch[..gap_len])?;
            self.hasher.update(&self.scratch[..gap_len]);
            self.hashed = target;
        }
        self.pos = target;
        Ok(self.pos)
    }
}

fn is_vitadb_link(url: &str) -> bool {
    url.contains("/vitadb/get_hb_url.php")
}

/// VitaDB's `get_hb_url.php` only hands out the file to a POST. Ask it once and
/// return where the file really is, so the normal GET path (resume, parallel
/// ranges) downloads it. `None` keeps the original URL.
async fn resolve_vitadb(url: &str) -> Option<String> {
    if !is_vitadb_link(url) {
        return None;
    }
    let resp = crate::net::client().post(url).header(reqwest::header::CONTENT_LENGTH, "0").send().await.ok()?;
    if !resp.status().is_success() {
        crate::install::log_file(&format!("VitaDB link {url} answered {}", resp.status()));
        return None;
    }
    let landed = resp.url().to_string();
    if landed != url && !is_vitadb_link(&landed) {
        // Redirected to the file: stop here, the body is fetched again by GET.
        return Some(landed);
    }
    let small_text = resp.headers().get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/"))
        && resp.content_length().is_none_or(|len| len < 4096);
    if !small_text {
        return None;
    }
    let body = resp.text().await.ok()?;
    let link = body.trim();
    (link.starts_with("http://") || link.starts_with("https://")).then(|| link.to_owned())
}

/// Ends a network wait as soon as ○ is confirmed: connect, probe and backoff
/// never look at the flag themselves. Only wrap futures with no blocking worker.
pub async fn or_cancelled<T>(cancel: &AtomicBool, work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let watch = async {
        while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    match futures_util::future::select(std::pin::pin!(work), std::pin::pin!(watch)).await {
        futures_util::future::Either::Left((result, _)) => result,
        futures_util::future::Either::Right(_) => Err(anyhow::anyhow!(crate::install::CANCELLED_MESSAGE)),
    }
}

pub async fn fetch_file(
    url: &str,
    dest: &Path,
    tx: &watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    cancel: &AtomicBool,
) -> Result<()> {
    let resolved = or_cancelled(cancel, async { Ok(resolve_vitadb(url).await) }).await?;
    let url = resolved.as_deref().unwrap_or(url);
    let Some((nodes, md5)) = or_cancelled(cancel, async { Ok(fastest_archive_node(url).await) }).await? else {
        return fetch_file_from(url, dest, tx, make, cancel, None).await;
    };
    fetch_from_nodes(&nodes, dest, tx, make, cancel, None).await?;
    let Some(expected) = md5 else {
        return Ok(());
    };
    crate::install::log_file("verifying md5");
    let path = dest.to_path_buf();
    let tx_md5 = tx.clone();
    let actual = tokio::task::spawn_blocking(move || {
        use md5::{Digest, Md5};
        let mut hasher = Md5::new();
        stream_files(
            &[(path, 0)],
            |b| {
                hasher.update(b);
                Ok(())
            },
            |percent| {
                let _ = tx_md5.send(crate::install::Progress::Finishing { step: "Verifying", percent });
            },
        )
        .ok()
        .map(|()| format!("{:x}", hasher.finalize()))
    })
    .await
    .ok()
    .flatten();
    crate::install::log_file(&format!("md5 {}", if actual.as_deref() == Some(expected.as_str()) { "ok" } else { "MISMATCH" }));
    if actual.as_deref() != Some(expected.as_str()) {
        let _ = std::fs::remove_file(dest);
        bail!("the download was corrupted (md5 mismatch), please try again");
    }
    Ok(())
}

/// Like `fetch_file`, but for game data: in-order segments left unjoined and no
/// verify. The caller reads them through `PartsReader` (live, while they arrive,
/// via `overlap`) and checks the returned md5 while extracting, so the 3 GB on
/// the memory card is read once, not three times. `overlap` learns how it ended.
pub async fn fetch_parts(
    url: &str,
    dest: &Path,
    tx: &watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    cancel: &AtomicBool,
    overlap: &Overlap,
) -> Result<Option<String>> {
    let result: Result<Option<String>> = async {
        let Some((nodes, md5)) = or_cancelled(cancel, async { Ok(fastest_archive_node(url).await) }).await? else {
            fetch_file_from(url, dest, tx, make, cancel, Some(overlap)).await?;
            return Ok(None);
        };
        fetch_from_nodes(&nodes, dest, tx, make, cancel, Some(overlap)).await?;
        Ok(md5)
    }
    .await;
    overlap.finish(&result);
    result
}

/// Nodes tried after the fastest one fails mid-download; the parts on disk carry over.
const FAILOVER_NODES: usize = 3;

/// `nodes` fastest first: the next one takes over when one fails.
async fn fetch_from_nodes(
    nodes: &[String],
    dest: &Path,
    tx: &watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    cancel: &AtomicBool,
    data: Option<&Overlap>,
) -> Result<()> {
    let mut last_err = anyhow::anyhow!("no download node");
    for (i, node) in nodes.iter().take(FAILOVER_NODES).enumerate() {
        match fetch_file_from(node, dest, tx, make, cancel, data).await {
            Ok(()) => return Ok(()),
            Err(err) if cancel.load(std::sync::atomic::Ordering::Relaxed) => return Err(err),
            Err(err) => {
                crate::install::log_file(&format!("node {} failed: {err:#}", i + 1));
                last_err = err;
            }
        }
    }
    Err(last_err)
}

/// `data`: game data (segments, unjoined, layout published to it); None: a file joined whole.
async fn fetch_file_from(
    url: &str,
    dest: &Path,
    tx: &watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    cancel: &AtomicBool,
    data: Option<&Overlap>,
) -> Result<()> {
    use futures_util::{StreamExt, TryStreamExt};
    wait_for_network(tx, cancel, crate::net::is_online).await?;
    let probe = or_cancelled(cancel, async { Ok(probe_parallel(url).await) }).await?;
    if probe.is_none() {
        crate::install::log_file("parallel: range probe failed, using one connection");
    }
    // shortcut: on-device A/B switch for the connection count (write 1, 2 or 4 to the file); drop once adaptive_parts is tuned.
    let forced = std::fs::read_to_string("ux0:data/vitaforge/force_parts")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|n| (1..=PARALLEL_PARTS).contains(n));
    let part_count = forced.unwrap_or_else(|| probe.as_ref().map_or(PARALLEL_PARTS, |p| adaptive_parts(p.total)));
    let segments = data.is_some();
    // The same part names mean other offsets in the other layout: switching starts the parts over
    // (dest, part 0, is a prefix in both and stays).
    if probe.is_some() && segments != segments_marker(dest).exists() {
        remove_parts(dest);
        if segments {
            let _ = std::fs::write(segments_marker(dest), b"");
        }
    }
    let ranges = probe.as_ref().map(|p| if segments { segment_ranges(p.total) } else { split_ranges(p.total, part_count) });
    // A single-stream partial longer than part 0 can't be split; finish it as one stream.
    let fits = ranges.as_ref().is_some_and(|r| {
        (segments || r.len() == part_count)
            && std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0) <= r[0].1 + 1
    });
    let complete_parts = !segments && ranges.as_ref().is_some_and(|r| {
        r.len() == part_count
            && (0..part_count).all(|i| downloaded_len_of(dest, i) == r[i].1 - r[i].0 + 1 || i == 0)
            && part_path(dest, 1).exists()
    });
    if let (Some(probe), Some(ranges), true) = (probe.as_ref(), ranges.as_ref(), complete_parts && !fits) {
        crate::install::log_file("parallel: resuming an interrupted join");
        let starts: Vec<u64> = ranges.iter().map(|r| r.0).collect();
        let owned = dest.to_path_buf();
        let tx_join = tx.clone();
        tokio::task::spawn_blocking(move || {
            join_parts(&owned, &starts, |percent| {
                let _ = tx_join.send(crate::install::Progress::Finishing { step: "Joining parts", percent });
            })
        })
        .await
        .context("the join worker crashed")??;
        let _ = tx.send(make(probe.total, Some(probe.total), 0));
        return Ok(());
    }
    if let (Some(probe), Some(ranges), true) = (probe, ranges, fits) {
        let base = downloaded_len(dest);
        crate::install::log_file(&format!("parallel: {} parts over {part_count} connections, resuming at {base} bytes", ranges.len()));
        let received = std::sync::atomic::AtomicU64::new(base);
        let last_sent_ms = std::sync::atomic::AtomicU64::new(0);
        let started_at = Instant::now();
        let parts: Vec<_> = (0..ranges.len()).map(|i| part_path(dest, i)).collect();
        let starts: Vec<u64> = ranges.iter().map(|r| r.0).collect();
        let validator = probe.validator.as_deref();
        if let Some(overlap) = data {
            match or_cancelled(cancel, async { Ok(fetch_zip_tail(&probe.final_url, validator, probe.total).await) }).await? {
                Some((at, bytes)) => {
                    crate::install::log_file(&format!("overlap: zip index fetched ({} KB), extracting as segments arrive", bytes.len() / 1024));
                    overlap.publish(Layout { total: probe.total, starts: starts.clone(), tail: (at, std::sync::Arc::new(bytes)) });
                }
                None => crate::install::log_file("overlap: no zip index up front, extracting after the download"),
            }
        }
        let futs = ranges.into_iter().zip(&parts).map(|((start, end), part)| {
            fetch_range_part(
                &probe.final_url,
                validator,
                part,
                start,
                end,
                &received,
                &last_sent_ms,
                tx,
                make,
                started_at,
                probe.total,
                base,
                cancel,
            )
        });
        // In file order, `part_count` at a time: with segments the front of the file is done first.
        // Parts are kept on error so the next try resumes each one.
        or_cancelled(cancel, futures_util::stream::iter(futs).buffered(part_count).try_collect::<Vec<()>>()).await?;
        // Feeds the 2-vs-4-connection decision in adaptive_parts: compare MB/s per part count in the log.
        let secs = started_at.elapsed().as_secs_f64().max(0.001);
        crate::install::log_file(&format!(
            "perf/download {part_count} parts: {:.1} MB in {secs:.1}s = {:.2} MB/s",
            (probe.total - base) as f64 / 1048576.0,
            (probe.total - base) as f64 / 1048576.0 / secs
        ));
        if segments {
            crate::install::log_file("parallel: all parts done");
            let elapsed = eta_elapsed(started_at.elapsed().as_secs_f64(), probe.total, base);
            let _ = tx.send(make(probe.total, Some(probe.total), elapsed));
            return Ok(());
        }
        crate::install::log_file("parallel: all parts done, joining");
        let owned = dest.to_path_buf();
        let tx_join = tx.clone();
        tokio::task::spawn_blocking(move || {
            join_parts(&owned, &starts, |percent| {
                let _ = tx_join.send(crate::install::Progress::Finishing { step: "Joining parts", percent });
            })
        })
        .await
        .context("the join worker crashed")??;
        crate::install::log_file("parallel: joined");
        let elapsed = eta_elapsed(started_at.elapsed().as_secs_f64(), probe.total, base);
        let _ = tx.send(make(probe.total, Some(probe.total), elapsed));
        return Ok(());
    }
    remove_parts(dest);
    let mut sink = FileSink::open(dest)?;
    let mut reporter = ProgressReporter::new(tx, make);
    or_cancelled(cancel, fetch_to(url, &mut sink, &mut reporter, cancel)).await
}

const NETWORK_WAIT: Duration = Duration::from_secs(600);

/// Holds a transfer while the Wi-Fi is down so the outage doesn't burn retries.
/// Callers can cancel: every use sits inside a cancellable wait or checks the flag next.
async fn wait_for_network(
    tx: &watch::Sender<crate::install::Progress>,
    cancel: &AtomicBool,
    online: impl Fn() -> bool,
) -> Result<()> {
    if online() {
        return Ok(());
    }
    crate::install::log_file("network down, download paused");
    let since = Instant::now();
    while !online() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            bail!(crate::install::CANCELLED_MESSAGE);
        }
        if since.elapsed() >= NETWORK_WAIT {
            bail!("no network connection; the download is kept, retry once reconnected");
        }
        let _ = tx.send(crate::install::Progress::WaitingForNetwork);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    crate::install::log_file("network back, resuming");
    Ok(())
}

pub async fn fetch_to(
    url: &str,
    sink: &mut dyn ByteSink,
    rep: &mut ProgressReporter<'_>,
    cancel: &AtomicBool,
) -> Result<()> {
    use futures_util::StreamExt;
    let mut last_err = anyhow::anyhow!("download not attempted");
    let (mut attempt, mut mark) = (0u32, sink.resume_offset());
    for round in 0u32.. {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            bail!(crate::install::CANCELLED_MESSAGE);
        }
        if round > 0 {
            attempt = next_attempt(attempt, sink.resume_offset().saturating_sub(mark));
            if attempt >= MAX_ATTEMPTS {
                break;
            }
            mark = sink.resume_offset();
            tokio::time::sleep(backoff(attempt)).await;
            eprintln!("retrying download (attempt {}): {url}", attempt + 1);
        }
        wait_for_network(rep.tx, cancel, crate::net::is_online).await?;
        let start = sink.resume_offset();
        let mut request = crate::net::client().get(url);
        if start > 0 {
            request = request.header("Range", format!("bytes={start}-"));
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                last_err = anyhow::Error::new(err).context("couldn't reach the download server");
                continue;
            }
        };
        let status = response.status();
        let content_range = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_length = response.content_length();
        let plan = match plan_resume(start, status, content_range.as_deref(), content_length) {
            Ok(plan) => plan,
            Err(err) => {
                last_err = err;
                continue;
            }
        };
        let total = match plan {
            ResumePlan::AlreadyDone => return Ok(()),
            ResumePlan::Restart { total } => {
                if let Err(err) = sink.reset() {
                    last_err = err;
                    continue;
                }
                total
            }
            ResumePlan::Continue { total, .. } => total,
        };
        let mut received = sink.resume_offset();
        let mut stream = response.bytes_stream();
        let mut attempt_failed = false;
        loop {
            // A stalled socket otherwise sits for the client's 30 s read timeout before the retry starts.
            let next = match tokio::time::timeout(STALL_TIMEOUT, stream.next()).await {
                Ok(next) => next,
                Err(_) => {
                    last_err = anyhow::anyhow!("the download stalled");
                    attempt_failed = true;
                    break;
                }
            };
            let Some(chunk) = next else { break };
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                bail!(crate::install::CANCELLED_MESSAGE);
            }
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(err) => {
                    last_err = anyhow::Error::new(err).context("the download was interrupted");
                    attempt_failed = true;
                    break;
                }
            };
            if let Err(err) = sink.write(&chunk) {
                last_err = err;
                attempt_failed = true;
                break;
            }
            received += chunk.len() as u64;
            rep.record(received, total);
        }
        // A clean close before Content-Length is a cut connection, not success: retry and resume.
        if !attempt_failed && total.is_some_and(|t| received < t) {
            last_err = anyhow::anyhow!("the download was cut short ({received} of {} bytes)", total.unwrap_or(0));
            crate::install::log_file(&format!("download: truncated at {received}/{total:?}, retrying"));
            attempt_failed = true;
        }
        if !attempt_failed {
            return Ok(());
        }
    }
    Err(last_err)
}
#[cfg(test)]
mod vitadb_tests {
    #[tokio::test]
    async fn cancel_ends_a_hung_wait() {
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let err = super::or_cancelled(&cancel, std::future::pending::<anyhow::Result<()>>()).await.unwrap_err();
        assert_eq!(err.to_string(), crate::install::CANCELLED_MESSAGE);
    }

    #[test]
    fn only_vitadb_redirector_links_are_resolved() {
        assert!(super::is_vitadb_link("https://www.rinnegatamante.eu/vitadb/get_hb_url.php?id=245"));
        assert!(!super::is_vitadb_link("https://github.com/x/y/releases/download/1/a.vpk"));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn offline_pauses_until_the_link_returns() {
        let (tx, rx) = watch::channel(crate::install::Progress::Resolving);
        let cancel = AtomicBool::new(false);
        let checks = std::cell::Cell::new(0);
        wait_for_network(&tx, &cancel, || { checks.set(checks.get() + 1); checks.get() > 2 }).await.unwrap();
        assert_eq!(*rx.borrow(), crate::install::Progress::WaitingForNetwork);
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(wait_for_network(&tx, &cancel, || false).await.is_err());
    }
    #[test]
    fn join_parts_appends_in_order_and_cleans_up() {
        let dest = std::env::temp_dir().join(format!("vf_join_{}", std::process::id()));
        std::fs::write(&dest, b"aa").unwrap();
        for i in 1..PARALLEL_PARTS {
            std::fs::write(part_path(&dest, i), format!("{i}{i}")).unwrap();
        }
        assert_eq!(downloaded_len(&dest), 2 * PARALLEL_PARTS as u64);
        join_parts(&dest, &[0, 2, 4, 6], |_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"aa112233");
        // A join cut off one byte into part 2 picks up from there.
        std::fs::write(&dest, b"aa112").unwrap();
        for i in 1..PARALLEL_PARTS {
            std::fs::write(part_path(&dest, i), format!("{i}{i}")).unwrap();
        }
        join_parts(&dest, &[0, 2, 4, 6], |_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"aa112233");
        assert!(!part_path(&dest, 1).exists());
        let _ = std::fs::remove_file(&dest);
    }
    #[test]
    fn parts_reader_reads_two_part_layout() {
        use std::io::Read;
        let dest = std::env::temp_dir().join(format!("vf_reader_2_{}", std::process::id()));
        std::fs::write(&dest, b"aaaa").unwrap();
        std::fs::write(part_path(&dest, 1), b"bbbbb").unwrap();
        let mut out = Vec::new();
        PartsReader::open(&dest).unwrap().read_to_end(&mut out).unwrap();
        assert_eq!(out, b"aaaabbbbb");
        remove_parts(&dest);
        let _ = std::fs::remove_file(&dest);
    }
    #[test]
    fn join_parts_handles_fewer_than_max_parts() {
        let dest = std::env::temp_dir().join(format!("vf_join_2_{}", std::process::id()));
        std::fs::write(&dest, b"aa").unwrap();
        std::fs::write(part_path(&dest, 1), b"11").unwrap();
        join_parts(&dest, &[0, 2], |_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"aa11");
        assert!(!part_path(&dest, 1).exists());
        let _ = std::fs::remove_file(&dest);
    }
    #[test]
    fn eta_elapsed_ignores_resumed_bytes() {
        // 100 s for 1 GB fresh on top of 2 GB resumed: 3 GB at the fresh rate is 300 s.
        assert_eq!(eta_elapsed(100.0, 3_000, 2_000), 300);
        assert_eq!(eta_elapsed(100.0, 1_000, 0), 100);
    }
    #[test]
    fn archive_parts_splits_id_and_encoded_file() {
        assert_eq!(super::archive_parts("https://archive.org/download/pack/a.zip/a.nds"), None);
        assert_eq!(
            archive_parts("https://archive.org/download/mkwiita/Game%20Files.zip"),
            Some(("mkwiita".into(), "Game%20Files.zip".into()))
        );
        assert_eq!(archive_parts("https://github.com/a/b/releases/x.zip"), None);
        assert_eq!(archive_parts("https://archive.org/download/onlyid"), None);
    }
    #[test]
    fn retry_budget_resets_after_real_progress() {
        assert_eq!(next_attempt(0, 0), 1);
        assert_eq!(next_attempt(3, RETRY_RESET_BYTES - 1), 4);
        assert_eq!(next_attempt(4, RETRY_RESET_BYTES), 1);
    }
    #[test]
    fn nodes_rank_fastest_first() {
        let ranked = rank_nodes(vec![(10.0, "slow".into()), (90.0, "fast".into()), (40.0, "mid".into())]);
        assert_eq!(ranked, ["fast", "mid", "slow"]);
    }
    #[test]
    fn segments_cover_the_file_in_order() {
        let total = 2 * SEGMENT_BYTES + 5;
        assert_eq!(
            segment_ranges(total),
            vec![(0, SEGMENT_BYTES - 1), (SEGMENT_BYTES, 2 * SEGMENT_BYTES - 1), (2 * SEGMENT_BYTES, total - 1)]
        );
        assert_eq!(segment_ranges(10), vec![(0, 9)]);
    }
    #[test]
    fn eocd_reads_the_end_record_past_a_comment() {
        let mut zip = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip));
            w.start_file("a.txt", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"hello").unwrap();
            w.set_comment("trailing comment");
            w.finish().unwrap();
        }
        let (count, cd_size, cd_offset) = eocd(&zip).unwrap();
        assert_eq!(count, 1);
        assert_eq!(&zip[cd_offset as usize..cd_offset as usize + 4], &0x0201_4b50u32.to_le_bytes());
        assert!(cd_size > 0);
        assert_eq!(eocd(b"not a zip at all, nothing here to find"), None);
    }
    /// A writer thread appends segments in pieces while the reader follows; the tail comes from memory.
    #[test]
    fn live_parts_reader_follows_a_download() {
        use std::io::Read;
        use std::sync::Arc;
        let dir = std::env::temp_dir().join(format!("vf_live_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("data.zip");
        let bytes: Vec<u8> = (0..3500u32).map(|i| (i % 251) as u8).collect();
        let chunk = 1000u64;
        let starts: Vec<u64> = (0..4).map(|i| i * chunk).collect();
        let overlap = Arc::new(Overlap::default());
        overlap.publish(Layout { total: 3500, starts, tail: (3200, Arc::new(bytes[3200..].to_vec())) });
        let writer = {
            let (overlap, dest, bytes) = (overlap.clone(), dest.clone(), bytes.clone());
            std::thread::spawn(move || {
                for (i, seg) in bytes.chunks(chunk as usize).enumerate() {
                    let mut file = std::fs::File::create(part_path(&dest, i)).unwrap();
                    for piece in seg.chunks(300) {
                        file.write_all(piece).unwrap();
                        file.flush().unwrap();
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                overlap.finish(&Ok(None));
            })
        };
        let layout = overlap.wait_layout(&AtomicBool::new(false)).unwrap();
        let mut out = Vec::new();
        PartsReader::live(&dest, &layout, overlap.clone(), Arc::new(AtomicBool::new(false))).read_to_end(&mut out).unwrap();
        writer.join().unwrap();
        assert_eq!(out, bytes);

        // a download that stops short is an error, not a silent end of file
        remove_parts(&dest);
        std::fs::write(&dest, &bytes[..500]).unwrap();
        let failed = Arc::new(Overlap::default());
        failed.finish(&Err(anyhow::anyhow!("cut")));
        let mut reader = PartsReader::live(&dest, &layout, failed, Arc::new(AtomicBool::new(false)));
        assert!(reader.read_to_end(&mut Vec::new()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn remove_parts_clears_every_segment_and_the_marker() {
        let dir = std::env::temp_dir().join(format!("vf_rmparts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("data.zip");
        for i in 0..12 {
            std::fs::write(part_path(&dest, i), b"x").unwrap();
        }
        std::fs::write(segments_marker(&dest), b"").unwrap();
        std::fs::write(dir.join("data.zip.url"), b"keep").unwrap();
        assert_eq!(downloaded_len(&dest), 12);
        remove_parts(&dest);
        assert!(dest.exists() && dir.join("data.zip.url").exists());
        assert!(!part_path(&dest, 11).exists() && !segments_marker(&dest).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn split_ranges_covers_exact_total_without_gaps() {
        assert_eq!(
            split_ranges(100, 4),
            vec![(0, 24), (25, 49), (50, 74), (75, 99)]
        );
        assert_eq!(
            split_ranges(103, 4),
            vec![(0, 24), (25, 49), (50, 74), (75, 102)]
        );
    }
    #[test]
    fn partial_content_resumes_from_existing_bytes() {
        let plan = plan_resume(
            1000,
            reqwest::StatusCode::PARTIAL_CONTENT,
            Some("bytes 1000-4999/5000"),
            None,
        )
        .unwrap();
        assert_eq!(
            plan,
            ResumePlan::Continue {
                from: 1000,
                total: Some(5000)
            }
        );
    }
    #[test]
    fn ok_status_restarts_even_with_existing_bytes() {
        let plan = plan_resume(1000, reqwest::StatusCode::OK, None, Some(5000)).unwrap();
        assert_eq!(plan, ResumePlan::Restart { total: Some(5000) });
    }
    #[test]
    fn range_not_satisfiable_with_matching_total_is_already_done() {
        let plan = plan_resume(
            5000,
            reqwest::StatusCode::RANGE_NOT_SATISFIABLE,
            Some("bytes */5000"),
            None,
        )
        .unwrap();
        assert_eq!(plan, ResumePlan::AlreadyDone);
    }
    #[test]
    fn range_not_satisfiable_with_mismatched_total_restarts() {
        let plan = plan_resume(
            9000,
            reqwest::StatusCode::RANGE_NOT_SATISFIABLE,
            Some("bytes */5000"),
            None,
        )
        .unwrap();
        assert_eq!(plan, ResumePlan::Restart { total: Some(5000) });
    }
    #[test]
    fn other_status_is_an_error() {
        assert!(plan_resume(0, reqwest::StatusCode::NOT_FOUND, None, None).is_err());
    }
    #[test]
    fn file_sink_reset_truncates_and_reports_zero() {
        let dir = std::env::temp_dir().join(format!("vitaforge_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sink.bin");
        let mut sink = FileSink::open(&path).unwrap();
        sink.write(b"hello").unwrap();
        assert_eq!(sink.resume_offset(), 5);
        sink.reset().unwrap();
        assert_eq!(sink.resume_offset(), 0);
        assert_eq!(std::fs::read(&path).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn file_sink_reopen_does_not_truncate() {
        let dir = std::env::temp_dir().join(format!("vitaforge_test2_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sink.bin");
        {
            let mut sink = FileSink::open(&path).unwrap();
            sink.write(b"hello world").unwrap();
        }
        let sink = FileSink::open(&path).unwrap();
        assert_eq!(sink.resume_offset(), 11);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn adaptive_parts_scales_with_size() {
        assert_eq!(adaptive_parts(512 * 1024), 1);
        assert_eq!(adaptive_parts(2 * 1024 * 1024), 2);
        assert_eq!(adaptive_parts(16 * 1024 * 1024), PARALLEL_PARTS);
    }
    #[test]
    fn extract_validator_prefers_strong_etag_over_last_modified() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert(reqwest::header::ETAG, "\"abc\"".parse().unwrap());
        h.insert(reqwest::header::LAST_MODIFIED, "Wed, 21 Oct 2026 07:28:00 GMT".parse().unwrap());
        assert_eq!(extract_validator(&h).as_deref(), Some("\"abc\""));
        h.insert(reqwest::header::ETAG, "W/\"weak\"".parse().unwrap());
        assert_eq!(extract_validator(&h).as_deref(), Some("Wed, 21 Oct 2026 07:28:00 GMT"));
    }
}
