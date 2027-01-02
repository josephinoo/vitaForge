//! VitaForge ROMs catalog & downloader for Azahar (`ux0:data/azahar/roms/`).
//! Fetches gzipped snapshots from `<api_url>/roms/snapshot?type=3ds`
//! with ETag (`If-None-Match`) caching, and reuses `crate::install::download::fetch_file`.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use tokio::sync::watch;

pub const DEFAULT_ROM_TYPE: &str = "3ds";
pub struct RomConsole {
    pub code: &'static str,
    pub label: &'static str,
    /// Where the console's usual Vita emulator finds games; editable in Settings.
    pub default_dir: &'static str,
}

const fn console(code: &'static str, label: &'static str, default_dir: &'static str) -> RomConsole {
    RomConsole { code, label, default_dir }
}

/// Order of the ROMs sidebar and of the folder rows in Settings (`Row::RomsDir` indexes it).
/// RetroArch has no fixed content folder, so its consoles sit next to its other data.
pub const ROM_CONSOLES: [RomConsole; 9] = [
    console("3ds", "Nintendo 3DS", "ux0:data/azahar/roms"),
    // DSVita reads this folder only.
    console("ds", "Nintendo DS", "ux0:data/dsvita"),
    console("gba", "Game Boy Advance", "ux0:data/retroarch/roms/gba"),
    console("snes", "Super Nintendo", "ux0:data/retroarch/roms/snes"),
    console("n64", "Nintendo 64", "ux0:data/DaedalusX64/Roms"),
    console("gb", "Game Boy", "ux0:data/retroarch/roms/gb"),
    console("gbc", "Game Boy Color", "ux0:data/retroarch/roms/gbc"),
    console("nes", "NES", "ux0:data/retroarch/roms/nes"),
    // Flycast scans subfolders, but only of the folders in its settings: see `register_in_flycast`.
    console("dreamcast", "Dreamcast", "ux0:data/flycast/roms"),
];

pub fn default_dir(rom_type: &str) -> String {
    ROM_CONSOLES
        .iter()
        .find(|c| c.code == rom_type)
        .map_or_else(|| format!("ux0:data/roms/{rom_type}"), |c| c.default_dir.to_owned())
}

pub fn storage_dir_for(rom_type: &str) -> PathBuf {
    PathBuf::from(crate::data::settings::roms_dir(rom_type))
}

/// Every Dreamcast zip is a GDI dump with the same track names (`track01.bin`, …), so each game
/// gets its own folder or it would overwrite the previous one.
fn game_dir(rom_type: &str, dir: PathBuf, filename: &str) -> PathBuf {
    match Path::new(filename).file_stem() {
        Some(stem) if rom_type == "dreamcast" => dir.join(stem),
        _ => dir,
    }
}

const FLYCAST_CONFIG: &str = "ux0:data/flycast/emu.cfg";

/// `config` with `dir` in Flycast's list of game folders; None when it needs no change, or has
/// a value we can't extend safely.
fn with_flycast_dir(config: &str, dir: &str) -> Option<String> {
    const KEY: &str = "Dreamcast.ContentPath";
    // Flycast's own picker writes "ux0:/data/x".
    let plain = |path: &str| path.trim().trim_end_matches('/').replacen(":/", ":", 1).to_lowercase();
    let mut lines: Vec<String> = config.lines().map(str::to_owned).collect();
    let (mut in_config, mut header, mut entry) = (false, None, None);
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_config = line == "[config]";
            if in_config {
                header = Some(i);
            }
        } else if in_config && line.split_once('=').is_some_and(|(key, _)| key.trim() == KEY) {
            entry = Some(i); // the last one wins in Flycast
        }
    }
    let old = entry.and_then(|i| lines[i].split_once('=')).map_or("", |(_, value)| value.trim()).to_owned();
    let wanted = plain(dir);
    // A listed parent counts: scans are recursive, and adding both would show every game twice.
    let covered = old.split(';').map(plain).any(|have| !have.is_empty() && format!("{wanted}/").starts_with(&format!("{have}/")));
    let value = if old.is_empty() { dir.to_owned() } else { format!("{old};{dir}") };
    let line = format!("{KEY} = {value}");
    // Flycast quotes paths that contain ';' and reads lines of up to 511 bytes.
    if covered || old.contains('"') || dir.contains([';', '"']) || line.len() > 500 {
        return None;
    }
    match (entry, header) {
        (Some(i), _) => lines[i] = line,
        (None, Some(i)) => lines.insert(i + 1, line),
        (None, None) => lines.extend(["[config]".to_owned(), line]),
    }
    Some(lines.join("\n") + "\n")
}

/// Adds the Dreamcast folder to Flycast's settings, so its games show up without a manual step.
fn register_in_flycast(dir: &Path) -> Result<()> {
    let path = Path::new(FLYCAST_CONFIG);
    let config = match std::fs::read_to_string(path) {
        Ok(text) => text,
        // Flycast not opened yet: it fills in the defaults of whatever is missing.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    if let Some(text) = with_flycast_dir(&config, &dir.to_string_lossy()) {
        crate::install::tai::store::write_atomically(path, &text)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RomEntry {
    pub id: String,
    pub title: String,
    pub filename: String,
    #[serde(default)]
    pub size: u64,
    pub download_url: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
}

impl RomEntry {
    /// Regions from the No-Intro name, "Game (USA, Europe)"; the API sends no region field.
    pub fn regions(&self) -> impl Iterator<Item = &str> {
        self.title
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(group, _)| group.split(", "))
            .into_iter()
            .flatten()
    }

    /// `needle` is already lowercase.
    pub fn matches(&self, needle: &str, genre: Option<&str>, region: Option<&str>) -> bool {
        (needle.is_empty() || self.title.to_lowercase().contains(needle))
            && genre.is_none_or(|g| self.genres.iter().any(|own| own == g))
            && region.is_none_or(|r| self.regions().any(|own| own == r))
    }

    pub fn to_app_entry(&self, rom_type: &str) -> crate::data::AppEntry {
        self.to_app_entry_in(rom_type, &storage_dir_for(rom_type))
    }

    /// For whole lists: the folder lookup reads the settings file, so do it once.
    pub fn to_app_entry_in(&self, rom_type: &str, dir: &Path) -> crate::data::AppEntry {
        let upper = rom_type.to_uppercase();
        let mut entry = crate::data::AppEntry {
            id: self.id.clone(),
            titleid: self.id.clone(),
            titleid_lower: self.id.to_lowercase(),
            content_id: None,
            name: self.title.clone(),
            original_name: Some(self.filename.clone()),
            name_lower: self.title.to_lowercase(),
            author: format!("{upper} ROM"),
            author_lower: format!("{rom_type} rom"),
            description_lower: String::new(),
            description: format!("{} · {}", self.filename, dir.display()),
            long_description: String::new(),
            // Flycast itself refuses to start without kubridge.
            requirements: if rom_type == "dreamcast" {
                "- Flycast in ux0:app/FLYCASTDC\n- kubridge.skprx in ur0:tai".to_owned()
            } else {
                String::new()
            },
            changelog: String::new(),
            release_page: None,
            category: crate::data::Category::Emulator,
            genres: if self.genres.is_empty() { vec![upper.clone()] } else { self.genres.clone() },
            platform: crate::data::Platform::Vita,
            kind: format!("rom_{rom_type}"),
            icon_url: self.icon_url.clone(),
            cover_url: self.icon_url.clone(),
            background_url: None,
            screenshot_urls: Vec::new(),
            download_url: self.download_url.clone(),
            source: Some("archive.org".to_owned()),
            version: upper,
            region: None,
            zrif: None,
            source_catalog: "roms".to_owned(),
            source_labels: vec!["ROMs".to_owned()],
            hash: String::new(),
            hash2: String::new(),
            data_url: None,
            data_extract_path: None,
            data_size_bytes: 0,
            game_data_languages: Vec::new(),
            plugin_install_path: None,
            plugin_config_section: None,
            plugin_config_line: None,
            plugin_meta: None,
            size_bytes: self.size,
            downloads: 0,
            rating: 0.0,
            updated_at: String::new(),
            synced_at: String::new(),
            ratings_count: 0,
            likes_count: 0,
            comments_count: 0,
            user_liked: false,
            user_rating: None,
            overview: Vec::new(),
        };
        entry.rebuild_derived();
        entry
    }
}

pub fn start_rom_install(
    entry: crate::data::AppEntry,
) -> (
    watch::Receiver<crate::install::Progress>,
    std::sync::Arc<AtomicBool>,
) {
    let (tx, rx) = watch::channel(crate::install::Progress::Resolving);
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let cancel_bg = cancel.clone();
    let rom_type = entry.kind.strip_prefix("rom_").unwrap_or(DEFAULT_ROM_TYPE).to_owned();
    let rom = RomEntry {
        id: entry.id,
        title: entry.name,
        filename: entry.original_name.unwrap_or_else(|| "rom.zcci".to_owned()),
        size: entry.size_bytes,
        download_url: entry.download_url,
        icon_url: entry.icon_url,
        genres: entry.genres,
    };
    let storage = game_dir(&rom_type, storage_dir_for(&rom_type), &rom.filename);
    tokio::spawn(async move {
        if rom_type == "dreamcast" {
            let dir = storage_dir_for(&rom_type);
            let added = tokio::task::spawn_blocking(move || register_in_flycast(&dir)).await;
            if let Ok(Err(err)) = added {
                crate::install::log_file(&format!("couldn't add the folder to Flycast: {err:#}"));
            }
        }
        if let Err(err) = download_rom(&rom, &storage, &tx, &cancel_bg).await {
            let _ = tx.send(crate::install::Progress::Failed(format!("{err:#}")));
        }
    });
    (rx, cancel)
}

#[derive(Deserialize)]
struct SnapshotResponse {
    #[serde(default)]
    data: Vec<RomEntry>,
}

pub enum SnapshotFetch {
    NotModified,
    Updated {
        entries: Vec<RomEntry>,
        etag: Option<String>,
    },
}

pub fn snapshot_url(rom_type: &str) -> String {
    format!("{}/roms/snapshot?type={rom_type}", crate::data::api::api_url().trim_end_matches('/'))
}

async fn fetch_total_once(rom_type: &str) -> Result<usize> {
    #[derive(Deserialize)]
    struct Page {
        total: usize,
    }
    let base = crate::data::api::api_url().trim_end_matches('/');
    let page: Page = crate::net::client()
        .get(format!("{base}/roms?type={rom_type}&limit=1"))
        .header("X-Client-ID", crate::data::client_id::get())
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(page.total)
}

/// Catalog size without downloading the snapshot: a one-item page carries `total`.
pub async fn fetch_total(rom_type: &str) -> Result<usize> {
    match fetch_total_once(rom_type).await {
        Ok(total) => Ok(total),
        Err(first) if crate::data::api::switch_to_fallback() => fetch_total_once(rom_type).await.or(Err(first)),
        Err(first) => Err(first),
    }
}

pub fn parse_snapshot(json: &[u8]) -> Result<Vec<RomEntry>> {
    let parsed: SnapshotResponse =
        serde_json::from_slice(json).context("invalid VitaForge ROMs snapshot JSON")?;
    Ok(parsed.data)
}

async fn fetch_snapshot_once(rom_type: &str, etag: Option<&str>) -> Result<SnapshotFetch> {
    let url = snapshot_url(rom_type);
    let mut req = crate::net::client().get(&url);
    if let Some(tag) = etag {
        req = req.header(reqwest::header::IF_NONE_MATCH, tag);
    }
    let resp = req.send().await.context("failed to reach VitaForge ROMs API")?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(SnapshotFetch::NotModified);
    }
    if !resp.status().is_success() {
        bail!("VitaForge ROMs API returned HTTP {}", resp.status().as_u16());
    }
    let new_etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = resp.bytes().await.context("failed reading ROMs snapshot")?;
    let entries = parse_snapshot(&bytes)?;
    Ok(SnapshotFetch::Updated {
        entries,
        etag: new_etag,
    })
}

pub async fn fetch_snapshot(rom_type: &str, etag: Option<&str>) -> Result<SnapshotFetch> {
    match fetch_snapshot_once(rom_type, etag).await {
        Ok(fetch) => Ok(fetch),
        Err(first) if crate::data::api::switch_to_fallback() => {
            fetch_snapshot_once(rom_type, etag).await.or(Err(first))
        }
        Err(first) => Err(first),
    }
}

/// Downloads a ROM using `crate::install::download::fetch_file`
/// (parallel range resume + Archive.org fastest node + MD5 check) and extracts `.zip` into `storage_dir`.
pub async fn download_rom(
    entry: &RomEntry,
    storage_dir: &Path,
    tx: &watch::Sender<crate::install::Progress>,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    crate::install::ensure_dir(storage_dir)
        .with_context(|| format!("failed to create {}", storage_dir.display()))?;

    let file_name = Path::new(&entry.filename)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("rom.zcci");
    let dest = storage_dir.join(file_name);

    let _ = tx.send(crate::install::Progress::Resolving);
    let extract_dir = file_name
        .to_ascii_lowercase()
        .ends_with(".zip")
        .then_some(storage_dir);
    if crate::install::try_queue_native_bg_rom(
        &entry.title,
        &entry.download_url,
        entry.size,
        &dest,
        extract_dir,
        entry.icon_url.as_deref(),
    )
    .await?
    {
        let _ = tx.send(crate::install::Progress::Queued);
        return Ok(dest);
    }
    crate::install::download::fetch_file(
        &entry.download_url,
        &dest,
        tx,
        |received, total, elapsed_secs| crate::install::Progress::Downloading {
            received,
            total,
            elapsed_secs,
        },
        cancel,
    )
    .await?;

    if file_name.to_ascii_lowercase().ends_with(".zip") {
        let zip_path = dest.clone();
        let out_dir = storage_dir.to_path_buf();
        let tx_ext = tx.clone();
        let cancel_ext = cancel.load(std::sync::atomic::Ordering::Relaxed);
        if cancel_ext {
            bail!(crate::install::CANCELLED_MESSAGE);
        }
        let extracted = tokio::task::spawn_blocking(move || extract_rom_zip(&zip_path, &out_dir, &tx_ext))
            .await
            .context("zip extraction worker crashed")??;
        let _ = std::fs::remove_file(&dest);
        let _ = tx.send(crate::install::Progress::Done);
        Ok(extracted)
    } else {
        let _ = tx.send(crate::install::Progress::Done);
        Ok(dest)
    }
}

pub fn extract_rom_zip(
    zip_path: &Path,
    out_dir: &Path,
    tx: &watch::Sender<crate::install::Progress>,
) -> Result<PathBuf> {
    use std::io::{Read, Write};
    const MIB: u64 = 1024 * 1024;
    let file = std::fs::File::open(zip_path)
        .with_context(|| format!("failed to open {}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("invalid zip archive")?;
    let total_files = archive.len() as u32;
    let outputs: Vec<(PathBuf, u64)> = (0..archive.len())
        .filter_map(|i| {
            let entry = archive.by_index(i).ok().filter(|e| !e.is_dir())?;
            Some((out_dir.join(Path::new(entry.name()).file_name()?), entry.size()))
        })
        .collect();
    let total_bytes: u64 = outputs.iter().map(|(_, size)| size).sum();
    // A 60 MB Dreamcast zip can unpack to 1.2 GB.
    if out_dir.to_string_lossy().starts_with("ux0:") {
        crate::install::check_extract_space(&outputs)?;
    }
    let total_mib = (total_bytes / MIB).max(1) as u32;
    let mut done_bytes = 0u64;
    let mut last_reported_mib = u32::MAX;
    let mut buf = vec![0u8; 256 * 1024];
    let mut written: Vec<PathBuf> = Vec::new();

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let Some(name) = Path::new(entry.name()).file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let target = out_dir.join(name);
        let out_file = std::fs::File::create(&target)
            .with_context(|| format!("failed to create {}", target.display()))?;
        let mut out = std::io::BufWriter::with_capacity(512 * 1024, out_file);
        let copied = (|| -> Result<()> {
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                done_bytes += n as u64;
                let done_mib = (done_bytes / MIB) as u32;
                if done_mib != last_reported_mib {
                    last_reported_mib = done_mib;
                    let _ = tx.send(crate::install::Progress::Extracting {
                        done: done_mib,
                        total: total_mib,
                        file: (i + 1) as u32,
                        files: total_files,
                    });
                }
            }
            out.flush()?;
            Ok(())
        })();
        drop(out); // closed first: an open file can't be deleted
        written.push(target);
        if let Err(err) = copied {
            // half a ROM would be listed as a playable one
            for path in &written {
                let _ = std::fs::remove_file(path);
            }
            return Err(err);
        }
    }

    written.into_iter().next().ok_or_else(|| anyhow::anyhow!("zip archive contained no files"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_console_has_its_own_folder() {
        let dirs: std::collections::HashSet<_> = ROM_CONSOLES.iter().map(|c| c.default_dir).collect();
        assert_eq!(dirs.len(), ROM_CONSOLES.len());
        assert_eq!(default_dir("ds"), "ux0:data/dsvita");
    }

    #[test]
    fn dreamcast_games_do_not_share_a_folder() {
        let dir = || PathBuf::from("ux0:data/x");
        assert_eq!(game_dir("dreamcast", dir(), "Game v1.000 (US)[!].zip"), dir().join("Game v1.000 (US)[!]"));
        assert_eq!(game_dir("dreamcast", dir(), "../../app/Game.zip"), dir().join("Game"));
        assert_eq!(game_dir("gba", dir(), "Game.zip"), dir());
    }

    #[test]
    fn flycast_gets_the_folder_once_and_keeps_its_settings() {
        let dir = "ux0:data/flycast/roms";
        let line = "Dreamcast.ContentPath = ux0:data/flycast/roms";
        assert_eq!(with_flycast_dir("", dir).unwrap(), format!("[config]\n{line}\n"));
        let config = "[audio]\nbackend = auto\n\n[config]\nDreamcast.Region = 1\n\n[input]\na = b\n";
        let added = with_flycast_dir(config, dir).unwrap();
        assert_eq!(added, config.replace("[config]\n", &format!("[config]\n{line}\n")));
        assert_eq!(with_flycast_dir(&added, dir), None);
        let of = |value: &str| format!("[config]\nDreamcast.ContentPath = {value}\n");
        assert_eq!(with_flycast_dir(&of(""), dir).unwrap(), of(dir));
        assert_eq!(with_flycast_dir(&of("uma0:/dc"), dir).unwrap(), of("uma0:/dc;ux0:data/flycast/roms"));
        assert_eq!(with_flycast_dir(&of("ux0:/data/flycast/roms2"), dir).unwrap(), of("ux0:/data/flycast/roms2;ux0:data/flycast/roms"));
        assert_eq!(with_flycast_dir(&of("uma0:/dc;ux0:/data/flycast/"), dir), None, "the parent is scanned too");
        assert_eq!(with_flycast_dir(&of("\"ux0:/a;b\""), dir), None);
    }

    #[test]
    fn region_comes_from_the_title() {
        let mut rom = parse_snapshot(br#"{"data":[{"id":"a","title":"Game (USA, Europe) (Rev 1)","filename":"a.zip","download_url":"u"}]}"#).unwrap().remove(0);
        assert_eq!(rom.regions().collect::<Vec<_>>(), ["USA", "Europe"]);
        assert!(rom.matches("game", None, Some("Europe")));
        assert!(!rom.matches("", None, Some("Japan")));
        rom.title = "No region".to_owned();
        assert_eq!(rom.regions().count(), 0);
    }

    #[test]
    fn parses_vitaforge_snapshot_json() {
        let json = br#"{
            "type": "3ds",
            "count": 2,
            "data": [
                {
                    "id": "mario-kart-7",
                    "title": "Mario Kart 7 (USA)",
                    "filename": "Mario Kart 7 (USA).zip",
                    "size": 671088640,
                    "download_url": "https://archive.org/download/example/Mario%20Kart%207.zip",
                    "icon_url": "https://thumbnails.libretro.com/Nintendo%20-%20Nintendo%203DS/Named_Boxarts/Mario%20Kart%207.png"
                },
                {
                    "id": "no-art-game",
                    "title": "No Art Game",
                    "filename": "no-art.zip",
                    "size": 1024,
                    "download_url": "https://archive.org/download/example/no-art.zip",
                    "icon_url": null
                }
            ]
        }"#;
        let entries = parse_snapshot(json).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Mario Kart 7 (USA)");
        assert_eq!(entries[0].size, 671088640);
        assert!(entries[0].icon_url.is_some());
        assert_eq!(entries[1].icon_url, None);
        assert_eq!(
            snapshot_url(DEFAULT_ROM_TYPE),
            format!("{}/roms/snapshot?type=3ds", crate::data::api::api_url().trim_end_matches('/'))
        );
    }
}
