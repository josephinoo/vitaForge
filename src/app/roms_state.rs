//! ROMs tab state: the console tiles, their totals and the catalog fetch.

use super::*;

pub struct RomsUiState {
    pub rom_type: String,
    pub genre_filter: Option<String>,
    pub region_filter: Option<String>,
    pub loading: bool,
    pub failed: bool,
    pub entries: Vec<crate::roms::RomEntry>,
    /// Bumped on every change to `entries`: the UI's filter memo keys on it.
    pub entries_gen: u64,
    /// `entries` as grid tiles, same order.
    pub(super) tiles: Vec<AppEntry>,
    pub genre_counts: Vec<(String, usize)>,
    pub region_counts: Vec<(String, usize)>,
    /// Games per console code, for the sidebar.
    pub(super) totals: std::collections::HashMap<&'static str, usize>,
    pub(super) totals_rx: Option<std::sync::mpsc::Receiver<(&'static str, usize)>>,
    pub selected: usize,
    pub scroll_to_selected: bool,
    pub sidebar_focus: bool,
    pub sidebar_cursor: usize,
    pub(super) etag: Option<String>,
    pub(super) catalog_rx: Option<oneshot::Receiver<Result<crate::roms::SnapshotFetch>>>,
}

impl RomsUiState {
    pub(super) fn new() -> Self {
        Self {
            rom_type: crate::roms::DEFAULT_ROM_TYPE.to_owned(),
            genre_filter: None,
            region_filter: None,
            loading: false,
            failed: false,
            entries: Vec::new(),
            tiles: Vec::new(),
            genre_counts: Vec::new(),
            region_counts: Vec::new(),
            totals: Default::default(),
            totals_rx: None,
            selected: 0,
            scroll_to_selected: false,
            sidebar_focus: false,
            sidebar_cursor: 0,
            entries_gen: 0,
            etag: None,
            catalog_rx: None,
        }
    }

    pub fn view(&self) -> ui::roms::RomsView<'_> {
        ui::roms::RomsView {
            rom_type: &self.rom_type,
            genre_filter: self.genre_filter.as_deref(),
            region_filter: self.region_filter.as_deref(),
            loading: self.loading,
            failed: self.failed,
            entries: &self.entries,
            entries_gen: self.entries_gen,
            tiles: &self.tiles,
            genre_counts: &self.genre_counts,
            region_counts: &self.region_counts,
            totals: &self.totals,
            selected: self.selected,
            scroll_to_selected: self.scroll_to_selected,
            sidebar_focus: self.sidebar_focus,
            sidebar_cursor: self.sidebar_cursor,
        }
    }

    pub(super) fn filtered_indices(&self, search_query: &str) -> Vec<usize> {
        let needle = search_query.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.matches(&needle, self.genre_filter.as_deref(), self.region_filter.as_deref()))
            .map(|(i, _)| i)
            .collect()
    }

    /// Once per session, and again only for consoles that never answered.
    pub(super) fn load_totals(&mut self) {
        if self.totals_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        for console in &crate::roms::ROM_CONSOLES {
            if !self.totals.contains_key(console.code) {
                let (tx, code) = (tx.clone(), console.code);
                tokio::spawn(async move {
                    if let Ok(total) = crate::roms::fetch_total(code).await {
                        let _ = tx.send((code, total));
                    }
                });
            }
        }
        self.totals_rx = Some(rx);
    }

    pub(super) fn load_catalog(&mut self) {
        if self.loading {
            return;
        }
        self.load_totals();
        let (tx, rx) = oneshot::channel();
        let etag = self.etag.clone();
        let rom_type = self.rom_type.clone();
        self.catalog_rx = Some(rx);
        self.loading = true;
        self.failed = false;
        tokio::spawn(async move {
            let _ = tx.send(crate::roms::fetch_snapshot(&rom_type, etag.as_deref()).await);
        });
    }

    pub(super) fn poll(&mut self) {
        if let Some(rx) = &self.totals_rx {
            loop {
                match rx.try_recv() {
                    Ok((code, total)) => {
                        self.totals.insert(code, total);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.totals_rx = None;
                        break;
                    }
                }
            }
        }
        if let Some(rx) = &mut self.catalog_rx {
            if let Ok(res) = rx.try_recv() {
                self.catalog_rx = None;
                self.loading = false;
                match res {
                    Ok(crate::roms::SnapshotFetch::NotModified) => {}
                    Ok(crate::roms::SnapshotFetch::Updated { entries, etag }) => {
                        let mut counts = std::collections::BTreeMap::<String, usize>::new();
                        for e in &entries {
                            for g in &e.genres {
                                *counts.entry(g.clone()).or_insert(0) += 1;
                            }
                        }
                        self.genre_counts = counts.into_iter().collect();
                        // The loaded snapshot is the truth for the open console.
                        if let Some(console) = crate::roms::ROM_CONSOLES.iter().find(|c| c.code == self.rom_type) {
                            self.totals.insert(console.code, entries.len());
                        }
                        let mut regions = std::collections::BTreeMap::<String, usize>::new();
                        for region in entries.iter().flat_map(|e| e.regions()) {
                            *regions.entry(region.to_owned()).or_insert(0) += 1;
                        }
                        self.region_counts = regions.into_iter().collect();
                        let dir = crate::roms::storage_dir_for(&self.rom_type);
                        self.tiles = entries.iter().map(|e| e.to_app_entry_in(&self.rom_type, &dir)).collect();
                        self.entries = entries;
                        self.entries_gen += 1;
                        if etag.is_some() {
                            self.etag = etag;
                        }
                    }
                    Err(err) => {
                        crate::install::log_file(&format!("rom catalog failed: {err:#}"));
                        self.failed = true;
                    }
                }
            }
        }
    }
}
