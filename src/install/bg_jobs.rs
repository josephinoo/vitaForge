//! Queue shared with the shell plugin (`plugin/`), which downloads and extracts
//! while VitaForge is closed. Same file protocol as `plugin/jobs.h`:
//!   <id>.job    written here, never modified afterwards
//!   <id>.state  written by the plugin (atomic tmp + rename)
//!   <id>.ctl    "pause" | "resume" | "cancel", written here, consumed by the plugin
//!   heartbeat   unix time, rewritten by the plugin about every 2 s
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Where jobs live on the console (the plugin watches this exact directory).
pub const QUEUE_DIR: &str = "ux0:data/vitaforge/bg";
/// Loopback port the plugin serves native-bar downloads on (`proxy_vita.h`).
pub const PROXY_PORT: u16 = 19851;
/// The plugin is considered running if its heartbeat is newer than this.
const ALIVE_SECS: u64 = 330; // idle plugin heartbeats every 5 min (plugin.c); the proxy ping is checked first

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// zip saved at `dest`, extracted into `extract_to`, then deleted
    Data,
    /// VPK downloaded and promoted directly to LiveArea by the plugin
    Vpk,
    /// VPK downloaded and kept at `dest`; user installs it from VitaForge's Downloads Manager
    VpkOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub url: String,
    pub dest: String,
    pub extract_to: String,
    pub name: String,
    pub md5: String,
    pub kind: Kind,
    pub size: u64,
    pub overwrite: bool,
    /// The app this job installs (or belongs to, for data); lets the queue offer "Open". May be empty.
    pub title_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Queued,
    Downloading,
    Paused,
    Verifying,
    Extracting,
    Completed,
    Failed,
    Cancelled,
}

impl Status {
    fn parse(text: &str) -> Status {
        match text {
            "queued" => Status::Queued,
            "downloading" => Status::Downloading,
            "paused" => Status::Paused,
            "verifying" => Status::Verifying,
            // moving the extracted data into place: still "extracting" to the user
            "extracting" | "committing" => Status::Extracting,
            "completed" => Status::Completed,
            "cancelled" => Status::Cancelled,
            _ => Status::Failed,
        }
    }
    #[allow(dead_code)]
    pub fn is_final(self) -> bool {
        matches!(self, Status::Completed | Status::Failed | Status::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub status: Status,
    pub downloaded: u64,
    pub total: u64,
    pub extract_done: u64,
    pub extract_total: u64,
    pub updated: u64,
    pub error: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Pause,
    Resume,
    Cancel,
}

fn get<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(|value| value.trim_end_matches('\r'))
}

fn num(text: &str, key: &str) -> u64 {
    get(text, key).and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// A value must stay on one line or the plugin's parser would misread the file.
fn one_line(value: &str) -> Result<&str> {
    anyhow::ensure!(!value.contains('\n') && !value.contains('\r'), "job field has a line break");
    Ok(value)
}

/// Words the plugin puts in its notifications, in the app's language (plugin worker.c load_strings).
pub fn write_strings(lang: crate::app::i18n::Language) {
    let keys = [
        ("downloading", "dl-phase-downloading"),
        ("installing", "dl-phase-installing"),
        ("installed", "dl-phase-installed"),
        ("ready", "bg-open-to-install"),
        ("paused", "dl-phase-paused"),
        ("cancelled", "dl-phase-cancelled"),
        ("failed", "dl-phase-failed"),
        ("pause_q", "bg-pause-question"),
        ("wait_close", "bg-wait-close"),
    ];
    let body: String = keys.iter().map(|(key, id)| format!("{key}={}\n", lang.tr(id).replace('\n', " "))).collect();
    let target = Path::new(QUEUE_DIR).join("strings.txt");
    let _ = std::fs::create_dir_all(QUEUE_DIR);
    let _ = std::fs::remove_file(&target); // ux0 won't rename over an existing file
    let _ = write_atomic(&target, &body);
}

fn path(dir: &Path, id: &str, ext: &str) -> PathBuf {
    dir.join(format!("{id}.{ext}"))
}

/// tmp + rename: the plugin never sees a half-written job.
fn write_atomic(target: &Path, body: &str) -> Result<()> {
    let tmp = target.with_extension("tmp");
    std::fs::write(&tmp, body).with_context(|| format!("couldn't write {}", tmp.display()))?;
    std::fs::rename(&tmp, target).with_context(|| format!("couldn't publish {}", target.display()))
}

/// Queues a job; returns its id. The plugin picks it up within ~2 s.
/// SceShell draws notification icons from ux0:bgdl/ (PSVitaHub's path); one under
/// ux0:data showed another app's logo on device (2026-12-05). Mirrors plugin worker.c job_icon().
fn notice_icon(id: &str) -> String {
    format!("ux0:bgdl/vitaforge_{id}.png")
}

fn stage_icon(dir: &Path, id: &str) {
    let _ = std::fs::copy("ux0:data/vitaforge/bgdl_icon.png", path(dir, id, "png"));
    let _ = std::fs::copy("ux0:data/vitaforge/bgdl_icon.png", notice_icon(id));
}


/// Queues a job whose bytes the native download bar fetches; returns the id and the
/// loopback URL to hand to SceDownload. The size is required: the proxy announces it.
pub fn enqueue_native(dir: &Path, job: &Job) -> Result<(String, String)> {
    anyhow::ensure!(job.size > 0, "a native-bar download needs its size");
    let id = enqueue_with(dir, job, 1)?;
    // Per-job notification icon: the shared staged icon is overwritten by the next enqueue.
    stage_icon(dir, &id);
    let url = format!("http://127.0.0.1:{PROXY_PORT}/dl/{id}.jpg");
    Ok((id, url))
}

/// Size of the stand-in file old progress-only LiveArea cards downloaded (plugin bgproxy.h MIRROR_SIZE).
pub const MIRROR_SIZE: u64 = 1024 * 1024;

/// Queues a job the plugin downloads itself; it shows its own progress notification
/// (real size, no LiveArea card). Returns the id.
pub fn enqueue(dir: &Path, job: &Job) -> Result<String> {
    let id = enqueue_with(dir, job, 0)?;
    stage_icon(dir, &id);
    Ok(id)
}

/// Removes every file of job `id` (job, plugin state, native-bar folder record).
pub fn forget(dir: &Path, id: &str) {
    for ext in ["job", "state", "folder", "ctl", "png", "entry"] {
        let _ = std::fs::remove_file(path(dir, id, ext));
    }
    let _ = std::fs::remove_file(notice_icon(id));
}

/// Forgets a job that SceDownload refused.
pub fn discard(dir: &Path, id: &str) {
    let _ = std::fs::remove_file(path(dir, id, "job"));
    let _ = std::fs::remove_file(path(dir, id, "png"));
    let _ = std::fs::remove_file(notice_icon(id));
}

/// Clock-independent loopback handshake to verify `vitaforge_bg.suprx` is listening.
pub fn proxy_ping() -> bool {
    proxy_get("/ping")
}

/// Wakes the plugin's idle worker so a new job or command is seen at once; the plugin
/// sleeps until kicked (5 min safety timeout) instead of polling the queue.
pub fn kick() {
    #[cfg(target_os = "vita")]
    let _ = proxy_get("/kick");
}

fn proxy_get(what: &str) -> bool {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::Duration;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, PROXY_PORT));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    if stream
        .write_all(format!("GET {what} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes())
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 256];
    let n = stream.read(&mut buf).unwrap_or(0);
    std::str::from_utf8(&buf[..n]).is_ok_and(|s| s.contains("X-VitaForge-BG: 1"))
}

/// The plugin runs and its export hook is installed.
pub fn native_ready(dir: &Path, now_unix: u64) -> bool {
    if !dir.join("hook").exists() {
        return false;
    }
    #[cfg(target_os = "vita")]
    {
        proxy_ping() || plugin_alive(dir, now_unix)
    }
    #[cfg(not(target_os = "vita"))]
    {
        plugin_alive(dir, now_unix)
    }
}

/// Millisecond stamp, never repeated: "Update all" queues several jobs in the same millisecond,
/// and two jobs sharing an id would overwrite each other's files.
fn unique_id(now_ms: u64) -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut last = LAST.load(std::sync::atomic::Ordering::Acquire);
    loop {
        let id = now_ms.max(last + 1);
        match LAST.compare_exchange(last, id, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire) {
            Ok(_) => return id,
            Err(seen) => last = seen,
        }
    }
}

fn enqueue_with(dir: &Path, job: &Job, bgdl: u8) -> Result<String> {
    std::fs::create_dir_all(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
    // a job needs the plugin running; if it can't start now the job waits in the queue for it
    #[cfg(target_os = "vita")]
    if let Err(err) = super::bg_plugin::ensure_loaded() {
        super::log_file(&format!("background plugin not loaded: {err:#}"));
    }
    let id = format!("{:x}", unique_id(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as u64));
    let body = format!(
        "url={}\ndest={}\nextract_to={}\nname={}\nmd5={}\nkind={}\nsize={}\noverwrite={}\ncreated={}\nbgdl={}\ntitle_id={}\n",
        one_line(&job.url)?,
        one_line(&job.dest)?,
        one_line(&job.extract_to)?,
        one_line(&job.name)?,
        one_line(&job.md5)?,
        match job.kind {
            Kind::Data => "data",
            Kind::Vpk => "vpk",
            Kind::VpkOnly => "vpk_only",
        },
        job.size,
        u8::from(job.overwrite),
        id,
        bgdl,
        one_line(&job.title_id)?,
    );
    write_atomic(&path(dir, &id, "job"), &body)?;
    kick();
    Ok(id)
}

pub fn read_job(dir: &Path, id: &str) -> Option<Job> {
    let text = std::fs::read_to_string(path(dir, id, "job")).ok()?;
    Some(Job {
        url: get(&text, "url")?.to_string(),
        dest: get(&text, "dest")?.to_string(),
        extract_to: get(&text, "extract_to").unwrap_or("").to_string(),
        name: get(&text, "name").unwrap_or("").to_string(),
        md5: get(&text, "md5").unwrap_or("").to_string(),
        kind: match get(&text, "kind") {
            Some("vpk") => Kind::Vpk,
            Some("vpk_only") => Kind::VpkOnly,
            _ => Kind::Data,
        },
        size: num(&text, "size"),
        overwrite: get(&text, "overwrite") == Some("1"),
        title_id: get(&text, "title_id").unwrap_or("").to_string(),
    })
}

/// `None` until the plugin has seen the job (so show it as "queued").
pub fn read_state(dir: &Path, id: &str) -> Option<State> {
    let text = std::fs::read_to_string(path(dir, id, "state")).ok()?;
    Some(State {
        status: Status::parse(get(&text, "status").unwrap_or("")),
        downloaded: num(&text, "downloaded"),
        total: num(&text, "total"),
        extract_done: num(&text, "extract_done"),
        extract_total: num(&text, "extract_total"),
        updated: num(&text, "updated"),
        error: get(&text, "error").unwrap_or("").to_string(),
    })
}

/// Job ids, newest first (ids are hex millisecond timestamps).
pub fn list(dir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".job").map(str::to_string))
        .collect();
    ids.sort_by_key(|id| std::cmp::Reverse((id.len(), id.clone())));
    ids
}

pub fn control(dir: &Path, id: &str, action: Control) -> Result<()> {
    let word = match action {
        Control::Pause => "pause",
        Control::Resume => "resume",
        Control::Cancel => "cancel",
    };
    // plain write: replacing an existing .ctl via rename isn't reliable on ux0, and it is 5 bytes
    std::fs::write(path(dir, id, "ctl"), word).context("couldn't send the command to the background worker")?;
    kick();
    Ok(())
}

/// True if the plugin refreshed its heartbeat recently.
pub fn plugin_alive(dir: &Path, now_unix: u64) -> bool {
    std::fs::read_to_string(dir.join("heartbeat"))
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .is_some_and(|beat| now_unix.saturating_sub(beat) <= ALIVE_SECS && beat <= now_unix + ALIVE_SECS)
}

/// Snapshot of a native Sony LiveArea BGDL entry read from `ux0:bgdl/t/<folder>/d0.pdb`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeBgdlEntry {
    pub folder: String,
    pub title: String,
    pub downloaded: u64,
    pub total: u64,
    pub status_code: u32,
    /// Our job id when the file is the proxy's `<id>.jpg` (key 0xCB), for exact matching.
    pub job_id: Option<String>,
    /// Phase 0x6D == 3: SceDownload finished (or our plugin patched it to done).
    pub done: bool,
}

/// Parses Sony's `d0.pdb` TLV binary metadata (keys: 0x68 status, 0x69 title,
/// 0xCB fallback filename, 0xCE total, 0xD0 downloaded).
pub fn parse_bgdl_pdb(bytes: &[u8], folder: &str) -> Option<NativeBgdlEntry> {
    if bytes.len() < 4 {
        return None;
    }
    let mut entry = NativeBgdlEntry {
        folder: folder.to_owned(),
        title: String::new(),
        downloaded: 0,
        total: 0,
        status_code: 0,
        job_id: None,
        done: false,
    };
    let mut fallback = String::new();
    let mut pos = 4usize; // skip 4-byte PDB header
    while pos + 12 <= bytes.len() {
        let key = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?);
        let sz = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let cap = u32::from_le_bytes(bytes[pos + 8..pos + 12].try_into().ok()?) as usize;
        pos += 12;
        if cap > bytes.len() - pos || sz > cap {
            break;
        }
        let val = &bytes[pos..pos + sz];
        match key {
            0x0000_0068 if sz >= 4 => {
                entry.status_code = u32::from_le_bytes(val[..4].try_into().ok()?);
            }
            0x0000_0069 if sz > 0 => {
                let end = val.iter().position(|&b| b == 0).unwrap_or(val.len());
                entry.title = String::from_utf8_lossy(&val[..end]).trim().to_owned();
            }
            0x0000_00CB if sz > 0 => {
                let end = val.iter().position(|&b| b == 0).unwrap_or(val.len());
                fallback = String::from_utf8_lossy(&val[..end]).trim().to_owned();
                entry.job_id = fallback.strip_suffix(".jpg").map(str::to_owned);
            }
            0x0000_006D if sz >= 4 => {
                entry.done = u32::from_le_bytes(val[..4].try_into().ok()?) == 3;
            }
            0x0000_00CE if sz >= 8 => {
                entry.total = u64::from_le_bytes(val[..8].try_into().ok()?);
            }
            0x0000_00D0 if sz >= 8 => {
                entry.downloaded = u64::from_le_bytes(val[..8].try_into().ok()?);
            }
            _ => {}
        }
        pos += cap;
    }
    if entry.title.is_empty() {
        entry.title = fallback;
    }
    if entry.title.is_empty() && entry.total == 0 {
        return None;
    }
    Some(entry)
}

/// Lists active/pending native BGDL entries under `bgdl_root` (typically `ux0:bgdl/t`).
pub fn list_native_bgdl(bgdl_root: &Path) -> Vec<NativeBgdlEntry> {
    let Ok(rd) = std::fs::read_dir(bgdl_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let folder = ent.file_name().to_string_lossy().into_owned();
        if let Ok(bytes) = std::fs::read(ent.path().join("d0.pdb")) {
            if let Some(parsed) = parse_bgdl_pdb(&bytes, &folder) {
                out.push(parsed);
            }
        }
    }
    out
}

/// Removes failed native BGDL folders (`status_code == 0x8000_0000` or error bit set) from `ux0:bgdl/t`.
pub fn cleanup_failed_bgdl(bgdl_root: &Path) -> usize {
    let mut removed = 0;
    for entry in list_native_bgdl(bgdl_root) {
        if (entry.status_code & 0x8000_0000) != 0 {
            if std::fs::remove_dir_all(bgdl_root.join(&entry.folder)).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// Removes leftover `.part` / `.vfpart` files in `queue_dir` that do not belong to any active job.
pub fn cleanup_orphaned_parts(queue_dir: &Path) -> usize {
    let active_dests: std::collections::HashSet<String> = list(queue_dir)
        .into_iter()
        .filter_map(|id| read_job(queue_dir, &id).map(|j| j.dest))
        .collect();
    let Ok(entries) = std::fs::read_dir(queue_dir) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let base = s.strip_suffix(".part").or_else(|| s.strip_suffix(".vfpart"));
        let Some(base) = base else { continue };
        let kept = active_dests.iter().any(|d| d.ends_with(base));
        if !kept && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    #[test]
    fn job_ids_never_repeat_within_a_millisecond() {
        let a = super::unique_id(1_000);
        let b = super::unique_id(1_000);
        let c = super::unique_id(999);
        assert!(b > a && c > b, "same or earlier clock still moves forward: {a} {b} {c}");
        assert!(super::unique_id(u64::MAX / 2) == u64::MAX / 2, "a later clock is used as is");
    }
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vf_bg_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn job() -> Job {
        Job {
            url: "https://example.com/a.zip?x=1&y=2=3".into(),
            dest: "ux0:data/vitaforge/bg/x.zip".into(),
            extract_to: "ux0:data/Game".into(),
            name: "Game Data".into(),
            md5: "d41d8cd98f00b204e9800998ecf8427e".into(),
            kind: Kind::Data,
            size: 5_368_709_120,
            overwrite: true,
            title_id: "PCSE00001".into(),
        }
    }

    #[test]
    fn job_round_trips_through_its_file() {
        let dir = scratch("job");
        let id = enqueue(&dir, &job()).unwrap();
        assert_eq!(read_job(&dir, &id), Some(job()));
        assert_eq!(list(&dir), vec![id]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_job_field_with_a_newline_is_refused() {
        let dir = scratch("nl");
        let mut bad = job();
        bad.name = "evil\nurl=http://x".into();
        assert!(enqueue(&dir, &bad).is_err());
        assert!(list(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_what_the_c_plugin_writes() {
        let dir = scratch("state");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a.state"),
            "status=extracting\ndownloaded=100\ntotal=100\nextract_done=5\nextract_total=9\nupdated=1795000000\nerror=\n",
        )
        .unwrap();
        let state = read_state(&dir, "a").unwrap();
        assert_eq!(state.status, Status::Extracting);
        assert_eq!((state.downloaded, state.extract_done, state.extract_total), (100, 5, 9));
        assert!(read_state(&dir, "missing").is_none());
        std::fs::write(dir.join("c.state"), "status=committing\n").unwrap();
        assert_eq!(read_state(&dir, "c").unwrap().status, Status::Extracting);
        std::fs::write(dir.join("b.state"), "status=failed\nerror=network error: gave up after 5 retries\n").unwrap();
        let failed = read_state(&dir, "b").unwrap();
        assert!(failed.status.is_final() && failed.error.starts_with("network error"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_status_is_treated_as_failed() {
        assert_eq!(Status::parse("nonsense"), Status::Failed);
    }

    #[test]
    fn controls_overwrite_each_other() {
        let dir = scratch("ctl");
        std::fs::create_dir_all(&dir).unwrap();
        control(&dir, "a", Control::Pause).unwrap();
        control(&dir, "a", Control::Cancel).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.ctl")).unwrap(), "cancel");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heartbeat_decides_if_the_plugin_is_alive() {
        let dir = scratch("hb");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!plugin_alive(&dir, 1000), "no heartbeat file");
        std::fs::write(dir.join("heartbeat"), "990").unwrap();
        assert!(plugin_alive(&dir, 1000));
        assert!(!plugin_alive(&dir, 990 + ALIVE_SECS + 1), "stale past ALIVE_SECS");
        std::fs::write(dir.join("heartbeat"), "garbage").unwrap();
        assert!(!plugin_alive(&dir, 1000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_jobs_point_the_shell_at_the_proxy() {
        let dir = scratch("native");
        let (id, url) = enqueue_native(&dir, &job()).unwrap();
        assert_eq!(url, format!("http://127.0.0.1:19851/dl/{id}.jpg"));
        assert!(std::fs::read_to_string(dir.join(format!("{id}.job"))).unwrap().contains("\nbgdl=1\n"));
        assert!(enqueue_native(&dir, &Job { size: 0, ..job() }).is_err());
        std::fs::write(dir.join("heartbeat"), "1000").unwrap();
        assert!(!native_ready(&dir, 1000), "no hook");
        std::fs::write(dir.join("hook"), "").unwrap();
        assert!(native_ready(&dir, 1000));
        discard(&dir, &id);
        assert!(list(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_is_newest_first() {
        let dir = scratch("list");
        std::fs::create_dir_all(&dir).unwrap();
        for id in ["9", "a", "10", "ff"] {
            std::fs::write(dir.join(format!("{id}.job")), "url=x\ndest=y\n").unwrap();
        }
        std::fs::write(dir.join("a.state"), "status=queued\n").unwrap();
        assert_eq!(list(&dir), vec!["ff", "10", "a", "9"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_sony_d0_pdb_tlv() {
        let mut pdb = vec![0u8; 4]; // 4-byte PDB header
        let push = |pdb: &mut Vec<u8>, key: u32, val: &[u8], cap: usize| {
            pdb.extend_from_slice(&key.to_le_bytes());
            pdb.extend_from_slice(&(val.len() as u32).to_le_bytes());
            pdb.extend_from_slice(&(cap as u32).to_le_bytes());
            pdb.extend_from_slice(val);
            pdb.resize(pdb.len() + (cap - val.len()), 0);
        };
        push(&mut pdb, 0x68, &0x0000_0001u32.to_le_bytes(), 4);
        push(&mut pdb, 0x69, b"AirVita\0", 64);
        push(&mut pdb, 0xCE, &2_345_901u64.to_le_bytes(), 8);
        push(&mut pdb, 0xD0, &1_000_000u64.to_le_bytes(), 8);

        let parsed = parse_bgdl_pdb(&pdb, "00000008").unwrap();
        assert_eq!(parsed.folder, "00000008");
        assert_eq!(parsed.title, "AirVita");
        assert_eq!(parsed.total, 2_345_901);
        assert_eq!(parsed.downloaded, 1_000_000);
        assert_eq!(parsed.status_code, 1);
        assert_eq!(parsed.job_id, None);
        assert!(!parsed.done);

        push(&mut pdb, 0xCB, b"j1712345678ab.jpg\0", 32);
        push(&mut pdb, 0x6D, &3u32.to_le_bytes(), 4);
        let parsed = parse_bgdl_pdb(&pdb, "00000008").unwrap();
        assert_eq!(parsed.job_id.as_deref(), Some("j1712345678ab"));
        assert!(parsed.done);
    }
}
