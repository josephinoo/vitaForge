//! News, notices and urgent messages published on the server (`GET /news`), in several
//! languages. The app keeps only the ones written in the console's language, and remembers
//! on disk which were read and which urgent ones the player asked never to see again.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

const SEEN_PATH: &str = "ux0:data/vitaforge/news_seen.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Pops up over Home when the app opens.
    Urgent,
    Notice,
    #[default]
    #[serde(other)]
    News,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Text {
    pub title: String,
    #[serde(default)]
    pub body: String,
}

/// One item as the server sends it: every language it was published in.
#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub kind: Kind,
    /// `YYYY-MM-DD`; sorts newest first.
    #[serde(default)]
    pub date: String,
    pub translations: HashMap<String, Text>,
}

/// One item in the console's language.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub id: String,
    pub kind: Kind,
    pub date: String,
    pub title: String,
    pub body: String,
}

/// Keeps the items written in `code` ("es", or a key like "es-ES"), newest first.
/// An item without that language is not shown at all.
pub fn localize(items: Vec<Item>, code: &str) -> Vec<Shown> {
    let mut shown: Vec<Shown> = items
        .into_iter()
        .filter_map(|item| {
            let text = item.translations.get(code).or_else(|| {
                item.translations
                    .iter()
                    .find(|(key, _)| key.split(['-', '_']).next().is_some_and(|lang| lang.eq_ignore_ascii_case(code)))
                    .map(|(_, text)| text)
            })?;
            let mut title = text.title.clone();
            let mut body = text.body.clone();
            crate::app::text::sanitize(&mut title);
            crate::app::text::sanitize(&mut body);
            (!title.trim().is_empty()).then(|| Shown { id: item.id, kind: item.kind, date: item.date, title, body })
        })
        .collect();
    shown.sort_by(|a, b| b.date.cmp(&a.date));
    shown
}

/// What this console already did with the news.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Seen {
    #[serde(default)]
    pub read: HashSet<String>,
    /// Urgent items under "don't show again".
    #[serde(default)]
    pub hidden: HashSet<String>,
}

fn seen_path() -> PathBuf {
    #[cfg(test)]
    {
        std::env::temp_dir().join(format!("vitaforge-news-test-{}.json", std::process::id()))
    }
    #[cfg(not(test))]
    {
        PathBuf::from(SEEN_PATH)
    }
}

impl Seen {
    pub fn load() -> Self {
        let read = |path: PathBuf| std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        // the .tmp is what's left when power went out between the remove and the rename in `save`
        read(seen_path()).or_else(|| read(seen_path().with_extension("json.tmp"))).unwrap_or_default()
    }

    /// Drops ids the server no longer sends, so the file can't grow forever, then saves.
    pub fn save(&mut self, current: &[Shown]) {
        let live: HashSet<&str> = current.iter().map(|item| item.id.as_str()).collect();
        self.read.retain(|id| live.contains(id.as_str()));
        self.hidden.retain(|id| live.contains(id.as_str()));
        let path = seen_path();
        let tmp = path.with_extension("json.tmp");
        let result = (|| -> anyhow::Result<()> {
            if let Some(parent) = path.parent() {
                crate::install::ensure_dir(parent)?;
            }
            std::fs::write(&tmp, serde_json::to_vec(self)?)?;
            // ux0 won't rename over an existing file
            let _ = std::fs::remove_file(&path);
            std::fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if let Err(err) = result {
            crate::install::log_file(&format!("news state not saved: {err:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_console_language_newest_first() {
        let items: Vec<Item> = serde_json::from_str(
            r#"[
              {"id":"old","kind":"notice","date":"2026-11-01","translations":{"es":{"title":"Aviso","body":"b"},"en":{"title":"Notice"}}},
              {"id":"en-only","date":"2026-12-10","translations":{"en":{"title":"Only English"}}},
              {"id":"new","kind":"urgent","date":"2026-12-16","translations":{"es-ES":{"title":"Urgente"}}},
              {"id":"odd","kind":"something-new","date":"2026-12-01","translations":{"es":{"title":"Rara"}}}
            ]"#,
        )
        .unwrap();
        let shown = localize(items, "es");
        let ids: Vec<&str> = shown.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["new", "odd", "old"]);
        assert_eq!(shown[0].kind, Kind::Urgent);
        assert_eq!(shown[1].kind, Kind::News, "unknown kinds read as news");
        assert_eq!(shown[2].title, "Aviso");
    }

    #[test]
    fn seen_round_trips_and_forgets_withdrawn_items() {
        let mut seen = Seen::default();
        seen.read.insert("a".into());
        seen.read.insert("gone".into());
        seen.hidden.insert("a".into());
        let current = [Shown { id: "a".into(), kind: Kind::Urgent, date: String::new(), title: "t".into(), body: String::new() }];
        seen.save(&current);
        let loaded = Seen::load();
        assert!(loaded.read.contains("a") && loaded.hidden.contains("a"));
        assert!(!loaded.read.contains("gone"));
        let _ = std::fs::remove_file(seen_path());
    }
}
