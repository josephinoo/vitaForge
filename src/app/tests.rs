//! Unit tests for `app` (each module keeps its own `use super::*`).

use super::*;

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
    fn game_data_filter_keeps_only_apps_with_data() {
        let mut catalog = mixed_catalog();
        catalog.recompute_dropdown_counts();
        assert!(catalog.genre_counts.is_empty());
        catalog.apps[1].data_url = Some("http://example.com/data.zip".to_owned());
        catalog.recompute_dropdown_counts();
        assert_eq!(catalog.genre_counts, vec![(data::GAME_DATA_FILTER.to_owned(), 1)]);
        catalog.genre_filter = Some(data::GAME_DATA_FILTER.to_owned());
        catalog.refresh_filter();
        assert_eq!(ordered_ids(&catalog), vec!["vitadb-big"]);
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

    #[test]
    fn a_finished_scan_keeps_the_selected_app_in_the_library() {
        let installed = crate::install::installed::InstalledIndex::new();
        let app = |id: &str| AppEntry { titleid: format!("SCAN0000{id}"), ..entry(id, "vitadb", 0, 0, 0.0, "") };
        let mut state = CatalogState::new(vec![app("1"), app("2")]);
        state.tab = StoreTab::Library;
        for app in &state.apps {
            installed.mark_installed(&crate::install::installed::index_key(app));
        }
        state.reapply_install_filter(&installed);
        assert_eq!(state.filtered_indices.len(), 2);
        state.selected = 1;
        state.scroll_reset = false;
        let (kept, gone) = (state.selected_app_id().unwrap(), state.apps[state.filtered_indices[0]].clone());
        installed.mark_removed(&crate::install::installed::index_key(&gone));
        state.reapply_install_filter(&installed);
        assert_eq!((state.selected, state.selected_app_id()), (0, Some(kept)));
        assert!(!state.scroll_reset, "the list must not jump to the top");
    }

}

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

#[test]
fn the_splash_waits_for_everything_but_never_forever() {
    let secs = std::time::Duration::from_secs;
    assert!(home_ready(secs(1), false, true, true, true));
    assert!(!home_ready(secs(5), true, true, true, true), "still scanning");
    assert!(!home_ready(secs(5), false, true, false, true), "catalog not checked yet");
    assert!(!home_ready(secs(3), false, true, true, false), "themes on their way");
    assert!(home_ready(secs(4), false, true, true, false), "the themes site is down");
    assert!(home_ready(secs(1), false, false, false, false), "offline: nothing to wait for");
    assert!(home_ready(secs(10), true, true, false, false), "the limit wins");
}
