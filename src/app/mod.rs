pub mod chat;
pub mod detail_actions;
pub mod disk_lru;
pub mod i18n;
pub mod icons;
mod install_queue;
pub mod sysinfo;
pub mod text;
pub mod ui;
use crate::data::{self, AppEntry, Category, SortDirection, SortOrder};
use crate::input::{AppCommand, ContentTypeGroup, DataStep, DetailFocus, InputCommand, StoreTab};
use anyhow::Result;
use i18n::Language;
use icons::IconCache;
use tokio::sync::{oneshot, watch};
pub(super) fn tile_art_url(app: &AppEntry) -> Option<&str> {
    if app.platform.is_commercial() {
        app.cover_url.as_deref().or(app.icon_url.as_deref())
    } else {
        app.icon_url.as_deref().or(app.cover_url.as_deref())
    }
}

const MAX_PRECACHE_PER_LAUNCH: usize = 150;
/// Home never waits longer than this for the first installed scan.
const PENDING_SCAN_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);
const CATALOG_REFRESH_EVERY: std::time::Duration = std::time::Duration::from_secs(600);
const CATALOG_RETRY_EMPTY_EVERY: std::time::Duration = std::time::Duration::from_secs(15);
fn precache_art_urls(apps: &[AppEntry]) -> Vec<String> {
    apps.iter()
        .filter_map(tile_art_url)
        .map(str::to_owned)
        .take(MAX_PRECACHE_PER_LAUNCH)
        .collect()
}
fn precache_catalog_urls(catalog: &CatalogState) -> Vec<String> {
    catalog
        .filtered_indices
        .iter()
        .chain(catalog.sorted_indices.iter())
        .filter_map(|&idx| catalog.apps.get(idx).and_then(tile_art_url))
        .map(str::to_owned)
        .take(MAX_PRECACHE_PER_LAUNCH)
        .collect()
}

/// A taiHEN action that runs on its second press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaiArm {
    Remove,
    Restore,
    ProfileApply,
    ProfileDelete,
}

/// True on the second press of the same action; a different action re-arms instead of confirming.
fn arm_twice(armed: &mut Option<TaiArm>, action: TaiArm) -> bool {
    if *armed == Some(action) {
        *armed = None;
        true
    } else {
        *armed = Some(action);
        false
    }
}

#[cfg(test)]
mod tai_arm_tests {
    use super::{TaiArm, arm_twice};

    #[test]
    fn only_the_same_action_confirms() {
        let mut armed = None;
        assert!(!arm_twice(&mut armed, TaiArm::ProfileApply));
        // △ after ✕ must not delete: it arms delete instead.
        assert!(!arm_twice(&mut armed, TaiArm::ProfileDelete));
        assert_eq!(armed, Some(TaiArm::ProfileDelete));
        assert!(arm_twice(&mut armed, TaiArm::ProfileDelete));
        assert_eq!(armed, None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeLeadFocus {
    Banner,
    Updates,
    Library,
    Downloads,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FocusPane {
    #[default]
    Grid,
    Sidebar,
    HomeLead(HomeLeadFocus),
}

pub struct CatalogState {
    pub apps: Vec<AppEntry>,
    sorted_indices: Vec<usize>,
    pub filtered_indices: Vec<usize>,
    pub search_query: String,
    pub search_requested: bool,
    pub category_filter: Option<Category>,
    pub content_type_group: ContentTypeGroup,
    pub favorites_filter: bool,
    pub genre_filter: Option<String>,
    pub sort_order: SortOrder,
    pub sort_direction: SortDirection,
    pub selected: usize,
    pub selection_active: bool,
    pub scroll_to_selected: bool,

    pub scroll_reset: bool,
    pub is_commercial_view: bool,
    pub category_counts: Vec<(Category, usize)>,
    pub genre_counts: Vec<(String, usize)>,
    pub source_scoped_count: usize,
    pub total_unique_count: usize,
    pub group_category_counts: Vec<(Category, usize)>,
    pub group_total: usize,
    pub tab: StoreTab,
    pub scroll_category_into_view: bool,
    pub focus_pane: FocusPane,
    pub sidebar_cursor: usize,
    section_selected: [usize; ContentTypeGroup::ALL.len()],
}
impl CatalogState {
    fn new(apps: Vec<AppEntry>) -> Self {
        let settings = data::settings::load();
        let mut state = Self {
            apps,
            sorted_indices: Vec::new(),
            filtered_indices: Vec::new(),
            search_query: String::new(),
            search_requested: false,
            category_filter: None,
            content_type_group: ContentTypeGroup::Home,
            favorites_filter: false,
            genre_filter: None,
            sort_order: settings.sort_order,
            sort_direction: settings.sort_direction,
            selected: 0,
            selection_active: false,
            scroll_to_selected: false,
            scroll_reset: false,
            is_commercial_view: false,
            category_counts: Vec::new(),
            genre_counts: Vec::new(),
            source_scoped_count: 0,
            total_unique_count: 0,
            group_category_counts: Vec::new(),
            group_total: 0,
            tab: StoreTab::Categories,
            scroll_category_into_view: false,
            focus_pane: FocusPane::Grid,
            sidebar_cursor: 0,
            section_selected: [0; ContentTypeGroup::ALL.len()],
        };
        if state.content_type_group == ContentTypeGroup::Home {
            state.sort_order = SortOrder::Recent;
            state.sort_direction = SortDirection::Desc;
        }
        state.resort();
        state.selection_active = !state.filtered_indices.is_empty();
        state.sync_sidebar_cursor();
        state
    }
    fn empty() -> Self {
        Self {
            apps: Vec::new(),
            sorted_indices: Vec::new(),
            filtered_indices: Vec::new(),
            search_query: String::new(),
            search_requested: false,
            category_filter: None,
            content_type_group: ContentTypeGroup::Home,
            favorites_filter: false,
            genre_filter: None,
            sort_order: SortOrder::default(),
            sort_direction: SortDirection::default(),
            selected: 0,
            selection_active: false,
            scroll_to_selected: false,
            scroll_reset: false,
            is_commercial_view: false,
            category_counts: Vec::new(),
            genre_counts: Vec::new(),
            source_scoped_count: 0,
            total_unique_count: 0,
            group_category_counts: Vec::new(),
            group_total: 0,
            tab: StoreTab::Categories,
            scroll_category_into_view: false,
            focus_pane: FocusPane::Grid,
            sidebar_cursor: 0,
            section_selected: [0; ContentTypeGroup::ALL.len()],
        }
    }
    /// Adds a page of themes without touching the rest of the catalog. Returns the ones actually new.
    fn append_themes(&mut self, themes: Vec<AppEntry>) -> Vec<AppEntry> {
        let known: std::collections::HashSet<&str> =
            self.apps.iter().filter(|a| a.platform == data::Platform::Theme).map(|a| a.id.as_str()).collect();
        let fresh: Vec<AppEntry> = themes.into_iter().filter(|t| !known.contains(t.id.as_str())).collect();
        if fresh.is_empty() {
            return fresh;
        }
        self.apps.extend(fresh.iter().cloned());
        self.sorted_indices = self.sort_order_indices();
        self.recompute_dropdown_counts();
        // Only the Themes view displays themes; other groups (including Home) exclude them.
        if self.tab == StoreTab::Categories && self.content_type_group == ContentTypeGroup::Themes {
            self.refresh_filter_preserving_selection();
        }
        fresh
    }
    fn replace_apps(&mut self, apps: Vec<AppEntry>) {
        // A background revalidation usually brings nothing new; skip the re-sort and re-filter then.
        let unchanged = self.apps.len() == apps.len()
            && self.apps.iter().zip(&apps).all(|(a, b)| {
                a.id == b.id && a.version == b.version && a.hash == b.hash && a.download_url == b.download_url
            });
        if unchanged {
            return;
        }
        let selected_id = self.selected_app_id();
        self.apps = apps;
        self.sorted_indices = self.sort_order_indices();
        self.recompute_dropdown_counts();
        self.refresh_filter_preserving_id(selected_id);
    }
    fn apply_store_tab(&mut self, tab: StoreTab, installed: &crate::install::installed::InstalledIndex) {
        self.tab = tab;
        self.scroll_reset = true;
        self.focus_pane = FocusPane::Grid;
        match tab {
            StoreTab::Categories => {
                self.search_query.clear();
                self.search_requested = false;
                self.category_filter = None;
                self.favorites_filter = false;
                self.refresh_filter();
                self.sync_sidebar_cursor();
            }
            StoreTab::Library => {
                self.search_query.clear();
                self.search_requested = false;
                self.category_filter = None;
                self.apply_install_filter(installed, false);
            }
            StoreTab::Updates => {
                self.search_query.clear();
                self.search_requested = false;
                self.category_filter = None;
                self.apply_install_filter(installed, true);
            }
            StoreTab::Roms => {
                self.search_query.clear();
                self.search_requested = false;
                self.category_filter = None;
            }
        }
    }
    fn apply_install_filter(&mut self, installed: &crate::install::installed::InstalledIndex, updates_only: bool) {
        use crate::install::installed::InstallState;
        let query = self.search_query.trim().to_lowercase();
        self.filtered_indices = self
            .sorted_indices
            .iter()
            .copied()
            .filter(|&idx| {
                let Some(app) = self.apps.get(idx) else { return false };
                let state = installed.state(app);
                let matches_state = if updates_only {
                    state == InstallState::Outdated
                } else {
                    matches!(state, InstallState::Installed | InstallState::Outdated)
                };
                matches_state && Self::matches_query(app, &query)
            })
            .collect();
        self.filtered_indices =
            collapse_homebrew_duplicates(&self.apps, std::mem::take(&mut self.filtered_indices));
        self.is_commercial_view = false;
        if self.filtered_indices.is_empty() {
            self.selected = 0;
            self.selection_active = false;
        } else {
            self.selected = 0;
            self.selection_active = true;
            self.scroll_reset = true;
        }
    }
    fn matches_query(app: &AppEntry, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        app.name_lower.contains(query)
            || app.author_lower.contains(query)
            || app.titleid_lower.contains(query)
            || app.description_lower.contains(query)
            || app.genres.iter().any(|genre| {
                if genre.is_ascii() && query.is_ascii() {
                    let mut b_iter = genre.as_bytes().windows(query.len());
                    b_iter.any(|window| window.eq_ignore_ascii_case(query.as_bytes()))
                } else {
                    genre.to_lowercase().contains(query)
                }
            })
    }
    fn sort_order_indices(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.apps.len()).collect();
        let apps = &self.apps;
        let direction = self.sort_direction;
        match self.sort_order {
            SortOrder::Downloads => order.sort_by(|&a, &b| {
                match direction {
                    SortDirection::Asc => apps[a].downloads.cmp(&apps[b].downloads),
                    SortDirection::Desc => apps[b].downloads.cmp(&apps[a].downloads),
                }
                .then_with(|| apps[a].name_lower.cmp(&apps[b].name_lower))
            }),
            SortOrder::Rating => order.sort_by(|&a, &b| {
                match direction {
                    SortDirection::Asc => apps[a].rating.total_cmp(&apps[b].rating),
                    SortDirection::Desc => apps[b].rating.total_cmp(&apps[a].rating),
                }
                // Themes keep the site's order (their rating is always 0).
                .then_with(|| {
                    if apps[a].platform == data::Platform::Theme { a.cmp(&b) } else { apps[a].name_lower.cmp(&apps[b].name_lower) }
                })
            }),
            SortOrder::Recent => order.sort_by(|&a, &b| {
                let ea = apps[a].sort_key();
                let eb = apps[b].sort_key();
                match direction {
                    SortDirection::Asc => ea.cmp(&eb),
                    SortDirection::Desc => eb.cmp(&ea),
                }
                .then_with(|| apps[a].name_lower.cmp(&apps[b].name_lower))
            }),
            SortOrder::Size => order.sort_by(|&a, &b| {
                match direction {
                    SortDirection::Asc => apps[a].size_bytes.cmp(&apps[b].size_bytes),
                    SortDirection::Desc => apps[b].size_bytes.cmp(&apps[a].size_bytes),
                }
                .then_with(|| apps[a].name_lower.cmp(&apps[b].name_lower))
            }),
            SortOrder::Name => order.sort_by(|&a, &b| match direction {
                SortDirection::Asc => apps[a].name_lower.cmp(&apps[b].name_lower),
                SortDirection::Desc => apps[b].name_lower.cmp(&apps[a].name_lower),
            }.then_with(|| apps[a].id.cmp(&apps[b].id))),
        }
        order
    }
    fn set_sort(&mut self, sort: SortOrder) {
        if self.sort_order == sort {
            self.sort_direction = self.sort_direction.flipped();
        } else {
            self.sort_order = sort;
            self.sort_direction = sort.default_direction();
        }
        self.resort();
        let mut settings = data::settings::load();
        settings.sort_order = self.sort_order;
        settings.sort_direction = self.sort_direction;
        data::settings::save(&settings);
    }
    fn flip_sort_direction(&mut self) {
        self.sort_direction = self.sort_direction.flipped();
        self.resort();
        let mut settings = data::settings::load();
        settings.sort_order = self.sort_order;
        settings.sort_direction = self.sort_direction;
        data::settings::save(&settings);
    }
    fn resort(&mut self) {
        self.sorted_indices = self.sort_order_indices();
        self.recompute_dropdown_counts();
        self.refresh_filter();
    }
    fn selected_app_id(&self) -> Option<String> {
        self.selection_active
            .then(|| self.filtered_indices.get(self.selected).copied())
            .flatten()
            .and_then(|idx| self.apps.get(idx))
            .map(|app| app.id.clone())
    }
    fn refresh_filter_preserving_selection(&mut self) {
        let selected_id = self.selected_app_id();
        self.refresh_filter_preserving_id(selected_id);
    }
    fn refresh_filter_preserving_id(&mut self, selected_id: Option<String>) {
        let old_selected = self.selected;
        self.refresh_filter();
        if let Some(id) = selected_id {
            if let Some(pos) = self.filtered_indices.iter().position(|&idx| self.apps[idx].id == id) {
                self.selected = pos;
                self.selection_active = true;
                self.scroll_reset = false;
                if pos != old_selected && self.focus_pane == FocusPane::Grid {
                    self.scroll_to_selected = true;
                }
            }
        }
    }
    fn refresh_filter(&mut self) {
        let query = self.search_query.trim().to_lowercase();
        let apps = &self.apps;
        let category_filter = self.category_filter;
        let content_type_group = self.content_type_group;
        let favorites_filter = self.favorites_filter;
        let genre_filter = self.genre_filter.as_deref();
        self.filtered_indices = self
            .sorted_indices
            .iter()
            .copied()
            .filter(|&index| {
                let app = &apps[index];
                let matches_group = content_type_group.contains(app.category);
                let matches_cat = category_filter.is_none_or(|c| c.matches(app.category));
                let matches_fav = !favorites_filter || app.user_liked;
                let matches_genre = genre_filter.is_none_or(|genre| {
                    app.genres.iter().any(|app_genre| app_genre.eq_ignore_ascii_case(genre))
                });
                matches_group
                    && matches_cat
                    && matches_fav
                    && matches_genre
                    && Self::matches_query(app, &query)
            })
            .collect();
        self.filtered_indices =
            collapse_homebrew_duplicates(&self.apps, std::mem::take(&mut self.filtered_indices));
        if self.filtered_indices.is_empty() {
            self.selected = 0;
            self.selection_active = false;
        } else {
            self.selected = 0;
            self.selection_active = true;
            self.scroll_reset = true;
        }
        self.is_commercial_view = self.content_type_group == ContentTypeGroup::Games;
    }
    fn recompute_dropdown_counts(&mut self) {
        let unique_all = collapse_homebrew_duplicates(&self.apps, (0..self.apps.len()).collect());
        let visible = unique_all.clone();
        let apps = &self.apps;
        self.source_scoped_count = visible.len();
        self.total_unique_count = unique_all.len();
        self.category_counts = Category::ALL
            .into_iter()
            .map(|category| {
                let count = visible.iter().filter(|&&index| apps[index].category == category).count();
                (category, count)
            })
            .filter(|&(_, count)| count > 0)
            .collect();
        let mut genres = std::collections::BTreeMap::<String, usize>::new();
        for &index in &visible {
            if !apps[index].platform.is_commercial() {
                continue;
            }
            for genre in &apps[index].genres {
                if !genre.eq_ignore_ascii_case("other") {
                    *genres.entry(genre.clone()).or_default() += 1;
                }
            }
        }
        self.genre_counts = genres.into_iter().collect();
        self.recompute_group_counts();
    }

    fn recompute_group_counts(&mut self) {
        let apps = &self.apps;
        let group = self.content_type_group;
        self.group_category_counts = group
            .sidebar_categories()
            .iter()
            .map(|&category| {
                let count = apps.iter().filter(|app| category.matches(app.category)).count();
                // Themes load page by page; show the full size from the start.
                let count = if category == Category::Theme { count.max(data::psvt::total()) } else { count };
                (category, count)
            })
            .collect();
        let indices: Vec<usize> = (0..apps.len())
            .filter(|&i| group.contains(apps[i].category))
            .collect();
        self.group_total = collapse_homebrew_duplicates(apps, indices).len();
        if group == ContentTypeGroup::Themes {
            self.group_total = self.group_total.max(data::psvt::total());
        }
    }

    fn move_selection(&mut self, delta: isize) -> bool {
        if self.filtered_indices.is_empty() {
            return false;
        }
        self.scroll_to_selected = true;
        if !self.selection_active {
            self.selection_active = true;
            self.selected = 0;
            return true;
        }
        let last = self.filtered_indices.len() as isize - 1;
        let target = (self.selected as isize + delta).clamp(0, last) as usize;
        if target == self.selected {
            return false;
        }
        self.selected = target;
        true
    }

    pub fn shows_sidebar(&self) -> bool {
        self.tab == StoreTab::Categories && !self.is_home()
    }

    pub fn is_home(&self) -> bool {
        self.tab == StoreTab::Categories && self.content_type_group == ContentTypeGroup::Home
    }

    pub fn sync_sidebar_cursor(&mut self) {
        let slots = crate::app::ui::sidebar::sidebar_slots(&self.group_category_counts);
        self.sidebar_cursor = crate::app::ui::sidebar::active_sidebar_index(
            &slots,
            self.category_filter,
            self.favorites_filter,
            self.sort_order,
        );
    }

    fn enter_sidebar(&mut self) {
        if !self.shows_sidebar() {
            return;
        }
        self.sync_sidebar_cursor();
        self.focus_pane = FocusPane::Sidebar;
    }

    /// False when the grid is empty: focus stays put so something is always highlighted.
    fn leave_sidebar(&mut self) -> bool {
        if self.filtered_indices.is_empty() {
            return false;
        }
        self.focus_pane = FocusPane::Grid;
        self.selection_active = true;
        true
    }

    fn move_sidebar_cursor(&mut self, delta: isize) -> bool {
        let slots = crate::app::ui::sidebar::sidebar_slots(&self.group_category_counts);
        if slots.is_empty() {
            return false;
        }
        let last = slots.len() as isize - 1;
        let next = (self.sidebar_cursor as isize + delta).clamp(0, last) as usize;
        if next == self.sidebar_cursor && self.focus_pane == FocusPane::Sidebar {
            return false;
        }
        self.sidebar_cursor = next;
        self.focus_pane = FocusPane::Sidebar;
        // Only moves the highlight: applying on the way down would drop the platform
        // before the cursor reaches Featured/Downloads below it.
        true
    }

    fn apply_sidebar_slot_at_cursor(&mut self) {
        let slots = crate::app::ui::sidebar::sidebar_slots(&self.group_category_counts);
        let Some(slot) = slots.get(self.sidebar_cursor).copied() else {
            return;
        };
        match slot {
            crate::app::ui::sidebar::SidebarSlot::All => {
                self.favorites_filter = false;
                self.category_filter = None;
                self.refresh_filter();
            }
            crate::app::ui::sidebar::SidebarSlot::Category(category) => {
                self.favorites_filter = false;
                // Pressing "PS Games" again walks its pills, since △ opens genres on the Games tab.
                let next = match self.category_filter {
                    Some(current) if category == Category::PsGames && current.is_ps() => {
                        let at = Category::PS.iter().position(|&c| c == current);
                        Category::PS.get(at.map_or(0, |i| i + 1)).copied().unwrap_or(category)
                    }
                    _ => category,
                };
                self.category_filter = Some(next);
                self.refresh_filter();
            }
            crate::app::ui::sidebar::SidebarSlot::Featured => {
                self.favorites_filter = false;
                self.ensure_sort(SortOrder::Rating);
            }
            crate::app::ui::sidebar::SidebarSlot::Downloads => {
                self.favorites_filter = false;
                self.ensure_sort(SortOrder::Downloads);
            }
            crate::app::ui::sidebar::SidebarSlot::Recent => {
                self.favorites_filter = false;
                self.ensure_sort(SortOrder::Recent);
            }
            crate::app::ui::sidebar::SidebarSlot::Favorites => {
                self.set_favorites_filter(true);
            }
        }
    }

    fn ensure_sort(&mut self, sort: SortOrder) {
        if self.sort_order == sort {
            self.refresh_filter();
            return;
        }
        self.sort_order = sort;
        self.sort_direction = sort.default_direction();
        self.resort();
        let mut settings = data::settings::load();
        settings.sort_order = self.sort_order;
        settings.sort_direction = self.sort_direction;
        data::settings::save(&settings);
    }

    fn set_content_type_group(&mut self, group: ContentTypeGroup) {
        if let Some(old_idx) = ContentTypeGroup::ALL.iter().position(|&g| g == self.content_type_group) {
            self.section_selected[old_idx] = self.selected;
        }
        self.content_type_group = group;
        if let Some(cat) = self.category_filter
            && !group.contains(cat)
        {
            self.category_filter = None;
        }
        if group == ContentTypeGroup::Home {
            // Home is always everything, newest first: no filter picked elsewhere follows you here.
            self.search_query.clear();
            self.search_requested = false;
            self.category_filter = None;
            self.genre_filter = None;
            self.favorites_filter = false;
            self.sort_order = SortOrder::Recent;
            self.sort_direction = SortDirection::Desc;
            self.resort();
        } else {
            self.recompute_group_counts();
        }
        self.refresh_filter();
        if !self.filtered_indices.is_empty() {
            let saved = ContentTypeGroup::ALL
                .iter()
                .position(|&g| g == group)
                .map_or(0, |i| self.section_selected[i]);
            self.selected = saved.min(self.filtered_indices.len() - 1);
            self.selection_active = true;
            self.scroll_reset = self.selected == 0;
            self.scroll_to_selected = self.selected > 0;
        } else {
            self.scroll_reset = true;
        }
        self.sync_sidebar_cursor();
        self.focus_pane = FocusPane::Grid;
    }

    fn cycle_category_filter(&mut self) {
        let cats = self.content_type_group.categories();
        let next = match self.category_filter {
            None => cats.first().copied(),
            Some(current) => {
                let idx = cats.iter().position(|&c| c == current).unwrap_or(0);
                if idx + 1 >= cats.len() {
                    None
                } else {
                    Some(cats[idx + 1])
                }
            }
        };
        self.category_filter = next;
        self.favorites_filter = false;
        self.scroll_category_into_view = true;
        self.refresh_filter();
        self.sync_sidebar_cursor();
    }

    fn set_favorites_filter(&mut self, on: bool) {
        self.favorites_filter = on;
        if on {
            self.category_filter = None;
        }
        self.refresh_filter();
        self.sync_sidebar_cursor();
    }
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerTarget {
    RomGenre,
    RomRegion,
    GameGenre,
}

/// Controller-driven filter list; row 0 is "all", row n is option n-1.
#[derive(Clone, Copy)]
pub struct FilterPicker {
    pub target: PickerTarget,
    pub cursor: usize,
}

const PICKER_PAGE: usize = 8;

/// Up/down wrap, left/right jump a page and stop at the ends.
fn picker_step(cursor: usize, len: usize, input: InputCommand) -> usize {
    match input {
        InputCommand::MoveUp => (cursor + len - 1) % len,
        InputCommand::MoveDown => (cursor + 1) % len,
        InputCommand::MoveLeft => cursor.saturating_sub(PICKER_PAGE),
        InputCommand::MoveRight => (cursor + PICKER_PAGE).min(len - 1),
        _ => cursor,
    }
}

#[cfg(test)]
mod picker_tests {
    use super::{picker_step, InputCommand};
    #[test]
    fn wraps_and_pages() {
        assert_eq!(picker_step(0, 24, InputCommand::MoveUp), 23);
        assert_eq!(picker_step(23, 24, InputCommand::MoveDown), 0);
        assert_eq!(picker_step(3, 24, InputCommand::MoveLeft), 0);
        assert_eq!(picker_step(20, 24, InputCommand::MoveRight), 23);
    }
}

/// L/R walk the header left to right and wrap.
fn ring_step(current: usize, len: usize, forward: bool) -> usize {
    (current + if forward { 1 } else { len - 1 }) % len
}

#[cfg(test)]
mod ring_tests {
    use super::ring_step;
    #[test]
    fn wraps_and_is_symmetric() {
        assert_eq!(ring_step(8, 9, true), 0);
        assert_eq!(ring_step(0, 9, false), 8);
        assert_eq!(ring_step(ring_step(3, 9, true), 9, false), 3);
    }
}

fn is_collapsible_homebrew(app: &AppEntry) -> bool {
    !app.titleid_lower.is_empty() && !app.platform.is_commercial()
}

fn prefers_homebrew_candidate(apps: &[AppEntry], candidate: usize, incumbent: usize) -> bool {
    let a = &apps[candidate];
    let b = &apps[incumbent];
    if crate::install::installed::version_is_older(&b.version, &a.version) {
        return true;
    }
    if crate::install::installed::version_is_older(&a.version, &b.version) {
        return false;
    }
    let icon_a = a.icon_url.is_some();
    let icon_b = b.icon_url.is_some();
    if icon_a != icon_b {
        return icon_a;
    }
    if a.downloads != b.downloads {
        return a.downloads > b.downloads;
    }
    a.sort_key() > b.sort_key()
}

fn collapse_homebrew_duplicates(apps: &[AppEntry], indices: Vec<usize>) -> Vec<usize> {
    use std::collections::{HashMap, HashSet};

    let mut winners: HashMap<&str, usize> = HashMap::new();
    for &idx in &indices {
        let app = &apps[idx];
        if !is_collapsible_homebrew(app) {
            continue;
        }
        let key = app.titleid_lower.as_str();
        match winners.get(key) {
            None => {
                winners.insert(key, idx);
            }
            Some(&cur) if prefers_homebrew_candidate(apps, idx, cur) => {
                winners.insert(key, idx);
            }
            _ => {}
        }
    }

    let mut emitted_keys = HashSet::new();
    let mut out = Vec::with_capacity(indices.len());
    for idx in indices {
        let app = &apps[idx];
        if is_collapsible_homebrew(app) {
            if winners.get(app.titleid_lower.as_str()) == Some(&idx)
                && emitted_keys.insert(app.titleid_lower.as_str())
            {
                out.push(idx);
            }
        } else {
            out.push(idx);
        }
    }
    out
}


pub enum AppState {
    Loading,
    Catalog(CatalogState),
    Detail {
        app: AppEntry,
        previous: Box<CatalogState>,
        scroll_delta: f32,
        comments: Vec<data::api::Comment>,
        comments_loaded: bool,
        comment_entry_requested: bool,
        lightbox: Option<usize>,
        data_prompt: bool,
        /// See `data::with_data_language`; reset when the prompt opens.
        data_language: usize,
        data_step: DataStep,
        uninstall_prompt: bool,
        /// Name of the installed app this install would overwrite.
        clash_prompt: Option<String>,
        detail_focus: DetailFocus,
        verified_tab: bool,
    },
    Settings {
        previous: Box<CatalogState>,
        nav: ui::settings::SettingsNav,
    },
}
enum CatalogSource {
    Live(Vec<AppEntry>),
    Failed,
}

const SELF_REPO_URL: &str = "https://github.com/josephinoo/vitaForge";
const SELF_UPDATE_ID: &str = "vitaforge_self_update";

#[derive(Debug, Clone, Default)]
pub struct AuthForm {
    pub is_register: bool,
    pub username: String,
    pub password: String,
    pub email: String,
}

#[derive(Debug, Clone)]
pub struct SelfUpdateInfo {
    pub tag: String,
    pub vpk_url: String,
}

/// Verifier modal draft: score kept as typed text so the field can be empty.
#[derive(Debug, Clone)]
pub struct VerifyDraft {
    pub score: String,
    pub note: String,
    pub installs: bool,
    pub works: bool,
    pub focus: usize,
}

/// Mirrors `App::pending_reboot` for the Home tile, which is drawn far from `App`.
pub static REBOOT_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct App {
    pub state: AppState,
    pub icons: IconCache,
    pub installed: crate::install::installed::InstalledIndex,
    pub lang: Language,
    pub install: Option<InstallJob>,
    pub self_update: Option<SelfUpdateInfo>,
    pub self_update_prompt: bool,
    pub needs_installed_rescan: bool,
    load_rx: Option<oneshot::Receiver<CatalogSource>>,
    theme_detail_rx: Option<oneshot::Receiver<(String, data::psvt::Detail)>>,
    themes_rx: Option<oneshot::Receiver<Option<Vec<AppEntry>>>>,
    themes_retry_at: std::time::Instant,
    /// Last search text sent to psvt.ovh.
    themes_searched: String,
    /// The next themes result replaces the list (sort changed) instead of extending it.
    themes_reorder: bool,
    themes_sort: data::psvt::Sort,
    load_started_at: std::time::Instant,
    /// The catalog is ready but Home waits for the first installed scan, so its counts appear complete.
    pub pending_catalog: Option<(CatalogState, std::time::Instant)>,
    self_update_rx: Option<oneshot::Receiver<SelfUpdateInfo>>,
    comments_rx: Option<oneshot::Receiver<(String, Vec<data::api::Comment>)>>,
    /// Top-level comment id the OSK text will be posted under; None = new top-level comment.
    comment_reply_to: Option<String>,
    verification: Option<(String, data::api::Verification)>,
    verification_rx: Option<oneshot::Receiver<(String, data::api::Verification)>>,
    pub verify_modal: Option<VerifyDraft>,
    pub verify_entry: Option<crate::input::TextTarget>,
    pub chat: Option<chat::ChatScreen>,
    /// Lives while logged in, so new messages are announced with the screen closed.
    pub chat_client: Option<crate::data::chat::Client>,
    social_rx: Option<oneshot::Receiver<(String, data::api::Social)>>,
    cache_stats_rx: Option<oneshot::Receiver<data::cache_manager::CacheStats>>,
    audio: crate::audio::AudioEngine,
    pub cache_stats: data::cache_manager::CacheStats,
    pub cache_notice: Option<String>,
    icons_need_clear: bool,
    pub purge_armed: bool,
    /// Set by the first ○ during a download; a second ○ within 3 s cancels it.
    pub cancel_armed_at: Option<std::time::Instant>,
    /// Scroll limit of the detail page as last drawn.
    detail_max_scroll: f32,
    detail_rating_at: f32,
    install_notifications: bool,
    psp_install_target: data::settings::PspInstallTarget,
    psp_storage: data::settings::PspStorage,
    pub roms_dirs: Vec<String>,
    /// Installs waiting for the running one, first in first out ("Update all" and ones added
    /// from a detail page share it). Saved to disk so a closed app can offer them again.
    install_queue: std::collections::VecDeque<AppEntry>,
    /// The queue was left from last time: it waits for ✕ in Downloads instead of starting alone.
    pub queue_held: bool,
    /// Install pressed while another runs: the app waiting for "queue it / next / cancel".
    pub queue_prompt: Option<AppEntry>,
    /// Settings: queue such installs straight away, no prompt.
    pub queue_without_asking: bool,
    /// A notification in the top-right corner: text, cover URL and when it was shown (see `theme::toast`).
    pub toast: Option<(String, Option<String>, std::time::Instant)>,
    /// Ids last written to disk, so the file is only rewritten when the queue changes.
    queue_saved: Vec<String>,
    /// An "Update all" batch is running: counts its results and reports them at the end.
    pub update_active: bool,
    /// Last look for PSP/PS1 PKGs the plugin finished (a few file reads: not every frame).
    bg_pkg_check: std::time::Instant,
    pub update_total: usize,
    update_done: usize,
    update_failed: usize,
    uninstall_rx: Option<oneshot::Receiver<(String, String, Result<(), String>)>>,
    pub report_notice: Option<String>,
    /// Focused item while the report picker is open: a category, then Cancel, then Submit.
    pub report_modal: Option<usize>,
    pub downloads_modal: bool,
    pub bg_plugin_prompt: Option<crate::data::settings::BackgroundDownloadMode>,
    /// When to offer the beta background plugin on Home: set once per launch, cleared when shown.
    bg_plugin_offer_at: Option<std::time::Instant>,
    pub downloads_cursor: usize,
    pub filter_picker: Option<FilterPicker>,
    /// The checked category.
    pub report_choice: usize,
    /// The IME is up for the report message.
    pub report_entry: bool,
    /// Name of the profile being renamed while the keyboard is open.
    pub profile_rename: Option<String>,
    pub last_input_at: std::time::Instant,
    pub auth_input_target: Option<crate::input::TextTarget>,
    pub auth_form: AuthForm,
    pub auth_busy: bool,
    pub auth_status_message: Option<(String, bool)>, // (message, is_error)
    auth_rx: Option<oneshot::Receiver<Result<crate::data::auth::AuthSession, String>>>,
    /// Game Verifier application status (`unavailable` when the lookup failed); `None` = not fetched yet.
    pub verifier_status: Option<String>,
    verifier_rx: Option<oneshot::Receiver<Result<String, String>>>,
    restart_at: Option<std::time::Instant>,
    /// config.txt, the plugin registry and the backups, as Settings › Plugins shows them.
    pub tai: Option<crate::install::tai::Snapshot>,
    /// Catalog ids of registry plugins with a newer catalog version.
    pub tai_outdated: Vec<String>,
    /// config.txt changed since boot: taiHEN only rereads it on a reboot.
    pub pending_reboot: bool,
    pub reboot_armed: bool,
    /// △ remove in the plugin list / ✕ restore in the backups: the first press arms.
    /// The taiHEN action waiting for its second press; another action (or row) starts over.
    pub tai_armed: Option<TaiArm>,
    pub tai_notice: Option<String>,
    pub tai_notice_error: bool,
    /// config.txt as it was when □ picked a line up; the reorder is saved on ✕.
    tai_move_base: Option<String>,
    refresh_due_at: std::time::Instant,
    updatable_cache: std::sync::Mutex<Option<((u64, usize), usize)>>,
    pub roms: RomsUiState,
}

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
    tiles: Vec<AppEntry>,
    pub genre_counts: Vec<(String, usize)>,
    pub region_counts: Vec<(String, usize)>,
    /// Games per console code, for the sidebar.
    totals: std::collections::HashMap<&'static str, usize>,
    totals_rx: Option<std::sync::mpsc::Receiver<(&'static str, usize)>>,
    pub selected: usize,
    pub scroll_to_selected: bool,
    pub sidebar_focus: bool,
    pub sidebar_cursor: usize,
    etag: Option<String>,
    catalog_rx: Option<oneshot::Receiver<Result<crate::roms::SnapshotFetch>>>,
}

impl RomsUiState {
    fn new() -> Self {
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

    fn filtered_indices(&self, search_query: &str) -> Vec<usize> {
        let needle = search_query.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.matches(&needle, self.genre_filter.as_deref(), self.region_filter.as_deref()))
            .map(|(i, _)| i)
            .collect()
    }

    /// Once per session, and again only for consoles that never answered.
    fn load_totals(&mut self) {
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

    fn load_catalog(&mut self) {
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

    fn poll(&mut self) {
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
const LOAD_WATCHDOG: std::time::Duration = std::time::Duration::from_secs(60);
pub struct InstallJob {
    pub app_id: String,
    pub app_id_title: String,
    pub title: String,
    pub progress: crate::install::Progress,
    rx: watch::Receiver<crate::install::Progress>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// What to offer again if the app closes mid-install; `None` for the store's own update
    /// and for PKGs the plugin already downloaded (those come back on their own).
    queued_entry: Option<AppEntry>,
}

impl App {
    pub fn new() -> Result<Self> {
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let result = match data::source::fetch_live().await {
                Ok(apps) if !apps.is_empty() => CatalogSource::Live(apps),
                Ok(_) => CatalogSource::Failed,
                Err(err) => {
                    crate::install::log_file(&format!("live catalog fetch failed: {err:#}"));
                    eprintln!("live catalog fetch failed: {err:#}");
                    CatalogSource::Failed
                }
            };
            let _ = tx.send(result);
        });

        tokio::spawn(async { data::api::renew_session(None).await });

        let (self_update_tx, self_update_rx) = oneshot::channel();
        tokio::spawn(async move {
            let Some(release) = crate::install::github::latest_release(SELF_REPO_URL).await else {
                return;
            };
            if crate::install::github::is_remote_newer(&release.tag, env!("CARGO_PKG_VERSION")) {
                let _ = self_update_tx.send(SelfUpdateInfo {
                    tag: release.tag,
                    vpk_url: release.vpk_url,
                });
            }
        });

        let settings = data::settings::load();
        ui::theme::set_theme(settings.theme);
        ui::theme::set_reduce_motion(settings.reduce_motion);
        crate::install::log_file(&format!("boot: applied theme {:?} from settings", settings.theme));
        // So catalog outdated scans compare semver against this build, not missing SFO APP_VER.
        crate::install::installed::stamp_running_self();
        crate::install::bg_jobs::write_strings(settings.language.unwrap_or_else(Language::detect));
        Ok(Self {
            state: AppState::Loading,
            icons: IconCache::new(),
            installed: crate::install::installed::InstalledIndex::new(),
            lang: settings.language.unwrap_or_else(Language::detect),
            install: None,
            self_update: None,
            self_update_prompt: false,
            needs_installed_rescan: true,
            load_rx: Some(rx),
            theme_detail_rx: None,
            themes_rx: None,
            themes_retry_at: std::time::Instant::now(),
            themes_searched: String::new(),
            themes_reorder: false,
            themes_sort: data::psvt::Sort::default(),
            load_started_at: std::time::Instant::now(),
            pending_catalog: None,
            self_update_rx: Some(self_update_rx),
            comments_rx: None,
            comment_reply_to: None,
            verification: None,
            verification_rx: None,
            verify_modal: None,
            verify_entry: None,
            chat: None,
            chat_client: None,
            social_rx: None,
            cache_stats_rx: None,
            audio: crate::audio::AudioEngine::new(settings.sound_effects),
            cache_stats: data::cache_manager::CacheStats::default(),
            cache_notice: None,
            purge_armed: false,
            cancel_armed_at: None,
            detail_max_scroll: 0.0,
            detail_rating_at: 0.0,
            icons_need_clear: false,
            install_notifications: settings.install_notifications,
            psp_install_target: settings.psp_install_target,
            psp_storage: settings.psp_storage,
            roms_dirs: data::settings::all_roms_dirs(&settings),
            install_queue: {
                let left = install_queue::load();
                if !left.is_empty() {
                    let lang = settings.language.unwrap_or_else(Language::detect);
                    crate::install::notify::send(&lang.tr_args("queue-left", &[("count", &left.len().to_string())]));
                }
                left.into()
            },
            queue_held: true,
            toast: None,
            queue_prompt: None,
            queue_without_asking: settings.queue_without_asking,
            queue_saved: Vec::new(),
            update_active: false,
            bg_pkg_check: std::time::Instant::now(),
            update_total: 0,
            update_done: 0,
            update_failed: 0,
            uninstall_rx: None,
            report_notice: None,
            report_modal: None,
            downloads_modal: false,
            bg_plugin_prompt: None,
            bg_plugin_offer_at: None,
            downloads_cursor: 0,
            filter_picker: None,
            report_choice: 0,
            report_entry: false,
            profile_rename: None,
            last_input_at: std::time::Instant::now(),
            auth_input_target: None,
            auth_form: AuthForm::default(),
            auth_busy: false,
            auth_status_message: None,
            auth_rx: None,
            verifier_status: None,
            verifier_rx: None,
            restart_at: None,
            tai: None,
            tai_outdated: Vec::new(),
            pending_reboot: false,
            reboot_armed: false,
            tai_armed: None,
            tai_notice: None,
            tai_notice_error: false,
            tai_move_base: None,
            refresh_due_at: std::time::Instant::now() + CATALOG_REFRESH_EVERY,
            updatable_cache: std::sync::Mutex::new(None),
            roms: RomsUiState::new(),
        })
    }
    fn spawn_catalog_fetch(&mut self) {
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let result = match data::source::fetch_live().await {
                Ok(apps) if !apps.is_empty() => CatalogSource::Live(apps),
                Ok(_) => CatalogSource::Failed,
                Err(err) => {
                    crate::install::log_file(&format!("live catalog fetch failed: {err:#}"));
                    eprintln!("live catalog fetch failed: {err:#}");
                    CatalogSource::Failed
                }
            };
            let _ = tx.send(result);
        });
        self.load_rx = Some(rx);
        self.load_started_at = std::time::Instant::now();
    }
    /// Scrolling toward the end of the Themes tab pulls the next psvt.ovh page.
    fn page_themes(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &mut self.themes_rx
            && let Ok(result) = rx.try_recv()
        {
            self.themes_rx = None;
            if result.is_none() {
                // Out of pages (or nothing loaded yet): don't ask again every frame.
                self.themes_retry_at = std::time::Instant::now() + std::time::Duration::from_secs(30);
            }
            let reorder = std::mem::take(&mut self.themes_reorder);
            if let (Some(themes), AppState::Catalog(catalog)) = (result, &mut self.state) {
                let fresh = if reorder {
                    // A new sort order: the whole theme list is replaced (catalog entries stay as they are).
                    let mut apps: Vec<AppEntry> = catalog.apps.iter().filter(|a| a.platform != data::Platform::Theme).cloned().collect();
                    apps.extend(themes.iter().cloned());
                    catalog.replace_apps(apps);
                    themes
                } else {
                    // A page or search results: append only what's new; no catalog-wide rescan.
                    catalog.append_themes(themes)
                };
                self.installed.add_themes(&fresh);
                self.icons.precache_background(precache_art_urls(&fresh));
                ctx.request_repaint();
            }
        }
        // The total arrives in the background; refresh the sidebar number when it does.
        if let AppState::Catalog(catalog) = &mut self.state
            // Home has no Theme row: a missing row must not count as 0, or this reruns the full catalog scan every frame.
            && catalog.group_category_counts.iter().find(|(c, _)| *c == data::Category::Theme).is_some_and(|&(_, n)| data::psvt::total() > n)
        {
            catalog.recompute_group_counts();
        }
        if self.themes_rx.is_some() || self.install_busy() {
            return;
        }
        let AppState::Catalog(catalog) = &self.state else { return };
        // Searching, sorting and paging only matter while browsing; on Library/Updates the content group
        // is still Themes from before, and loading pages there would rebuild those tabs' lists.
        if catalog.tab != StoreTab::Categories {
            return;
        }
        // The site orders the whole list; sorting only the loaded pages would rank 60 random themes.
        if catalog.content_type_group == ContentTypeGroup::Themes {
            let wanted = match catalog.sort_order {
                SortOrder::Downloads => data::psvt::Sort::Downloads,
                SortOrder::Rating => data::psvt::Sort::Popular,
                SortOrder::Name => data::psvt::Sort::Title,
                SortOrder::Recent | SortOrder::Size => data::psvt::Sort::Newest,
            };
            if wanted != self.themes_sort && data::psvt::set_sort(wanted) {
                self.themes_sort = wanted;
                self.themes_reorder = true;
                let (tx, rx) = oneshot::channel();
                tokio::spawn(async move {
                    let _ = tx.send(Some(data::psvt::fetch().await));
                });
                self.themes_rx = Some(rx);
                return;
            }
        }
        let query = catalog.search_query.trim().to_lowercase();
        if catalog.content_type_group == ContentTypeGroup::Themes && query != self.themes_searched {
            self.themes_searched = query.clone();
            if !query.is_empty() {
                // Search the whole site, not just the pages loaded so far.
                data::psvt::begin_search();
                let (tx, rx) = oneshot::channel();
                tokio::spawn(async move {
                    let _ = tx.send(data::psvt::search_merge(&query).await);
                });
                self.themes_rx = Some(rx);
                return;
            }
        }
        if std::time::Instant::now() < self.themes_retry_at {
            return;
        }
        if catalog.content_type_group == ContentTypeGroup::Themes
            && query.is_empty()
            && catalog.selected + data::psvt::LOAD_AHEAD >= catalog.filtered_indices.len()
        {
            let (tx, rx) = oneshot::channel();
            tokio::spawn(async move {
                let _ = tx.send(data::psvt::load_more().await);
            });
            self.themes_rx = Some(rx);
        }
    }
    fn refresh_cache_stats(&mut self) {
        let (tx, rx) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let stats = data::cache_manager::compute_cache_stats();
            let _ = tx.send(stats);
        });
        self.cache_stats_rx = Some(rx);
    }
    pub fn cancel_armed(&self) -> bool {
        self.cancel_armed_at.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(3))
    }
    /// What "update all" would install: homebrew and plugins with a newer
    /// version, no extra data to pick, never the store itself.
    pub fn can_mark_updated(&self, entry: &AppEntry) -> bool {
        self.installed.state(entry) == crate::install::installed::InstallState::Outdated
            && !matches!(entry.platform, crate::data::Platform::Plugin | crate::data::Platform::Theme)
            && !crate::install::is_self(entry)
    }
    pub fn is_updatable(&self, entry: &AppEntry) -> bool {
        self.installed.state(entry) == crate::install::installed::InstallState::Outdated
            && matches!(
                entry.platform,
                crate::data::Platform::Vita | crate::data::Platform::Plugin
            )
            && entry.data_url.is_none()
            && !entry.download_url.is_empty()
            && detail_actions::removable_or_plugin(entry)
    }
    pub fn updatable_count(&self, apps: &[AppEntry]) -> usize {
        let (_, outdated) = self.installed.counts();
        if outdated == 0 {
            return 0;
        }
        // generation moves on every scan publish, even when the totals stay equal
        let key = (self.installed.generation(), apps.len());
        let mut cache = self.updatable_cache.lock().unwrap();
        if let Some((cached_key, count)) = *cache
            && cached_key == key
        {
            return count;
        }
        let mut seen = std::collections::HashSet::new();
        let count = apps
            .iter()
            .filter(|entry| self.is_updatable(entry))
            .filter(|entry| seen.insert(crate::install::installed::index_key(entry)))
            .count();
        *cache = Some((key, count));
        count
    }
    fn tai_ok(&mut self, notice: String) {
        self.tai_notice = Some(notice);
        self.tai_notice_error = false;
    }
    fn tai_error(&mut self, notice: String) {
        self.tai_notice = Some(notice);
        self.tai_notice_error = true;
    }
    pub fn install_busy(&self) -> bool {
        self.install.as_ref().is_some_and(|job| !job.progress.is_finished())
    }
    /// Idle this long with an install running and the OLED saver takes over the screen.
    pub const DIM_AFTER: std::time::Duration = std::time::Duration::from_secs(60);
    pub fn is_dimmed(&self) -> bool {
        self.install_busy() && self.last_input_at.elapsed() >= Self::DIM_AFTER
    }
    pub fn tick(&mut self, ctx: &egui::Context) -> Result<()> {
        if self.restart_at.is_some_and(|at| std::time::Instant::now() >= at) {
            self.restart_at = None;
            if let Err(err) = crate::install::lifecycle::restart_self() {
                crate::install::log_file(&format!("restart after self-update failed: {err:#}"));
                crate::install::notify::send(self.lang.notify_restart_manual());
            }
        }
        if self.icons_need_clear {
            self.icons.clear_resident(ctx);
            self.icons_need_clear = false;
        }
        self.icons.publish_completed(ctx);
        self.roms.poll();
        self.sync_chat_client();
        if let Some((_, since)) = &self.pending_catalog
            && (!self.installed.is_scanning() || since.elapsed() >= PENDING_SCAN_LIMIT)
            && matches!(self.state, AppState::Loading)
        {
            let (catalog, _) = self.pending_catalog.take().expect("checked above");
            self.state = AppState::Catalog(catalog);
            // wait so bg_plugin::status() replaces its first no-I/O guess with the real state
            self.bg_plugin_offer_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
            ctx.request_repaint();
        }
        self.maybe_offer_bg_plugin(ctx);
        if self.needs_installed_rescan {
            let entries: &[AppEntry] = match &self.state {
                AppState::Catalog(catalog) => &catalog.apps,
                AppState::Detail { previous, .. } | AppState::Settings { previous, .. } => &previous.apps,
                AppState::Loading => &[],
            };
            if self.installed.force_refresh(ctx, entries) {
                self.needs_installed_rescan = false;
                let plugins = plugin_entries(entries);
                self.refresh_tai_with(&plugins);
                if let AppState::Catalog(catalog) = &mut self.state {
                    match catalog.tab {
                        StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                        StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                        _ => {}
                    }
                }
            }
        }
        if let Some(job) = &mut self.install {
            let previous = std::mem::replace(&mut job.progress, job.rx.borrow_and_update().clone());
            if previous != job.progress && job.progress == crate::install::Progress::Restarting {
                self.restart_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(1500));
            }
            if previous != job.progress && job.progress == crate::install::Progress::RebootRequired {
                crate::install::requirements::invalidate_all();
                self.pending_reboot = true;
                REBOOT_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
                self.needs_installed_rescan = true;
                if self.install_notifications {
                    crate::install::notify::install_finished(self.lang, &job.title);
                }
            }
            if previous != job.progress
                && matches!(
                    job.progress,
                    crate::install::Progress::Done | crate::install::Progress::DataQueued
                )
            {
                self.installed.mark_installed(&job.app_id_title);
                crate::install::requirements::invalidate_all();
                if job.progress == crate::install::Progress::Done {
                    let art = job.queued_entry.as_ref().and_then(tile_art_url).map(str::to_owned);
                    self.toast = Some((self.lang.tr_args("install-done-toast", &[("title", &job.title)]), art, std::time::Instant::now()));
                }
                if self.install_notifications {
                    if job.progress == crate::install::Progress::DataQueued {
                        crate::install::notify::install_data_queued(self.lang, &job.title);
                    } else {
                        crate::install::notify::install_finished(self.lang, &job.title);
                    }
                }
                let app_id = job.app_id.clone();
                tokio::spawn(async move {
                    if let Err(err) = data::api::notify_install(&app_id).await {
                        eprintln!("install counter notify failed: {err:#}");
                    }
                });
            } else if let crate::install::Progress::Failed(reason) = &job.progress
                && previous != job.progress
            {
                if self.install_notifications {
                    crate::install::notify::install_failed(self.lang, &job.title, reason);
                }
            }
        }
        self.advance_install_queue();
        self.save_install_queue();
        self.install_finished_bg_pkgs();
        if let Some(rx) = &mut self.uninstall_rx
            && let Ok((key, name, result)) = rx.try_recv()
        {
            self.uninstall_rx = None;
            match result {
                Ok(()) => {
                    if key.starts_with("PLUGIN-") {
                        self.pending_reboot = true;
                        REBOOT_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    self.installed.mark_removed(&key);
                    crate::install::requirements::invalidate_all();
                    self.needs_installed_rescan = true;
                    crate::install::notify::send(&self.lang.notify_uninstalled(&name));
                }
                Err(reason) => {
                    eprintln!("uninstall of {name} failed: {reason}");
                    crate::install::notify::send(&self.lang.notify_uninstall_failed(&name));
                }
            }
            ctx.request_repaint();
        }
        if let Some(rx) = &mut self.self_update_rx
            && let Ok(info) = rx.try_recv()
        {
            self.self_update_rx = None;
            if self.install_notifications {
                crate::install::notify::self_update_available(self.lang, &info.tag);
            }
            self.self_update = Some(info);
            self.self_update_prompt = true;
            self.audio.play(crate::audio::Sfx::ShowModal);
            ctx.request_repaint();
        }
        if let Some(rx) = &mut self.social_rx
            && let Ok((app_id, social)) = rx.try_recv()
        {
            self.social_rx = None;
            if let AppState::Detail { app, .. } = &mut self.state
                && app.id == app_id
            {
                app.rating = social.average_rating;
                app.ratings_count = social.ratings_count;
                app.likes_count = social.likes_count;
                app.user_liked = social.user_liked;
                app.user_rating = social.user_rating;
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.theme_detail_rx
            && let Ok((id, d)) = rx.try_recv()
        {
            self.theme_detail_rx = None;
            if let AppState::Detail { app, .. } = &mut self.state
                && app.id == id
            {
                if !d.version.is_empty() {
                    app.version = d.version;
                }
                if !d.author.is_empty() {
                    app.author = d.author;
                }
                if d.downloads > 0 {
                    app.downloads = d.downloads;
                }
                if d.size_bytes > 0 {
                    app.size_bytes = d.size_bytes;
                }
                if !d.tags.is_empty() {
                    app.description = d.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  ");
                }
                app.overview = [("Validation", d.validation), ("Added", d.added)]
                    .into_iter()
                    .filter(|(_, v)| !v.is_empty())
                    .map(|(k, v)| (k.to_owned(), v))
                    .collect();
                if app.overview.is_empty() {
                    // Marks the detail as answered, so the page stops showing placeholders.
                    app.overview.push(("Source".to_owned(), "psvt.ovh".to_owned()));
                }
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.auth_rx
            && let Ok(result) = rx.try_recv()
        {
            self.auth_rx = None;
            self.auth_busy = false;
            match result {
                Ok(session) => {
                    self.auth_status_message = Some((format!("Conectado como {}", session.username), false));
                    self.auth_form.password.clear();
                    self.audio.play(crate::audio::Sfx::Activation);
                }
                Err(err) => {
                    self.auth_status_message = Some((err, true));
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            ctx.request_repaint();
        }
        self.sync_account_rows();
        if self.verifier_status.is_none()
            && self.verifier_rx.is_none()
            && crate::data::auth::is_logged_in()
            && matches!(&self.state, AppState::Settings { .. })
        {
            let (tx, rx) = oneshot::channel();
            self.verifier_rx = Some(rx);
            tokio::spawn(async move {
                let status = crate::data::api::verifier_application_status().await;
                let _ = tx.send(Ok(status.unwrap_or_else(|_| "unavailable".to_owned())));
            });
        }
        if let Some(rx) = &mut self.verifier_rx
            && let Ok(result) = rx.try_recv()
        {
            self.verifier_rx = None;
            match result {
                Ok(status) => self.verifier_status = Some(status),
                Err(err) => self.auth_status_message = Some((err, true)),
            }
            ctx.request_repaint();
        }
        if let Some(rx) = &mut self.verification_rx
            && let Ok((app_id, v)) = rx.try_recv()
        {
            self.verification_rx = None;
            if matches!(&self.state, AppState::Detail { app, .. } if app.id == app_id) {
                self.verification = Some((app_id, v));
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.comments_rx
            && let Ok((app_id, fetched)) = rx.try_recv()
        {
            self.comments_rx = None;
            if let AppState::Detail { app, comments, comments_loaded, .. } = &mut self.state
                && app.id == app_id
            {
                app.comments_count = fetched.len() as u32;
                *comments = fetched;
                *comments_loaded = true;
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.cache_stats_rx
            && let Ok(stats) = rx.try_recv()
        {
            self.cache_stats_rx = None;
            self.cache_stats = stats;
            ctx.request_repaint();
        }
        self.page_themes(ctx);
        // The version probe is one small request; the snapshot is only downloaded when it changed.
        if self.load_rx.is_none()
            && matches!(self.state, AppState::Catalog(_))
            && !self.install_busy()
            && std::time::Instant::now() >= self.refresh_due_at
        {
            self.refresh_due_at = std::time::Instant::now() + CATALOG_REFRESH_EVERY;
            self.spawn_catalog_fetch();
        }
        let Some(rx) = &mut self.load_rx else { return Ok(()) };
        match rx.try_recv() {
            Ok(CatalogSource::Live(apps)) => {
                self.load_rx = None;
                if self.install_busy() {
                    self.refresh_due_at = std::time::Instant::now() + std::time::Duration::from_secs(30);
                } else {
                    match &mut self.state {
                        AppState::Loading => {
                            let catalog = CatalogState::new(apps);
                            self.icons.precache_background(precache_catalog_urls(&catalog));
                            self.hold_for_scan(ctx, catalog);
                        }
                        // A catalog refresh keeps the known install states: scans run on entry only.
                        AppState::Catalog(catalog) => {
                            catalog.replace_apps(apps);
                            if catalog.tab != StoreTab::Categories {
                                catalog.apply_install_filter(&self.installed, catalog.tab == StoreTab::Updates);
                            }
                            self.icons.precache_background(precache_catalog_urls(catalog));
                        }
                        AppState::Detail { previous, .. } | AppState::Settings { previous, .. } => {
                            previous.replace_apps(apps);
                            if previous.tab != StoreTab::Categories {
                                previous.apply_install_filter(&self.installed, previous.tab == StoreTab::Updates);
                            }
                        }
                    }
                    ctx.request_repaint();
                }
            }
            Ok(CatalogSource::Failed) => {
                self.load_rx = None;
                if matches!(self.state, AppState::Loading) && self.pending_catalog.is_none() && !self.install_busy() {
                    let apps = data::api::load_cached_catalog_sync().unwrap_or_default();
                    eprintln!("live catalog fetch failed; fallback to {} cached entries", apps.len());
                    if apps.is_empty() {
                        self.refresh_due_at = std::time::Instant::now() + CATALOG_RETRY_EMPTY_EVERY;
                    }
                    self.hold_for_scan(ctx, CatalogState::new(apps));
                } else if matches!(&self.state, AppState::Catalog(c) if c.apps.is_empty()) {
                    self.refresh_due_at = std::time::Instant::now() + CATALOG_RETRY_EMPTY_EVERY;
                }
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                if matches!(self.state, AppState::Loading)
                    && self.pending_catalog.is_none()
                    && self.load_started_at.elapsed() >= LOAD_WATCHDOG
                {
                    let apps = data::api::load_cached_catalog_sync().unwrap_or_default();
                    if !apps.is_empty() {
                        crate::install::log_file(&format!(
                            "catalog fetch passed {}s; showing {} cached entries while download continues",
                            LOAD_WATCHDOG.as_secs(),
                            apps.len(),
                        ));
                        self.hold_for_scan(ctx, CatalogState::new(apps));
                    }
                }
            }
            Err(oneshot::error::TryRecvError::Closed) => self.load_rx = None,
        }
        Ok(())
    }
    /// Starts the installed scan and keeps the splash up until it ends (see `pending_catalog`).
    fn maybe_offer_bg_plugin(&mut self, ctx: &egui::Context) {
        use crate::data::settings::BackgroundDownloadMode;
        use crate::install::bg_plugin::{self, PluginStatus};
        let Some(at) = self.bg_plugin_offer_at else { return };
        let on_home = matches!(&self.state, AppState::Catalog(c) if c.tab == StoreTab::Categories);
        let busy = self.self_update_prompt
            || self.verify_modal.is_some()
            || self.downloads_modal
            || self.filter_picker.is_some()
            || self.bg_plugin_prompt.is_some()
            || self.install_busy();
        if std::time::Instant::now() < at || !on_home || busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
            return;
        }
        self.bg_plugin_offer_at = None;
        let settings = crate::data::settings::load();
        let status = bg_plugin::status();
        // Only ask when the user turned background mode on and the plugin is missing/outdated; never offer it unasked (in-app is the default).
        let broken = settings.bg_download_mode != BackgroundDownloadMode::Off
            && matches!(status, PluginStatus::NotInstalled | PluginStatus::UpdateAvailable);
        let wanted = crate::data::settings::BG_DOWNLOADS_AVAILABLE && broken;
        if wanted {
            self.bg_plugin_prompt = Some(BackgroundDownloadMode::DownloadAndInstall);
            self.audio.play(crate::audio::Sfx::ShowModal);
            ctx.request_repaint();
        }
    }
    fn hold_for_scan(&mut self, ctx: &egui::Context, catalog: CatalogState) {
        self.installed.force_refresh(ctx, &catalog.apps);
        // This scan is the boot scan: don't run a second one once Home shows.
        self.needs_installed_rescan = false;
        let since = self.pending_catalog.take().map_or_else(std::time::Instant::now, |(_, at)| at);
        self.pending_catalog = Some((catalog, since));
        ctx.request_repaint();
    }
    fn sync_account_rows(&mut self) {
        let can_verify = matches!(self.verifier_status.as_deref(), Some("not_applied" | "rejected" | "unavailable"));
        let rows = ui::settings::account_rows(crate::data::auth::current().is_some(), self.auth_form.is_register, can_verify);
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.account = rows;
            nav.row = nav.row.min(nav.rows().len().saturating_sub(1));
        }
    }
    /// ✕ inside Settings: enter the rows, open a choice list, or run the row.
    fn settings_confirm(&mut self) -> Result<()> {
        use ui::settings::{Row, SubPage};
        use ui::theme::ThemeId;
        let AppState::Settings { nav, .. } = &mut self.state else { return Ok(()) };
        if let Some(sub) = nav.sub {
            let index = nav.sub_index;
            return match sub {
                SubPage::Language => self.handle_command(AppCommand::SetLanguage(Language::ALL[index])),
                SubPage::Theme => self.handle_command(AppCommand::SetTheme(ThemeId::ALL[index])),
                SubPage::Plugins => {
                    if nav.moving {
                        self.tai_save_move();
                    } else {
                        self.tai_toggle(index);
                    }
                    Ok(())
                }
                SubPage::Config => Ok(()),
                SubPage::Backups => {
                    self.tai_restore(index);
                    Ok(())
                }
                SubPage::Profiles => {
                    self.tai_profile_confirm(index);
                    Ok(())
                }
            };
        }
        if nav.rail {
            nav.rail = nav.rows().is_empty();
            return Ok(());
        }
        let command = match nav.current_row() {
            Some(Row::Language) => {
                nav.sub = Some(SubPage::Language);
                nav.sub_index = Language::ALL.iter().position(|&l| l == self.lang).unwrap_or(0);
                return Ok(());
            }
            Some(Row::Theme) => {
                let theme = ui::theme::active_theme();
                nav.theme_before = theme;
                nav.sub = Some(SubPage::Theme);
                nav.sub_index = ThemeId::ALL.iter().position(|&t| t == theme).unwrap_or(0);
                return Ok(());
            }
            Some(Row::RomsDir(index)) => {
                AppCommand::RequestAuthInput(crate::input::TextTarget::RomsDir(index))
            }
            Some(Row::PluginManager | Row::ConfigViewer | Row::ConfigBackups | Row::Profiles) => {
                let sub = match nav.current_row() {
                    Some(Row::PluginManager) => SubPage::Plugins,
                    Some(Row::ConfigViewer) => SubPage::Config,
                    Some(Row::Profiles) => SubPage::Profiles,
                    _ => SubPage::Backups,
                };
                nav.sub = Some(sub);
                nav.sub_index = 0;
                self.tai_armed = None;
                self.tai_notice = None;
                self.refresh_tai();
                return Ok(());
            }
            Some(Row::SafeMode) => {
                let on = !self.tai.as_ref().is_some_and(crate::install::tai::Snapshot::safe_mode);
                let store = crate::install::tai::store::Store::system();
                let result = crate::install::tai::set_safe_mode(&store, on);
                let notice = self.lang.tr(if on { "tai-safe-enabled" } else { "tai-safe-disabled" });
                self.tai_finish(result, notice);
                return Ok(());
            }
            Some(Row::MigrateConfig) => {
                if self.tai.as_ref().is_some_and(|t| t.both_exist) {
                    let result = crate::install::tai::store::Store::system().migrate_to_ur0();
                    let notice = self.lang.tr("tai-migrated");
                    self.tai_finish(result, notice);
                }
                return Ok(());
            }
            Some(Row::BgDownloadMode | Row::BgDownloadPlugin) if !crate::data::settings::BG_DOWNLOADS_AVAILABLE => {
                self.tai_ok(self.lang.tr("bg-downloads-in-development"));
                return Ok(());
            }
            Some(Row::BgDownloadMode) => {
                use crate::data::settings::BackgroundDownloadMode;
                use crate::install::bg_plugin::{self, PluginStatus};
                let next = crate::data::settings::load().bg_download_mode.cycle();
                if next != BackgroundDownloadMode::Off
                    && matches!(bg_plugin::status(), PluginStatus::NotInstalled | PluginStatus::UpdateAvailable)
                {
                    self.bg_plugin_prompt = Some(next);
                    self.audio.play(crate::audio::Sfx::ShowModal);
                } else {
                    crate::data::settings::set_bg_download_mode(next);
                }
                return Ok(());
            }
            Some(Row::BgDownloadPlugin) => {
                use crate::install::bg_plugin::{self, PluginStatus};
                match bg_plugin::status() {
                    PluginStatus::Active | PluginStatus::NeedsReboot => {
                        self.tai_ok("Already installed — use Plugin Manager to disable".to_owned());
                    }
                    PluginStatus::NotInstalled | PluginStatus::UpdateAvailable => {
                        self.bg_plugin_prompt = Some(crate::data::settings::load().bg_download_mode);
                        self.audio.play(crate::audio::Sfx::ShowModal);
                    }
                }
                return Ok(());
            }
            // The downloads modal already works with the pad; a second, touch-only copy here did not.
            Some(Row::BgDownloadsManager) => return self.handle_command(AppCommand::OpenDownloads),
            Some(Row::Reboot) => {
                // Destructive: the first press only arms it, the second one reboots.
                self.reboot_armed = !self.reboot_armed;
                if !self.reboot_armed
                    && let Err(err) = crate::install::lifecycle::reboot()
                {
                    let reason = format!("{err:#}");
                    self.tai_error(self.lang.tr_args("tai-reboot-failed", &[("reason", &reason)]));
                }
                return Ok(());
            }
            Some(Row::Notifications) => AppCommand::ToggleInstallNotifications,
            Some(Row::SoundEffects) => AppCommand::ToggleSoundEffects,
            Some(Row::ReduceMotion) => AppCommand::ToggleReduceMotion,
            Some(Row::QueueWithoutAsking) => AppCommand::ToggleQueueWithoutAsking,
            Some(Row::PspTarget) => AppCommand::TogglePspInstallTarget,
            Some(Row::PspStorage) => AppCommand::TogglePspStorage,
            Some(Row::ClearIcons) => AppCommand::ClearIconCache,
            Some(Row::ClearCatalog) => AppCommand::ClearCatalogCache,
            Some(Row::PurgeAll) => AppCommand::PurgeAllCache,
            Some(Row::AccountUsername) => AppCommand::RequestAuthInput(crate::input::TextTarget::AuthUsername),
            Some(Row::AccountPassword) => AppCommand::RequestAuthInput(crate::input::TextTarget::AuthPassword),
            Some(Row::AccountEmail) => AppCommand::RequestAuthInput(crate::input::TextTarget::AuthEmail),
            Some(Row::AccountSubmit) => AppCommand::AuthSubmit,
            Some(Row::AccountToggleMode) => AppCommand::AuthToggleMode,
            Some(Row::AccountLogout) => AppCommand::AuthLogout,
            Some(Row::AccountVerifier) => AppCommand::VerifierApply,
            Some(Row::AccountStatus) => return Ok(()),
            None => return Ok(()),
        };
        self.handle_command(command)
    }

    fn run_self_update(&mut self) -> Result<()> {
        self.self_update_prompt = false;
        let busy = self.install.as_ref().is_some_and(|job| !job.progress.is_finished());
        if let Some(info) = self.self_update.clone()
            && !busy
        {
            let mut entry = AppEntry {
                id: SELF_UPDATE_ID.to_owned(),
                titleid: "VITAFORGE".to_owned(),
                titleid_lower: String::new(),
                content_id: None,
                name: format!("VitaForge {}", info.tag),
                original_name: None,
                name_lower: String::new(),
                author: "josephinoo".to_owned(),
                author_lower: String::new(),
                description_lower: String::new(),
                description: format!("Self-update for VitaForge {}", info.tag),
                long_description: String::new(),
                requirements: String::new(),
                changelog: String::new(),
                release_page: Some("https://github.com/josephinoo/vitaForge/releases".to_owned()),
                category: Category::Utility,
                genres: Vec::new(),
                platform: crate::data::Platform::Vita,
                kind: String::new(),
                icon_url: None,
                cover_url: None,
                background_url: None,
                screenshot_urls: Vec::new(),
                download_url: info.vpk_url.clone(),
                source: None,
                version: info.tag.clone(),
                region: None,
                zrif: None,
                source_catalog: "vitadb".to_owned(),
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
                rating: 5.0,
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
            let app_id = entry.id.clone();
            let app_id_title = entry.titleid.clone();
            let title = entry.name.clone();
            let (rx, cancel) = crate::install::start(entry);
            let progress = rx.borrow().clone();
            self.install = Some(InstallJob {
                app_id,
                app_id_title,
                title: title.clone(),
                progress,
                rx,
                cancel,
                queued_entry: None,
            });
            self.audio.play(crate::audio::Sfx::Launch);
            if self.install_notifications {
                crate::install::notify::install_started(self.lang, &title);
            }
        }
        Ok(())
    }

    fn in_plugin_list(&self) -> bool {
        matches!(&self.state, AppState::Settings { nav, .. } if nav.sub == Some(ui::settings::SubPage::Plugins))
    }

    /// Rereads config.txt and the registry, and tells the install index which
    /// catalog plugins are installed or outdated.
    fn refresh_tai(&mut self) {
        let plugins = match &self.state {
            AppState::Catalog(catalog) => plugin_entries(&catalog.apps),
            AppState::Detail { previous, .. } | AppState::Settings { previous, .. } => plugin_entries(&previous.apps),
            AppState::Loading => Vec::new(),
        };
        self.refresh_tai_with(&plugins);
    }

    fn refresh_tai_with(&mut self, plugins: &[AppEntry]) {
        use crate::install::installed::InstallState;
        let snapshot = crate::install::tai::Snapshot::read(&crate::install::tai::store::Store::system(), plugins);
        self.tai_outdated = crate::install::tai::outdated(&snapshot.registry, plugins);
        self.installed.set_plugin_states(snapshot.registry.plugins.iter().map(|record| {
            let state = if self.tai_outdated.contains(&record.id) { InstallState::Outdated } else { InstallState::Installed };
            (record.id.clone(), state)
        }));
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.list_len = match nav.sub {
                Some(ui::settings::SubPage::Plugins) => snapshot.entries.len(),
                Some(ui::settings::SubPage::Config) => snapshot.config.line_count(),
                Some(ui::settings::SubPage::Backups) => snapshot.backups.len(),
                Some(ui::settings::SubPage::Profiles) => snapshot.profiles.len() + snapshot.importable.len() + 1,
                _ => 0,
            };
            nav.sub_index = nav.sub_index.min(nav.list_len.saturating_sub(1));
        }
        self.tai = Some(snapshot);
    }

    /// After a config.txt edit: remember a reboot is due and show what happened.
    fn tai_finish<T>(&mut self, result: Result<T>, notice: String) {
        match result {
            Ok(_) => {
                self.pending_reboot = true;
                REBOOT_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
                self.tai_ok(notice);
            }
            Err(err) => {
                let reason = format!("{err:#}");
                crate::install::log_file(&format!("config.txt edit failed: {reason}"));
                self.tai_error(self.lang.tr_args("tai-error", &[("reason", &reason)]));
            }
        }
        self.refresh_tai();
    }

    fn tai_entry(&self, index: usize) -> Option<crate::install::tai::config::EntryView> {
        self.tai.as_ref()?.entries.get(index).cloned()
    }

    fn tai_toggle(&mut self, index: usize) {
        self.tai_armed = None;
        let Some(entry) = self.tai_entry(index) else { return };
        let store = crate::install::tai::store::Store::system();
        let result = crate::install::tai::set_enabled(&store, entry.line, !entry.enabled);
        let mut notice = self.lang.tr("tai-saved");
        if entry.enabled {
            let catalog = match &self.state {
                AppState::Settings { previous, .. } => plugin_entries(&previous.apps),
                _ => Vec::new(),
            };
            let needed_by = self.tai.as_ref().zip(self.tai.as_ref().and_then(|t| t.registry.owner_of(&entry.path).map(|r| r.id.clone())))
                .map(|(t, id)| crate::install::tai::dependents_of(&id, &t.registry, &catalog))
                .unwrap_or_default();
            if !needed_by.is_empty() {
                notice = self.lang.tr_args("tai-needed-by", &[("names", &needed_by.join(", "))]);
            }
        }
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
    }

    fn tai_remove(&mut self) -> Result<()> {
        let AppState::Settings { nav, .. } = &self.state else { return Ok(()) };
        let Some(entry) = self.tai_entry(nav.sub_index) else { return Ok(()) };
        if entry.protected || nav.moving {
            return Ok(());
        }
        if !self.tai_arm(TaiArm::Remove) {
            return Ok(());
        }
        let store = crate::install::tai::store::Store::system();
        let result = crate::install::tai::remove(&store, entry.line);
        let notice = self.lang.tr("tai-saved");
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
        Ok(())
    }

    fn tai_start_move(&mut self) -> Result<()> {
        let AppState::Settings { nav, .. } = &self.state else { return Ok(()) };
        let index = nav.sub_index;
        let Some(tai) = &self.tai else { return Ok(()) };
        if tai.entries.get(index).is_none_or(|e| e.protected) {
            return Ok(());
        }
        self.tai_move_base = Some(tai.config.render());
        self.tai_armed = None;
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.moving = true;
        }
        self.audio.play(crate::audio::Sfx::Activation);
        Ok(())
    }

    /// Moves the picked-up line in the on-screen copy only; ✕ writes it.
    fn tai_move(&mut self, up: bool) {
        let (AppState::Settings { nav, .. }, Some(tai)) = (&mut self.state, &mut self.tai) else { return };
        let Some(entry) = tai.entries.get(nav.sub_index).cloned() else { return };
        let mut config = tai.config.clone();
        if let Ok(Some(line)) = config.move_entry(entry.line, up) {
            tai.set_config(config);
            if let Some(index) = tai.entries.iter().position(|e| e.line == line) {
                nav.sub_index = index;
            }
            self.audio.play(crate::audio::Sfx::Navigate);
        }
    }

    fn tai_save_move(&mut self) {
        let Some(base) = self.tai_move_base.take() else { return };
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.moving = false;
        }
        let Some(edited) = self.tai.as_ref().map(|t| t.config.clone()) else { return };
        if edited.render() == base {
            return;
        }
        let store = crate::install::tai::store::Store::system();
        let result = store.edit("reorder", |config| {
            // Another writer got there first: don't overwrite its change.
            if config.render() != base {
                anyhow::bail!("config.txt changed while reordering");
            }
            *config = edited;
            Ok(())
        });
        let notice = self.lang.tr("tai-saved");
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
    }

    /// ✕ on the Profiles page: row 0 saves the current setup, a profile row applies it on the second press.
    fn tai_profile_confirm(&mut self, index: usize) {
        use crate::install::tai::profile;
        let dir = std::path::Path::new(profile::PROFILE_DIR);
        if index == 0 {
            self.tai_armed = None;
            let Some(tai) = &self.tai else { return };
            let mut n = tai.profiles.len() + 1;
            while tai.profiles.iter().any(|p| p.name == format!("Profile {n}")) {
                n += 1;
            }
            let saved = profile::save(dir, &profile::capture(&format!("Profile {n}"), &tai.config));
            let notice = self.lang.tr("tai-profile-saved");
            match saved {
                Ok(()) => self.tai_ok(notice),
                Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
            }
            self.refresh_tai();
            self.audio.play(crate::audio::Sfx::Activation);
            return;
        }
        let saved = self.tai.as_ref().map_or(0, |t| t.profiles.len());
        if index > saved {
            self.tai_armed = None;
            let Some((path, _)) = self.tai.as_ref().and_then(|t| t.importable.get(index - saved - 1).cloned()) else { return };
            let result = profile::import(&path, dir);
            let notice = self.lang.tr("tai-profile-imported");
            match result {
                Ok(_) => self.tai_ok(notice),
                Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
            }
            self.refresh_tai();
            self.audio.play(crate::audio::Sfx::Activation);
            return;
        }
        let Some(profile) = self.tai.as_ref().and_then(|t| t.profiles.get(index - 1).cloned()) else { return };
        if !self.tai_arm(TaiArm::ProfileApply) {
            return;
        }
        let store = crate::install::tai::store::Store::system();
        let result = profile::apply(&store, &profile, |path| std::path::Path::new(path).exists());
        let notice = match &result {
            Ok(report) if !report.missing.is_empty() => {
                self.lang.tr_args("tai-profile-missing", &[("count", &report.missing.len().to_string())])
            }
            _ => self.lang.tr("tai-profile-applied"),
        };
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
    }

    /// △ on the Profiles page: deletes the focused profile on the second press.
    fn tai_profile_delete(&mut self) {
        let AppState::Settings { nav, .. } = &self.state else { return };
        let index = nav.sub_index;
        let Some(name) = index.checked_sub(1).and_then(|i| self.tai.as_ref()?.profiles.get(i)).map(|p| p.name.clone()) else { return };
        if !self.tai_arm(TaiArm::ProfileDelete) {
            return;
        }
        let result = crate::install::tai::profile::delete(std::path::Path::new(crate::install::tai::profile::PROFILE_DIR), &name);
        match result {
            Ok(()) => self.tai_ok(self.lang.tr("tai-profile-deleted")),
            Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
        }
        self.refresh_tai();
    }

    fn focused_profile_name(&self) -> Option<String> {
        let AppState::Settings { nav, .. } = &self.state else { return None };
        let index = nav.sub_index.checked_sub(1)?;
        self.tai.as_ref()?.profiles.get(index).map(|p| p.name.clone())
    }

    /// □ on a saved profile: opens the keyboard with its current name.
    fn tai_profile_start_rename(&mut self) {
        self.tai_armed = None;
        self.profile_rename = self.focused_profile_name();
    }

    fn tai_profile_rename(&mut self, old: &str, new: &str) {
        if new.trim().is_empty() || new.trim() == old {
            return;
        }
        let result = crate::install::tai::profile::rename(std::path::Path::new(crate::install::tai::profile::PROFILE_DIR), old, new);
        match result {
            Ok(()) => self.tai_ok(self.lang.tr("tai-profile-renamed")),
            Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
        }
        self.refresh_tai();
    }

    /// Select on a saved profile: copies it to the export folder.
    fn tai_profile_export(&mut self) {
        let Some(name) = self.focused_profile_name() else { return };
        let result = crate::install::tai::profile::export(
            std::path::Path::new(crate::install::tai::profile::PROFILE_DIR),
            &name,
            std::path::Path::new(crate::install::tai::profile::EXPORT_DIR),
        );
        match result {
            Ok(_) => self.tai_ok(self.lang.tr("tai-profile-exported")),
            Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
        }
        self.refresh_tai();
    }

    /// First press arms `action`; the same action again confirms (true). Any other action re-arms instead,
    /// so "apply" armed by ✕ can never be confirmed by △ (delete), nor the other way round.
    fn tai_arm(&mut self, action: TaiArm) -> bool {
        arm_twice(&mut self.tai_armed, action)
    }

    fn in_profiles(&self) -> bool {
        matches!(&self.state, AppState::Settings { nav, .. } if nav.sub == Some(ui::settings::SubPage::Profiles))
    }

    fn tai_restore(&mut self, index: usize) {
        let Some(backup) = self.tai.as_ref().and_then(|t| t.backups.get(index).cloned()) else { return };
        if !self.tai_arm(TaiArm::Restore) {
            return;
        }
        let result = crate::install::tai::store::Store::system().restore(&backup);
        let notice = self.lang.tr("tai-restored");
        self.tai_finish(result, notice);
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.sub_index = 0;
        }
        self.audio.play(crate::audio::Sfx::Activation);
    }

    fn settings_moving(&self) -> bool {
        matches!(&self.state, AppState::Settings { nav, .. } if nav.moving)
    }
    fn leave_settings(&mut self) {
        self.purge_armed = false;
        self.reboot_armed = false;
        self.tai_armed = None;
        if let AppState::Settings { previous, nav } = &mut self.state {
            close_settings_sub(nav);
            let previous = std::mem::replace(previous.as_mut(), CatalogState::empty());
            self.state = AppState::Catalog(previous);
            self.audio.play(crate::audio::Sfx::MenuFlyOut);
        }
    }

    /// Rows: 0 score field, 1 note field, 2 installs, 3 works, 4 cancel, 5 submit.
    fn handle_verify_modal(&mut self, command: AppCommand) {
        const ROWS: usize = 6;
        let Some(draft) = &mut self.verify_modal else { return };
        match command {
            AppCommand::SubmitVerifyText(text) => {
                match self.verify_entry.take() {
                    // Whole numbers 0-100 only: keep the digits, clamp.
                    Some(crate::input::TextTarget::VerifyScore) => {
                        let digits: String = text.chars().filter(char::is_ascii_digit).take(3).collect();
                        draft.score = digits.parse::<u16>().map_or(String::new(), |n| n.min(100).to_string());
                    }
                    Some(crate::input::TextTarget::VerifyNote) => draft.note = text.trim().chars().take(500).collect(),
                    _ => {}
                }
            }
            AppCommand::CloseVerifyEntry => self.verify_entry = None,
            _ if self.verify_entry.is_some() => {}
            AppCommand::Input(InputCommand::MoveDown) => draft.focus = (draft.focus + 1) % ROWS,
            AppCommand::Input(InputCommand::MoveUp) => draft.focus = (draft.focus + ROWS - 1) % ROWS,
            AppCommand::Input(InputCommand::MoveLeft | InputCommand::MoveRight) if draft.focus >= 4 => {
                draft.focus = if draft.focus == 4 { 5 } else { 4 };
            }
            AppCommand::Input(InputCommand::Back) => {
                self.verify_modal = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::Input(InputCommand::Confirm) => {
                let row = draft.focus;
                self.verify_activate(row);
            }
            AppCommand::VerifyActivate(row) if row < ROWS => {
                draft.focus = row;
                self.verify_activate(row);
            }
            _ => {}
        }
    }

    fn verify_activate(&mut self, row: usize) {
        let Some(draft) = &mut self.verify_modal else { return };
        match row {
            0 => self.verify_entry = Some(crate::input::TextTarget::VerifyScore),
            1 => self.verify_entry = Some(crate::input::TextTarget::VerifyNote),
            2 => draft.installs = !draft.installs,
            3 => draft.works = !draft.works,
            4 => {
                self.verify_modal = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            _ => {
                // A score is required; an empty field just keeps the modal open.
                if let Ok(score) = draft.score.parse::<i16>() {
                    let command = AppCommand::SubmitVerification {
                        score,
                        installs_ok: draft.installs,
                        works_ok: draft.works,
                        note: draft.note.clone(),
                    };
                    self.verify_modal = None;
                    let _ = self.handle_command(command);
                }
            }
        }
    }

    /// `(options, current)` for a picker target.
    pub(crate) fn picker_options(&self, target: PickerTarget) -> (&[(String, usize)], Option<&str>) {
        match target {
            PickerTarget::RomGenre => (&self.roms.genre_counts, self.roms.genre_filter.as_deref()),
            PickerTarget::RomRegion => (&self.roms.region_counts, self.roms.region_filter.as_deref()),
            PickerTarget::GameGenre => match &self.state {
                AppState::Catalog(catalog) => (&catalog.genre_counts, catalog.genre_filter.as_deref()),
                _ => (&[], None),
            },
        }
    }

    fn open_filter_picker(&mut self, target: PickerTarget) {
        let (options, current) = self.picker_options(target);
        if options.is_empty() {
            return;
        }
        let cursor = current.and_then(|c| options.iter().position(|(o, _)| o == c)).map_or(0, |i| i + 1);
        self.filter_picker = Some(FilterPicker { target, cursor });
        self.audio.play(crate::audio::Sfx::ShowModal);
    }

    fn handle_filter_picker(&mut self, picker: FilterPicker, command: AppCommand) -> Result<()> {
        let len = self.picker_options(picker.target).0.len() + 1;
        let picked = match command {
            AppCommand::Input(InputCommand::Confirm) => picker.cursor,
            AppCommand::PickFilter(row) => row,
            AppCommand::Input(InputCommand::Back)
            | AppCommand::CloseFilterPicker
            | AppCommand::CycleCategoryFilter => {
                self.filter_picker = None;
                self.audio.play(crate::audio::Sfx::HideModal);
                return Ok(());
            }
            AppCommand::Input(input) => {
                let cursor = picker_step(picker.cursor.min(len - 1), len, input);
                if cursor != picker.cursor {
                    self.filter_picker = Some(FilterPicker { cursor, ..picker });
                    self.audio.play(crate::audio::Sfx::Navigate);
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        let choice = picked
            .checked_sub(1)
            .and_then(|i| self.picker_options(picker.target).0.get(i))
            .map(|(option, _)| option.clone());
        self.filter_picker = None;
        self.handle_command(match picker.target {
            PickerTarget::RomGenre => AppCommand::RomsSetGenre(choice),
            PickerTarget::RomRegion => AppCommand::RomsSetRegion(choice),
            PickerTarget::GameGenre => AppCommand::SetGenreFilter(choice),
        })
    }

    /// Focus runs over the categories (two columns), then Cancel, then Submit.
    fn handle_report_modal(&mut self, focus: usize, command: AppCommand) {
        let count = data::api::REPORT_CATEGORIES.len();
        let (cancel, submit) = (count, count + 1);
        let half = count.div_ceil(2);
        match command {
            AppCommand::SubmitReport(text) => {
                self.send_report(text);
                self.report_entry = false;
                self.report_modal = None;
            }
            AppCommand::CloseReportEntry => self.report_entry = false,
            _ if self.report_entry => {}
            AppCommand::Input(InputCommand::Confirm) => {
                if focus < count {
                    self.report_choice = focus;
                } else if focus == cancel {
                    self.report_modal = None;
                } else {
                    self.report_entry = true;
                }
            }
            AppCommand::ReportPick(index) if index < count => {
                self.report_choice = index;
                self.report_modal = Some(index);
            }
            AppCommand::ReportSubmit => self.report_entry = true,
            AppCommand::Input(InputCommand::MoveLeft | InputCommand::MoveRight) => {
                self.report_modal = Some(match focus {
                    f if f == cancel => submit,
                    f if f == submit => cancel,
                    f if f < half => (f + half).min(count - 1),
                    f => f - half,
                });
            }
            AppCommand::Input(InputCommand::MoveDown) => {
                self.report_modal = Some(match focus {
                    f if f >= cancel => 0,
                    f if (f + 1) % half == 0 || f + 1 == count => submit,
                    f => f + 1,
                });
            }
            AppCommand::Input(InputCommand::MoveUp) => {
                self.report_modal = Some(match focus {
                    f if f == cancel => half - 1,
                    f if f == submit => count - 1,
                    f if f % half == 0 => submit,
                    f => f - 1,
                });
            }
            AppCommand::Input(InputCommand::Back) | AppCommand::CloseReport => {
                self.report_modal = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            _ => {}
        }
    }

    fn send_report(&mut self, text: String) {
        let AppState::Detail { app, .. } = &self.state else { return };
        let (code, label) = data::api::REPORT_CATEGORIES[self.report_choice];
        let text: String = text.trim().chars().take(1900).collect();
        let message = if text.is_empty() { format!("{label} (reported from VitaForge)") } else { text };
        let (app_id, version, title_id) = (app.id.parse::<i64>().ok(), app.version.clone(), app.titleid.clone());
        let lang = self.lang;
        self.audio.play(crate::audio::Sfx::Activation);
        tokio::spawn(async move {
            let key = match data::api::post_report(code, &message, app_id, &version, &title_id).await {
                Ok(true) => "bugreport-sent",
                Ok(false) => "bugreport-rate-limited",
                Err(err) => {
                    crate::install::log_file(&format!("report failed: {err:#}"));
                    "bugreport-failed"
                }
            };
            crate::install::notify::send(&lang.tr(key));
        });
    }

    /// One chat worker per logged-in user; logging out drops it.
    fn sync_chat_client(&mut self) {
        let user = data::auth::username();
        if self.chat_client.as_ref().map(|c| c.username.as_str()) != user.as_deref() {
            self.chat = None;
            self.chat_client = user
                .map(|user| crate::data::chat::Client::start(user, self.lang, self.install_notifications));
        }
    }

    pub fn handle_command(&mut self, command: AppCommand) -> Result<()> {
        self.sync_account_rows();
        if self.self_update_prompt {
            match command {
                AppCommand::Input(InputCommand::Confirm) | AppCommand::SelfUpdate => {
                    self.self_update_prompt = false;
                    return self.run_self_update();
                }
                AppCommand::Input(InputCommand::Back) | AppCommand::DismissSelfUpdate => {
                    self.self_update_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                    return Ok(());
                }
                _ => return Ok(()),
            }
        }
        if let (Some(screen), Some(client)) = (&mut self.chat, &self.chat_client) {
            if !screen.handle(command, client) {
                client.send(crate::data::chat::Command::Visible(false));
                self.chat = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            return Ok(());
        }
        if self.verify_modal.is_some() {
            self.handle_verify_modal(command);
            return Ok(());
        }
        if let Some(target_mode) = self.bg_plugin_prompt {
            match command {
                AppCommand::Input(InputCommand::Confirm) => {
                    self.bg_plugin_prompt = None;
                    self.audio.play(crate::audio::Sfx::HideModal);
                    use crate::install::bg_plugin::PluginStatus;
                    if matches!(crate::install::bg_plugin::status(), PluginStatus::Active | PluginStatus::NeedsReboot) {
                        // already the bundled build: only switch the mode, no reinstall or reboot
                        crate::data::settings::set_bg_download_mode(target_mode);
                        self.tai_ok(self.lang.tr("bgp-enabled"));
                        return Ok(());
                    }
                    let result = crate::install::bg_plugin::install_or_update();
                    crate::install::bg_plugin::invalidate();
                    if result.is_ok() {
                        crate::data::settings::set_bg_download_mode(target_mode);
                        self.tai_finish(Ok(()), "Background plugin installed — rebooting...".to_owned());
                        if let Err(err) = crate::install::lifecycle::reboot() {
                            let reason = format!("{err:#}");
                            self.tai_error(self.lang.tr_args("tai-reboot-failed", &[("reason", &reason)]));
                        }
                    } else {
                        self.tai_finish(result, String::new());
                    }
                }
                AppCommand::Input(InputCommand::Back) => {
                    self.bg_plugin_prompt = None;
                    self.audio.play(crate::audio::Sfx::HideModal);
                    crate::data::settings::note_bg_offer_declined();
                }
                _ => {}
            }
            return Ok(());
        }
        if let Some(entry) = self.queue_prompt.take() {
            match command {
                AppCommand::Input(InputCommand::Confirm) => self.start_install(entry),
                // △, not □: □ always cancels or removes, so it must never be the one that queues
                AppCommand::CycleCategoryFilter => {
                    let before = self.install_queue.len();
                    self.start_install(entry);
                    // queued: move it from the back to the front ("install next")
                    if self.install_queue.len() > before
                        && let Some(next) = self.install_queue.pop_back()
                    {
                        self.install_queue.push_front(next);
                    }
                }
                AppCommand::Input(InputCommand::Back) => self.audio.play(crate::audio::Sfx::HideModal),
                _ => self.queue_prompt = Some(entry),
            }
            return Ok(());
        }
        if self.downloads_modal {
            // Rows move between sections and drop out on their own: keep the cursor on a real row.
            let rows = self.download_rows();
            let last = rows.len().saturating_sub(1);
            self.downloads_cursor = self.downloads_cursor.min(last);
            let row = rows.get(self.downloads_cursor);
            match command {
                AppCommand::CloseDownloads
                | AppCommand::Input(InputCommand::Back) => {
                    self.downloads_modal = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
                AppCommand::Input(InputCommand::MoveUp) => {
                    self.downloads_cursor = self.downloads_cursor.saturating_sub(1);
                    self.cancel_armed_at = None;
                    self.audio.play(crate::audio::Sfx::Navigate);
                }
                AppCommand::Input(InputCommand::MoveDown) => {
                    self.downloads_cursor = (self.downloads_cursor + 1).min(last);
                    self.cancel_armed_at = None;
                    self.audio.play(crate::audio::Sfx::Navigate);
                }
                AppCommand::DownloadsFocus(i) => {
                    self.downloads_cursor = i.min(last);
                    self.cancel_armed_at = None;
                }
                AppCommand::Input(InputCommand::Confirm) | AppCommand::DownloadsAct(false) => {
                    use crate::app::ui::downloads::{self, Primary};
                    match row.map_or(Primary::Nothing, downloads::primary) {
                        Primary::Toggle => {
                            if let Some(row) = row {
                                downloads::act(row, false);
                            }
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                        Primary::ViewApp => {
                            let entry = match row.and_then(|r| r.app_job) {
                                Some(downloads::AppJob::Running) => self.install.as_ref().and_then(|job| job.queued_entry.clone()),
                                Some(downloads::AppJob::Queued(i)) => self.install_queue.get(i).cloned(),
                                None => None,
                            };
                            if let Some(entry) = entry {
                                self.downloads_modal = false;
                                // open_entry starts from the catalog: leave the page or Settings first
                                if matches!(self.state, AppState::Detail { .. }) {
                                    self.back_to_catalog();
                                } else if matches!(self.state, AppState::Settings { .. }) {
                                    self.leave_settings();
                                }
                                if matches!(self.state, AppState::Catalog(_)) {
                                    self.open_entry(entry, None);
                                    self.audio.play(crate::audio::Sfx::Activation);
                                }
                            }
                        }
                        Primary::ResumeQueue => {
                            self.queue_held = false;
                            self.advance_install_queue();
                            self.audio.play(crate::audio::Sfx::Activation);
                        }
                        Primary::Launch(tid) => match crate::install::lifecycle::launch(&tid) {
                            Ok(()) => std::process::exit(0),
                            Err(err) => {
                                eprintln!("launch failed: {err:#}");
                                crate::install::notify::send(&self.lang.notify_open_failed(&tid));
                            }
                        },
                        Primary::Retry(id) => {
                            self.audio.play(crate::audio::Sfx::Activation);
                            let failed = self.lang.tr("dl-retry-failed");
                            tokio::spawn(async move {
                                if let Err(err) = crate::install::retry_native_job(id).await {
                                    crate::install::log_file(&format!("bg retry failed: {err:#}"));
                                    crate::install::notify::send(&failed);
                                }
                                downloads::refresh();
                            });
                        }
                        Primary::Nothing => {}
                    }
                }
                AppCommand::FlipSortDirection | AppCommand::DownloadsAct(true) => {
                    use crate::app::ui::downloads::{self, AppJob};
                    let Some(row) = row else { return Ok(()) };
                    // □ cancels a running row (on the second press) and removes a finished/failed or queued one
                    if row.active || row.app_job == Some(AppJob::Running) {
                        if !self.cancel_armed() {
                            self.cancel_armed_at = Some(std::time::Instant::now());
                            return Ok(());
                        }
                        self.cancel_armed_at = None;
                        if row.app_job.is_some() {
                            return self.handle_command(AppCommand::CancelInstall);
                        }
                        downloads::act(row, true);
                    } else if let Some(AppJob::Queued(i)) = row.app_job {
                        self.install_queue.remove(i);
                        if self.update_active {
                            self.update_total = self.update_total.saturating_sub(1);
                        }
                        self.save_install_queue();
                        self.downloads_cursor = self.downloads_cursor.min(last.saturating_sub(1));
                    } else {
                        downloads::remove(row);
                        self.downloads_cursor = self.downloads_cursor.min(last.saturating_sub(1));
                    }
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
                AppCommand::CycleCategoryFilter | AppCommand::DownloadsClear => {
                    crate::app::ui::downloads::clear_finished();
                    self.downloads_cursor = 0;
                }
                _ => {}
            }
            return Ok(());
        }
        if let Some(selected) = self.report_modal {
            self.handle_report_modal(selected, command);
            return Ok(());
        }
        if let Some(picker) = self.filter_picker {
            return self.handle_filter_picker(picker, command);
        }
        match command {
            AppCommand::PickFilter(_) | AppCommand::CloseFilterPicker => {}
            // Only meaningful while the downloads modal is open, which handles them above.
            AppCommand::DownloadsFocus(_) | AppCommand::DownloadsAct(_) | AppCommand::DownloadsClear => {}
            AppCommand::CloseChat
            | AppCommand::ChatActivate(_)
            | AppCommand::SubmitChatText(_)
            | AppCommand::CloseChatEntry => {}
            // Select keeps exporting on the profiles page.
            AppCommand::OpenChat if self.in_profiles() => self.tai_profile_export(),
            // Select still reports from the detail screen.
            AppCommand::OpenChat if matches!(self.state, AppState::Detail { .. }) => {
                return self.handle_command(AppCommand::RequestReport);
            }
            // Logged out: chat needs an account, so show where to sign in (Account is section 0).
            AppCommand::OpenChat if data::auth::username().is_none() => {
                if matches!(self.state, AppState::Settings { .. }) {
                    return self.handle_command(AppCommand::SettingsSection(0));
                }
                return self.handle_command(AppCommand::OpenSettings);
            }
            AppCommand::OpenChat => {
                self.sync_chat_client();
                if let Some(client) = &self.chat_client {
                    client.send(crate::data::chat::Command::Visible(true));
                    self.chat = Some(Default::default());
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::RomsRetry => self.roms.load_catalog(),
            AppCommand::Input(InputCommand::Back) => {
                if self.self_update_prompt {
                    return self.handle_command(AppCommand::DismissSelfUpdate);
                }
                if matches!(self.state, AppState::Settings { .. }) {
                    return self.handle_command(AppCommand::CloseSettings);
                }
                if let AppState::Detail { lightbox: Some(_), .. } = &self.state {
                    return self.handle_command(AppCommand::CloseScreenshot);
                }
                // ○ steps back one screen of the data prompt before closing it
                if let AppState::Detail { data_prompt: true, data_step, app, .. } = &mut self.state
                    && *data_step != DataStep::Choice
                {
                    *data_step = if *data_step == DataStep::Method && !app.game_data_languages.is_empty() {
                        DataStep::Language
                    } else {
                        DataStep::Choice
                    };
                    self.audio.play(crate::audio::Sfx::Navigate);
                    return Ok(());
                }
                if matches!(self.state, AppState::Detail { data_prompt: true, .. }) {
                    return self.handle_command(AppCommand::CancelDataPrompt);
                }
                if matches!(self.state, AppState::Detail { uninstall_prompt: true, .. }) {
                    return self.handle_command(AppCommand::CancelUninstall);
                }
                if matches!(self.state, AppState::Detail { clash_prompt: Some(_), .. }) {
                    return self.handle_command(AppCommand::CancelClash);
                }
                if let AppState::Detail { detail_focus, .. } = &mut self.state {
                    if *detail_focus != DetailFocus::Primary {
                        *detail_focus = DetailFocus::Primary;
                        self.audio.play(crate::audio::Sfx::Navigate);
                        return Ok(());
                    }
                }
                if let AppState::Catalog(catalog) = &mut self.state {
                    if catalog.tab == StoreTab::Roms && self.roms.sidebar_focus {
                        if !self.roms.filtered_indices(&catalog.search_query).is_empty() {
                            self.roms.sidebar_focus = false;
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                        return Ok(());
                    }
                    if matches!(catalog.focus_pane, FocusPane::HomeLead(_)) {
                        catalog.focus_pane = FocusPane::Grid;
                        catalog.selection_active = !catalog.filtered_indices.is_empty();
                        self.audio.play(crate::audio::Sfx::Navigate);
                        return Ok(());
                    }
                    if catalog.focus_pane == FocusPane::Sidebar {
                        if catalog.leave_sidebar() {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                        return Ok(());
                    }
                    if catalog.tab == StoreTab::Categories
                        && (catalog.category_filter.is_some()
                            || catalog.genre_filter.is_some()
                            || catalog.favorites_filter
                            || !catalog.search_query.is_empty()
                            || catalog.search_requested)
                    {
                        catalog.category_filter = None;
                        catalog.genre_filter = None;
                        catalog.favorites_filter = false;
                        catalog.search_query.clear();
                        catalog.search_requested = false;
                        catalog.refresh_filter();
                        catalog.sync_sidebar_cursor();
                        return Ok(());
                    }
                    if catalog.tab == StoreTab::Categories {
                        return Ok(());
                    }
                    // Library and Updates are reached from Home, so ○ leads back there.
                    if matches!(catalog.tab, StoreTab::Library | StoreTab::Updates)
                        && catalog.search_query.is_empty()
                        && !catalog.search_requested
                    {
                        return self.handle_command(AppCommand::SetContentTypeGroup(ContentTypeGroup::Home));
                    }
                }
                self.back_to_catalog();
            }
            AppCommand::SetSearchQuery(query) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.search_query = query;
                    if catalog.tab == StoreTab::Library {
                        catalog.apply_install_filter(&self.installed, false);
                    } else if catalog.tab == StoreTab::Updates {
                        catalog.apply_install_filter(&self.installed, true);
                    } else {
                        catalog.refresh_filter();
                    }
                }
            }
            AppCommand::RequestSearch if self.in_profiles() => self.tai_profile_export(),
            AppCommand::RequestSearch => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.search_requested = true;
                    self.audio.play(crate::audio::Sfx::Typing);
                } else if matches!(self.state, AppState::Detail { .. }) {
                    // Select has no other job on the detail screen.
                    return self.handle_command(AppCommand::RequestReport);
                }
            }
            // Only meaningful while the picker is open; `handle_report_modal` takes those.
            AppCommand::ReportPick(_)
            | AppCommand::CloseReport
            | AppCommand::ReportSubmit
            | AppCommand::CloseReportEntry
            | AppCommand::SubmitReport(_) => {}
            AppCommand::CloseProfileEntry => self.profile_rename = None,
            AppCommand::SubmitProfileName(name) => {
                if let Some(old) = self.profile_rename.take() {
                    self.tai_profile_rename(&old, &name);
                }
            }
            AppCommand::FlipSortDirection if self.in_profiles() => self.tai_profile_start_rename(),
            AppCommand::RequestReport => {
                if matches!(self.state, AppState::Detail { lightbox: None, .. }) {
                    self.report_modal = Some(0);
                    self.report_choice = 0;
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::CloseSearch => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.search_requested = false;
                }
            }
            AppCommand::SetCategoryFilter(category) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.category_filter = category;
                    catalog.favorites_filter = false;
                    if catalog.tab == StoreTab::Categories {
                        catalog.refresh_filter();
                    }
                    catalog.sync_sidebar_cursor();
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetContentTypeGroup(group) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.tab = StoreTab::Categories;
                    catalog.favorites_filter = false;
                    catalog.set_content_type_group(group);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetFavoritesFilter(on) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.tab = StoreTab::Categories;
                    catalog.set_favorites_filter(on);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::CycleCategoryFilter if self.in_plugin_list() => return self.tai_remove(),
            AppCommand::CycleCategoryFilter if self.in_profiles() => {
                self.tai_profile_delete();
                return Ok(());
            }
            // already carrying one: a second □ would re-base the move and lose it on save
            AppCommand::FlipSortDirection if self.in_plugin_list() && !self.settings_moving() => return self.tai_start_move(),
            AppCommand::FlipSortDirection if self.in_plugin_list() => {}
            AppCommand::CycleCategoryFilter if matches!(&self.state, AppState::Catalog(c) if c.tab == StoreTab::Roms) => {
                self.open_filter_picker(PickerTarget::RomGenre);
            }
            AppCommand::FlipSortDirection if matches!(&self.state, AppState::Catalog(c) if c.tab == StoreTab::Roms) => {
                self.open_filter_picker(PickerTarget::RomRegion);
            }
            // Home has no filters or sorting: Square opens Search so it's reachable without touch.
            AppCommand::FlipSortDirection
                if matches!(&self.state, AppState::Catalog(c) if c.is_home()) =>
            {
                return self.handle_command(AppCommand::RequestSearch);
            }
            AppCommand::CycleCategoryFilter
                if matches!(&self.state, AppState::Catalog(c) if c.is_home()) => {}
            AppCommand::CycleCategoryFilter => {
                if matches!(self.state, AppState::Detail { .. }) {
                    return self.handle_command(AppCommand::SecondaryAction);
                }
                if matches!(&self.state, AppState::Catalog(catalog) if catalog.tab == StoreTab::Updates) {
                    return self.handle_command(AppCommand::UpdateAll);
                }
                // Games: the sidebar already walks categories, so △ opens the genre list.
                if let AppState::Catalog(catalog) = &self.state
                    && catalog.tab == StoreTab::Categories
                    && catalog.content_type_group == ContentTypeGroup::Games
                    && !catalog.genre_counts.is_empty()
                {
                    self.open_filter_picker(PickerTarget::GameGenre);
                    return Ok(());
                }
                if let AppState::Catalog(catalog) = &mut self.state {
                    if catalog.tab != StoreTab::Categories {
                        catalog.tab = StoreTab::Categories;
                    }
                    catalog.cycle_category_filter();
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetGenreFilter(genre) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.genre_filter = genre;
                    if catalog.tab == StoreTab::Categories {
                        catalog.refresh_filter();
                    }
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetSortOrder(sort) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.set_sort(sort);
                    match catalog.tab {
                        StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                        StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                        StoreTab::Categories => catalog.sync_sidebar_cursor(),
                        StoreTab::Roms => {}
                    }
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::FlipSortDirection if matches!(self.state, AppState::Detail { .. }) => {
                // □ cancels this page's own running install (on the second press); ○ just leaves it running.
                if let AppState::Detail { app, .. } = &self.state
                    && let Some(job) = &self.install
                    && job.app_id == app.id
                    && job.progress.is_cancellable()
                {
                    if !job.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return self.handle_command(AppCommand::RequestCancelInstall);
                    }
                    return Ok(());
                }
                return self.handle_command(AppCommand::TertiaryAction);
            }
            AppCommand::SecondaryAction
                if matches!(self.state, AppState::Detail { data_prompt: true, .. }) =>
            {
                match &self.state {
                    AppState::Detail { data_step: DataStep::Choice, .. } => {
                        return self.handle_command(AppCommand::InstallAppOnly);
                    }
                    AppState::Detail { data_step: DataStep::Method, .. } => {
                        return self.handle_command(AppCommand::InstallCurrent);
                    }
                    _ => {}
                }
            }
            AppCommand::TertiaryAction if matches!(self.state, AppState::Detail { data_prompt: true, .. }) => {}
            // A prompt owns the buttons: △ must not reinstall or launch the app behind "Uninstall?".
            AppCommand::SecondaryAction | AppCommand::TertiaryAction
                if matches!(self.state, AppState::Detail { clash_prompt: Some(_), .. } | AppState::Detail { uninstall_prompt: true, .. }) => {}
            AppCommand::SecondaryAction => {
                if let AppState::Detail { app, lightbox: None, .. } = &self.state
                    && self.install.is_none()
                {
                    match detail_actions::secondary(app, self.installed.state(app)) {
                        Some(detail_actions::DetailAction::Open) => {
                            return self.handle_command(AppCommand::LaunchCurrent);
                        }
                        Some(detail_actions::DetailAction::Reinstall) => {
                            return self.handle_command(AppCommand::InstallCurrent);
                        }
                        _ => {}
                    }
                }
            }
            AppCommand::TertiaryAction => {
                if let AppState::Detail { app, lightbox: None, .. } = &self.state {
                    if let Some(job) = self.install.as_ref().filter(|job| job.app_id == app.id) {
                        if matches!(job.progress, crate::install::Progress::Failed(_))
                            && job.progress.is_finished()
                        {
                            return self.handle_command(AppCommand::ReportError);
                        }
                    } else if detail_actions::tertiary(app, self.installed.state(app)).is_some() {
                        return self.handle_command(AppCommand::UninstallCurrent);
                    }
                }
            }
            AppCommand::LaunchCurrent => {
                if let AppState::Detail { app, .. } = &self.state
                    && !self.install_busy()
                    && self.installed.state(app) != crate::install::installed::InstallState::Absent
                    && detail_actions::launchable(app)
                {
                    match crate::install::lifecycle::launch(&app.titleid) {
                        Ok(()) => std::process::exit(0),
                        Err(err) => {
                            eprintln!("launch failed: {err:#}");
                            crate::install::notify::send(&self.lang.notify_open_failed(&app.name));
                        }
                    }
                }
            }
            AppCommand::UninstallCurrent => {
                let busy = self.install_busy() || self.uninstall_rx.is_some();
                let installed = &self.installed;
                if let AppState::Detail { app, uninstall_prompt, lightbox: None, .. } = &mut self.state
                    && !busy
                    && detail_actions::tertiary(app, installed.state(app)).is_some()
                {
                    *uninstall_prompt = true;
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::CancelUninstall => {
                if let AppState::Detail { uninstall_prompt, .. } = &mut self.state
                    && *uninstall_prompt
                {
                    *uninstall_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::DismissSelfUpdate => {
                if self.self_update_prompt {
                    self.self_update_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::ConfirmUninstall => {
                if let AppState::Detail { app, uninstall_prompt, .. } = &mut self.state
                    && *uninstall_prompt
                {
                    *uninstall_prompt = false;
                    let key = crate::install::installed::index_key(app);
                    let titleid = app.titleid.clone();
                    let name = app.name.clone();
                    let (tx, rx) = oneshot::channel();
                    if app.platform == crate::data::Platform::Plugin {
                        let plugin = app.clone();
                        tokio::task::spawn_blocking(move || {
                            let store = crate::install::tai::store::Store::system();
                            let result = crate::install::tai::uninstall(&store, &plugin).map_err(|err| format!("{err:#}"));
                            let _ = tx.send((key, name, result));
                        });
                    } else if app.platform == crate::data::Platform::Theme {
                        let theme = app.clone();
                        tokio::task::spawn_blocking(move || {
                            let result = crate::install::theme::uninstall(&theme).map_err(|err| format!("{err:#}"));
                            let _ = tx.send((key, name, result));
                        });
                    } else {
                        let game = app.clone();
                        tokio::spawn(async move {
                            let result = crate::install::lifecycle::uninstall(&titleid)
                                .await
                                .map_err(|err| format!("{err:#}"));
                            if result.is_ok() {
                                let _ = tokio::task::spawn_blocking(move || crate::install::remove_game_data(&game)).await;
                            }
                            let _ = tx.send((key, name, result));
                        });
                    }
                    self.uninstall_rx = Some(rx);
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::ReportError => {
                if let (AppState::Detail { app, .. }, Some(job)) = (&self.state, &self.install)
                    && job.app_id == app.id
                    && let crate::install::Progress::Failed(reason) = &job.progress
                {
                    self.report_notice = Some(match crate::install::write_report(app, reason) {
                        Ok(path) => format!("Report saved to {path}"),
                        Err(err) => format!("Couldn't save the report: {err:#}"),
                    });
                }
            }
            AppCommand::InstallDependency { id, dir, file } => {
                if self.install_busy() {
                    return Ok(());
                }
                let found = match &self.state {
                    AppState::Detail { previous, .. } => {
                        previous.apps.iter().find(|candidate| candidate.id == id).cloned()
                    }
                    _ => None,
                };
                if let Some(mut entry) = found {
                    // The requirement says where the file must end up; a plugin
                    // that has no taiHEN entry of its own gets one there.
                    let dir = dir.trim_end_matches('/');
                    if entry.plugin_config_line.is_none()
                        && (dir.starts_with("ur0:tai") || dir.starts_with("ux0:tai"))
                    {
                        let section = if file.to_lowercase().ends_with(".skprx") {
                            "*KERNEL"
                        } else {
                            "*main"
                        };
                        entry.plugin_install_path = Some(format!("{dir}/"));
                        entry.plugin_config_line = Some(format!("{dir}/{file}"));
                        entry.plugin_config_section = Some(section.to_owned());
                    }
                    self.start_install(entry);
                }
            }
            AppCommand::UpdateAll => {
                if self.update_active {
                    return Ok(());
                }
                let AppState::Catalog(catalog) = &self.state else {
                    return Ok(());
                };
                let mut seen = std::collections::HashSet::new();
                let queue: std::collections::VecDeque<AppEntry> = catalog
                    .apps
                    .iter()
                    .filter(|candidate| self.is_updatable(candidate))
                    // Never let a batch update replace one app with another that shares its title id.
                    .filter(|candidate| self.installed.title_clash(candidate, &catalog.apps).is_none())
                    .filter(|candidate| {
                        seen.insert(crate::install::installed::index_key(candidate))
                    })
                    .cloned()
                    .collect();
                if queue.is_empty() {
                    return Ok(());
                }
                // A finished job still on screen is not part of this batch.
                if self.install.as_ref().is_some_and(|job| job.progress.is_finished()) {
                    self.install = None;
                }
                for entry in queue {
                    self.start_install(entry);
                }
                // The batch counts everything ahead of it in the queue too: "3/7" means 7 installs to go.
                self.update_total = self.install_queue.len() + usize::from(self.install_busy());
                self.update_done = 0;
                self.update_failed = 0;
                self.update_active = true;
            }
            AppCommand::ScreenshotStep(step) => {
                if let AppState::Detail { lightbox: Some(index), app, .. } = &mut self.state {
                    let count = app.screenshot_urls.len() as i32;
                    if count > 1 {
                        *index = (*index as i32 + step).rem_euclid(count) as usize;
                        self.audio.play(crate::audio::Sfx::Navigate);
                    }
                }
            }
            AppCommand::SetDetailFocus(focus) => {
                if let AppState::Detail { detail_focus, .. } = &mut self.state {
                    *detail_focus = focus;
                }
            }
            AppCommand::SetCommentTab(verified) => {
                if let AppState::Detail { verified_tab, detail_focus, .. } = &mut self.state {
                    *verified_tab = verified;
                    if matches!(*detail_focus, DetailFocus::CommentReply(_)) {
                        *detail_focus = DetailFocus::CommentTab;
                    }
                }
            }
            AppCommand::SetDetailMaxScroll(max) => self.detail_max_scroll = max,
            AppCommand::SetDetailRatingAt(offset) => self.detail_rating_at = offset,
            AppCommand::SetDetailScroll(offset) => {
                if let AppState::Detail { scroll_delta, .. } = &mut self.state {
                    *scroll_delta = offset.max(0.0);
                }
            }
            AppCommand::FlipSortDirection => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.flip_sort_direction();
                    match catalog.tab {
                        StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                        StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                        StoreTab::Categories => {}
                        StoreTab::Roms => {}
                    }
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::Input(InputCommand::MoveLeft | InputCommand::MoveRight)
                if matches!(
                    &self.state,
                    AppState::Detail { uninstall_prompt: true, .. }
                        | AppState::Detail { clash_prompt: Some(_), .. }
                ) =>
            {
                // ✕ confirms and ○ cancels: no cursor, so arrows must not move the page behind the prompt.
            }
            AppCommand::Input(direction @ (InputCommand::MoveUp | InputCommand::MoveDown))
                if matches!(
                    &self.state,
                    AppState::Detail { data_prompt: true, data_step: DataStep::Language, .. }
                ) =>
            {
                if let AppState::Detail { app, data_language, .. } = &self.state {
                    let options = app.game_data_languages.len() + 1;
                    let step = if direction == InputCommand::MoveUp { options - 1 } else { 1 };
                    return self.handle_command(AppCommand::SelectDataLanguage((*data_language + step) % options));
                }
            }
            AppCommand::Input(
                direction @ (InputCommand::MoveLeft
                | InputCommand::MoveRight
                | InputCommand::CategoryPrev
                | InputCommand::CategoryNext),
            ) if matches!(self.state, AppState::Detail { lightbox: Some(_), .. }) => {
                let step = match direction {
                    InputCommand::MoveLeft | InputCommand::CategoryPrev => -1,
                    _ => 1,
                };
                return self.handle_command(AppCommand::ScreenshotStep(step));
            }
            AppCommand::Input(InputCommand::CategoryPrev | InputCommand::CategoryNext)
                if matches!(
                    self.state,
                    AppState::Detail { lightbox: None, data_prompt: false, uninstall_prompt: false, clash_prompt: None, .. }
                ) && self.report_modal.is_none()
                    && self.verify_modal.is_none() =>
            {
                return self.handle_command(AppCommand::MarkUpdated);
            }
            AppCommand::Input(InputCommand::Confirm) => {
                if self.self_update_prompt {
                    self.self_update_prompt = false;
                    return self.handle_command(AppCommand::SelfUpdate);
                }
                if let AppState::Catalog(catalog) = &self.state {
                    if catalog.tab == StoreTab::Roms {
                        let on_other_console = self.roms.sidebar_focus
                            && crate::roms::ROM_CONSOLES
                                .get(self.roms.sidebar_cursor)
                                .is_some_and(|console| console.code != self.roms.rom_type);
                        if self.roms.failed && !on_other_console {
                            self.roms.load_catalog();
                        } else if self.roms.sidebar_focus {
                            if let Some(console) = crate::roms::ROM_CONSOLES.get(self.roms.sidebar_cursor) {
                                self.roms.sidebar_focus = false;
                                return self.handle_command(AppCommand::RomsSelectConsole(console.code.to_owned()));
                            }
                        } else {
                            let filtered = self.roms.filtered_indices(&catalog.search_query);
                            if let Some(&real_idx) = filtered.get(self.roms.selected) {
                                return self.handle_command(AppCommand::RomsOpen(real_idx));
                            }
                        }
                        return Ok(());
                    }
                }
                if let AppState::Detail { data_prompt: true, data_step, .. } = &self.state {
                    return self.handle_command(match data_step {
                        DataStep::Choice => AppCommand::WantGameData,
                        DataStep::Language => AppCommand::ConfirmDataLanguage,
                        // Heavy data: the recommended path is copying it from a PC.
                        DataStep::Method => AppCommand::InstallAppOnly,
                    });
                }
                if matches!(self.state, AppState::Detail { uninstall_prompt: true, .. }) {
                    return self.handle_command(AppCommand::ConfirmUninstall);
                }
                if matches!(self.state, AppState::Detail { clash_prompt: Some(_), .. }) {
                    return self.handle_command(AppCommand::ConfirmClash);
                }
                if let AppState::Detail { lightbox: None, app, detail_focus, previous, comments, verified_tab, .. } = &self.state {
                    match *detail_focus {
                        DetailFocus::Author => {
                            return self.handle_command(AppCommand::MoreByAuthor(app.author.clone()));
                        }
                        DetailFocus::Screenshots => {
                            if !app.screenshot_urls.is_empty() {
                                return self.handle_command(AppCommand::OpenScreenshot(0));
                            }
                        }
                        DetailFocus::Requirements => {
                            if let Some(dep) =
                                crate::install::requirements::cached_missing_dependency(&app.id, &previous.apps)
                            {
                                return self.handle_command(AppCommand::InstallDependency {
                                    id: dep.id,
                                    dir: dep.dir,
                                    file: dep.file,
                                });
                            }
                        }
                        DetailFocus::Like => return self.handle_command(AppCommand::ToggleLike),
                        DetailFocus::Report => return self.handle_command(AppCommand::RequestReport),
                        DetailFocus::Comment => return self.handle_command(AppCommand::RequestCommentEntry),
                        DetailFocus::Verify => return self.handle_command(AppCommand::OpenVerifyModal),
                        DetailFocus::Rating(star) => return self.handle_command(AppCommand::RateCurrent(star)),
                        DetailFocus::CommentTab => {
                            let next = !*verified_tab;
                            return self.handle_command(AppCommand::SetCommentTab(next));
                        }
                        DetailFocus::CommentReply(idx) => {
                            let reply_id = comments
                                .iter()
                                .filter(|c| c.parent_id.is_none() && c.verified == *verified_tab && !c.id.is_empty())
                                .nth(idx)
                                .map(|c| c.id.clone());
                            if let Some(id) = reply_id {
                                return self.handle_command(AppCommand::RequestCommentReply(id));
                            }
                        }
                        DetailFocus::Primary => {
                            let primary = detail_actions::primary(app, self.installed.state(app));
                            // Only this page's own job holds the button; another app's install
                            // running elsewhere must not make ✕ dead here (it asks to queue instead).
                            let own = self.install.as_ref().filter(|job| job.app_id == app.id);
                            return match own {
                                Some(job) if job.progress.is_finished() => {
                                    self.handle_command(AppCommand::DismissInstall)
                                }
                                Some(_) => Ok(()),
                                None if self.is_queued(app) => Ok(()),
                                // launching quits VitaForge, which would kill the running download
                                None if primary == detail_actions::DetailAction::Open => {
                                    if self.install_busy() { Ok(()) } else { self.handle_command(AppCommand::LaunchCurrent) }
                                }
                                None => self.handle_command(AppCommand::InstallCurrent),
                            };
                        }
                    }
                }
                if let AppState::Catalog(catalog) = &self.state
                    && let FocusPane::HomeLead(lead) = catalog.focus_pane
                {
                    return match lead {
                        HomeLeadFocus::Banner => {
                            if !catalog.filtered_indices.is_empty() {
                                let idx = crate::app::ui::home::current_slide()
                                    .min(catalog.filtered_indices.len() - 1);
                                self.open_app(idx);
                            }
                            Ok(())
                        }
                        HomeLeadFocus::Updates => self.handle_command(AppCommand::SetStoreTab(StoreTab::Updates)),
                        HomeLeadFocus::Library => self.handle_command(AppCommand::SetStoreTab(StoreTab::Library)),
                        HomeLeadFocus::Downloads => self.handle_command(AppCommand::OpenDownloads),
                    };
                }
                if let AppState::Catalog(catalog) = &mut self.state {
                    if catalog.focus_pane == FocusPane::Sidebar {
                        catalog.apply_sidebar_slot_at_cursor();
                        if catalog.leave_sidebar() {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                        return Ok(());
                    }
                }
                let target = match &mut self.state {
                    AppState::Catalog(catalog) => {
                        if !catalog.filtered_indices.is_empty() {
                            catalog.selection_active = true;
                            Some(catalog.selected)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(index) = target {
                    self.open_app(index);
                } else if matches!(self.state, AppState::Settings { .. }) {
                    return self.settings_confirm();
                }
            }
            // L/R would drop a plugin move half-done: finish it (✕) or cancel it (○) first
            AppCommand::Input(InputCommand::CategoryPrev | InputCommand::CategoryNext) if self.settings_moving() => {}
            AppCommand::Input(step @ (InputCommand::CategoryPrev | InputCommand::CategoryNext))
                if matches!(self.state, AppState::Settings { .. }) =>
            {
                let AppState::Settings { nav, .. } = &self.state else { unreachable!() };
                let count = ui::settings::SECTIONS.len();
                let section = if step == InputCommand::CategoryPrev { nav.section + count - 1 } else { nav.section + 1 };
                return self.handle_command(AppCommand::SettingsSection(section % count));
            }
            AppCommand::SettingsSection(section) => {
                self.purge_armed = false;
                self.cache_notice = None;
                if let AppState::Settings { nav, .. } = &mut self.state {
                    close_settings_sub(nav);
                    nav.go_section(section);
                    self.audio.play(crate::audio::Sfx::Navigate);
                }
            }
            AppCommand::SettingsRow(row) => {
                if let AppState::Settings { nav, .. } = &mut self.state {
                    // Inside a list sub-page (plugins, backups) the index is the list item.
                    if nav.sub.is_some() {
                        // A tap on another row must not confirm what was armed on the previous one.
                        if nav.sub_index != row {
                            self.tai_armed = None;
                        }
                        nav.sub_index = row;
                    } else {
                        nav.rail = false;
                        nav.row = row;
                    }
                }
                return self.settings_confirm();
            }
            AppCommand::SetTheme(theme) => {
                ui::theme::set_theme(theme);
                data::settings::set_theme(theme);
                if let AppState::Settings { nav, .. } = &mut self.state {
                    nav.theme_before = theme;
                    nav.sub = None;
                }
            }
            AppCommand::Input(step @ (InputCommand::CategoryPrev | InputCommand::CategoryNext)) => {
                let AppState::Catalog(catalog) = &self.state else { return Ok(()) };
                let groups = ContentTypeGroup::ALL;
                let roms_slot = groups.len();
                // Library and Updates are outside the ring: from them L/R walks on from Home.
                let current = match catalog.tab {
                    StoreTab::Categories => groups.iter().position(|&g| g == catalog.content_type_group).unwrap_or(0),
                    StoreTab::Roms => roms_slot,
                    StoreTab::Library | StoreTab::Updates => 0,
                };
                let next = ring_step(current, groups.len() + 1, step == InputCommand::CategoryNext);
                let command = match groups.get(next) {
                    Some(&group) => AppCommand::SetContentTypeGroup(group),
                    None => AppCommand::SetStoreTab(StoreTab::Roms),
                };
                self.handle_command(command)?;
                // Moving by buttons must leave something highlighted, preserving per-section memory.
                if let AppState::Catalog(catalog) = &mut self.state {
                    if catalog.filtered_indices.is_empty() {
                        catalog.enter_sidebar();
                    } else {
                        catalog.selection_active = true;
                        catalog.selected = catalog.selected.min(catalog.filtered_indices.len() - 1);
                    }
                }
            }
            AppCommand::Input(direction) => {
                match &mut self.state {
                    AppState::Catalog(catalog) if catalog.tab == StoreTab::Roms => {
                        let cols = ui::GRID_COLUMNS;
                        let filtered_len = self.roms.filtered_indices(&catalog.search_query).len();
                        if self.roms.sidebar_focus {
                            match direction {
                                InputCommand::MoveUp => {
                                    if self.roms.sidebar_cursor > 0 {
                                        self.roms.sidebar_cursor -= 1;
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveDown => {
                                    if self.roms.sidebar_cursor + 1 < crate::roms::ROM_CONSOLES.len() {
                                        self.roms.sidebar_cursor += 1;
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveRight if filtered_len > 0 => {
                                    self.roms.sidebar_focus = false;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                                _ => {}
                            }
                            return Ok(());
                        }
                        if filtered_len == 0 {
                            // Nothing to select here: hand the cursor back to the console list.
                            self.roms.sidebar_focus = true;
                            self.audio.play(crate::audio::Sfx::Navigate);
                            return Ok(());
                        }
                        let cur = self.roms.selected.min(filtered_len - 1);
                        match direction {
                            InputCommand::MoveLeft => {
                                if cur % cols == 0 {
                                    self.roms.sidebar_focus = true;
                                } else {
                                    self.roms.selected = cur - 1;
                                    self.roms.scroll_to_selected = true;
                                }
                                self.audio.play(crate::audio::Sfx::Navigate);
                            }
                            InputCommand::MoveRight => {
                                if cur + 1 < filtered_len {
                                    self.roms.selected = cur + 1;
                                    self.roms.scroll_to_selected = true;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                            }
                            InputCommand::MoveUp => {
                                if cur >= cols {
                                    self.roms.selected = cur - cols;
                                    self.roms.scroll_to_selected = true;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                            }
                            InputCommand::MoveDown => {
                                let next = (cur + cols).min(filtered_len - 1);
                                if next != cur {
                                    self.roms.selected = next;
                                    self.roms.scroll_to_selected = true;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                            }
                            _ => {}
                        }
                        return Ok(());
                    }
                    AppState::Catalog(catalog) => {
                        if let FocusPane::HomeLead(lead) = catalog.focus_pane {
                            let has_updates = self.installed.counts().1 > 0;
                            let next = match (lead, direction) {
                                (HomeLeadFocus::Banner, InputCommand::MoveRight) => Some(FocusPane::HomeLead(
                                    if has_updates { HomeLeadFocus::Updates } else { HomeLeadFocus::Library },
                                )),
                                (HomeLeadFocus::Updates, InputCommand::MoveLeft)
                                | (HomeLeadFocus::Library, InputCommand::MoveLeft)
                                | (HomeLeadFocus::Downloads, InputCommand::MoveLeft) => {
                                    Some(FocusPane::HomeLead(HomeLeadFocus::Banner))
                                }
                                (HomeLeadFocus::Updates, InputCommand::MoveDown) => {
                                    Some(FocusPane::HomeLead(HomeLeadFocus::Library))
                                }
                                (HomeLeadFocus::Library, InputCommand::MoveUp) if has_updates => {
                                    Some(FocusPane::HomeLead(HomeLeadFocus::Updates))
                                }
                                (HomeLeadFocus::Library, InputCommand::MoveDown) => {
                                    Some(FocusPane::HomeLead(HomeLeadFocus::Downloads))
                                }
                                (HomeLeadFocus::Downloads, InputCommand::MoveUp) => {
                                    Some(FocusPane::HomeLead(HomeLeadFocus::Library))
                                }
                                (HomeLeadFocus::Banner | HomeLeadFocus::Downloads, InputCommand::MoveDown)
                                    if !catalog.filtered_indices.is_empty() =>
                                {
                                    catalog.selection_active = true;
                                    catalog.scroll_to_selected = true;
                                    Some(FocusPane::Grid)
                                }
                                _ => None,
                            };
                            if let Some(pane) = next {
                                catalog.focus_pane = pane;
                                self.audio.play(crate::audio::Sfx::Navigate);
                            }
                            return Ok(());
                        }
                        if catalog.focus_pane == FocusPane::Sidebar
                            && catalog.shows_sidebar()
                        {
                            match direction {
                                InputCommand::MoveUp => {
                                    if catalog.move_sidebar_cursor(-1) {
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveDown => {
                                    if catalog.move_sidebar_cursor(1) {
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveRight => {
                                    if catalog.leave_sidebar() {
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveLeft => {}
                                _ => {}
                            }
                            return Ok(());
                        }

                        let grid_columns = catalog.content_type_group.grid_columns();
                        let columns = grid_columns as isize;
                        if catalog.is_home()
                            && matches!(direction, InputCommand::MoveUp)
                            && !catalog.filtered_indices.is_empty()
                            && (!catalog.selection_active || catalog.selected < grid_columns)
                        {
                            let col = catalog.selected % grid_columns;
                            let lead = if col + 1 == grid_columns {
                                HomeLeadFocus::Downloads
                            } else {
                                HomeLeadFocus::Banner
                            };
                            catalog.focus_pane = FocusPane::HomeLead(lead);
                            catalog.scroll_reset = true;
                            self.audio.play(crate::audio::Sfx::Navigate);
                            return Ok(());
                        }
                        let at_left_edge = !catalog.selection_active
                            || catalog.selected % grid_columns == 0;
                        if (catalog.filtered_indices.is_empty()
                            || (matches!(direction, InputCommand::MoveLeft) && at_left_edge))
                            && catalog.shows_sidebar()
                        {
                            catalog.enter_sidebar();
                            self.audio.play(crate::audio::Sfx::Navigate);
                            return Ok(());
                        }

                        let delta = match direction {
                            InputCommand::MoveLeft => -1,
                            InputCommand::MoveRight => 1,
                            InputCommand::MoveUp => -columns,
                            InputCommand::MoveDown => columns,
                            _ => 0,
                        };
                        if delta != 0 && catalog.move_selection(delta) {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                    }
                    AppState::Detail {
                        scroll_delta,
                        detail_focus,
                        app,
                        previous,
                        comments,
                        verified_tab,
                        lightbox: None,
                        data_prompt: false,
                        uninstall_prompt: false,
                        clash_prompt: None,
                        comment_entry_requested: false,
                        ..
                    } => {
                        // Its own install modal is on top: the page behind must not move (or ✕ would hit it).
                        if self.install.as_ref().is_some_and(|job| job.app_id == app.id && !job.progress.is_finished()) {
                            return Ok(());
                        }
                        // Only move to things that are actually on screen.
                        let has_shots = !app.screenshot_urls.is_empty();
                        // The "Get" button is only drawn for an installed app.
                        let has_dep = self.installed.state(app) != crate::install::installed::InstallState::Absent
                            && crate::install::requirements::cached_missing_dependency(&app.id, &previous.apps).is_some();
                        let has_social = app.platform != data::Platform::Theme && app.source_catalog != "roms";
                        let side = if has_shots {
                            Some(DetailFocus::Screenshots)
                        } else {
                            has_dep.then_some(DetailFocus::Requirements)
                        };
                        let can_verify = self.verification.as_ref().is_some_and(|(id, v)| *id == app.id && v.can_verify);
                        let replyable_count = comments
                            .iter()
                            .filter(|c| c.parent_id.is_none() && c.verified == *verified_tab && !c.id.is_empty())
                            .count();
                        let initial_star = app.user_rating.unwrap_or(5).clamp(1, 5);
                        let max = self.detail_max_scroll;
                        let rating_at = self.detail_rating_at.min(max);
                        use DetailFocus as F;
                        use InputCommand as I;
                        let next = match (direction, *detail_focus) {
                            (I::MoveRight, F::Like) => Some(F::Report),
                            (I::MoveRight, F::Report) => Some(F::Comment),
                            (I::MoveRight, F::Comment) if can_verify => Some(F::Verify),
                            (I::MoveRight, F::Rating(star)) => Some(F::Rating((star + 1).min(5))),
                            (I::MoveRight, F::CommentTab) => {
                                *verified_tab = !*verified_tab;
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveRight, F::Primary | F::Author | F::Comment | F::Verify) => side,
                            (I::MoveLeft, F::Verify) => Some(F::Comment),
                            (I::MoveLeft, F::Comment) => Some(F::Report),
                            (I::MoveLeft, F::Report) => Some(F::Like),
                            (I::MoveLeft, F::Rating(star)) => Some(F::Rating(star.saturating_sub(1).max(1))),
                            (I::MoveLeft, F::CommentTab) => {
                                *verified_tab = !*verified_tab;
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveLeft, F::Screenshots | F::Requirements) => Some(F::Primary),
                            (I::MoveUp, F::Primary) if *scroll_delta > 0.0 => {
                                *scroll_delta = (scroll_delta.min(max) - 60.0).max(0.0);
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveUp, F::Primary) => Some(if has_social { F::Like } else { F::Author }),
                            (I::MoveUp, F::Like | F::Report | F::Comment | F::Verify) => Some(F::Author),
                            (I::MoveUp, F::Requirements) => Some(if has_shots { F::Screenshots } else { F::Primary }),
                            (I::MoveUp, F::Screenshots) => Some(F::Primary),
                            (I::MoveUp, F::Rating(_)) => Some(F::Primary),
                            (I::MoveUp, F::CommentTab) => Some(F::Rating(initial_star)),
                            (I::MoveUp, F::CommentReply(0)) => Some(F::CommentTab),
                            (I::MoveUp, F::CommentReply(i)) => Some(F::CommentReply(i - 1)),
                            (I::MoveDown, F::Author) => Some(if has_social { F::Like } else { F::Primary }),
                            (I::MoveDown, F::Like | F::Report | F::Comment | F::Verify) => Some(F::Primary),
                            // Hand over as soon as the stars are on screen, so focus never jumps backwards.
                            (I::MoveDown, F::Primary) if has_social && *scroll_delta >= rating_at - 0.5 => Some(F::Rating(initial_star)),
                            (I::MoveDown, F::Primary) if *scroll_delta < max - 0.5 => {
                                *scroll_delta = (*scroll_delta + 60.0).min(max);
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveDown, F::Primary) => {
                                // Bottom of the page: carry on to the right column, which sits at the top.
                                if side.is_some() {
                                    *scroll_delta = 0.0;
                                }
                                side
                            }
                            (I::MoveDown, F::Rating(_)) => Some(F::CommentTab),
                            (I::MoveDown, F::CommentTab) if replyable_count > 0 => Some(F::CommentReply(0)),
                            (I::MoveDown, F::CommentReply(i)) if i + 1 < replyable_count => Some(F::CommentReply(i + 1)),
                            (I::MoveDown, F::Screenshots) => has_dep.then_some(F::Requirements),
                            // Nothing left to focus below: keep reading to the end of the page.
                            (I::MoveDown, F::CommentTab | F::CommentReply(_)) if *scroll_delta < max - 0.5 => {
                                *scroll_delta = (*scroll_delta + 60.0).min(max);
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            _ => None,
                        };
                        if let Some(next) = next {
                            *detail_focus = next;
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                    }
                    AppState::Settings { nav, .. } => {
                        self.purge_armed = false;
                        self.reboot_armed = false;
                        self.tai_armed = None;
                        self.cache_notice = None;
                        let before = (nav.section, nav.row, nav.rail, nav.sub_index);
                        if nav.moving {
                            if matches!(direction, InputCommand::MoveUp | InputCommand::MoveDown) {
                                self.tai_move(direction == InputCommand::MoveUp);
                            }
                            return Ok(());
                        }
                        if nav.sub.is_some() {
                            let last = nav.sub_len().saturating_sub(1);
                            match direction {
                                InputCommand::MoveUp => nav.sub_index = nav.sub_index.saturating_sub(1),
                                InputCommand::MoveDown => nav.sub_index = (nav.sub_index + 1).min(last),
                                _ => {}
                            }
                            // Live preview: recolor without persisting until Confirm; Back reverts to theme_before.
                            if nav.sub == Some(ui::settings::SubPage::Theme) {
                                let theme = ui::theme::ThemeId::ALL[nav.sub_index];
                                ui::theme::set_theme(theme);
                            }
                        } else if nav.rail {
                            match direction {
                                InputCommand::MoveUp if nav.section > 0 => nav.go_section(nav.section - 1),
                                InputCommand::MoveDown if nav.section + 1 < ui::settings::SECTIONS.len() => {
                                    nav.go_section(nav.section + 1)
                                }
                                InputCommand::MoveRight if !nav.rows().is_empty() => nav.rail = false,
                                _ => {}
                            }
                        } else {
                            let last = nav.rows().len().saturating_sub(1);
                            match direction {
                                InputCommand::MoveUp => nav.row = nav.row.saturating_sub(1),
                                InputCommand::MoveDown => nav.row = (nav.row + 1).min(last),
                                InputCommand::MoveLeft => nav.rail = true,
                                _ => {}
                            }
                        }
                        if before != (nav.section, nav.row, nav.rail, nav.sub_index) {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                    }
                    _ => {}
                }
            }
            AppCommand::SelectApp { index } => self.open_app(index),
            AppCommand::RomsSelectConsole(console) => {
                if self.roms.rom_type != console {
                    self.roms.rom_type = console;
                    self.roms.genre_filter = None;
                    self.roms.region_filter = None;
                    self.roms.genre_counts.clear();
                    self.roms.region_counts.clear();
                    self.roms.selected = 0;
                    self.roms.entries.clear();
                    self.roms.entries_gen += 1;
                    self.roms.tiles.clear();
                    self.roms.scroll_to_selected = true;
                    self.roms.etag = None;
                    self.roms.loading = false;
                    self.roms.load_catalog();
                }
            }
            AppCommand::RomsSetRegion(region) => {
                self.roms.region_filter = region;
                self.roms.selected = 0;
                self.roms.scroll_to_selected = true;
            }
            AppCommand::RomsSetGenre(genre) => {
                self.roms.genre_filter = genre;
                self.roms.selected = 0;
                self.roms.scroll_to_selected = true;
            }
            AppCommand::RomsOpen(idx) => {
                if let Some(entry) = self.roms.entries.get(idx).map(|r| r.to_app_entry(&self.roms.rom_type)) {
                    self.open_entry(entry, None);
                }
            }
            AppCommand::SetStoreTab(tab) => {
                if tab == StoreTab::Roms && self.roms.entries.is_empty() && !self.roms.loading {
                    self.roms.load_catalog();
                }
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.apply_store_tab(tab, &self.installed);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                } else if matches!(self.state, AppState::Detail { .. }) {
                    let AppState::Detail { app, previous, .. } =
                        std::mem::replace(&mut self.state, AppState::Loading)
                    else {
                        unreachable!()
                    };
                    let mut previous = *previous;
                    if let Some(original) = previous.apps.iter_mut().find(|other| other.id == app.id) {
                        original.user_liked = app.user_liked;
                        original.user_rating = app.user_rating;
                        original.likes_count = app.likes_count;
                        original.ratings_count = app.ratings_count;
                        original.comments_count = app.comments_count;
                        original.rating = app.rating;
                    }
                    previous.apply_store_tab(tab, &self.installed);
                    self.state = AppState::Catalog(previous);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::MoreByAuthor(author) => {
                if let AppState::Detail { app, previous, .. } = &mut self.state {
                    if let Some(original) = previous.apps.iter_mut().find(|other| other.id == app.id) {
                        original.user_liked = app.user_liked;
                        original.user_rating = app.user_rating;
                        original.likes_count = app.likes_count;
                        original.ratings_count = app.ratings_count;
                        original.comments_count = app.comments_count;
                        original.rating = app.rating;
                    }
                    let mut previous = std::mem::replace(previous.as_mut(), CatalogState::empty());
                    previous.tab = StoreTab::Categories;
                                        previous.search_query = author;
                    previous.category_filter = None;
                    previous.refresh_filter();
                    self.state = AppState::Catalog(previous);
                    self.audio.play(crate::audio::Sfx::OutOfDetail);
                }
            }
            AppCommand::OpenScreenshot(index) => {
                if let AppState::Detail { lightbox, app, .. } = &mut self.state
                    && index < app.screenshot_urls.len()
                {
                    *lightbox = Some(index);
                }
            }
            AppCommand::CloseScreenshot => {
                if let AppState::Detail { lightbox, .. } = &mut self.state {
                    *lightbox = None;
                }
            }
            AppCommand::BackToCatalog => self.back_to_catalog(),
            AppCommand::MarkUpdated => {
                if let AppState::Detail { app, .. } = &self.state
                    && self.install.is_none()
                    && self.can_mark_updated(app)
                {
                    match self.installed.mark_updated(app) {
                        Ok(()) => self.audio.play(crate::audio::Sfx::Activation),
                        Err(err) => eprintln!("mark as updated failed: {err}"),
                    }
                }
            }
            AppCommand::ConfirmClash => {
                if let AppState::Detail { clash_prompt, .. } = &mut self.state
                    && clash_prompt.take().is_some()
                {
                    self.install_current();
                }
            }
            AppCommand::CancelClash => {
                if let AppState::Detail { clash_prompt, .. } = &mut self.state
                    && clash_prompt.take().is_some()
                {
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::InstallCurrent => {
                if let AppState::Detail { app, previous, data_prompt: false, clash_prompt, .. } = &mut self.state
                    && let Some(other) = self.installed.title_clash(app, &previous.apps)
                {
                    *clash_prompt = Some(other);
                    self.audio.play(crate::audio::Sfx::ShowModal);
                    return Ok(());
                }
                self.install_current();
            }
            AppCommand::WantGameData => {
                if let AppState::Detail { app, data_prompt: true, data_step, .. } = &mut self.state
                    && *data_step == DataStep::Choice
                {
                    if !app.game_data_languages.is_empty() {
                        *data_step = DataStep::Language;
                        self.audio.play(crate::audio::Sfx::Activation);
                        return Ok(());
                    }
                    return self.continue_with_data();
                }
            }
            AppCommand::ConfirmDataLanguage => {
                if matches!(self.state, AppState::Detail { data_prompt: true, data_step: DataStep::Language, .. }) {
                    return self.continue_with_data();
                }
            }
            AppCommand::SelectDataLanguage(choice) => {
                if let AppState::Detail { app, data_prompt: true, data_language, .. } = &mut self.state
                    && choice <= app.game_data_languages.len()
                    && *data_language != choice
                {
                    *data_language = choice;
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::InstallAppOnly => {
                if let AppState::Detail { app, data_prompt, .. } = &mut self.state {
                    *data_prompt = false;
                    let mut entry = app.clone();
                    entry.data_url = None;
                    entry.data_size_bytes = 0;
                    if crate::install::space_shortfall(&entry).is_none() {
                        self.request_install(entry);
                    }
                }
            }
            AppCommand::CancelDataPrompt => {
                if let AppState::Detail { data_prompt, .. } = &mut self.state
                    && *data_prompt
                {
                    *data_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::DismissInstall => self.install = None,
            AppCommand::SelfUpdate => {
                return self.run_self_update();
            }
            AppCommand::RequestCancelInstall => {
                // One press must not throw away a download: the first arms, the second cancels.
                if !self.cancel_armed() {
                    self.cancel_armed_at = Some(std::time::Instant::now());
                    return Ok(());
                }
                self.cancel_armed_at = None;
                return self.handle_command(AppCommand::CancelInstall);
            }
            // Only the running install: the queue moves on to the next one (Downloads removes queued ones).
            AppCommand::CancelInstall => {
                if let Some(job) = &self.install
                    && job.progress.is_cancellable()
                {
                    job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            AppCommand::OpenDownloads => {
                self.downloads_modal = true;
                self.downloads_cursor = 0;
                crate::app::ui::downloads::refresh();
                self.audio.play(crate::audio::Sfx::MenuFlyIn);
            }
            AppCommand::CloseDownloads => {
                self.downloads_modal = false;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::OpenSettings => {
                let previous = match std::mem::replace(&mut self.state, AppState::Loading) {
                    AppState::Catalog(catalog) => Box::new(catalog),
                    AppState::Detail { previous, .. } => previous,
                    // Start toggles: pressing it inside Settings leaves.
                    other @ AppState::Settings { .. } => {
                        self.state = other;
                        self.leave_settings();
                        return Ok(());
                    }
                    other @ AppState::Loading => {
                        self.state = other;
                        return Ok(());
                    }
                };
                self.refresh_cache_stats();
                self.cache_notice = None;
                self.state = AppState::Settings { previous, nav: ui::settings::SettingsNav::new() };
                self.audio.play(crate::audio::Sfx::MenuFlyIn);
            }
            AppCommand::CloseSettings => {
                // ○ backs out one level: a reorder in progress, an open choice list, the rows back to the
        // section list, then Settings itself.
                self.purge_armed = false;
                self.reboot_armed = false;
                self.tai_armed = None;
                if let AppState::Settings { nav, .. } = &mut self.state {
                    if nav.moving {
                        nav.moving = false;
                        self.tai_move_base = None;
                        self.refresh_tai();
                        return Ok(());
                    }
                    if nav.sub.is_some() {
                        close_settings_sub(nav);
                        return Ok(());
                    }
                    if !nav.rail {
                        nav.rail = true;
                        self.audio.play(crate::audio::Sfx::Navigate);
                        return Ok(());
                    }
                }
                self.leave_settings();
            }
            AppCommand::SetLanguage(lang) => {
                self.lang = lang;
                crate::install::bg_jobs::write_strings(lang);
                data::settings::set_language(lang);
                if let AppState::Settings { nav, .. } = &mut self.state {
                    nav.sub = None;
                }
            }
            AppCommand::ToggleInstallNotifications => {
                self.install_notifications = !self.install_notifications;
                data::settings::set_install_notifications(self.install_notifications);
            }
            AppCommand::ToggleQueueWithoutAsking => {
                self.queue_without_asking = !self.queue_without_asking;
                data::settings::set_queue_without_asking(self.queue_without_asking);
            }
            AppCommand::ToggleReduceMotion => {
                let enabled = !ui::theme::reduce_motion();
                ui::theme::set_reduce_motion(enabled);
                data::settings::set_reduce_motion(enabled);
            }
            AppCommand::ToggleSoundEffects => {
                let enabled = !self.audio.is_enabled();
                self.audio.set_enabled(enabled);
                data::settings::set_sound_effects(enabled);
            }
            AppCommand::TogglePspInstallTarget => {
                self.psp_install_target = self.psp_install_target.toggle();
                data::settings::set_psp_install_target(self.psp_install_target);
            }
            AppCommand::TogglePspStorage => {
                self.psp_storage = self.psp_storage.toggle();
                data::settings::set_psp_storage(self.psp_storage);
            }
            AppCommand::ClearIconCache => {
                let freed = data::cache_manager::clear_icon_cache();
                self.icons.clear_disk_index();
                self.icons_need_clear = true;
                self.refresh_cache_stats();
                self.cache_notice =
                    Some(self.lang.settings_cleared_icons(&data::cache_manager::format_bytes(freed)));
            }
            AppCommand::ClearCatalogCache => {
                let _ = data::cache_manager::clear_catalog_cache();
                self.spawn_catalog_fetch();
                self.refresh_cache_stats();
                self.cache_notice = Some(self.lang.settings_cleared_catalog().to_owned());
            }
            AppCommand::PurgeAllCache => {
                // Destructive: the first press only arms it, the second one purges.
                self.purge_armed = !self.purge_armed;
                if self.purge_armed {
                    return Ok(());
                }
                let freed = data::cache_manager::purge_all_cache();
                self.icons.clear_disk_index();
                self.icons_need_clear = true;
                self.spawn_catalog_fetch();
                self.refresh_cache_stats();
                self.cache_notice =
                    Some(self.lang.settings_purged_all(&data::cache_manager::format_bytes(freed)));
            }
            AppCommand::ToggleLike => {
                if let AppState::Detail { app, .. } = &mut self.state {
                    let liked = !app.user_liked;
                    app.user_liked = liked;
                    app.likes_count = if liked {
                        app.likes_count.saturating_add(1)
                    } else {
                        app.likes_count.saturating_sub(1)
                    };
                    let app_id = app.id.clone();
                    tokio::spawn(async move {
                        if let Err(err) = data::api::set_like(&app_id, liked).await {
                            eprintln!("like update failed: {err:#}");
                        }
                    });
                    self.audio.play(if liked { crate::audio::Sfx::ToggleOn } else { crate::audio::Sfx::ToggleOff });
                }
            }
            AppCommand::RateCurrent(score) => {
                if let AppState::Detail { app, .. } = &mut self.state {
                    if app.user_rating.is_none() {
                        app.ratings_count = app.ratings_count.saturating_add(1);
                        let total = app.ratings_count as f32;
                        app.rating = if total > 1.0 {
                            (app.rating * (total - 1.0) + score as f32) / total
                        } else {
                            score as f32
                        };
                    }
                    app.user_rating = Some(score);
                    let app_id = app.id.clone();
                    tokio::spawn(async move {
                        if let Err(err) = data::api::post_rating(&app_id, score).await {
                            eprintln!("rating submit failed: {err:#}");
                        }
                    });
                }
            }
            AppCommand::RequestCommentEntry => {
                if let AppState::Detail { comment_entry_requested, .. } = &mut self.state {
                    *comment_entry_requested = true;
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::RequestCommentReply(parent_id) => {
                self.comment_reply_to = Some(parent_id);
                self.handle_command(AppCommand::RequestCommentEntry)?;
            }
            AppCommand::CloseCommentEntry => {
                self.comment_reply_to = None;
                if let AppState::Detail { comment_entry_requested, .. } = &mut self.state {
                    *comment_entry_requested = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::SubmitComment(content) => {
                let content = content.trim().to_owned();
                if !content.is_empty()
                    && let AppState::Detail { app, comments, .. } = &mut self.state
                {
                    let author_name = data::auth::username().unwrap_or_else(data::client_id::display_name);
                    let parent_id = self.comment_reply_to.take();
                    comments.insert(
                        0,
                        data::api::Comment {
                            id: String::new(),
                            parent_id: parent_id.clone(),
                            verified: data::auth::is_verifier(),
                            author_name: author_name.clone(),
                            created_at: String::new(),
                            content: content.clone(),
                        },
                    );
                    app.comments_count = app.comments_count.saturating_add(1);
                    let app_id = app.id.clone();
                    // Refetch after the post so the new comment gets its server id (needed to reply to it).
                    let (tx, rx) = oneshot::channel();
                    self.comments_rx = Some(rx);
                    tokio::spawn(async move {
                        if let Err(err) =
                            data::api::post_comment(&app_id, &author_name, &content, parent_id.as_deref()).await
                        {
                            eprintln!("comment submit failed: {err:#}");
                            return;
                        }
                        if let Ok(comments) = data::api::fetch_comments(&app_id).await {
                            let _ = tx.send((app_id, comments));
                        }
                    });
                }
            }
            AppCommand::OpenVerifyModal => {
                if let Some((_, v)) = &self.verification
                    && v.can_verify
                    && matches!(self.state, AppState::Detail { lightbox: None, .. })
                {
                    let mine = v.mine.as_ref();
                    self.verify_modal = Some(VerifyDraft {
                        score: mine.map(|m| m.score.to_string()).unwrap_or_default(),
                        note: mine.and_then(|m| m.note.clone()).unwrap_or_default(),
                        installs: mine.is_none_or(|m| m.installs_ok),
                        works: mine.is_none_or(|m| m.works_ok),
                        focus: 0,
                    });
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::VerifyActivate(_) | AppCommand::SubmitVerifyText(_) | AppCommand::CloseVerifyEntry => {}
            AppCommand::SubmitVerification { score, installs_ok, works_ok, note } => {
                if let AppState::Detail { app, .. } = &self.state
                    && self.verification.as_ref().is_some_and(|(_, v)| v.can_verify)
                {
                    let app_id = app.id.clone();
                    let (tx, rx) = oneshot::channel();
                    self.verification_rx = Some(rx);
                    let lang = self.lang;
                    crate::install::log_file(&format!("verification: app={app_id} score={score} installs={installs_ok} works={works_ok}"));
                    tokio::spawn(async move {
                        if let Err(err) = data::api::put_verification(&app_id, score, installs_ok, works_ok, &note).await {
                            crate::install::log_file(&format!("verification failed: {err:#}"));
                            crate::install::notify::send(&lang.tr("verify-failed"));
                            return;
                        }
                        crate::install::notify::send(&lang.tr("verify-saved").replace("%n", &score.to_string()));
                        if let Ok(v) = data::api::fetch_verification(&app_id).await {
                            let _ = tx.send((app_id, v));
                        }
                    });
                }
            }
            AppCommand::RequestAuthInput(target) => {
                self.auth_input_target = Some(target);
                self.audio.play(crate::audio::Sfx::ShowModal);
            }
            AppCommand::CloseAuthInput => {
                self.auth_input_target = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::SubmitAuthInput(text) => {
                if let Some(target) = self.auth_input_target.take() {
                    match target {
                        crate::input::TextTarget::AuthUsername => self.auth_form.username = text.trim().to_owned(),
                        crate::input::TextTarget::RomsDir(index) => {
                            if let Some(console) = crate::roms::ROM_CONSOLES.get(index as usize) {
                                data::settings::set_roms_dir(console.code, &text);
                                self.roms_dirs[index as usize] = data::settings::roms_dir(console.code);
                            }
                        }
                        crate::input::TextTarget::AuthPassword => self.auth_form.password = text,
                        crate::input::TextTarget::AuthEmail => self.auth_form.email = text.trim().to_owned(),
                        _ => {}
                    }
                }
            }
            AppCommand::AuthToggleMode => {
                self.auth_form.is_register = !self.auth_form.is_register;
                self.auth_status_message = None;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            AppCommand::AuthSubmit => {
                if !self.auth_busy {
                    let username = self.auth_form.username.trim().to_owned();
                    let password = self.auth_form.password.clone();
                    let email = if self.auth_form.email.trim().is_empty() {
                        None
                    } else {
                        Some(self.auth_form.email.trim().to_owned())
                    };
                    let is_register = self.auth_form.is_register;

                    if username.is_empty() || password.is_empty() {
                        self.auth_status_message = Some((self.lang.tr("auth-error-empty"), true));
                        self.audio.play(crate::audio::Sfx::HideModal);
                        return Ok(());
                    }

                    self.auth_busy = true;
                    self.auth_status_message = None;
                    self.audio.play(crate::audio::Sfx::Activation);

                    let (tx, rx) = oneshot::channel();
                    self.auth_rx = Some(rx);

                    tokio::spawn(async move {
                        let res = if is_register {
                            crate::data::api::register_user(&username, &password, email.as_deref()).await
                        } else {
                            crate::data::api::login_user(&username, &password).await
                        };
                        let _ = tx.send(res.map_err(|e| e.to_string()));
                    });
                }
            }
            AppCommand::VerifierApply => {
                // The server enforces the rules; this only avoids pointless requests.
                let can_apply = matches!(self.verifier_status.as_deref(), Some("not_applied" | "rejected" | "unavailable"));
                if crate::data::auth::is_logged_in() && can_apply && self.verifier_rx.is_none() {
                    self.auth_status_message = None;
                    self.audio.play(crate::audio::Sfx::Activation);
                    let (tx, rx) = oneshot::channel();
                    self.verifier_rx = Some(rx);
                    tokio::spawn(async move {
                        let _ = tx.send(crate::data::api::apply_verifier().await.map_err(|e| e.to_string()));
                    });
                }
            }
            AppCommand::AuthLogout => {
                if let Some(token) = crate::data::auth::current().and_then(|s| s.refresh_token) {
                    tokio::spawn(crate::data::api::revoke_session(token));
                }
                crate::data::auth::logout();
                self.verifier_status = None;
                self.verifier_rx = None;
                self.auth_status_message = Some((self.lang.tr("auth-logged-out"), false));
                self.audio.play(crate::audio::Sfx::ToggleOff);
            }
        }
        Ok(())
    }
    /// After choosing game data (and its language): heavy data asks how to get it,
    /// light data starts downloading right away.
    fn continue_with_data(&mut self) -> Result<()> {
        if let AppState::Detail { app, data_language, data_step, .. } = &mut self.state
            && crate::data::is_heavy_data(&data::with_data_language(app, *data_language))
        {
            *data_step = DataStep::Method;
            self.audio.play(crate::audio::Sfx::Activation);
            return Ok(());
        }
        self.handle_command(AppCommand::InstallCurrent)
    }
    /// Installs the open page's app, or queues it behind the running install.
    fn install_current(&mut self) {
        if let AppState::Detail { app, data_prompt, data_language, data_step, .. } =
            &mut self.state
            && app.data_url.is_some()
            && !*data_prompt
        {
            *data_prompt = true;
            *data_step = DataStep::Choice;
            *data_language = preferred_data_language(app, self.lang);
            self.audio.play(crate::audio::Sfx::ShowModal);
            return;
        }
        if let AppState::Detail { app, data_language, .. } = &self.state {
            let entry = data::with_data_language(app, *data_language);
            if crate::install::space_shortfall(&entry).is_none() {
                self.request_install(entry);
            }
        }
    }
    /// Install from a page: with another install running, ask first (queue / next / cancel)
    /// unless Settings says to queue without asking.
    fn request_install(&mut self, entry: AppEntry) {
        if self.install_busy() && !self.queue_without_asking {
            if let AppState::Detail { data_prompt, .. } = &mut self.state {
                *data_prompt = false;
            }
            self.queue_prompt = Some(entry);
            self.audio.play(crate::audio::Sfx::ShowModal);
            return;
        }
        self.start_install(entry);
    }
    /// Starts `entry` now, or queues it while another install runs (once: a second press is a no-op).
    fn start_install(&mut self, entry: AppEntry) {
        if self.install_busy() {
            let key = crate::install::installed::index_key(&entry);
            let running = self.install.as_ref().is_some_and(|job| job.app_id_title == key);
            if !running && !self.install_queue.iter().any(|q| crate::install::installed::index_key(q) == key) {
                self.install_queue.push_back(entry);
                self.audio.play(crate::audio::Sfx::Activation);
                let count = self.install_queue.len().to_string();
                let art = self.install_queue.back().and_then(tile_art_url).map(str::to_owned);
                self.toast = Some((self.lang.tr_args("queue-added", &[("count", &count)]), art, std::time::Instant::now()));
            }
            if let AppState::Detail { data_prompt, .. } = &mut self.state {
                *data_prompt = false;
            }
            return;
        }
        let queued_entry = Some(entry.clone());
        let app_id = entry.id.clone();
        let app_id_title = crate::install::installed::index_key(&entry);
        let title = entry.name.clone();
        let (rx, cancel) = if entry.source_catalog == "roms" {
            crate::roms::start_rom_install(entry)
        } else {
            crate::install::start(entry)
        };
        let progress = rx.borrow().clone();
        self.install = Some(InstallJob {
            app_id,
            app_id_title,
            title: title.clone(),
            progress,
            rx,
            cancel,
            queued_entry,
        });
        self.report_notice = None;
        self.audio.play(crate::audio::Sfx::Launch);
        if self.install_notifications {
            crate::install::notify::install_started(self.lang, &title);
        }
        if let AppState::Detail { data_prompt, .. } = &mut self.state {
            *data_prompt = false;
        }
    }
    /// Converts a PSP/PS1 PKG the plugin downloaded while VitaForge was closed or busy.
    fn install_finished_bg_pkgs(&mut self) {
        if self.update_active
            || self.install.as_ref().is_some_and(|j| !j.progress.is_finished())
            || self.bg_pkg_check.elapsed() < std::time::Duration::from_secs(3)
        {
            return;
        }
        self.bg_pkg_check = std::time::Instant::now();
        if let Some(entry) = crate::install::next_bg_pkg_ready() {
            // Show the game's own page so its conversion progress is in view, unless a page is already open.
            if matches!(self.state, AppState::Catalog(_)) {
                self.open_entry(entry.clone(), None);
            }
            self.start_install(entry);
            if let Some(job) = &mut self.install {
                job.queued_entry = None;
            }
        }
    }
    /// What is left to do (the running install first), written only when it changed.
    fn save_install_queue(&mut self) {
        let running = self.install.as_ref().filter(|job| !job.progress.is_finished()).and_then(|job| job.queued_entry.as_ref());
        let pending: Vec<&AppEntry> = running.into_iter().chain(&self.install_queue).collect();
        let ids: Vec<String> = pending.iter().map(|e| e.id.clone()).collect();
        if ids != self.queue_saved {
            install_queue::save(&pending.into_iter().cloned().collect::<Vec<_>>());
            self.queue_saved = ids;
        }
    }
    /// Rows for the Downloads modal: the app's own installs, then the plugin's.
    pub fn download_rows(&self) -> Vec<crate::app::ui::downloads::BgDownloadRow> {
        use crate::app::ui::downloads::{self, AppJob};
        let running = self.install.as_ref().filter(|job| !job.progress.is_finished());
        running
            .map(|job| downloads::app_row(AppJob::Running, &job.title, job.progress.label_for(self.lang), Some(&job.progress), false))
            .into_iter()
            .chain(self.install_queue.iter().enumerate().map(|(i, e)| {
                let what = self.lang.tr(if e.data_url.is_some() { "queue-with-data" } else { "queue-app-only" });
                downloads::app_row(AppJob::Queued(i), &e.name, what, None, self.queue_held)
            }))
            .chain(downloads::grouped())
            .collect()
    }
    /// For the Home downloads tile: installs running or queued in the app, and the running one's progress.
    pub fn app_jobs(&self) -> Option<(usize, Option<f32>)> {
        let running = self.install.as_ref().filter(|job| !job.progress.is_finished() && job.app_id != SELF_UPDATE_ID);
        let count = usize::from(running.is_some()) + self.install_queue.len();
        (count > 0).then(|| (count, running.and_then(|job| job.progress.fraction())))
    }
    pub fn queued_count(&self) -> usize {
        self.install_queue.len()
    }
    /// The page's app is waiting in the install queue.
    pub fn is_queued(&self, entry: &AppEntry) -> bool {
        self.install_queue.iter().any(|q| q.id == entry.id)
    }
    /// Starts the next queued install once the running one has finished.
    fn advance_install_queue(&mut self) {
        if self.install_busy() || (self.queue_held && !self.install_queue.is_empty()) {
            return;
        }
        self.queue_held = false;
        if self.update_active
            && let Some(job) = self.install.take()
        {
            match &job.progress {
                crate::install::Progress::Failed(_) => self.update_failed += 1,
                _ => self.update_done += 1,
            }
        }
        if let Some(next) = self.install_queue.pop_front() {
            self.start_install(next);
        } else if self.update_active {
            self.update_active = false;
            self.needs_installed_rescan = true;
            crate::install::notify::updates_finished(
                self.lang,
                self.update_done,
                self.update_failed,
            );
        }
    }
    pub fn update_all_label(&self) -> Option<String> {
        if !self.update_active {
            return None;
        }
        let position = (self.update_done + self.update_failed + 1).min(self.update_total);
        let percent = self
            .install
            .as_ref()
            .and_then(|job| job.progress.fraction())
            .map(|fraction| format!(" {}%", (fraction * 100.0) as u32))
            .unwrap_or_default();
        Some(format!("{position}/{}{percent}", self.update_total))
    }
    fn spawn_fetch_verification(&mut self, app_id: String) {
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            match data::api::fetch_verification(&app_id).await {
                Ok(v) => {
                    let _ = tx.send((app_id, v));
                }
                Err(err) => eprintln!("verification fetch failed: {err:#}"),
            }
        });
        self.verification_rx = Some(rx);
    }
    fn open_app(&mut self, filtered_index: usize) {
        let entry = match &self.state {
            AppState::Catalog(catalog) => catalog
                .filtered_indices
                .get(filtered_index)
                .and_then(|&real_index| catalog.apps.get(real_index))
                .cloned(),
            _ => None,
        };
        let Some(entry) = entry else { return };
        self.open_entry(entry, Some(filtered_index));
    }
    fn open_entry(&mut self, entry: AppEntry, filtered_index: Option<usize>) {
        let placeholder = AppState::Detail {
            app: entry.clone(),
            previous: Box::new(CatalogState::empty()),
            scroll_delta: 0.0,
            comments: Vec::new(),
            comments_loaded: false,
            comment_entry_requested: false,
            data_prompt: false,
            data_language: 0,
            data_step: DataStep::Choice,
            uninstall_prompt: false,
            clash_prompt: None,
            lightbox: None,
            detail_focus: DetailFocus::Primary,
            verified_tab: false,
        };
        let AppState::Catalog(mut catalog) = std::mem::replace(&mut self.state, placeholder) else {
            unreachable!("checked above that self.state is Catalog")
        };
        if let Some(filtered_index) = filtered_index {
            catalog.selected = filtered_index;
            catalog.selection_active = true;
        }
        let app_id = entry.id.clone();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            match data::api::fetch_comments(&app_id).await {
                Ok(comments) => {
                    let _ = tx.send((app_id, comments));
                }
                Err(err) => eprintln!("comments fetch failed: {err:#}"),
            }
        });
        self.comments_rx = Some(rx);
        self.verification = None;
        self.spawn_fetch_verification(entry.id.clone());
        let social_id = entry.id.clone();
        let (social_tx, social_rx) = oneshot::channel();
        tokio::spawn(async move {
            match data::api::fetch_social(&social_id).await {
                Ok(social) => {
                    let _ = social_tx.send((social_id, social));
                }
                Err(err) => eprintln!("social state fetch failed: {err:#}"),
            }
        });
        self.social_rx = Some(social_rx);
        if entry.platform == data::Platform::Theme {
            let theme_id = entry.id.clone();
            let theme_hash = entry.hash.clone();
            let (tx, rx) = oneshot::channel();
            tokio::spawn(async move {
                let detail = data::psvt::fetch_detail(&theme_id, &theme_hash).await;
                let _ = tx.send((theme_id, detail));
            });
            self.theme_detail_rx = Some(rx);
        }
        self.state = AppState::Detail {
            app: entry,
            previous: Box::new(catalog),
            scroll_delta: 0.0,
            comments: Vec::new(),
            comments_loaded: false,
            comment_entry_requested: false,
            data_prompt: false,
            data_language: 0,
            data_step: DataStep::Choice,
            uninstall_prompt: false,
            clash_prompt: None,
            lightbox: None,
            detail_focus: DetailFocus::Primary,
            verified_tab: false,
        };
        self.audio.play(crate::audio::Sfx::IntoDetail);
    }
    pub fn clear_one_shot_ui_state(&mut self) {
        self.roms.scroll_to_selected = false;
        match &mut self.state {
            AppState::Catalog(catalog) => {
                catalog.scroll_to_selected = false;
                catalog.scroll_reset = false;
                catalog.scroll_category_into_view = false;
            }
            AppState::Detail { .. } => {}
            _ => {}
        }
    }
    fn back_to_catalog(&mut self) {
        if let AppState::Detail { lightbox: Some(_), .. } = &self.state {
            if let AppState::Detail { lightbox, .. } = &mut self.state {
                *lightbox = None;
            }
            return;
        }
        if let AppState::Catalog(catalog) = &mut self.state {
            if !catalog.search_query.is_empty() || catalog.search_requested {
                catalog.search_query.clear();
                catalog.search_requested = false;
                match catalog.tab {
                    StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                    StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                    StoreTab::Categories => catalog.refresh_filter(),
                    StoreTab::Roms => {}
                }
                return;
            }
        }
        if let AppState::Detail { app, previous, .. } = &mut self.state {
            if let Some(original) = previous.apps.iter_mut().find(|other| other.id == app.id) {
                original.user_liked = app.user_liked;
                original.user_rating = app.user_rating;
                original.likes_count = app.likes_count;
                original.ratings_count = app.ratings_count;
                original.comments_count = app.comments_count;
                original.rating = app.rating;
            }
            let mut previous = std::mem::replace(previous.as_mut(), CatalogState::empty());
            previous.search_requested = false;
            match previous.tab {
                StoreTab::Library => previous.apply_install_filter(&self.installed, false),
                StoreTab::Updates => previous.apply_install_filter(&self.installed, true),
                _ => previous.refresh_filter_preserving_selection(),
            }
            self.state = AppState::Catalog(previous);
            self.audio.play(crate::audio::Sfx::OutOfDetail);
        }
    }
}
#[cfg(test)]
pub(crate) mod sort_tests {
    #[test]
    fn ps_games_row_walks_its_pills() {
        use crate::app::ui::sidebar::{sidebar_slots, SidebarSlot};
        use crate::data::Category;
        let mut state = super::CatalogState::empty();
        state.group_category_counts = vec![(Category::PsGames, 0)];
        state.sidebar_cursor = sidebar_slots(&state.group_category_counts)
            .iter()
            .position(|&s| s == SidebarSlot::Category(Category::PsGames))
            .unwrap();
        for expected in [Category::PsGames, Category::PsVitaGame, Category::PspGame, Category::Ps1Game, Category::PsGames] {
            state.apply_sidebar_slot_at_cursor();
            assert_eq!(state.category_filter, Some(expected));
        }
        assert!(Category::PsGames.matches(Category::Ps1Game));
        assert!(!Category::PsGames.matches(Category::Port));
    }

    use super::*;
    use crate::data::Category;

    pub(crate) fn entry(id: &str, source_catalog: &str, size_bytes: u64, downloads: u64, rating: f32, updated_at: &str) -> AppEntry {
        let mut e = AppEntry {
            id: id.to_owned(),
            titleid: String::new(),
            titleid_lower: String::new(),
            content_id: None,
            name: id.to_owned(),
            original_name: None,
            name_lower: String::new(),
            author: "unknown".to_owned(),
            author_lower: String::new(),
            description_lower: String::new(),
            description: String::new(),
            long_description: String::new(),
            requirements: String::new(),
            changelog: String::new(),
            release_page: None,
            category: Category::PsVitaGame,
            genres: Vec::new(),
            platform: crate::data::Platform::Vita,
            kind: String::new(),
            icon_url: None,
            cover_url: None,
            background_url: None,
            screenshot_urls: Vec::new(),
            download_url: "http://example.com".to_owned(),
            source: None,
            version: "1.0".to_owned(),
            region: None,
            zrif: None,
            source_catalog: source_catalog.to_owned(),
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
            size_bytes,
            downloads,
            rating,
            updated_at: updated_at.to_owned(),
            synced_at: String::new(),
            ratings_count: 0,
            likes_count: 0,
            comments_count: 0,
            user_liked: false,
            user_rating: None,
            overview: Vec::new(),
        };
        e.rebuild_derived();
        e
    }

    fn mixed_catalog() -> CatalogState {
        let apps = vec![
            entry("vitadb-small", "vitadb", 1_000_000, 500, 4.0, "2024-01-01"),
            entry("vitadb-big", "vitadb", 900_000_000, 5000, 4.5, "2025-06-15"),
            entry("pkgj-unknown", "nps", 0, 0, 0.0, ""),
            entry("pkgj-known", "nps", 50_000_000, 0, 0.0, ""),
        ];
        let mut catalog = CatalogState::new(apps);
        catalog.content_type_group = ContentTypeGroup::Games;
        catalog.sort_order = SortOrder::Downloads;
        catalog.sort_direction = SortDirection::Desc;
        catalog.resort();
        catalog
    }

    fn ordered_ids(catalog: &CatalogState) -> Vec<String> {
        catalog.filtered_indices.iter().map(|&i| catalog.apps[i].id.clone()).collect()
    }

    #[test]
    fn size_ascending_puts_zero_first_as_true_reversal_of_descending() {
        let mut catalog = mixed_catalog();
        catalog.set_sort(SortOrder::Size);
        catalog.set_sort(SortOrder::Size); // second press flips to Asc
        assert_eq!(catalog.sort_direction, SortDirection::Asc);
        let ids = ordered_ids(&catalog);
        assert_eq!(ids, vec!["pkgj-unknown", "vitadb-small", "pkgj-known", "vitadb-big"]);
    }

    #[test]
    fn size_descending_puts_largest_first_and_unknowns_last() {
        let mut catalog = mixed_catalog();
        catalog.set_sort(SortOrder::Size);
        assert_eq!(catalog.sort_direction, SortDirection::Desc);
        let ids = ordered_ids(&catalog);
        assert_eq!(ids, vec!["vitadb-big", "pkgj-known", "vitadb-small", "pkgj-unknown"]);
    }

    #[test]
    fn downloads_ascending_puts_zero_first_as_true_reversal_of_descending() {
        let mut catalog = mixed_catalog();
        catalog.set_sort(SortOrder::Downloads); // mode already active -> flips to Asc
        assert_eq!(catalog.sort_direction, SortDirection::Asc);
        let ids = ordered_ids(&catalog);
        assert_eq!(ids, vec!["pkgj-known", "pkgj-unknown", "vitadb-small", "vitadb-big"]);
    }

    #[test]
    fn recent_orders_by_parsed_date_with_empty_last() {
        let mut catalog = mixed_catalog();
        catalog.set_sort(SortOrder::Recent);
        let ids = ordered_ids(&catalog);
        assert_eq!(&ids[0], "vitadb-big");
        assert_eq!(&ids[1], "vitadb-small");
        assert!(ids[2] == "pkgj-known" || ids[2] == "pkgj-unknown");
    }

    #[test]
    fn set_sort_same_mode_flips_direction_different_mode_resets_default() {
        let mut catalog = mixed_catalog();
        assert_eq!(catalog.sort_order, SortOrder::Downloads);
        assert_eq!(catalog.sort_direction, SortDirection::Desc);
        catalog.set_sort(SortOrder::Downloads);
        assert_eq!(catalog.sort_direction, SortDirection::Asc);
        catalog.set_sort(SortOrder::Name);
        assert_eq!(catalog.sort_order, SortOrder::Name);
        assert_eq!(catalog.sort_direction, SortDirection::Asc);
    }

    #[test]
    fn sort_change_resets_selection_to_first_item() {
        let mut catalog = mixed_catalog();
        let pos = catalog.filtered_indices.iter().position(|&i| catalog.apps[i].id == "vitadb-big").unwrap();
        catalog.selected = pos;
        catalog.selection_active = true;
        catalog.set_sort(SortOrder::Name);
        assert_eq!(catalog.selected, 0);
        assert!(catalog.selection_active);
    }

    fn entry_titled(id: &str, titleid: &str, source_catalog: &str, downloads: u64) -> AppEntry {
        let mut e = entry(id, source_catalog, 1_000_000, downloads, 4.0, "2024-06-01");
        e.titleid = titleid.to_owned();
        e.name = format!("App {titleid}");
        e.rebuild_derived();
        e
    }

    fn twin_catalog() -> CatalogState {
        let mut nps = entry_titled("nps-same-tid", "RETROARCH", "vitaforge", 0);
        nps.platform = crate::data::Platform::NpsVita;
        nps.rebuild_derived();
        let apps = vec![
            entry_titled("official-ra", "RETROARCH", "vitaforge", 100),
            entry_titled("dbtoo-ra", "RETROARCH", "vitaforge", 9_999),
            entry_titled("dbtoo-only", "ONLYTOO", "vitaforge", 50),
            nps,
        ];
        let mut catalog = CatalogState::new(apps);
        catalog.content_type_group = ContentTypeGroup::Games;
        catalog.sort_order = SortOrder::Downloads;
        catalog.sort_direction = SortDirection::Desc;
        catalog.resort();
        catalog
    }

    #[test]
    fn all_catalogs_collapses_homebrew_twins() {
        let catalog = twin_catalog();
        let ids = ordered_ids(&catalog);
        // Same titleid: higher downloads wins; commercial NPS twin stays separate.
        assert!(ids.contains(&"dbtoo-ra".to_owned()));
        assert!(!ids.contains(&"official-ra".to_owned()));
        assert!(ids.contains(&"dbtoo-only".to_owned()));
        assert!(ids.contains(&"nps-same-tid".to_owned()));
    }
    #[test]
    fn the_all_catalogs_count_matches_the_collapsed_grid() {
        let mut catalog = twin_catalog();
        catalog.recompute_dropdown_counts();
        assert_eq!(catalog.total_unique_count, ordered_ids(&catalog).len());
        assert_eq!(catalog.source_scoped_count, catalog.total_unique_count);
    }

    #[test]
    fn collapse_does_not_merge_nps_with_homebrew() {
        let mut nps = entry_titled("nps", "PCSF00092", "vitaforge", 0);
        nps.platform = crate::data::Platform::NpsVita;
        nps.rebuild_derived();
        let apps = vec![
            entry_titled("hb", "PCSF00092", "vitaforge", 10),
            nps,
        ];
        let mut catalog = CatalogState::new(apps);
        catalog.content_type_group = ContentTypeGroup::Games;
        catalog.sort_order = SortOrder::Name;
        catalog.sort_direction = SortDirection::Asc;
        catalog.resort();
        let ids = ordered_ids(&catalog);
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"hb".to_owned()));
        assert!(ids.contains(&"nps".to_owned()));
    }

    #[test]
    fn replace_apps_preserves_selected_app_even_when_vec_order_changes() {
        let mk = |id: &str, updated_at: &str| {
            let mut e = entry(id, "vitadb", 100, 10, 4.0, updated_at);
            e.category = data::Category::Port;
            e.rebuild_derived();
            e
        };
        let mut state = CatalogState::new(vec![
            mk("newest", "2026-05-01"),
            mk("middle", "2025-05-01"),
            mk("oldest", "2024-05-01"),
        ]);
        state.selected = 0;
        state.selection_active = true;
        // Revalidation arrives with reversed vec order + one extra item.
        state.replace_apps(vec![
            mk("oldest", "2024-05-01"),
            mk("middle", "2025-05-01"),
            mk("newest", "2026-05-01"),
            mk("extra", "2023-01-01"),
        ]);
        let selected_idx = state.filtered_indices[state.selected];
        assert_eq!(state.apps[selected_idx].id, "newest");
        assert_eq!(state.selected, 0);
    }

    #[test]
    fn moving_through_the_sidebar_keeps_the_platform() {
        use crate::app::ui::sidebar::{sidebar_slots, SidebarSlot};
        use crate::data::Category;
        let mut state = CatalogState::new(vec![entry("1", "vitadb", 10, 100, 4.0, "2026-01-01")]);
        state.group_category_counts = vec![(Category::PsVitaGame, 1), (Category::Port, 0)];
        state.category_filter = Some(Category::PsVitaGame);
        state.sync_sidebar_cursor();
        let featured = sidebar_slots(&state.group_category_counts).iter().position(|&s| s == SidebarSlot::Featured).unwrap();
        while state.sidebar_cursor < featured {
            assert!(state.move_sidebar_cursor(1));
        }
        assert_eq!(state.category_filter, Some(Category::PsVitaGame));
        state.apply_sidebar_slot_at_cursor();
        assert_eq!(state.category_filter, Some(Category::PsVitaGame));
        assert_eq!(state.sort_order, SortOrder::Rating);
    }

    #[test]
    fn install_filter_respects_search_query_and_sort_order() {
        let mut a = entry("1", "vitadb", 10, 100, 4.0, "2026-01-01");
        a.name = "Alpha Tool".to_owned();
        a.titleid = "ALPH00001".to_owned();
        a.rebuild_derived();

        let mut b = entry("2", "vitadb", 20, 500, 5.0, "2026-02-01");
        b.name = "Beta Game".to_owned();
        b.titleid = "BETA00002".to_owned();
        b.rebuild_derived();

        let installed = crate::install::installed::InstalledIndex::new();
        installed.mark_installed(&crate::install::installed::index_key(&a));
        installed.mark_installed(&crate::install::installed::index_key(&b));

        let mut state = CatalogState::new(vec![a, b]);
        state.apply_store_tab(StoreTab::Library, &installed);
        assert_eq!(state.filtered_indices.len(), 2);

        state.search_query = "beta".to_owned();
        state.apply_install_filter(&installed, false);
        assert_eq!(state.filtered_indices.len(), 1);
        assert_eq!(state.apps[state.filtered_indices[0]].id, "2");
    }

}

#[cfg(test)]
mod precache_tests {
    use super::sort_tests::entry;
    use super::*;

    fn art(platform: crate::data::Platform, icon: Option<&str>, cover: Option<&str>) -> AppEntry {
        let mut e = entry("x", "nps", 0, 0, 0.0, "");
        e.platform = platform;
        e.icon_url = icon.map(str::to_owned);
        e.cover_url = cover.map(str::to_owned);
        e
    }

    #[test]
    fn commercial_entries_precache_their_cover_not_a_missing_icon() {
        let nps = art(crate::data::Platform::NpsVita, None, Some("https://x/cover.jpg"));
        assert_eq!(tile_art_url(&nps), Some("https://x/cover.jpg"));

        let urls = precache_art_urls(&[nps]);
        assert_eq!(urls, vec!["https://x/cover.jpg".to_owned()]);
    }

    #[test]
    fn homebrew_still_prefers_its_curated_icon() {
        let hb = art(
            crate::data::Platform::Vita,
            Some("https://x/icon.png"),
            Some("https://x/cover.jpg"),
        );
        assert_eq!(tile_art_url(&hb), Some("https://x/icon.png"));
    }

    #[test]
    fn precache_is_capped_so_one_launch_cannot_burn_the_request_window() {
        let apps: Vec<AppEntry> = (0..MAX_PRECACHE_PER_LAUNCH * 3)
            .map(|_| art(crate::data::Platform::NpsVita, None, Some("https://x/c.jpg")))
            .collect();
        assert_eq!(precache_art_urls(&apps).len(), MAX_PRECACHE_PER_LAUNCH);
    }
}

/// Preselects the extra language matching the app's UI language, else the default (0).
fn preferred_data_language(app: &AppEntry, ui: crate::app::i18n::Language) -> usize {
    use crate::app::i18n::Language;
    let code = match ui {
        Language::English => "en",
        Language::Spanish => "es",
        Language::French => "fr",
        Language::Italian => "it",
        Language::Portuguese => "pt",
    };
    app.game_data_languages
        .iter()
        .position(|l| l.language.split('-').next() == Some(code))
        .map_or(0, |i| i + 1)
}

#[cfg(test)]
mod data_language_tests {
    use super::preferred_data_language;
    use crate::app::i18n::Language;
    use crate::data::GameDataLanguage;

    #[test]
    fn preselects_ui_language_or_default() {
        let mut app = super::sort_tests::entry("1", "vitadb", 0, 0, 0.0, "");
        let lang = |code: &str| GameDataLanguage {
            language: code.to_owned(),
            url: format!("https://h/{code}.zip"),
            extract_path: None,
            size_bytes: 0,
        };
        assert_eq!(preferred_data_language(&app, Language::Spanish), 0);
        app.game_data_languages = vec![lang("ja"), lang("es")];
        assert_eq!(preferred_data_language(&app, Language::Spanish), 2);
        assert_eq!(preferred_data_language(&app, Language::French), 0);
    }
}

fn plugin_entries(apps: &[AppEntry]) -> Vec<AppEntry> {
    apps.iter().filter(|app| app.platform == crate::data::Platform::Plugin).cloned().collect()
}

/// Closes an open choice list; reverts any unconfirmed theme preview.
fn close_settings_sub(nav: &mut ui::settings::SettingsNav) {
    if nav.sub == Some(ui::settings::SubPage::Theme) {
        ui::theme::set_theme(nav.theme_before);
    }
    nav.sub = None;
    nav.moving = false;
}

#[cfg(test)]
mod home_tests {
    use super::*;

    #[test]
    fn home_drops_filters_picked_elsewhere() {
        let mut state = CatalogState::empty();
        state.category_filter = Some(data::Category::Utility);
        state.genre_filter = Some("Racing".to_owned());
        state.favorites_filter = true;
        state.sort_order = SortOrder::Name;
        state.set_content_type_group(ContentTypeGroup::Home);
        assert_eq!((state.category_filter, state.genre_filter, state.favorites_filter), (None, None, false));
        assert_eq!(state.sort_order, SortOrder::Recent);
    }

    #[test]
    fn home_excludes_ps_games_and_themes() {
        use data::Category;
        for excluded in [Category::PsGames, Category::PsVitaGame, Category::PspGame, Category::Ps1Game, Category::Theme] {
            assert!(!ContentTypeGroup::Home.contains(excluded), "{excluded:?} must not appear in Home");
        }
        for included in [Category::Port, Category::Original, Category::Utility, Category::Tool, Category::Emulator, Category::Plugin] {
            assert!(ContentTypeGroup::Home.contains(included), "{included:?} should appear in Home");
        }
    }
}
