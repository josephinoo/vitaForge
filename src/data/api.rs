use super::client_id;
use super::{AppEntry, Category, Platform};
use serde::{Deserialize, Deserializer};
// The real server URL comes from SERVER_URL (.env, git-ignored) at build time; none lives in the source.
const DEFAULT_API_URL: &str = "http://127.0.0.1:3000/api/v1";
static ON_FALLBACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn primary_url() -> &'static str {
    option_env!("SERVER_URL").unwrap_or(DEFAULT_API_URL)
}
/// SERVER_URL (CDN link) first; once it fails, SERVER_URL_FALLBACK (direct IP) for the rest of the session.
pub fn api_url() -> &'static str {
    match option_env!("SERVER_URL_FALLBACK") {
        Some(fallback) if ON_FALLBACK.load(std::sync::atomic::Ordering::Relaxed) => fallback,
        _ => primary_url(),
    }
}
/// Called when a request to the primary failed; true if there is a fallback to retry against.
pub fn switch_to_fallback() -> bool {
    let Some(fallback) = option_env!("SERVER_URL_FALLBACK") else { return false };
    if !ON_FALLBACK.swap(true, std::sync::atomic::Ordering::Relaxed) {
        crate::install::log_file(&format!("server {} failed; switching to {fallback}", primary_url()));
    }
    true
}
fn origin(url: &str) -> &str {
    url.find("://")
        .map(|scheme_end| scheme_end + 3)
        .and_then(|host_start| url[host_start..].find('/').map(|slash| host_start + slash))
        .map(|host_end| &url[..host_end])
        .unwrap_or(url)
}
/// Image URLs cached with the primary origin are fetched from the fallback once switched.
pub fn rebase_url(url: &str) -> std::borrow::Cow<'_, str> {
    let (from, to) = (origin(primary_url()), origin(api_url()));
    match url.strip_prefix(from) {
        Some(rest) if from != to => format!("{to}{rest}").into(),
        _ => url.into(),
    }
}
fn endpoint(path: &str) -> String {
    format!("{}{path}", api_url().trim_end_matches('/'))
}

fn image_format_for(path: &str) -> &'static str {
    if path.contains("/images/icon/") {
        "png" // Icons preserve transparency
    } else {
        "jpeg" // Covers and screenshots use fast JPEG compression
    }
}
fn optimize_external_image(url: &str, max_side: u32, is_icon: bool) -> String {
    resize_external(url, max_side, if is_icon { "png" } else { "jpg" }, "cover")
}

/// Backgrounds and screenshots: shrunk to fit (no crop). Full-size external art was stored
/// and decoded at its original resolution every time.
fn shrink_external_image(url: &str) -> String {
    resize_external(url, crate::app::icons::MAX_SCREENSHOT_SIDE, "jpg", "inside")
}

fn resize_external(url: &str, max_side: u32, output: &str, fit: &str) -> String {
    let api_base = api_url().trim_end_matches('/');
    if url.starts_with(api_base) || url.contains("wsrv.nl") {
        return url.to_owned();
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return url.to_owned();
    }
    format!(
        "http://wsrv.nl/?url={}&w={max_side}&h={max_side}&fit={fit}&output={output}&q=82&maxage=1y",
        urlencoding_encode(url)
    )
}

fn urlencoding_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~' {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn absolute(path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_owned();
    }
    let url = api_url();
    let origin = url
        .find("://")
        .map(|scheme_end| scheme_end + 3)
        .and_then(|host_start| url[host_start..].find('/').map(|slash| host_start + slash))
        .map(|host_end| &url[..host_end])
        .unwrap_or(url);
    force_format(&format!("{origin}{path}"))
}

pub fn ensure_cover_fallback(entry: &mut AppEntry) {
    if entry.titleid.is_empty() {
        return;
    }
    let hexflow = absolute(&format!(
        "/api/v1/images/cover/{}?size=medium&format=jpeg",
        entry.titleid
    ));
    if entry.platform.is_commercial() {
        entry.cover_url = Some(hexflow);
        return;
    }
    if entry.cover_url.is_none() {
        entry.cover_url = Some(hexflow);
    }
}
fn force_format(url: &str) -> String {
    let wanted = image_format_for(url);
    let Some(start) = url.find("format=") else {
        let separator = if url.contains('?') { '&' } else { '?' };
        return format!("{url}{separator}format={wanted}");
    };
    let value_start = start + "format=".len();
    let value_end = url[value_start..].find('&').map_or(url.len(), |i| value_start + i);
    format!("{}{wanted}{}", &url[..value_start], &url[value_end..])
}
fn force_min_size(url: &str, wanted: &str) -> String {
    let Some(start) = url.find("size=") else {
        let separator = if url.contains('?') { '&' } else { '?' };
        return format!("{url}{separator}size={wanted}");
    };
    let value_start = start + "size=".len();
    let value_end = url[value_start..].find('&').map_or(url.len(), |i| value_start + i);
    if &url[value_start..value_end] == "large" {
        return url.to_owned();
    }
    format!("{}{wanted}{}", &url[..value_start], &url[value_end..])
}
#[derive(Debug, Deserialize)]
struct RawDataLanguage {
    language: String,
    url: String,
    #[serde(default)]
    extract_path: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct RawApp {
    id: i64,
    #[serde(default)]
    title_id: Option<String>,
    #[serde(default)]
    content_id: Option<String>,
    name: String,
    #[serde(default)]
    original_name: Option<String>,
    #[serde(default)]
    overview: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    long_description: Option<String>,
    #[serde(default)]
    requirements: Option<String>,
    #[serde(default)]
    changelog: Option<String>,
    #[serde(default)]
    release_page: Option<String>,
    #[serde(default)]
    category: String,
    #[serde(default, alias = "genre", deserialize_with = "deserialize_genres")]
    genres: Vec<String>,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    hash: Option<String>,
    #[serde(default)]
    hash2: Option<String>,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    cover_url: Option<String>,
    #[serde(default)]
    background_url: Option<String>,
    #[serde(default)]
    screenshot_urls: Vec<String>,
    #[serde(default)]
    download_url: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    zrif: Option<String>,
    #[serde(default)]
    data_url: Option<String>,
    #[serde(default)]
    data_extract_path: Option<String>,
    #[serde(default)]
    data_size: Option<String>,
    /// Server sends `null` when a game has no extra languages.
    #[serde(default)]
    game_data_languages: Option<Vec<RawDataLanguage>>,
    #[serde(default)]
    plugin_install_path: Option<String>,
    #[serde(default)]
    plugin_config_section: Option<String>,
    #[serde(default)]
    plugin_config_line: Option<String>,
    #[serde(default)]
    conflicts_with: Vec<String>,
    #[serde(default)]
    replaces: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    required_plugins: Vec<crate::install::requirements::RequiredPlugin>,
    #[serde(default)]
    kernel_priority: Option<i32>,
    #[serde(default)]
    reboot_required: Option<bool>,
    #[serde(default)]
    plugins: Vec<RawPluginPackage>,
    #[serde(default)]
    source_catalog: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    install_count: u64,
    #[serde(default)]
    average_rating: f32,
    #[serde(default)]
    ratings_count: u32,
    #[serde(default)]
    likes_count: u32,
    #[serde(default)]
    comments_count: u32,
    #[serde(default)]
    user_liked: bool,
    #[serde(default)]
    user_rating: Option<u8>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPluginPackage {
    #[serde(default)]
    config_line: Option<String>,
    #[serde(default)]
    url: String,
}

fn deserialize_genres<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Genres {
        List(Vec<String>),
        One(String),
        None,
    }

    Ok(match Genres::deserialize(deserializer)? {
        Genres::List(genres) => genres,
        Genres::One(genre) => genre
            .split(',')
            .map(str::trim)
            .filter(|genre| !genre.is_empty())
            .map(str::to_owned)
            .collect(),
        Genres::None => Vec::new(),
    })
}
const MAX_SCREENSHOTS_KEPT: usize = 8;
fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
fn slim_entry_strings(entry: &mut AppEntry) {
    if !entry.long_description.is_empty()
        && entry.long_description.trim() == entry.description.trim()
    {
        entry.long_description = String::new();
    }
    if entry.screenshot_urls.len() > MAX_SCREENSHOTS_KEPT {
        entry.screenshot_urls.truncate(MAX_SCREENSHOTS_KEPT);
        entry.screenshot_urls.shrink_to_fit();
    }
    entry.name.shrink_to_fit();
    entry.author.shrink_to_fit();
    entry.titleid.shrink_to_fit();
    entry.description.shrink_to_fit();
    entry.long_description.shrink_to_fit();
    entry.requirements.shrink_to_fit();
    entry.changelog.shrink_to_fit();
    entry.download_url.shrink_to_fit();
    entry.genres.shrink_to_fit();
    entry.overview.shrink_to_fit();
}
/// The title id is joined into `ux0:app/<id>` and friends, folders that get deleted on uninstall.
fn safe_title_id(id: &str) -> bool {
    !id.contains(['/', '\\', ':', '\0']) && !id.trim().chars().all(|c| c == '.')
}
impl RawApp {
    
    fn into_app_entry(self) -> Option<AppEntry> {
        if self.download_url.is_empty() || self.download_url.eq_ignore_ascii_case("missing") {
            return None;
        }
        let platform = Platform::from_api_type(&self.kind);
        if matches!(platform, Platform::Psp) {
            return None;
        }
        let category = Category::from_api(&self.category, &self.kind);
        let titleid = self.title_id.filter(|id| safe_title_id(id)).unwrap_or_default();
        let author = self.author
            .map(|a| if a.trim().is_empty() { "unknown".to_owned() } else { a })
            .unwrap_or_else(|| "unknown".to_owned());
        let description = self.description.unwrap_or_default();
        let long_description = self.long_description.unwrap_or_default();
        let requirements = crate::install::requirements::with_plugins(
            &self.requirements.unwrap_or_default(),
            &self.required_plugins,
        );
        let changelog = self.changelog.unwrap_or_default();
        let version = self.version.unwrap_or_else(|| "1.0".to_owned());
        // Single VitaForge catalog — no per-feed source tags from the API.
        let source_catalog = self
            .source_catalog
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "vitaforge".to_owned());
        let release_page = self.release_page.and_then(non_empty);
        let source = self.source.and_then(non_empty);
        let size_bytes = self.size
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let updated_at = self.release_date.unwrap_or_default();
        let is_pkgj = platform.is_commercial()
            || self.region.as_ref().is_some_and(|r| !r.trim().is_empty())
            || self.zrif.as_ref().is_some_and(|z| !z.trim().is_empty());
        let icon_url = self
            .icon_url
            .and_then(non_empty)
            .filter(|u| !u.contains("/images/icon/default"))
            .map(|u| absolute(&u));
        let cover_url = self
            .cover_url
            .as_ref()
            .map(|u| absolute(u))
            .or_else(|| self.screenshot_urls.first().map(|u| absolute(u)))
            .or_else(|| {
                if titleid.is_empty() {
                    None
                } else {
                    Some(absolute(&format!(
                        "/api/v1/images/cover/{titleid}?size=medium&format=jpeg"
                    )))
                }
            });
        let (icon_url, cover_url) = if is_pkgj {
            (
                icon_url.map(|u| force_min_size(&u, "medium")),
                cover_url.map(|u| force_min_size(&u, "medium")),
            )
        } else {
            (
                icon_url.map(|u| optimize_external_image(&u, 256, true)),
                cover_url.map(|u| optimize_external_image(&u, 480, false)),
            )
        };
        let mut entry = AppEntry {
            id: self.id.to_string(),
            titleid,
            titleid_lower: String::new(), 
            content_id: self.content_id.and_then(non_empty),
            name_lower: String::new(), 
            author_lower: String::new(), 
            description_lower: String::new(),
            name: self.name,
            original_name: self.original_name,
            overview: self.overview.map(|o| o.into_iter().collect()).unwrap_or_default(),
            author,
            description,
            long_description,
            requirements,
            changelog,
            release_page,
            category,
            genres: self.genres,
            platform,
            kind: self.kind.clone(),
            icon_url,
            cover_url,
            background_url: self.background_url.as_ref().map(|u| shrink_external_image(&absolute(u))),
            screenshot_urls: self
                .screenshot_urls
                .iter()
                .take(MAX_SCREENSHOTS_KEPT)
                .map(|u| shrink_external_image(&absolute(u)))
                .collect(),
            download_url: self.download_url.clone(),
            source: source.filter(|s| s.contains("github.com")),
            version,
            region: self.region,
            zrif: self.zrif.and_then(non_empty),
            source_catalog,
            source_labels: Vec::new(),
            hash: self.hash.and_then(non_empty).unwrap_or_default(),
            hash2: self.hash2.and_then(non_empty).unwrap_or_default(),
            data_url: self.data_url.and_then(non_empty),
            data_extract_path: self.data_extract_path.and_then(non_empty),
            data_size_bytes: self
                .data_size
                .as_deref()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0),
            game_data_languages: self
                .game_data_languages
                .unwrap_or_default()
                .into_iter()
                .filter(|l| !l.url.trim().is_empty() && !l.language.trim().is_empty())
                .map(|l| crate::data::GameDataLanguage {
                    language: l.language,
                    url: l.url,
                    extract_path: l.extract_path.and_then(non_empty),
                    size_bytes: l.size.unwrap_or(0),
                })
                .collect(),
            plugin_install_path: self.plugin_install_path.and_then(non_empty),
            plugin_config_section: self.plugin_config_section.and_then(non_empty),
            plugin_config_line: self.plugin_config_line.and_then(non_empty),
            plugin_meta: (platform == Platform::Plugin).then(|| {
                Box::new(crate::data::PluginMeta {
                    conflicts_with: self.conflicts_with,
                    replaces: self.replaces,
                    requires: self.requires,
                    kernel_priority: self.kernel_priority,
                    reboot_required: self.reboot_required.unwrap_or(false),
                    downloads: self
                        .plugins
                        .into_iter()
                        .filter_map(|p| Some((p.config_line?.trim().to_owned(), p.url)))
                        .filter(|(line, url)| !line.is_empty() && !url.trim().is_empty())
                        .collect(),
                })
            }),
            size_bytes,
            downloads: self.install_count,
            rating: self.average_rating,
            updated_at,
            synced_at: self.updated_at.unwrap_or_default(),
            ratings_count: self.ratings_count,
            likes_count: self.likes_count,
            comments_count: self.comments_count,
            user_liked: self.user_liked,
            user_rating: self.user_rating,
        };
        entry.rebuild_derived();
        ensure_cover_fallback(&mut entry);
        slim_entry_strings(&mut entry);
        Some(entry)
    }
}
#[derive(Debug, Clone, Deserialize)]
pub struct Comment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub verified: bool,
    pub author_name: String,
    pub content: String,
    /// RFC 3339 UTC from the server; empty for a comment just posted locally.
    #[serde(default)]
    pub created_at: String,
}

/// Seconds since now for an RFC 3339 UTC stamp (`2026-11-15T13:20:22.8Z`); None if unparsable.
pub fn age_secs(stamp: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| stamp.get(r)?.parse::<i64>().ok();
    let (y, m, d, h, mi, s) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    // days-from-civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let then = days * 86400 + h * 3600 + mi * 60 + s;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    Some((now - then).max(0) as u64)
}
pub(crate) fn request(method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    let mut req = crate::net::client().request(method, endpoint(path)).header("X-Client-ID", client_id::get());
    if let Some(token) = super::auth::token() {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    req
}
#[derive(Debug, Deserialize)]
struct AppsPage {
    data: Vec<RawApp>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CatalogVersionInfo {
    pub version: i64,
    pub total_apps: i64,
    #[serde(default)]
    pub etag: String,
}
const CATALOG_CACHE_PATH: &str = "ux0:data/vitaforge/catalog_cache.json";
const CATALOG_VERSION_PATH: &str = "ux0:data/vitaforge/catalog_version.json";
fn get_catalog_cache_paths() -> (&'static str, &'static str) {
    (CATALOG_CACHE_PATH, CATALOG_VERSION_PATH)
}
pub fn load_cached_catalog_sync() -> Option<Vec<AppEntry>> {
    load_cached_catalog_blocking().map(|(entries, _)| drop_unavailable_platforms(entries))
}
fn load_cached_version_blocking() -> Option<CatalogVersionInfo> {
    let (_, version_path) = get_catalog_cache_paths();
    read_cache_json(version_path)
}
fn load_cached_catalog_blocking() -> Option<(Vec<AppEntry>, CatalogVersionInfo)> {
    let (cache_path, version_path) = get_catalog_cache_paths();
    let version_info: CatalogVersionInfo = read_cache_json(version_path)?;
    let started = std::time::Instant::now();
    let mut entries: Vec<AppEntry> = read_cache(cache_path, read_json_objects)?;
    let parsed = started.elapsed();
    for entry in &mut entries {
        entry.rebuild_derived();
        ensure_cover_fallback(entry);
        slim_entry_strings(entry);
    }
    entries.shrink_to_fit();
    crate::install::log_file(&format!(
        "perf/catalog: read {} ms, tidied {} ms",
        parsed.as_millis(),
        (started.elapsed() - parsed).as_millis()
    ));
    Some((entries, version_info))
}
fn read_cache_json<T: serde::de::DeserializeOwned>(path: &str) -> Option<T> {
    read_cache(path, |file| Ok(serde_json::from_reader(std::io::BufReader::new(file))?))
}
/// `[{…},{…}]`, parsed one object at a time: serde_json is much faster on a slice than on a
/// reader (24 ms against 40 on a Mac), and holding only the current object keeps the whole raw JSON out of RAM.
fn read_json_objects<T: serde::de::DeserializeOwned>(mut file: impl std::io::Read) -> anyhow::Result<Vec<T>> {
    let mut items = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut object: Vec<u8> = Vec::new(); // the part of an object that earlier chunks held
    let (mut depth, mut in_string, mut escaped, mut closed) = (0u32, false, false, false);
    loop {
        let len = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(len) => len,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        };
        let mut start = 0;
        for (i, &byte) in chunk[..len].iter().enumerate() {
            if in_string {
                match byte {
                    _ if escaped => escaped = false,
                    b'\\' => escaped = true,
                    b'"' => in_string = false,
                    _ => {}
                }
                continue;
            }
            match byte {
                b'"' if depth > 0 => in_string = true,
                b'{' => {
                    if depth == 0 {
                        start = i;
                    }
                    depth += 1;
                }
                b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        if object.is_empty() {
                            items.push(serde_json::from_slice(&chunk[start..=i])?);
                        } else {
                            object.extend_from_slice(&chunk[..=i]);
                            items.push(serde_json::from_slice(&object)?);
                            object.clear();
                        }
                    }
                }
                _ if depth > 0 => {}
                b']' => closed = true,
                b'[' | b',' | b' ' | b'\n' | b'\r' | b'\t' => {}
                _ => anyhow::bail!("unexpected byte {byte:#04x} between objects"),
            }
        }
        if depth > 0 {
            object.extend_from_slice(&chunk[start..len]);
        }
    }
    anyhow::ensure!(closed && depth == 0, "the file is cut short");
    Ok(items)
}
/// A file that no longer parses is deleted, so the next fetch rebuilds it from scratch.
fn read_cache<T>(path: &str, parse: impl FnOnce(std::fs::File) -> anyhow::Result<T>) -> Option<T> {
    let file = std::fs::File::open(path).ok()?;
    match parse(file) {
        Ok(value) => Some(value),
        Err(err) => {
            crate::install::log_file(&format!("corrupt catalog cache {path} ({err}); deleting it"));
            let _ = std::fs::remove_file(path);
            None
        }
    }
}
/// Writes beside the target and renames, so a power cut or full card never leaves half a file in place.
fn write_cache_json<T: serde::Serialize + ?Sized>(path: &str, value: &T) -> std::io::Result<()> {
    let temp = format!("{path}.tmp");
    let mut file = std::io::BufWriter::with_capacity(64 * 1024, std::fs::File::create(&temp)?);
    serde_json::to_writer(&mut file, value)?;
    std::io::Write::flush(&mut file)?;
    drop(file);
    // ux0 rename does not replace an existing file.
    let _ = std::fs::remove_file(path);
    std::fs::rename(&temp, path)
}
fn save_cached_catalog_blocking(entries: &[AppEntry], version_info: CatalogVersionInfo) {
    if entries.is_empty() {
        return;
    }
    let (cache_path, version_path) = get_catalog_cache_paths();
    if let Some(parent) = std::path::Path::new(cache_path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(err) = write_cache_json(cache_path, entries)
        .and_then(|()| write_cache_json(version_path, &version_info))
    {
        crate::install::log_file(&format!("couldn't save the catalog cache: {err}"));
    }
}
fn drop_unavailable_platforms(entries: Vec<AppEntry>) -> Vec<AppEntry> {
    entries
}

fn catalog_cache_complete(entries: &[AppEntry]) -> bool {
    // One merged snapshot from /apps/snapshot — any non-empty cache is complete.
    !entries.is_empty()
}

fn catalog_cache_has_genres(entries: &[AppEntry]) -> bool {
    entries.iter().any(|entry| !entry.genres.is_empty())
}

async fn fetch_remote_version() -> anyhow::Result<CatalogVersionInfo> {
    let response = request(reqwest::Method::GET, "/apps/version")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await?;
    if !response.status().is_success() {
        anyhow::bail!("catalog version HTTP {}", response.status());
    }
    Ok(response.json().await?)
}

async fn fetch_remote_version_with_retry() -> anyhow::Result<CatalogVersionInfo> {
    match fetch_remote_version().await {
        Ok(info) => Ok(info),
        Err(first) => {
            eprintln!("catalog version failed ({first:#}); retrying once…");
            switch_to_fallback();
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            fetch_remote_version().await
        }
    }
}

/// One GET of the merged snapshot; a non-2xx (rate limit, 5xx) is an error, not a JSON parse failure.
async fn download_snapshot_once() -> anyhow::Result<Vec<AppEntry>> {
    let response = request(reqwest::Method::GET, "/apps/snapshot").send().await?;
    if !response.status().is_success() {
        anyhow::bail!("catalog snapshot HTTP {}", response.status());
    }
    let page: AppsPage = response.json().await?;
    let entries = page.data.into_iter().filter_map(RawApp::into_app_entry).collect();
    Ok(drop_unavailable_platforms(entries))
}

async fn download_snapshot() -> anyhow::Result<Vec<AppEntry>> {
    match download_snapshot_once().await {
        Ok(entries) => Ok(entries),
        Err(first) => {
            eprintln!("catalog snapshot failed ({first:#}); retrying once…");
            switch_to_fallback();
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            download_snapshot_once().await
        }
    }
}

async fn fetch_snapshot(remote_ver: CatalogVersionInfo) -> anyhow::Result<Vec<AppEntry>> {
    eprintln!(
        "Fetching fresh catalog snapshot from server (version: {})...",
        remote_ver.version
    );
    let entries = download_snapshot().await?;
    if entries.is_empty() {
        anyhow::bail!("catalog snapshot returned 0 entries");
    }
    tokio::task::spawn_blocking(move || {
        save_cached_catalog_blocking(&entries, remote_ver);
        entries
    })
    .await
    .map_err(|err| anyhow::anyhow!("catalog cache worker crashed: {err}"))
}

/// The saved catalog, to show before asking the network anything.
pub fn load_catalog_for_boot() -> Option<(Vec<AppEntry>, CatalogVersionInfo)> {
    let (entries, mut version) = load_cached_catalog_blocking().filter(|(entries, _)| catalog_cache_complete(entries))?;
    if !catalog_cache_has_genres(&entries) {
        version.version = -1; // saved by an old build: show it, but fetch a whole one
    }
    Some((entries, version))
}

/// The catalog on the server if it isn't the saved one (`have`), else `None`.
pub async fn fetch_newer_catalog(have: &CatalogVersionInfo) -> anyhow::Result<Option<Vec<AppEntry>>> {
    let remote = fetch_remote_version_with_retry().await?;
    if !needs_download(have, &remote) {
        return Ok(None);
    }
    fetch_snapshot(remote).await.map(Some)
}

/// Whether the catalog on the card needs no download: it is the server's, or the server can't be asked.
pub async fn saved_catalog_is_current() -> bool {
    let saved = tokio::task::spawn_blocking(load_cached_version_blocking).await.unwrap_or(None);
    let Some(saved) = saved else { return false };
    fetch_remote_version_with_retry().await.map_or(true, |remote| !needs_download(&saved, &remote))
}

fn needs_download(have: &CatalogVersionInfo, remote: &CatalogVersionInfo) -> bool {
    (have.version, have.total_apps) != (remote.version, remote.total_apps)
}

pub async fn fetch_catalog() -> anyhow::Result<Vec<AppEntry>> {
    // Only read the tiny version file before fetching so old and new catalogs never coexist in RAM.
    let local_ver = tokio::task::spawn_blocking(load_cached_version_blocking)
        .await
        .unwrap_or(None);
    let remote_version_result = fetch_remote_version_with_retry().await;
    match (local_ver, remote_version_result) {
        (Some(lv), Ok(remote_ver)) if !needs_download(&lv, &remote_ver) =>
        {
            if let Some((entries, cached_ver)) = tokio::task::spawn_blocking(load_cached_catalog_blocking)
                .await
                .unwrap_or(None)
                && catalog_cache_complete(&entries)
                && catalog_cache_has_genres(&entries)
            {
                eprintln!(
                    "Catalog cache hit! (version: {}, apps: {}). Loaded {} entries instantly from disk.",
                    cached_ver.version, cached_ver.total_apps, entries.len()
                );
                return Ok(drop_unavailable_platforms(entries));
            }
            // Drop any incomplete cache before downloading the fresh snapshot.
            fetch_snapshot(remote_ver).await
        }
        (lv, Ok(remote_ver)) => match fetch_snapshot(remote_ver).await {
            Ok(entries) => Ok(entries),
            Err(err) => {
                if let Some((entries, cached_ver)) = tokio::task::spawn_blocking(load_cached_catalog_blocking)
                    .await
                    .unwrap_or(None)
                    && catalog_cache_complete(&entries)
                {
                    eprintln!(
                        "Catalog snapshot failed ({err:#}). Falling back to cached catalog (version: {}, {} entries).",
                        cached_ver.version,
                        entries.len()
                    );
                    return Ok(drop_unavailable_platforms(entries));
                }
                let _ = lv;
                Err(err)
            }
        },
        (lv, Err(err)) => {
            if let Some((entries, cached_ver)) = tokio::task::spawn_blocking(load_cached_catalog_blocking)
                .await
                .unwrap_or(None)
                && catalog_cache_complete(&entries)
            {
                eprintln!(
                    "Network offline/error ({err:#}). Using offline cached catalog (version: {}, {} entries).",
                    cached_ver.version,
                    entries.len()
                );
                return Ok(drop_unavailable_platforms(entries));
            }
            eprintln!(
                "catalog version unavailable ({err:#}); attempting snapshot without version gate…"
            );
            let entries = download_snapshot()
                .await
                .map_err(|snap_err| anyhow::anyhow!("Failed to fetch catalog and no complete local cache (version: {err:#}; snapshot: {snap_err:#})"))?;
            let version_info = CatalogVersionInfo {
                version: lv.map(|v| v.version).unwrap_or(0),
                total_apps: entries.len() as i64,
                etag: String::new(),
            };
            tokio::task::spawn_blocking(move || {
                save_cached_catalog_blocking(&entries, version_info);
                entries
            })
            .await
            .map_err(|e| anyhow::anyhow!("catalog cache worker crashed: {e}"))
        }
    }
}
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Social {
    #[serde(default)]
    pub average_rating: f32,
    #[serde(default)]
    pub ratings_count: u32,
    #[serde(default)]
    pub likes_count: u32,
    #[serde(default)]
    pub user_liked: bool,
    #[serde(default)]
    pub user_rating: Option<u8>,
}
/// Everything published under News; one request when the app opens. Shape: `docs/news.md`.
pub async fn fetch_news() -> anyhow::Result<Vec<super::news::Item>> {
    async fn once() -> anyhow::Result<Vec<super::news::Item>> {
        Ok(request(reqwest::Method::GET, "/news").send().await?.error_for_status()?.json().await?)
    }
    match once().await {
        Ok(items) => Ok(items),
        Err(first) if switch_to_fallback() => once().await.or(Err(first)),
        Err(first) => Err(first),
    }
}
pub async fn fetch_social(app_id: &str) -> anyhow::Result<Social> {
    Ok(send_authed(|| request(reqwest::Method::GET, &format!("/apps/{app_id}"))).await?.error_for_status()?.json().await?)
}
pub async fn fetch_comments(app_id: &str) -> anyhow::Result<Vec<Comment>> {
    let mut comments: Vec<Comment> =
        request(reqwest::Method::GET, &format!("/apps/{app_id}/comments")).send().await?.error_for_status()?.json().await?;
    for comment in &mut comments {
        crate::app::text::sanitize(&mut comment.author_name);
        crate::app::text::sanitize(&mut comment.content);
    }
    Ok(comments)
}
#[derive(Debug, Clone, Deserialize)]
pub struct Verification {
    pub average_score: f64,
    pub count: i64,
    pub installs_ok_count: i64,
    pub works_ok_count: i64,
    #[serde(default)]
    pub mine: Option<MyVerification>,
    /// Server-side role check for this session; stays correct when a saved login predates the role field.
    #[serde(default)]
    pub can_verify: bool,
}
#[derive(Debug, Clone, Deserialize)]
pub struct MyVerification {
    pub installs_ok: bool,
    pub works_ok: bool,
    pub score: i16,
    #[serde(default)]
    pub note: Option<String>,
}
pub async fn fetch_verification(app_id: &str) -> anyhow::Result<Verification> {
    Ok(send_authed(|| request(reqwest::Method::GET, &format!("/apps/{app_id}/verification"))).await?.error_for_status()?.json().await?)
}
pub async fn put_verification(app_id: &str, score: i16, installs_ok: bool, works_ok: bool, note: &str) -> anyhow::Result<()> {
    send_authed(|| request(reqwest::Method::PUT, &format!("/apps/{app_id}/verification"))
        .json(&serde_json::json!({ "score": score, "installs_ok": installs_ok, "works_ok": works_ok, "note": (!note.is_empty()).then_some(note) })))
        .await?
        .error_for_status()?;
    Ok(())
}
pub async fn post_comment(app_id: &str, author_name: &str, content: &str, parent_id: Option<&str>) -> anyhow::Result<()> {
    send_authed(|| request(reqwest::Method::POST, &format!("/apps/{app_id}/comments"))
        .json(&serde_json::json!({ "author_name": author_name, "content": content, "parent_id": parent_id })))
        .await?
        .error_for_status()?;
    Ok(())
}

/// Verifier application status of the logged-in user:
/// `not_applied` | `pending` | `approved` | `rejected`.
pub async fn verifier_application_status() -> anyhow::Result<String> {
    #[derive(Deserialize)]
    struct S {
        status: String,
    }
    let s: S = send_authed(|| request(reqwest::Method::GET, "/me/verifier-application"))
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(s.status)
}

/// Submits a verifier application; the admin decides. Returns the new status (`pending`).
pub async fn apply_verifier() -> anyhow::Result<String> {
    let resp = send_authed(|| request(reqwest::Method::POST, "/me/verifier-application")
        .json(&serde_json::json!({})))
        .await?;
    let status = resp.status();
    if !status.is_success() {
        #[derive(Deserialize)]
        struct ErrResp {
            #[serde(default)]
            error: String,
        }
        let msg = resp.json::<ErrResp>().await.map(|e| e.error).unwrap_or_else(|_| format!("HTTP {status}"));
        anyhow::bail!("{msg}");
    }
    Ok("pending".to_owned())
}

fn auth_endpoint(path: &str) -> String {
    let url = api_url();
    let origin = url
        .find("://")
        .map(|scheme_end| scheme_end + 3)
        .and_then(|host_start| url[host_start..].find('/').map(|slash| host_start + slash))
        .map(|host_end| &url[..host_end])
        .unwrap_or(url);
    format!("{origin}{path}")
}

#[derive(Debug, Deserialize)]
pub struct AuthResponse {
    pub id: i64,
    pub username: String,
    #[serde(default)]
    pub role: String,
    pub token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

pub async fn login_user(username: &str, password: &str) -> anyhow::Result<super::auth::AuthSession> {
    let client = crate::net::client();
    let url = auth_endpoint("/login");
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .json(&serde_json::json!({ "username": username, "password": password }))
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        #[derive(Deserialize)]
        struct ErrResp {
            #[serde(default)]
            error: String,
        }
        let err_text = resp.json::<ErrResp>().await.map(|e| e.error).unwrap_or_else(|_| format!("HTTP {status}"));
        anyhow::bail!("{err_text}");
    }

    let mut cookie_token = None;
    for header in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(cookie_str) = header.to_str() {
            if let Some(pos) = cookie_str.find("vf_token=") {
                let rest = &cookie_str[pos + 9..];
                let val = rest.split(';').next().unwrap_or(rest).trim();
                if !val.is_empty() {
                    cookie_token = Some(val.to_owned());
                    break;
                }
            }
        }
    }

    let auth_data: AuthResponse = resp.json().await?;
    let token = auth_data.token.or(cookie_token).ok_or_else(|| anyhow::anyhow!("No token in response"))?;

    let session = super::auth::AuthSession {
        user_id: auth_data.id,
        username: auth_data.username,
        token,
        refresh_token: auth_data.refresh_token,
        role: auth_data.role,
    };
    super::auth::save(session.clone());
    Ok(session)
}

pub async fn register_user(username: &str, password: &str, email: Option<&str>) -> anyhow::Result<super::auth::AuthSession> {
    let client = crate::net::client();
    let url = auth_endpoint("/register");
    let mut body = serde_json::json!({
        "username": username,
        "password": password
    });
    if let Some(em) = email.filter(|e| !e.is_empty()) {
        body["email"] = serde_json::Value::String(em.to_owned());
    }

    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        #[derive(Deserialize)]
        struct ErrResp {
            #[serde(default)]
            error: String,
        }
        let err_text = resp.json::<ErrResp>().await.map(|e| e.error).unwrap_or_else(|_| format!("HTTP {status}"));
        anyhow::bail!("{err_text}");
    }

    let mut cookie_token = None;
    for header in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(cookie_str) = header.to_str() {
            if let Some(pos) = cookie_str.find("vf_token=") {
                let rest = &cookie_str[pos + 9..];
                let val = rest.split(';').next().unwrap_or(rest).trim();
                if !val.is_empty() {
                    cookie_token = Some(val.to_owned());
                    break;
                }
            }
        }
    }

    let auth_data: AuthResponse = resp.json().await?;
    let token = auth_data.token.or(cookie_token).ok_or_else(|| anyhow::anyhow!("No token in response"))?;

    let session = super::auth::AuthSession {
        user_id: auth_data.id,
        username: auth_data.username,
        token,
        refresh_token: auth_data.refresh_token,
        role: auth_data.role,
    };
    super::auth::save(session.clone());
    Ok(session)
}
/// One refresh at a time: concurrent 401s must not spend the same refresh token twice.
static REFRESHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sends a request and, if the access token expired, renews it and sends once more.
pub(crate) async fn send_authed(build: impl Fn() -> reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    let sent_with = super::auth::token();
    let response = build().send().await?;
    if response.status() != reqwest::StatusCode::UNAUTHORIZED {
        return Ok(response);
    }
    let Some(stale) = sent_with else { return Ok(response) };
    if renew_session(Some(&stale)).await { build().send().await } else { Ok(response) }
}

/// True when a usable access token is now saved. `stale` is the token the server just rejected;
/// `None` renews at boot, so endpoints that silently ignore an expired token see a fresh one.
pub async fn renew_session(stale: Option<&str>) -> bool {
    let _guard = REFRESHING.lock().await;
    let Some(session) = super::auth::current() else { return false };
    if stale.is_some_and(|stale| stale != session.token) {
        return true; // Another request renewed it while this one waited.
    }
    let Some(refresh_token) = session.refresh_token.clone() else {
        // Rejected and nothing to renew with: drop it so Settings offers the login again.
        if stale.is_some() {
            super::auth::logout();
        }
        return false;
    };
    let sent = crate::net::client()
        .post(endpoint("/auth/refresh"))
        .header("X-Client-ID", client_id::get())
        .timeout(std::time::Duration::from_secs(20))
        .json(&serde_json::json!({ "refresh_token": refresh_token }))
        .send()
        .await;
    // Offline or a server error keeps the session for a later try.
    let Ok(response) = sent else { return false };
    let status = response.status();
    let renewed = if status.is_success() { response.json::<AuthResponse>().await.ok() } else { None };
    // The user may have logged out or switched account while we waited.
    if super::auth::current().as_ref() != Some(&session) {
        return false;
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        super::auth::logout();
    }
    let Some(AuthResponse { token: Some(token), refresh_token, role, username, id }) = renewed else { return false };
    super::auth::save(super::auth::AuthSession { user_id: id, username, token, refresh_token, role });
    true
}

/// Best effort: tells the server to forget this console's refresh token.
pub async fn revoke_session(refresh_token: String) {
    let _ = crate::net::client()
        .post(endpoint("/auth/logout"))
        .header("X-Client-ID", client_id::get())
        .json(&serde_json::json!({ "refresh_token": refresh_token }))
        .send()
        .await;
}

/// shortcut: fixed copy of the server's report categories (GET /reports/categories), upgrade if it adds one.
pub const REPORT_CATEGORIES: [(&str, &str); 11] = [
    ("vpk_download", "VPK download"),
    ("vpk_install", "VPK install"),
    ("game_data", "Game data"),
    ("app_crash", "App crashes"),
    ("app_launch", "App won't launch"),
    ("plugin", "Plugin"),
    ("wrong_metadata", "Wrong info"),
    ("missing_media", "Missing images"),
    ("store_ui", "VitaForge UI"),
    ("network", "Network"),
    ("other", "Other"),
];
/// `Ok(None)` when the server refused for rate limiting (400), else the stored report's id
/// (0 if the server didn't say, so no logs get attached).
pub async fn post_report(
    category: &str,
    message: &str,
    app_id: Option<i64>,
    app_version: &str,
    title_id: &str,
) -> anyhow::Result<Option<i64>> {
    let response = send_authed(|| request(reqwest::Method::POST, "/reports")
        .json(&serde_json::json!({
            "category": category,
            "message": message,
            "app_id": app_id,
            "app_version": app_version,
            "title_id": title_id,
        })))
        .await?;
    if response.status() == reqwest::StatusCode::BAD_REQUEST {
        return Ok(None);
    }
    let body: serde_json::Value = response.error_for_status()?.json().await.unwrap_or_default();
    Ok(Some(body["id"].as_i64().unwrap_or(0)))
}
/// `gzip` is the logs, compressed: a report of their own (Settings → Send logs), or attached to
/// `report_id` (Report problem on a game's page). `Ok(false)` when rate limited.
pub async fn post_logs(gzip: Vec<u8>, report_id: Option<i64>) -> anyhow::Result<bool> {
    let mut path = concat!("/reports/logs?app_version=", env!("CARGO_PKG_VERSION")).to_owned();
    if let Some(id) = report_id {
        path.push_str(&format!("&report_id={id}"));
    }
    let path = path.as_str();
    let response = send_authed(|| request(reqwest::Method::POST, path)
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(gzip.clone()))
        .await?;
    if response.status() == reqwest::StatusCode::BAD_REQUEST {
        return Ok(false);
    }
    response.error_for_status()?;
    Ok(true)
}
pub async fn post_rating(app_id: &str, score: u8) -> anyhow::Result<()> {
    send_authed(|| request(reqwest::Method::POST, &format!("/apps/{app_id}/rate"))
        .json(&serde_json::json!({ "score": score })))
        .await?
        .error_for_status()?;
    Ok(())
}
pub async fn set_like(app_id: &str, liked: bool) -> anyhow::Result<()> {
    let method = if liked { reqwest::Method::POST } else { reqwest::Method::DELETE };
    send_authed(|| request(method.clone(), &format!("/apps/{app_id}/like"))).await?.error_for_status()?;
    Ok(())
}
pub async fn notify_install(app_id: &str) -> anyhow::Result<()> {
    send_authed(|| request(reqwest::Method::POST, &format!("/apps/{app_id}/install"))).await?.error_for_status()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_saved_catalog_is_downloaded_again_only_when_the_server_moved_on() {
        let v = |version, total_apps| super::CatalogVersionInfo { version, total_apps, etag: String::new() };
        assert!(!super::needs_download(&v(7, 900), &v(7, 900)));
        assert!(super::needs_download(&v(7, 900), &v(8, 900)));
        assert!(super::needs_download(&v(7, 900), &v(7, 901)));
    }

    #[test]
    fn objects_are_read_the_same_wherever_the_chunks_cut_them() {
        /// Hands out `step` bytes per read.
        struct Drip<'a>(&'a [u8], usize);
        impl std::io::Read for Drip<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let n = self.1.min(self.0.len()).min(out.len());
                out[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let read = |json: &str, step| super::read_json_objects::<serde_json::Value>(Drip(json.as_bytes(), step));
        let json = r#"[{"a":"}],{ \\","b":{"c":[1,{}]}}, {"d":"é \" ñ"},{}]"#;
        let whole: Vec<serde_json::Value> = serde_json::from_str(json).unwrap();
        for step in 1..=json.len() {
            assert_eq!(read(json, step).unwrap(), whole, "{step} bytes at a time");
        }
        assert!(read("[]", 9).unwrap().is_empty());
        for cut in 0..json.len() {
            assert!(read(&json[..json.floor_char_boundary(cut)], 7).is_err(), "cut at {cut}");
        }
        assert!(read("<html>", 9).is_err());
    }

    #[test]
    fn corrupt_cache_is_deleted_and_rewritten_whole() {
        let path = std::env::temp_dir().join(format!("vf_catalog_{}.json", std::process::id()));
        let path = path.to_str().unwrap();
        std::fs::write(path, b"[1,2").unwrap();
        assert_eq!(super::read_cache_json::<Vec<u8>>(path), None);
        assert!(!std::path::Path::new(path).exists());
        super::write_cache_json(path, &[1u8, 2]).unwrap();
        super::write_cache_json(path, &[3u8]).unwrap();
        assert_eq!(super::read_cache_json::<Vec<u8>>(path), Some(vec![3]));
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn age_secs_parses_rfc3339() {
        // 2020-01-01T00:00:00Z is 1577836800; anything parsed must be far in the past, garbage is None.
        let secs = age_secs("2020-01-01T00:00:00.123Z").unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert!(secs.abs_diff(now - 1_577_836_800) <= 2);
        assert!(age_secs("").is_none() && age_secs("nope").is_none());
    }
    fn parse(json: &str) -> AppEntry {
        serde_json::from_str::<RawApp>(json).unwrap().into_app_entry().unwrap()
    }
    #[test]
    fn game_data_languages_null_or_list() {
        let base = r#""id":1,"title_id":"SMSVITA01","name":"X","download_url":"https://h/a.vpk","data_url":"https://h/en.zip","data_size":"10","data_extract_path":"ux0:data/""#;
        let none = parse(&format!("{{{base},\"game_data_languages\":null}}"));
        assert!(none.game_data_languages.is_empty());
        let entry = parse(&format!(
            "{{{base},\"game_data_languages\":[{{\"language\":\"es\",\"url\":\"https://h/es.zip\",\"size\":20}}]}}"
        ));
        assert_eq!(entry.game_data_languages.len(), 1);
        let default = crate::data::with_data_language(&entry, 0);
        assert_eq!(default.data_url.as_deref(), Some("https://h/en.zip"));
        let es = crate::data::with_data_language(&entry, 1);
        assert_eq!(es.data_url.as_deref(), Some("https://h/es.zip"));
        assert_eq!(es.data_size_bytes, 20);
        assert_eq!(es.data_extract_path.as_deref(), Some("ux0:data/"));
        assert_eq!(crate::data::with_data_language(&entry, 9).data_url, default.data_url);
    }
    #[test]
    fn rewrites_whatever_format_the_server_suggested() {
        assert_eq!(
            force_format("https://h/api/v1/images/icon/abc.png?size=medium&format=jpeg"),
            "https://h/api/v1/images/icon/abc.png?size=medium&format=png"
        );
        assert_eq!(
            force_format("https://h/api/v1/images/icon/abc.png?format=webp&size=medium"),
            "https://h/api/v1/images/icon/abc.png?format=png&size=medium"
        );
    }
    #[test]
    fn screenshots_stay_jpeg_and_gain_a_format_when_missing() {
        assert_eq!(
            force_format("https://h/api/v1/images/screenshot/a.png?size=medium&format=webp"),
            "https://h/api/v1/images/screenshot/a.png?size=medium&format=jpeg"
        );
        assert_eq!(
            force_format("https://h/scraped_assets/psvita/game/screenshots/01.jpeg"),
            "https://h/scraped_assets/psvita/game/screenshots/01.jpeg?format=jpeg"
        );
    }

    #[test]
    fn pkgj_images_get_upgraded_from_thumb_to_medium() {
        assert_eq!(
            force_min_size("https://h/api/v1/images/icon/abc.png?size=thumb&format=png", "medium"),
            "https://h/api/v1/images/icon/abc.png?size=medium&format=png"
        );
        assert_eq!(
            force_min_size("https://h/api/v1/images/icon/abc.png", "medium"),
            "https://h/api/v1/images/icon/abc.png?size=medium"
        );
        assert_eq!(
            force_min_size("https://h/api/v1/images/icon/abc.png?size=large", "medium"),
            "https://h/api/v1/images/icon/abc.png?size=large"
        );
    }

    #[test]
    fn pkgj_entries_get_their_icon_and_cover_upgraded_to_medium() {
        let raw: RawApp = serde_json::from_str(
            r#"{"id":1,"title_id":"PCSE00001","name":"n","download_url":"http://x",
                "type":"psv_game","region":"US","icon_hash":"abc",
                "icon_url":"/api/v1/images/icon/PCSE00001.png?size=thumb",
                "cover_url":"/api/v1/images/cover/PCSE00001.png?size=thumb"}"#,
        )
        .expect("parses");
        let entry = raw.into_app_entry().expect("has a download url");
        assert_eq!(entry.category, crate::data::Category::PsVitaGame);
        assert!(entry.platform.is_commercial());
        assert_eq!(entry.source_catalog, "vitaforge");
        assert!(entry.source_labels.is_empty());
        assert!(entry.icon_url.unwrap().contains("size=medium"));
        assert!(entry.cover_url.unwrap().contains("size=medium"));
    }

    #[test]
    fn non_pkgj_entries_keep_the_size_the_server_sent() {
        let raw: RawApp = serde_json::from_str(
            r#"{"id":1,"title_id":"X","name":"n","download_url":"http://x",
                "icon_hash":"abc",
                "icon_url":"/api/v1/images/icon/X.png?size=thumb"}"#,
        )
        .expect("parses");
        let entry = raw.into_app_entry().expect("has a download url");
        assert!(entry.icon_url.unwrap().contains("size=thumb"));
    }

    #[test]
    fn keeps_an_enrichment_icon_when_the_source_has_no_icon_hash() {
        let raw: RawApp = serde_json::from_str(
            r#"{"id":1,"title_id":"X","name":"n","download_url":"http://x",
                "icon_url":"https://raw.githubusercontent.com/example/icon.png"}"#,
        )
        .expect("parses");
        let entry = raw.into_app_entry().expect("has a download url");
        assert_eq!(
            entry.icon_url.as_deref(),
            Some("http://wsrv.nl/?url=https%3A%2F%2Fraw.githubusercontent.com%2Fexample%2Ficon.png&w=256&h=256&fit=cover&output=png&q=82&maxage=1y")
        );
    }

    #[test]
    fn the_servers_grey_default_icon_counts_as_no_icon() {
        let raw: RawApp = serde_json::from_str(
            r#"{"id":1,"title_id":"VITADB_APP_1679","name":"Wi-Fi Turbo","download_url":"http://x",
                "icon_url":"/api/v1/images/icon/default?size=medium&format=jpeg"}"#,
        )
        .expect("parses");
        let entry = raw.into_app_entry().expect("has a download url");
        assert!(entry.icon_url.is_none());
    }
    #[test]
    fn the_catalogs_executable_digests_reach_the_entry() {
        let raw: RawApp = serde_json::from_str(
            r#"{"id":1,"title_id":"MGBA00001","name":"mGBA","download_url":"http://x",
                "hash":"32b8b8aba21abdccde50d2355f61c3dd","hash2":"9900b69a26a3b861eb72ae96a94ad078"}"#,
        )
        .expect("parses");
        let entry = raw.into_app_entry().expect("has a download url");
        assert_eq!(entry.hash, "32b8b8aba21abdccde50d2355f61c3dd");
        assert_eq!(entry.hash2, "9900b69a26a3b861eb72ae96a94ad078");
    }

    #[test]
    fn a_catalog_row_with_no_digest_stays_empty_not_blank_padded() {
        let raw: RawApp = serde_json::from_str(
            r#"{"id":1,"title_id":"X","name":"n","download_url":"http://x","hash":"  "}"#,
        )
        .expect("parses");
        let entry = raw.into_app_entry().expect("has a download url");
        assert!(entry.hash.is_empty());
        assert!(entry.hash2.is_empty());
    }

    #[test]
    fn parses_genres_from_a_list_or_a_comma_separated_value() {
        let list: RawApp = serde_json::from_str(
            r#"{"id":1,"name":"n","download_url":"http://x","genres":["Action", "Puzzle"]}"#,
        )
        .expect("parses genre list");
        assert_eq!(list.into_app_entry().expect("has download url").genres, ["Action", "Puzzle"]);

        let text: RawApp = serde_json::from_str(
            r#"{"id":2,"name":"n","download_url":"http://x","genre":"Action, Puzzle"}"#,
        )
        .expect("parses genre text");
        assert_eq!(text.into_app_entry().expect("has download url").genres, ["Action", "Puzzle"]);
    }

    #[test]
    fn synthesizes_cover_url_when_catalog_omitted_it() {
        let mut entry = AppEntry {
            id: "1".into(),
            titleid: "PCSE00586".into(),
            titleid_lower: String::new(),
            content_id: None,
            name: "Akiba's Beat".into(),
            original_name: None,
            name_lower: String::new(),
            author: "x".into(),
            author_lower: String::new(),
            description_lower: String::new(),
            description: String::new(),
            long_description: String::new(),
            requirements: String::new(),
            changelog: String::new(),
            release_page: None,
            category: Category::PsVitaGame,
            genres: Vec::new(),
            platform: Platform::NpsVita,
            kind: "psv_game".into(),
            icon_url: None,
            cover_url: None,
            background_url: None,
            screenshot_urls: Vec::new(),
            download_url: "http://x".into(),
            source: None,
            version: "1.0".into(),
            region: None,
            zrif: None,
            source_catalog: "nps".into(),
            source_labels: Vec::new(),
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
            size_bytes: 0,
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
        ensure_cover_fallback(&mut entry);
        let url = entry.cover_url.clone().expect("cover synthesized");
        assert!(url.contains("/images/cover/PCSE00586"), "{url}");
        assert!(url.contains("format=jpeg"), "{url}");
        entry.cover_url = Some("https://vitadeck.josephinoo.dev/assets/covers/PCSE00586.png".into());
        ensure_cover_fallback(&mut entry);
        assert!(
            entry
                .cover_url
                .as_deref()
                .is_some_and(|u| u.contains("/images/cover/PCSE00586")),
            "{:?}",
            entry.cover_url
        );
    }

    #[test]
    fn read_cache_json_streams_valid_and_deletes_corrupt() {
        let dir = std::env::temp_dir().join(format!("vitaforge-cache-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.json");
        let good_str = good.to_str().unwrap();
        let info = CatalogVersionInfo {
            version: 42,
            total_apps: 123,
            etag: "abc".into(),
        };
        write_cache_json(good_str, &info).unwrap();
        let loaded: CatalogVersionInfo = read_cache_json(good_str).unwrap();
        assert_eq!(loaded.version, 42);
        assert_eq!(loaded.total_apps, 123);

        let bad = dir.join("bad.json");
        let bad_str = bad.to_str().unwrap();
        std::fs::write(&bad, b"{not json").unwrap();
        assert!(read_cache_json::<CatalogVersionInfo>(bad_str).is_none());
        assert!(!bad.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
