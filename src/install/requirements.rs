use super::installed::vita_fs;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReqStatus {
    Found,
    Missing,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReqItem {
    pub text: String,
    pub status: ReqStatus,
}

const DEVICES: [&str; 4] = ["ux0:", "ur0:", "uma0:", "imc0:"];

pub fn split_lines(requirements: &str) -> Vec<String> {
    requirements
        .lines()
        .map(|line| line.trim().trim_start_matches(['-', '*']).trim())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse_line(line: &str, titleid: &str) -> Option<(String, String)> {
    let at = line.rfind(" in ")?;
    let item = line[..at].trim();
    let path = line[at + 4..].trim_start();
    if !DEVICES.iter().any(|device| path.starts_with(device)) {
        return None;
    }
    let end = path
        .find(|c: char| c.is_whitespace() || c == ',')
        .unwrap_or(path.len());
    let dir = path[..end].trim_end_matches(['.', '/']);
    if dir.is_empty() || item.is_empty() {
        return None;
    }
    let own = format!("ux0:app/{titleid}");
    if !titleid.is_empty() && dir.starts_with(&own) {
        return None;
    }
    Some((item.to_owned(), dir.to_owned()))
}

/// The files of "a.skprx" or "fd_fix.skprx OR repatch_ex.skprx"; None when `item` is prose.
fn plain_files(item: &str) -> Option<Vec<&str>> {
    let files: Vec<&str> = item.split(" OR ").map(str::trim).collect();
    files.iter().all(|file| !file.contains(' ') && file.contains('.')).then_some(files)
}

/// One entry of the API's `required_plugins`.
#[derive(Debug, serde::Deserialize)]
pub struct RequiredPlugin {
    #[serde(default)]
    file: String,
    /// Full path, `ur0:tai/kubridge.skprx`.
    #[serde(default)]
    path: String,
}

/// The requirements text with each plugin as a "file in folder" line, the form the page can
/// check on the card and offer to install.
pub fn with_plugins(requirements: &str, plugins: &[RequiredPlugin]) -> String {
    let mut lines: Vec<String> = requirements.lines().map(str::to_owned).collect();
    for plugin in plugins {
        let Some((dir, _)) = plugin.path.rsplit_once('/').filter(|_| !plugin.file.is_empty()) else {
            continue;
        };
        let lists = |item: &str| {
            plain_files(item).is_some_and(|files| files.iter().any(|f| f.eq_ignore_ascii_case(&plugin.file)))
        };
        let text = |line: &str| line.trim().trim_start_matches(['-', '*']).trim().to_owned();
        if lines.iter().any(|line| parse_line(&text(line), "").is_some_and(|(item, _)| lists(&item))) {
            continue;
        }
        match lines.iter_mut().find(|line| lists(&text(line))) {
            Some(line) => *line = format!("{} in {dir}", line.trim_end()),
            None => lines.push(format!("- {} in {dir}", plugin.file)),
        }
    }
    lines.join("\n")
}

pub fn check_line(line: &str, titleid: &str) -> ReqStatus {
    let Some((item, dir)) = parse_line(line, titleid) else {
        return ReqStatus::Unknown;
    };
    let found = if let Some(files) = plain_files(&item) {
        // taiHEN plugins work from either card folder.
        let dirs = if matches!(dir.as_str(), "ur0:tai" | "ux0:tai") { vec!["ur0:tai", "ux0:tai"] } else { vec![dir.as_str()] };
        dirs.iter().any(|dir| files.iter().any(|file| vita_fs::exists(&format!("{dir}/{file}"))))
    } else {
        vita_fs::list_dir(&dir).is_ok_and(|names| !names.is_empty())
    };
    if found { ReqStatus::Found } else { ReqStatus::Missing }
}

#[derive(Default)]
struct Cache {
    done: HashMap<String, Arc<Vec<ReqItem>>>,
    pending: HashSet<String>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

fn unchecked(requirements: &str) -> Vec<ReqItem> {
    split_lines(requirements)
        .into_iter()
        .map(|text| ReqItem { text, status: ReqStatus::Unknown })
        .collect()
}

/// Requirement lines for the detail page. Disk checks run on a blocking worker;
/// until they land every line reads `Unknown`, so the paint path never touches I/O.
pub fn cached_missing_dependency(
    app_id: &str,
    apps: &[crate::data::AppEntry],
    pending: impl Fn(&str) -> bool,
) -> Option<Dependency> {
    let cache = cache().lock().ok()?;
    let items = cache.done.get(app_id)?;
    items.iter().find_map(|item| {
        if item.status == ReqStatus::Missing {
            dependency(apps, &item.text).filter(|dep| !pending(&dep.id))
        } else {
            None
        }
    })
}

pub fn items(ctx: &egui::Context, app_id: &str, titleid: &str, requirements: &str) -> Arc<Vec<ReqItem>> {
    {
        let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(done) = cache.done.get(app_id) {
            return done.clone();
        }
        if !cache.pending.insert(app_id.to_owned()) {
            return Arc::new(unchecked(requirements));
        }
    }
    let placeholder = Arc::new(unchecked(requirements));
    let (app_id, titleid, requirements) = (app_id.to_owned(), titleid.to_owned(), requirements.to_owned());
    let ctx = ctx.clone();
    tokio::task::spawn_blocking(move || {
        let checked: Vec<ReqItem> = split_lines(&requirements)
            .into_iter()
            .map(|text| {
                let status = check_line(&text, &titleid);
                ReqItem { text, status }
            })
            .collect();
        let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.pending.remove(&app_id);
        cache.done.insert(app_id, Arc::new(checked));
        ctx.request_repaint();
    });
    placeholder
}

/// Anything on disk may have changed (an install, a plugin, a delete), so every
/// cached check is dropped and redone the next time its page is open.
pub fn invalidate_all() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).done.clear();
}

fn plain_file_name(line: &str) -> Option<String> {
    let at = line.rfind(" in ")?;
    Some(plain_files(line[..at].trim())?.first()?.to_lowercase())
}

fn url_file(url: &str) -> String {
    url.split('?')
        .next()
        .and_then(|path| path.rsplit('/').next())
        .unwrap_or("")
        .to_lowercase()
}

/// A catalog plugin that provides a missing file, and where the file belongs; or a missing app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency {
    pub id: String,
    pub name: String,
    pub dir: String,
    pub file: String,
}

/// The catalog plugin that provides a missing file such as `kubridge.skprx`.
/// Only offered for files that belong in a taiHEN folder, the one place the
/// installer can also register them. "Flycast in ux0:app/FLYCASTDC" finds the app itself.
pub fn dependency(apps: &[crate::data::AppEntry], line: &str) -> Option<Dependency> {
    // Asked every frame. A miss is kept too, for as long as the catalog has the same number of apps.
    type Hit = Option<(String, String)>;
    static FOUND: OnceLock<Mutex<HashMap<String, (usize, Hit)>>> = OnceLock::new();
    let (item, dir) = parse_line(line, "")?;
    let app_id = dir.strip_prefix("ux0:app/");
    let (wanted, file) = match app_id {
        Some(id) => (id.to_owned(), item),
        None if dir.starts_with("ur0:tai") || dir.starts_with("ux0:tai") => {
            (plain_file_name(line)?, (*plain_files(&item)?.first()?).to_owned())
        }
        None => return None,
    };
    let found = FOUND.get_or_init(Default::default);
    let cached = found.lock().unwrap_or_else(|e| e.into_inner()).get(&wanted).cloned();
    let hit = match cached {
        Some((count, hit)) if hit.is_some() || count == apps.len() => hit,
        _ => {
            let stem = wanted.rsplit_once('.').map_or(wanted.as_str(), |(stem, _)| stem);
            let hit = apps
                .iter()
                .filter(|app| {
                    if let Some(id) = app_id {
                        return app.platform == crate::data::Platform::Vita && app.titleid == id;
                    }
                    app.platform == crate::data::Platform::Plugin
                        && (url_file(&app.download_url) == wanted
                            || app
                                .plugin_config_line
                                .as_deref()
                                .is_some_and(|config| config.trim().to_lowercase().ends_with(&wanted)))
                })
                // VitaGrafix also ships ioplus.skprx: the plugin named after the file wins.
                .min_by_key(|app| !app.name.eq_ignore_ascii_case(stem))
                .map(|app| (app.id.clone(), app.name.clone()));
            found.lock().unwrap_or_else(|e| e.into_inner()).insert(wanted, (apps.len(), hit.clone()));
            hit
        }
    };
    let (id, name) = hit?;
    Some(Dependency { id, name, dir, file })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ready,
    NeedsFiles,
    Plain,
}

pub fn verdict(items: &[ReqItem], installed: bool) -> Verdict {
    if !installed {
        return Verdict::Plain;
    }
    if items.iter().any(|item| item.status == ReqStatus::Missing) {
        Verdict::NeedsFiles
    } else if items.iter().any(|item| item.status == ReqStatus::Found) {
        Verdict::Ready
    } else {
        Verdict::Plain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_bullets() {
        assert_eq!(
            split_lines("- a in ux0:data\n- b in ur0:tai\n\n"),
            vec!["a in ux0:data", "b in ur0:tai"]
        );
    }

    #[test]
    fn parses_file_and_folder_lines() {
        assert_eq!(
            parse_line("kubridge.skprx in ur0:tai", "X"),
            Some(("kubridge.skprx".into(), "ur0:tai".into()))
        );
        assert_eq!(
            parse_line("Game Data Files: PC Steam in ux0:data/Mania.", "X"),
            Some(("Game Data Files: PC Steam".into(), "ux0:data/Mania".into()))
        );
    }

    #[test]
    fn unchecked_lines_are_unknown() {
        assert_eq!(parse_line("libshacccg.suprx", "X"), None);
        assert_eq!(parse_line("data in somewhere", "X"), None);
        assert_eq!(parse_line("cfg in ux0:app/ABCD12345/data", "ABCD12345"), None);
    }

    #[test]
    fn api_plugins_become_checkable_lines() {
        let plugin = |file: &str| RequiredPlugin { file: file.into(), path: format!("ur0:tai/{file}") };
        let plugins = [plugin("kubridge.skprx"), plugin("fd_fix.skprx")];
        assert_eq!(
            with_plugins("- libshacccg.suprx\n- kubridge.skprx\n- fd_fix.skprx OR repatch_ex.skprx", &plugins),
            "- libshacccg.suprx\n- kubridge.skprx in ur0:tai\n- fd_fix.skprx OR repatch_ex.skprx in ur0:tai"
        );
        assert_eq!(with_plugins("", &plugins[..1]), "- kubridge.skprx in ur0:tai");
        let done = "- KuBridge.skprx in ux0:tai";
        assert_eq!(with_plugins(done, &plugins[..1]), done);
        assert_eq!(with_plugins("kubridge.skprx (v0.3.1+)", &plugins[..1]), "kubridge.skprx (v0.3.1+)\n- kubridge.skprx in ur0:tai");
        assert_eq!(with_plugins("- a", &[]), "- a");
        assert_eq!(plain_file_name("fd_fix.skprx OR repatch_ex.skprx in ur0:tai"), Some("fd_fix.skprx".into()));
    }

    #[test]
    fn plain_files_only() {
        assert_eq!(plain_file_name("kubridge.skprx in ur0:tai"), Some("kubridge.skprx".into()));
        assert_eq!(plain_file_name("Game Data Files: PC in ux0:data"), None);
        assert_eq!(url_file("https://x/y/KuBridge.skprx?dl=1"), "kubridge.skprx");
    }

    #[test]
    fn cached_missing_dependency_empty_when_not_cached() {
        assert_eq!(cached_missing_dependency("nonexistent_app", &[], |_| false), None);
    }

    #[test]
    fn pending_plugins_make_way_for_the_next_one() {
        let plugin = |id: &str, file: &str| {
            let mut app = crate::app::sort_tests::entry(id, "vitadb", 0, 1, 0.0, "");
            app.id = id.to_owned();
            app.platform = crate::data::Platform::Plugin;
            app.download_url = format!("https://x/{file}");
            app
        };
        let mut flycast = plugin("3", "Flycast.vpk");
        flycast.platform = crate::data::Platform::Vita;
        flycast.titleid = "FLYCASTDC".to_owned();
        let apps = [plugin("1", "pend_a.skprx"), plugin("2", "pend_b.skprx"), flycast];
        let missing = |text: &str| ReqItem { text: text.into(), status: ReqStatus::Missing };
        let items = vec![missing("pend_a.skprx in ur0:tai"), missing("pend_b.skprx in ur0:tai"), missing("Flycast in ux0:app/FLYCASTDC")];
        cache().lock().unwrap().done.insert("pending_test".into(), Arc::new(items));
        let next = |busy: &[&str]| cached_missing_dependency("pending_test", &apps, |id| busy.contains(&id)).map(|d| d.id);
        assert_eq!(next(&[]).as_deref(), Some("1"));
        assert_eq!(next(&["1"]).as_deref(), Some("2"));
        assert_eq!(next(&["1", "2"]).as_deref(), Some("3"));
        assert_eq!(next(&["1", "2", "3"]), None);
    }

    #[test]
    fn verdicts() {
        let found = ReqItem { text: "a".into(), status: ReqStatus::Found };
        let missing = ReqItem { text: "b".into(), status: ReqStatus::Missing };
        assert!(verdict(&[found.clone()], true) == Verdict::Ready);
        assert!(verdict(&[found.clone(), missing], true) == Verdict::NeedsFiles);
        assert!(verdict(&[found], false) == Verdict::Plain);
    }
}
