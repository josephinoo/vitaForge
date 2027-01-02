//! The catalog's browsing state: what is listed, filtered, sorted and focused, plus the filter picker.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeLeadFocus {
    Banner,
    Updates,
    Library,
    Downloads,
    News,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FocusPane {
    #[default]
    Grid,
    Sidebar,
    HomeLead(HomeLeadFocus),
}

/// Freeing 8000+ entries (dozens of strings each) takes long enough to drop frames.
fn drop_in_background(apps: Vec<AppEntry>) {
    let _ = std::thread::Builder::new().name("drop-catalog".into()).spawn(move || drop(apps));
}

pub struct CatalogState {
    pub apps: Vec<AppEntry>,
    pub(super) sorted_indices: Vec<usize>,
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
    pub(super) section_selected: [usize; ContentTypeGroup::ALL.len()],
}
impl CatalogState {
    pub(super) fn new(apps: Vec<AppEntry>) -> Self {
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
    pub(super) fn empty() -> Self {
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
    pub(super) fn append_themes(&mut self, themes: Vec<AppEntry>) -> Vec<AppEntry> {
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
    pub(super) fn replace_apps(&mut self, apps: Vec<AppEntry>) {
        // A background revalidation usually brings nothing new; skip the re-sort and re-filter then.
        let unchanged = self.apps.len() == apps.len()
            && self.apps.iter().zip(&apps).all(|(a, b)| {
                a.id == b.id && a.version == b.version && a.hash == b.hash && a.download_url == b.download_url
            });
        if unchanged {
            drop_in_background(apps);
            return;
        }
        let selected_id = self.selected_app_id();
        drop_in_background(std::mem::replace(&mut self.apps, apps));
        self.sorted_indices = self.sort_order_indices();
        self.recompute_dropdown_counts();
        self.refresh_filter_preserving_id(selected_id);
    }
    pub(super) fn apply_store_tab(&mut self, tab: StoreTab, installed: &crate::install::installed::InstalledIndex) {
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
    /// Lists Library or Updates again after a scan, keeping the selected app selected.
    pub(super) fn reapply_install_filter(&mut self, installed: &crate::install::installed::InstalledIndex) {
        let (id, active, before) = (self.selected_app_id(), self.selection_active, self.filtered_indices.clone());
        let reset = self.scroll_reset;
        self.apply_install_filter(installed, self.tab == StoreTab::Updates);
        if self.filtered_indices == before {
            (self.selection_active, self.scroll_reset) = (active, reset);
        }
        if let Some(pos) = id.and_then(|id| self.filtered_indices.iter().position(|&i| self.apps[i].id == id)) {
            (self.selected, self.selection_active, self.scroll_reset) = (pos, active, reset);
        }
    }
    pub(super) fn apply_install_filter(&mut self, installed: &crate::install::installed::InstalledIndex, updates_only: bool) {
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
    pub(super) fn matches_query(app: &AppEntry, query: &str) -> bool {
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
    pub(super) fn sort_order_indices(&self) -> Vec<usize> {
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
    pub(super) fn set_sort(&mut self, sort: SortOrder) {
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
    pub(super) fn flip_sort_direction(&mut self) {
        self.sort_direction = self.sort_direction.flipped();
        self.resort();
        let mut settings = data::settings::load();
        settings.sort_order = self.sort_order;
        settings.sort_direction = self.sort_direction;
        data::settings::save(&settings);
    }
    pub(super) fn resort(&mut self) {
        self.sorted_indices = self.sort_order_indices();
        self.recompute_dropdown_counts();
        self.refresh_filter();
    }
    pub(super) fn selected_app_id(&self) -> Option<String> {
        self.selection_active
            .then(|| self.filtered_indices.get(self.selected).copied())
            .flatten()
            .and_then(|idx| self.apps.get(idx))
            .map(|app| app.id.clone())
    }
    pub(super) fn refresh_filter_preserving_selection(&mut self) {
        let selected_id = self.selected_app_id();
        self.refresh_filter_preserving_id(selected_id);
    }
    pub(super) fn refresh_filter_preserving_id(&mut self, selected_id: Option<String>) {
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
    pub(super) fn refresh_filter(&mut self) {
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
                    if genre == data::GAME_DATA_FILTER {
                        return app.has_game_data();
                    }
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
    pub(super) fn recompute_dropdown_counts(&mut self) {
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
        let with_data = visible
            .iter()
            .filter(|&&i| ContentTypeGroup::Games.contains(apps[i].category) && apps[i].has_game_data())
            .count();
        self.genre_counts = (with_data > 0)
            .then(|| (data::GAME_DATA_FILTER.to_owned(), with_data))
            .into_iter()
            .chain(genres)
            .collect();
        self.recompute_group_counts();
    }

    pub(super) fn recompute_group_counts(&mut self) {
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

    pub(super) fn move_selection(&mut self, delta: isize) -> bool {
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

    pub(super) fn enter_sidebar(&mut self) {
        if !self.shows_sidebar() {
            return;
        }
        self.sync_sidebar_cursor();
        self.focus_pane = FocusPane::Sidebar;
    }

    /// False when the grid is empty: focus stays put so something is always highlighted.
    pub(super) fn leave_sidebar(&mut self) -> bool {
        if self.filtered_indices.is_empty() {
            return false;
        }
        self.focus_pane = FocusPane::Grid;
        self.selection_active = true;
        true
    }

    pub(super) fn move_sidebar_cursor(&mut self, delta: isize) -> bool {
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

    pub(super) fn apply_sidebar_slot_at_cursor(&mut self) {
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

    pub(super) fn ensure_sort(&mut self, sort: SortOrder) {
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

    pub(super) fn set_content_type_group(&mut self, group: ContentTypeGroup) {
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
            self.refresh_filter(); // Home filters inside `resort`: once is enough
        }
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

    pub(super) fn cycle_category_filter(&mut self) {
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

    pub(super) fn set_favorites_filter(&mut self, on: bool) {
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

pub(super) const PICKER_PAGE: usize = 8;

/// Up/down wrap, left/right jump a page and stop at the ends.
pub(super) fn picker_step(cursor: usize, len: usize, input: InputCommand) -> usize {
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
    pub(super) fn wraps_and_pages() {
        assert_eq!(picker_step(0, 24, InputCommand::MoveUp), 23);
        assert_eq!(picker_step(23, 24, InputCommand::MoveDown), 0);
        assert_eq!(picker_step(3, 24, InputCommand::MoveLeft), 0);
        assert_eq!(picker_step(20, 24, InputCommand::MoveRight), 23);
    }
}

/// L/R walk the header left to right and wrap.
pub(super) fn ring_step(current: usize, len: usize, forward: bool) -> usize {
    (current + if forward { 1 } else { len - 1 }) % len
}

#[cfg(test)]
mod ring_tests {
    use super::ring_step;
    #[test]
    pub(super) fn wraps_and_is_symmetric() {
        assert_eq!(ring_step(8, 9, true), 0);
        assert_eq!(ring_step(0, 9, false), 8);
        assert_eq!(ring_step(ring_step(3, 9, true), 9, false), 3);
    }
}

pub(super) fn is_collapsible_homebrew(app: &AppEntry) -> bool {
    !app.titleid_lower.is_empty() && !app.platform.is_commercial()
}

pub(super) fn prefers_homebrew_candidate(apps: &[AppEntry], candidate: usize, incumbent: usize) -> bool {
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

pub(super) fn collapse_homebrew_duplicates(apps: &[AppEntry], indices: Vec<usize>) -> Vec<usize> {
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
