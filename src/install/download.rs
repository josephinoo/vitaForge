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
    for attempt in 0u32..MAX_ATTEMPTS {
        if cancel.load(Ordering::Relaxed) {
            bail!(crate::install::CANCELLED_MESSAGE);
        }
        if attempt > 0 {
            let backoff = Duration::from_secs(2u64.saturating_pow(attempt)).min(MAX_BACKOFF);
            tokio::time::sleep(backoff).await;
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
/// can differ 8x. Like PSVitaAlive: list the item's nodes, time a 256 KB range
/// from each, and download from the fastest. None keeps the original url.
/// Nodes are fetched over plain http (TLS decrypt was the Vita's CPU ceiling);
/// the md5 from the https metadata is returned so the file can be verified.
async fn fastest_archive_node(url: &str) -> Option<(String, Option<String>)> {
    use futures_util::StreamExt;
    const PROBE_BYTES: usize = 256 * 1024;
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
    let md5 = meta["files"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["name"].as_str() == Some(&*name))
        .and_then(|f| f["md5"].as_str())
        .map(str::to_owned);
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
    let mut results: Vec<Option<(f64, String)>> = Vec::new();
    for batch in hosts.chunks(3) {
        results.extend(futures_util::future::join_all(batch.iter().map(|&host| async move {
            let candidate = format!("{scheme}://{host}{dir}/{file}");
            let started = Instant::now();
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
                let mut got = 0usize;
                let mut stream = resp.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    got += chunk.ok()?.len();
                }
                (got > 0).then_some(got)
            };
            let Ok(Some(got)) = tokio::time::timeout(Duration::from_secs(12), probe).await else {
                crate::install::log_file(&format!("archive node {host}: probe failed"));
                return None;
            };
            let speed = got as f64 / started.elapsed().as_secs_f64().max(0.001);
            crate::install::log_file(&format!("archive node {host}: {:.0} KB/s", speed / 1024.0));
            Some((speed, candidate))
        }))
        .await);
    }
    let best = results.into_iter().flatten().max_by(|a, b| a.0.total_cmp(&b.0));
    best.map(|(_, u)| (u, md5))
}

/// Range part `i` of `dest`. Vita's ux0 can't grow a file past its end
/// (EINVAL from ftruncate and from seek+write), so each parallel part streams
/// into its own file; part 0 is `dest` itself, so a single-stream partial is
/// its prefix. The rest are appended onto `dest` once all parts finish.
pub fn part_path(dest: &Path, i: usize) -> std::path::PathBuf {
    if i == 0 {
        dest.to_path_buf()
    } else {
        std::path::PathBuf::from(format!("{}.part{i}", dest.display()))
    }
}
pub fn remove_parts(dest: &Path) {
    for i in 1..PARALLEL_PARTS {
        let _ = std::fs::remove_file(part_path(dest, i));
    }
}
/// Bytes on disk for `dest` across all its parts.
fn downloaded_len_of(dest: &Path, i: usize) -> u64 {
    std::fs::metadata(part_path(dest, i)).map(|m| m.len()).unwrap_or(0)
}
pub fn downloaded_len(dest: &Path) -> u64 {
    (0..PARALLEL_PARTS)
        .map(|i| std::fs::metadata(part_path(dest, i)).map(|m| m.len()).unwrap_or(0))
        .sum()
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
pub struct PartsReader {
    files: Vec<(std::fs::File, u64, u64, u64)>,
    pos: u64,
    total: u64,
}
impl PartsReader {
    pub fn open(dest: &Path) -> std::io::Result<Self> {
        let lens: Vec<u64> = (0..PARALLEL_PARTS).map(|i| downloaded_len_of(dest, i)).collect();
        let mut files = vec![(std::fs::File::open(dest)?, 0, lens[0], 0)];
        // 1, 2 or 4 parts (adaptive_parts): count the part files actually on disk.
        let parts = (1..PARALLEL_PARTS).take_while(|&i| part_path(dest, i).exists()).count() + 1;
        if parts > 1 {
            // dest is exactly part 0 (fetch_file_from finishes half-done joins), so its length is the chunk;
            // the last part may be longer (split_ranges gives it the remainder).
            let chunk = lens[0];
            for i in 1..parts {
                files.push((std::fs::File::open(part_path(dest, i))?, i as u64 * chunk, lens[i], 0));
            }
        }
        let total = files.iter().map(|(_, start, len, _)| start + len).max().unwrap_or(0);
        Ok(Self { files, pos: 0, total })
    }
}
impl std::io::Read for PartsReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = self.pos;
        let Some((file, start, len, cursor)) = self.files.iter_mut().find(|(_, s, l, _)| pos >= *s && pos < *s + *l) else {
            return Ok(0);
        };
        let off = pos - *start;
        if *cursor != off {
            file.seek(SeekFrom::Start(off))?;
        }
        let want = buf.len().min((*len - off) as usize);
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
pub struct HashingReader<R> {
    inner: R,
    pos: u64,
    pub(crate) hashed: u64,
    hasher: Md5Worker,
}
struct Md5Worker {
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    rx_free: std::sync::mpsc::Receiver<Vec<u8>>,
    handle: std::thread::JoinHandle<String>,
}
impl Md5Worker {
    fn new() -> Self {
        const SLOTS: usize = 4;
        const BUF_SIZE: usize = 64 * 1024;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(SLOTS);
        let (tx_free, rx_free) = std::sync::mpsc::sync_channel::<Vec<u8>>(SLOTS);
        for _ in 0..SLOTS {
            let _ = tx_free.send(vec![0u8; BUF_SIZE]);
        }
        let handle = std::thread::spawn(move || {
            use md5::Digest;
            let mut hasher = md5::Md5::new();
            for mut chunk in rx {
                hasher.update(&chunk);
                if chunk.capacity() >= BUF_SIZE {
                    chunk.clear();
                    let _ = tx_free.try_send(chunk);
                }
            }
            format!("{:x}", hasher.finalize())
        });
        Self { tx, rx_free, handle }
    }
    fn update(&self, data: &[u8]) {
        let mut buf = self.rx_free.try_recv().unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(data);
        if self.tx.send(buf).is_err() {
            // worker has stopped or panicked
        }
    }
    fn finalize(self) -> std::io::Result<String> {
        drop(self.tx);
        self.handle.join().map_err(|_| std::io::Error::other("md5 worker panicked"))
    }
}
impl<R: std::io::Read + std::io::Seek> HashingReader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, pos: 0, hashed: 0, hasher: Md5Worker::new() }
    }
    pub fn finish(
        mut self,
        mut on_progress: impl FnMut(u32) -> std::io::Result<()>,
    ) -> std::io::Result<String> {
        let total = self.inner.seek(SeekFrom::End(0))?;
        self.inner.seek(SeekFrom::Start(self.hashed))?;
        on_progress((self.hashed.saturating_mul(100) / total.max(1)).min(100) as u32)?;
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = self.inner.read(&mut buf)?;
            if n == 0 {
                break;
            }
            self.hasher.update(&buf[..n]);
            self.hashed += n as u64;
            on_progress((self.hashed.saturating_mul(100) / total.max(1)).min(100) as u32)?;
        }
        on_progress(100)?;
        self.hasher.finalize()
    }
}
impl<R: std::io::Read> std::io::Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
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
        let target = self.inner.seek(to)?;
        // zip skips each entry's name/extra field with a seek; hash that small gap
        // now, or `hashed` stalls at the first entry and finish() re-reads the whole file.
        if target > self.hashed && target - self.hashed <= 64 * 1024 && self.pos >= self.hashed {
            self.inner.seek(SeekFrom::Start(self.hashed))?;
            let mut gap = vec![0u8; (target - self.hashed) as usize];
            self.inner.read_exact(&mut gap)?;
            self.hasher.update(&gap);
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
    let Some((node_url, md5)) = or_cancelled(cancel, async { Ok(fastest_archive_node(url).await) }).await? else {
        return fetch_file_from(url, dest, tx, make, cancel, true).await;
    };
    fetch_file_from(&node_url, dest, tx, make, cancel, true).await?;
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

/// Like `fetch_file`, but leaves parallel parts unjoined and doesn't verify:
/// the caller reads them through `PartsReader` and checks the returned md5
/// while extracting, so the 3 GB on the memory card is read once, not three times.
pub async fn fetch_parts(
    url: &str,
    dest: &Path,
    tx: &watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    cancel: &AtomicBool,
) -> Result<Option<String>> {
    let Some((node_url, md5)) = or_cancelled(cancel, async { Ok(fastest_archive_node(url).await) }).await? else {
        fetch_file_from(url, dest, tx, make, cancel, false).await?;
        return Ok(None);
    };
    fetch_file_from(&node_url, dest, tx, make, cancel, false).await?;
    Ok(md5)
}

async fn fetch_file_from(
    url: &str,
    dest: &Path,
    tx: &watch::Sender<crate::install::Progress>,
    make: fn(u64, Option<u64>, u32) -> crate::install::Progress,
    cancel: &AtomicBool,
    join: bool,
) -> Result<()> {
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
    let ranges = probe.as_ref().map(|p| split_ranges(p.total, part_count));
    // A single-stream partial longer than part 0 can't be split; finish it as one stream.
    let fits = ranges.as_ref().is_some_and(|r| {
        r.len() == part_count
            && std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0) <= r[0].1 + 1
    });
    let complete_parts = ranges.as_ref().is_some_and(|r| {
        r.len() == part_count
            && (0..part_count).all(|i| downloaded_len_of(dest, i) == r[i].1 - r[i].0 + 1 || i == 0)
            && part_path(dest, 1).exists()
    });
    if let (Some(probe), Some(ranges), true) = (probe.as_ref(), ranges.as_ref(), complete_parts && !fits) {
        // Always finish a half-done join, even when the caller reads parts: PartsReader needs dest == part 0.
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
        crate::install::log_file(&format!("parallel: {part_count} part files, resuming at {base} bytes"));
        let received = std::sync::atomic::AtomicU64::new(base);
        let last_sent_ms = std::sync::atomic::AtomicU64::new(0);
        let started_at = Instant::now();
        let parts: Vec<_> = (0..part_count).map(|i| part_path(dest, i)).collect();
        let starts: Vec<u64> = ranges.iter().map(|r| r.0).collect();
        let validator = probe.validator.as_deref();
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
        // Parts are kept on error so the next try resumes each one.
        or_cancelled(cancel, futures_util::future::try_join_all(futs)).await?;
        // Feeds the 2-vs-4-connection decision in adaptive_parts: compare MB/s per part count in the log.
        let secs = started_at.elapsed().as_secs_f64().max(0.001);
        crate::install::log_file(&format!(
            "perf/download {part_count} parts: {:.1} MB in {secs:.1}s = {:.2} MB/s",
            (probe.total - base) as f64 / 1048576.0,
            (probe.total - base) as f64 / 1048576.0 / secs
        ));
        if !join {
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
    for attempt in 0u32..MAX_ATTEMPTS {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            bail!(crate::install::CANCELLED_MESSAGE);
        }
        if attempt > 0 {
            let backoff = Duration::from_secs(2u64.saturating_pow(attempt)).min(MAX_BACKOFF);
            tokio::time::sleep(backoff).await;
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
