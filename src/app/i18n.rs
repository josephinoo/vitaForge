use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
const EN_US_FTL: &str = include_str!("i18n/en-US.ftl");
const ES_ES_FTL: &str = include_str!("i18n/es-ES.ftl");
const FR_FR_FTL: &str = include_str!("i18n/fr-FR.ftl");
const IT_IT_FTL: &str = include_str!("i18n/it-IT.ftl");
const PT_PT_FTL: &str = include_str!("i18n/pt-PT.ftl");
const PT_BR_FTL: &str = include_str!("i18n/pt-BR.ftl");
const DE_DE_FTL: &str = include_str!("i18n/de-DE.ftl");
const RU_RU_FTL: &str = include_str!("i18n/ru-RU.ftl");
const ZH_CN_FTL: &str = include_str!("i18n/zh-CN.ftl");
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Language {
    English,
    Spanish,
    French,
    Italian,
    Portuguese,
    PortugueseBrazil,
    German,
    Russian,
    Chinese,
}
impl Language {
    pub const ALL: [Self; 9] = [
        Self::Spanish,
        Self::English,
        Self::French,
        Self::Italian,
        Self::Portuguese,
        Self::PortugueseBrazil,
        Self::German,
        Self::Russian,
        Self::Chinese,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Spanish => "Español",
            Self::English => "English",
            Self::French => "Français",
            Self::Italian => "Italiano",
            Self::Portuguese => "Português (Portugal)",
            Self::PortugueseBrazil => "Português (Brasil)",
            Self::German => "Deutsch",
            Self::Russian => "Русский",
            Self::Chinese => "简体中文",
        }
    }
    /// The language key news are published under ("es", "en"...).
    pub fn code(self) -> &'static str {
        match self {
            Self::Spanish => "es",
            Self::English => "en",
            Self::French => "fr",
            Self::Italian => "it",
            Self::Portuguese | Self::PortugueseBrazil => "pt",
            Self::German => "de",
            Self::Russian => "ru",
            Self::Chinese => "zh",
        }
    }
    pub fn detect() -> Self {
        #[cfg(target_os = "vita")]
        {
            let mut lang: i32 = 0;
            // SAFETY: `lang` is a live i32 the call only writes to.
            unsafe {
                if vitasdk_sys::sceAppUtilSystemParamGetInt(
                    vitasdk_sys::SCE_SYSTEM_PARAM_ID_LANG as u32,
                    &mut lang,
                ) == 0 {
                    match lang as u32 {
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_SPANISH => return Language::Spanish,
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_FRENCH => return Language::French,
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_ITALIAN => return Language::Italian,
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_PORTUGUESE_PT => return Language::Portuguese,
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_PORTUGUESE_BR => return Language::PortugueseBrazil,
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_GERMAN => return Language::German,
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_RUSSIAN => return Language::Russian,
                        vitasdk_sys::SCE_SYSTEM_PARAM_LANG_CHINESE_S
                        | vitasdk_sys::SCE_SYSTEM_PARAM_LANG_CHINESE_T => return Language::Chinese,
                        _ => {}
                    }
                }
            }
        }
        if let Ok(sys_lang) = std::env::var("LANG").or_else(|_| std::env::var("LC_ALL")) {
            let lower = sys_lang.to_lowercase();
            if lower.starts_with("pt_br") || lower.starts_with("pt-br") {
                return Language::PortugueseBrazil;
            }
            match lower.get(..2) {
                Some("es") => return Language::Spanish,
                Some("fr") => return Language::French,
                Some("it") => return Language::Italian,
                Some("pt") => return Language::Portuguese,
                Some("de") => return Language::German,
                Some("ru") => return Language::Russian,
                Some("zh") => return Language::Chinese,
                _ => {}
            }
        }
        Language::English
    }
    fn strings<R>(self, f: impl FnOnce(&LocalizedStrings) -> R) -> R {
        thread_local! {
            static EN: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("en-US", EN_US_FTL));
            static ES: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("es-ES", ES_ES_FTL));
            static FR: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("fr-FR", FR_FR_FTL));
            static IT: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("it-IT", IT_IT_FTL));
            static PT: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("pt-PT", PT_PT_FTL));
            static PT_BR: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("pt-BR", PT_BR_FTL));
            static DE: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("de-DE", DE_DE_FTL));
            static RU: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("ru-RU", RU_RU_FTL));
            static ZH: LocalizedStrings = LocalizedStrings::resolve(&build_bundle("zh-CN", ZH_CN_FTL));
        }
        match self {
            Language::English => EN.with(f),
            Language::Spanish => ES.with(f),
            Language::French => FR.with(f),
            Language::Italian => IT.with(f),
            Language::Portuguese => PT.with(f),
            Language::PortugueseBrazil => PT_BR.with(f),
            Language::German => DE.with(f),
            Language::Russian => RU.with(f),
            Language::Chinese => ZH.with(f),
        }
    }
    fn with_bundle<R>(self, f: impl FnOnce(&FluentBundle<FluentResource>) -> R) -> R {
        thread_local! {
            static EN_BUNDLE: FluentBundle<FluentResource> = build_bundle("en-US", EN_US_FTL);
            static ES_BUNDLE: FluentBundle<FluentResource> = build_bundle("es-ES", ES_ES_FTL);
            static FR_BUNDLE: FluentBundle<FluentResource> = build_bundle("fr-FR", FR_FR_FTL);
            static IT_BUNDLE: FluentBundle<FluentResource> = build_bundle("it-IT", IT_IT_FTL);
            static PT_BUNDLE: FluentBundle<FluentResource> = build_bundle("pt-PT", PT_PT_FTL);
            static PT_BR_BUNDLE: FluentBundle<FluentResource> = build_bundle("pt-BR", PT_BR_FTL);
            static DE_BUNDLE: FluentBundle<FluentResource> = build_bundle("de-DE", DE_DE_FTL);
            static RU_BUNDLE: FluentBundle<FluentResource> = build_bundle("ru-RU", RU_RU_FTL);
            static ZH_BUNDLE: FluentBundle<FluentResource> = build_bundle("zh-CN", ZH_CN_FTL);
        }
        match self {
            Language::English => EN_BUNDLE.with(f),
            Language::Spanish => ES_BUNDLE.with(f),
            Language::French => FR_BUNDLE.with(f),
            Language::Italian => IT_BUNDLE.with(f),
            Language::Portuguese => PT_BUNDLE.with(f),
            Language::PortugueseBrazil => PT_BR_BUNDLE.with(f),
            Language::German => DE_BUNDLE.with(f),
            Language::Russian => RU_BUNDLE.with(f),
            Language::Chinese => ZH_BUNDLE.with(f),
        }
    }
    pub fn tr(self, id: &str) -> String {
        self.with_bundle(|bundle| format_message(bundle, id, None))
    }
    pub fn tr_args(self, id: &str, values: &[(&str, &str)]) -> String {
        let mut args = FluentArgs::new();
        for (key, value) in values {
            args.set(*key, value.to_string());
        }
        self.with_bundle(|bundle| format_message(bundle, id, Some(&args)))
    }
    pub fn apps_count(self, count: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("count", count);
        self.with_bundle(|bundle| format_message(bundle, "apps-count", Some(&args)))
    }
    pub fn category_label(self, cat: Option<crate::data::Category>) -> &'static str {
        self.strings(|s| match cat {
            None => s.category_all,
            Some(c) => match c {
                crate::data::Category::Emulator => s.category_emulator,
                crate::data::Category::Original => s.category_original,
                crate::data::Category::PsVitaGame => s.category_ps_vita_game,
                crate::data::Category::Ps1Game => s.category_ps1_game,
                crate::data::Category::PspGame => s.category_psp_game,
                crate::data::Category::Plugin => s.category_plugin,
                crate::data::Category::Theme => s.category_theme,
                crate::data::Category::Port => s.category_port,
                crate::data::Category::Tool => s.category_tool,
                crate::data::Category::Utility => s.category_utility,
                crate::data::Category::Other => s.category_other,
                crate::data::Category::PsGames => s.sidebar_ps_games,
            },
        })
    }
    pub fn genre_label(self, genre: &str) -> String {
        let message_id = match genre.trim().to_ascii_lowercase().as_str() {
            "adventure" => Some("genre-adventure"),
            "arcade" => Some("genre-arcade"),
            "card & board game" => Some("genre-card-board"),
            "fighting" => Some("genre-fighting"),
            "hack and slash/beat 'em up" => Some("genre-hack-slash"),
            "indie" => Some("genre-indie"),
            "music" => Some("genre-music"),
            "pinball" => Some("genre-pinball"),
            "platform" | "platformer" => Some("genre-platform"),
            "role-playing (rpg)" | "rpg" => Some("genre-rpg"),
            "racing" => Some("genre-racing"),
            "shooter" => Some("genre-shooter"),
            "simulation" | "simulator" => Some("genre-simulation"),
            "sports" | "sport" => Some("genre-sports"),
            "strategy" => Some("genre-strategy"),
            "puzzle" => Some("genre-puzzle"),
            "action" => Some("genre-action"),
            "family" => Some("genre-family"),
            "educational" => Some("genre-educational"),
            crate::data::GAME_DATA_FILTER => Some("genre-game-data"),
            "other" => Some("genre-other"),
            "point-and-click" => Some("genre-point-and-click"),
            "quiz/trivia" => Some("genre-quiz-trivia"),
            "real time strategy (rts)" => Some("genre-rts"),
            "tactical" => Some("genre-tactical"),
            "turn-based strategy (tbs)" => Some("genre-tbs"),
            "visual novel" => Some("genre-visual-novel"),
            _ => None,
        };
        message_id.map_or_else(|| genre.to_owned(), |id| self.with_bundle(|bundle| format_message(bundle, id, None)))
    }
    pub fn region_label(self, region: &str) -> String {
        let message_id = match region.trim().to_ascii_lowercase().as_str() {
            "usa" => Some("region-usa"),
            "europe" => Some("region-europe"),
            "japan" => Some("region-japan"),
            "world" => Some("region-world"),
            "spain" => Some("region-spain"),
            "france" => Some("region-france"),
            "germany" => Some("region-germany"),
            "italy" => Some("region-italy"),
            "united kingdom" => Some("region-united-kingdom"),
            "australia" => Some("region-australia"),
            "canada" => Some("region-canada"),
            "brazil" => Some("region-brazil"),
            "mexico" => Some("region-mexico"),
            "china" => Some("region-china"),
            "korea" => Some("region-korea"),
            "taiwan" => Some("region-taiwan"),
            "netherlands" => Some("region-netherlands"),
            "russia" => Some("region-russia"),
            "sweden" => Some("region-sweden"),
            "denmark" => Some("region-denmark"),
            "finland" => Some("region-finland"),
            "norway" => Some("region-norway"),
            "greece" => Some("region-greece"),
            "scandinavia" => Some("region-scandinavia"),
            "unknown" => Some("region-unknown"),
            _ => None,
        };
        message_id.map_or_else(|| region.to_owned(), |id| self.with_bundle(|bundle| format_message(bundle, id, None)))
    }
    pub fn all_genres_label(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "genre-all", None))
    }
    pub fn sort_by_prefix(self) -> &'static str {
        self.strings(|s| s.sort_by_prefix)
    }
    pub fn sort_label(self, sort: crate::data::SortOrder) -> &'static str {
        self.strings(|s| match sort {
            crate::data::SortOrder::Downloads => s.sort_downloads,
            crate::data::SortOrder::Rating => s.sort_rating,
            crate::data::SortOrder::Recent => s.sort_recent,
            crate::data::SortOrder::Size => s.sort_size,
            crate::data::SortOrder::Name => s.sort_name,
        })
    }
    pub fn search_placeholder(self) -> &'static str {
        self.strings(|s| s.search_placeholder)
    }
    pub fn no_results(self) -> &'static str {
        self.strings(|s| s.no_results)
    }
    pub fn no_results_sub(self) -> &'static str {
        self.strings(|s| s.no_results_sub)
    }
    pub fn featured_label(self) -> &'static str {
        self.strings(|s| s.featured_label)
    }
    pub fn view_details_label(self) -> &'static str {
        self.strings(|s| s.view_details_label)
    }
    pub fn install(self) -> &'static str {
        self.strings(|s| s.install)
    }
    pub fn reinstall(self) -> &'static str {
        self.strings(|s| s.reinstall)
    }
    pub fn update(self) -> &'static str {
        self.strings(|s| s.update)
    }
    pub fn installed(self) -> &'static str {
        self.strings(|s| s.installed)
    }
    pub fn update_available(self) -> &'static str {
        self.strings(|s| s.update_available)
    }
    pub fn installed_version(self) -> &'static str {
        self.strings(|s| s.installed_version)
    }
    pub fn plugin_manual_note(self) -> &'static str {
        self.strings(|s| s.plugin_manual_note)
    }
    pub fn release_page(self) -> &'static str {
        self.strings(|s| s.release_page)
    }
    pub fn download(self) -> &'static str {
        self.strings(|s| s.download)
    }
    pub fn requirements(self) -> &'static str {
        self.strings(|s| s.requirements)
    }
    pub fn changelog(self) -> &'static str {
        self.strings(|s| s.changelog)
    }
    pub fn needs_game_data(self) -> &'static str {
        self.strings(|s| s.needs_game_data)
    }
    pub fn game_data_badge(self) -> &'static str {
        self.strings(|s| s.game_data_badge)
    }
    pub fn overview(self) -> &'static str {
        self.strings(|s| s.overview)
    }
    pub fn needs_nonpdrm(self) -> &'static str {
        self.strings(|s| s.needs_nonpdrm)
    }
    pub fn description(self) -> &'static str {
        self.strings(|s| s.description)
    }
    pub fn technical_info(self) -> &'static str {
        self.strings(|s| s.technical_info)
    }
    pub fn version(self) -> &'static str {
        self.strings(|s| s.version)
    }
    pub fn size(self) -> &'static str {
        self.strings(|s| s.size)
    }
    pub fn downloads(self) -> &'static str {
        self.strings(|s| s.downloads)
    }
    pub fn rating(self) -> &'static str {
        self.strings(|s| s.rating)
    }
    pub fn updated(self) -> &'static str {
        self.strings(|s| s.updated)
    }
    pub fn community(self) -> &'static str {
        self.strings(|s| s.community)
    }
    pub fn your_rating(self) -> &'static str {
        self.strings(|s| s.your_rating)
    }
    pub fn ratings_count(self) -> &'static str {
        self.strings(|s| s.ratings_count)
    }
    pub fn comments(self) -> &'static str {
        self.strings(|s| s.comments)
    }
    pub fn tab_community(self) -> &'static str {
        self.strings(|s| s.tab_community)
    }
    pub fn tab_verified(self) -> &'static str {
        self.strings(|s| s.tab_verified)
    }
    pub fn game_score(self) -> &'static str {
        self.strings(|s| s.game_score)
    }
    pub fn verify_button(self) -> &'static str {
        self.strings(|s| s.verify_button)
    }
    pub fn verify_submit(self) -> &'static str {
        self.strings(|s| s.verify_submit)
    }
    pub fn verify_installs(self) -> &'static str {
        self.strings(|s| s.verify_installs)
    }
    pub fn verify_works(self) -> &'static str {
        self.strings(|s| s.verify_works)
    }
    pub fn verifiers_count(self) -> &'static str {
        self.strings(|s| s.verifiers_count)
    }
    pub fn no_verified_comments(self) -> &'static str {
        self.strings(|s| s.no_verified_comments)
    }
    pub fn ago_now(self) -> &'static str {
        self.strings(|s| s.ago_now)
    }
    pub fn ago_min(self) -> &'static str {
        self.strings(|s| s.ago_min)
    }
    pub fn ago_hour(self) -> &'static str {
        self.strings(|s| s.ago_hour)
    }
    pub fn ago_day(self) -> &'static str {
        self.strings(|s| s.ago_day)
    }
    pub fn verify_add(self) -> &'static str {
        self.strings(|s| s.verify_add)
    }
    pub fn verify_score_field(self) -> &'static str {
        self.strings(|s| s.verify_score_field)
    }
    pub fn verify_note_field(self) -> &'static str {
        self.strings(|s| s.verify_note_field)
    }
    pub fn verify_yours(self) -> &'static str {
        self.strings(|s| s.verify_yours)
    }
    pub fn reply_comment(self) -> &'static str {
        self.strings(|s| s.reply_comment)
    }
    pub fn add_comment(self) -> &'static str {
        self.strings(|s| s.add_comment)
    }
    pub fn loading_comments(self) -> &'static str {
        self.strings(|s| s.loading_comments)
    }
    pub fn no_comments_yet(self) -> &'static str {
        self.strings(|s| s.no_comments_yet)
    }
    pub fn back(self) -> &'static str {
        self.strings(|s| s.back)
    }
    pub fn settings_title(self) -> &'static str {
        self.strings(|s| s.settings_title)
    }
    pub fn settings_credits(self) -> &'static str {
        self.strings(|s| s.settings_credits)
    }
    pub fn credits_body(self) -> &'static str {
        self.strings(|s| s.credits_body)
    }
    pub fn language_label(self) -> &'static str {
        self.strings(|s| s.language_label)
    }
    pub fn settings_appearance(self) -> &'static str {
        self.strings(|s| s.settings_appearance)
    }
    pub fn settings_about(self) -> &'static str {
        self.strings(|s| s.settings_about)
    }
    pub fn settings_theme(self) -> &'static str {
        self.strings(|s| s.settings_theme)
    }
    pub fn settings_theme_hint(self) -> &'static str {
        self.strings(|s| s.settings_theme_hint)
    }
    pub fn settings_theme_preview(self) -> &'static str {
        self.strings(|s| s.settings_theme_preview)
    }
    pub fn settings_language_hint(self) -> &'static str {
        self.strings(|s| s.settings_language_hint)
    }
    pub fn settings_notifications_hint(self) -> &'static str {
        self.strings(|s| s.settings_notifications_hint)
    }
    pub fn settings_cache(self) -> &'static str {
        self.strings(|s| s.settings_cache)
    }
    pub fn settings_clear_icons_hint(self) -> &'static str {
        self.strings(|s| s.settings_clear_icons_hint)
    }
    pub fn settings_clear_catalog_hint(self) -> &'static str {
        self.strings(|s| s.settings_clear_catalog_hint)
    }
    pub fn settings_purge_hint(self) -> &'static str {
        self.strings(|s| s.settings_purge_hint)
    }
    pub fn theme_midnight(self) -> &'static str {
        self.strings(|s| s.theme_midnight)
    }
    pub fn theme_obsidian(self) -> &'static str {
        self.strings(|s| s.theme_obsidian)
    }
    pub fn theme_oled_black(self) -> &'static str {
        self.strings(|s| s.theme_oled_black)
    }
    pub fn theme_aurora(self) -> &'static str {
        self.strings(|s| s.theme_aurora)
    }
    pub fn theme_sunset(self) -> &'static str {
        self.strings(|s| s.theme_sunset)
    }
    pub fn theme_high_contrast(self) -> &'static str {
        self.strings(|s| s.theme_high_contrast)
    }
    pub fn theme_vita_classic(self) -> &'static str {
        self.strings(|s| s.theme_vita_classic)
    }
    pub fn theme_graphite(self) -> &'static str {
        self.strings(|s| s.theme_graphite)
    }
    pub fn theme_forest(self) -> &'static str {
        self.strings(|s| s.theme_forest)
    }
    pub fn theme_nebula(self) -> &'static str {
        self.strings(|s| s.theme_nebula)
    }
    pub fn theme_sakura(self) -> &'static str {
        self.strings(|s| s.theme_sakura)
    }
    pub fn theme_mocha(self) -> &'static str {
        self.strings(|s| s.theme_mocha)
    }
    pub fn theme_tokyo_night(self) -> &'static str {
        self.strings(|s| s.theme_tokyo_night)
    }
    pub fn theme_catppuccin(self) -> &'static str {
        self.strings(|s| s.theme_catppuccin)
    }
    pub fn theme_nord(self) -> &'static str {
        self.strings(|s| s.theme_nord)
    }
    pub fn theme_gruvbox(self) -> &'static str {
        self.strings(|s| s.theme_gruvbox)
    }
    pub fn theme_dracula(self) -> &'static str {
        self.strings(|s| s.theme_dracula)
    }
    pub fn theme_rose_pine(self) -> &'static str {
        self.strings(|s| s.theme_rose_pine)
    }
    pub fn theme_everforest(self) -> &'static str {
        self.strings(|s| s.theme_everforest)
    }
    pub fn theme_kanagawa(self) -> &'static str {
        self.strings(|s| s.theme_kanagawa)
    }
    pub fn theme_daylight(self) -> &'static str {
        self.strings(|s| s.theme_daylight)
    }
    pub fn theme_paper(self) -> &'static str {
        self.strings(|s| s.theme_paper)
    }
    pub fn theme_latte(self) -> &'static str {
        self.strings(|s| s.theme_latte)
    }
    pub fn settings_account(self) -> &'static str {
        self.strings(|s| s.settings_account)
    }
    pub fn settings_general(self) -> &'static str {
        self.strings(|s| s.settings_general)
    }
    pub fn settings_purge_confirm(self) -> &'static str {
        self.strings(|s| s.settings_purge_confirm)
    }
    pub fn cancel_confirm(self) -> &'static str {
        self.strings(|s| s.cancel_confirm)
    }
    pub fn plugin_pending(self) -> &'static str {
        self.strings(|s| s.plugin_pending)
    }
    pub fn btn_settings(self) -> &'static str {
        self.strings(|s| s.btn_settings)
    }
    pub fn btn_choose(self) -> &'static str {
        self.strings(|s| s.btn_choose)
    }
    pub fn settings_free_space(self) -> &'static str {
        self.strings(|s| s.settings_free_space)
    }
    pub fn settings_storage(self) -> &'static str {
        self.strings(|s| s.settings_storage)
    }
    pub fn settings_plugins(self) -> &'static str {
        self.strings(|s| s.settings_plugins)
    }
    pub fn settings_install_notifications(self) -> &'static str {
        self.strings(|s| s.settings_install_notifications)
    }
    pub fn settings_sound_effects(self) -> &'static str {
        self.strings(|s| s.settings_sound_effects)
    }
    pub fn settings_sound_effects_hint(self) -> &'static str {
        self.strings(|s| s.settings_sound_effects_hint)
    }
    pub fn enabled(self) -> &'static str {
        self.strings(|s| s.enabled)
    }
    pub fn disabled(self) -> &'static str {
        self.strings(|s| s.disabled)
    }
    pub fn settings_version(self) -> &'static str {
        self.strings(|s| s.settings_version)
    }
    pub fn settings_catalog(self) -> &'static str {
        self.strings(|s| s.settings_catalog)
    }
    pub fn settings_icon_cache(self) -> &'static str {
        self.strings(|s| s.settings_icon_cache)
    }
    pub fn settings_catalog_cache(self) -> &'static str {
        self.strings(|s| s.settings_catalog_cache)
    }
    pub fn settings_hash_cache(self) -> &'static str {
        self.strings(|s| s.settings_hash_cache)
    }
    pub fn settings_total(self) -> &'static str {
        self.strings(|s| s.settings_total)
    }
    pub fn settings_clear_icons(self) -> &'static str {
        self.strings(|s| s.settings_clear_icons)
    }
    pub fn settings_clear_catalog(self) -> &'static str {
        self.strings(|s| s.settings_clear_catalog)
    }
    pub fn settings_purge_all(self) -> &'static str {
        self.strings(|s| s.settings_purge_all)
    }
    pub fn settings_cleared_icons(self, size: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("size", FluentValue::from(size));
        self.with_bundle(|bundle| format_message(bundle, "settings-cleared-icons", Some(&args)))
    }
    pub fn settings_cleared_catalog(self) -> &'static str {
        self.strings(|s| s.settings_cleared_catalog)
    }
    pub fn settings_purged_all(self, size: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("size", FluentValue::from(size));
        self.with_bundle(|bundle| format_message(bundle, "settings-purged-all", Some(&args)))
    }
    pub fn by_author(self, author: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("author", FluentValue::from(author));
        self.with_bundle(|bundle| format_message(bundle, "by-author", Some(&args)))
    }
    pub fn about_app(self) -> &'static str {
        self.strings(|s| s.about_app)
    }
    pub fn also_needs(self) -> &'static str {
        self.strings(|s| s.also_needs)
    }
    pub fn ready_to_play(self) -> &'static str {
        self.strings(|s| s.ready_to_play)
    }
    pub fn needs_your_files(self) -> &'static str {
        self.strings(|s| s.needs_your_files)
    }
    pub fn data_not_auto(self) -> &'static str {
        self.strings(|s| s.data_not_auto)
    }
    pub fn installed_reinstall(self) -> &'static str {
        self.strings(|s| s.installed_reinstall)
    }
    pub fn update_to(self, version: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("version", FluentValue::from(version));
        self.with_bundle(|bundle| format_message(bundle, "update-to", Some(&args)))
    }
    pub fn open_btn(self) -> &'static str {
        self.strings(|s| s.open_btn)
    }
    pub fn uninstall_btn(self) -> &'static str {
        self.strings(|s| s.uninstall_btn)
    }
    pub fn uninstall_body(self) -> &'static str {
        self.strings(|s| s.uninstall_body)
    }
    pub fn report_btn(self) -> &'static str {
        self.strings(|s| s.report_btn)
    }
    pub fn get_btn(self) -> &'static str {
        self.strings(|s| s.get_btn)
    }
    pub fn uninstall_title(self, name: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("name", FluentValue::from(name));
        self.with_bundle(|bundle| format_message(bundle, "uninstall-title", Some(&args)))
    }
    pub fn data_heavy_title(self, size: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("size", FluentValue::from(size));
        self.with_bundle(|bundle| format_message(bundle, "data-heavy-title", Some(&args)))
    }
    pub fn data_language_title(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-language-title", None))
    }
    pub fn data_choice_title(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-choice-title", None))
    }
    pub fn data_choice_with_data(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-choice-with-data", None))
    }
    pub fn data_choice_app_only(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-choice-app-only", None))
    }
    pub fn data_choice_app_only_hint(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-choice-app-only-hint", None))
    }
    pub fn data_language_continue(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-language-continue", None))
    }
    pub fn data_heavy_choose(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-heavy-choose", None))
    }
    pub fn data_heavy_vita_title(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-heavy-vita-title", None))
    }
    pub fn data_heavy_vita_body(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-heavy-vita-body", None))
    }
    pub fn data_heavy_pc_title(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-heavy-pc-title", None))
    }
    pub fn data_heavy_pc_steps(self, path: &str) -> Vec<String> {
        let mut args = FluentArgs::new();
        args.set("path", FluentValue::from(path));
        ["data-heavy-pc-step1", "data-heavy-pc-step2", "data-heavy-pc-step3", "data-heavy-pc-step4"]
            .iter()
            .map(|key| self.with_bundle(|bundle| format_message(bundle, key, Some(&args))))
            .collect()
    }
    pub fn data_heavy_pc_done(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-heavy-pc-done", None))
    }
    pub fn data_language_default(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-language-default", None))
    }
    pub fn data_heavy_download_here(self) -> String {
        self.with_bundle(|bundle| format_message(bundle, "data-heavy-download-here", None))
    }
    pub fn no_space(self, size: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("size", FluentValue::from(size));
        self.with_bundle(|bundle| format_message(bundle, "no-space", Some(&args)))
    }
    pub fn update_all(self, count: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("count", FluentValue::from(count as i64));
        self.with_bundle(|bundle| format_message(bundle, "update-all", Some(&args)))
    }
    pub fn notify_uninstalled(self, name: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("name", FluentValue::from(name));
        self.with_bundle(|bundle| format_message(bundle, "notify-uninstalled", Some(&args)))
    }
    pub fn notify_uninstall_failed(self, name: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("name", FluentValue::from(name));
        self.with_bundle(|bundle| format_message(bundle, "notify-uninstall-failed", Some(&args)))
    }
    pub fn notify_open_failed(self, name: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("name", FluentValue::from(name));
        self.with_bundle(|bundle| format_message(bundle, "notify-open-failed", Some(&args)))
    }
    pub fn notify_updates_finished(self, done: usize, failed: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("done", FluentValue::from(done as i64));
        args.set("failed", FluentValue::from(failed as i64));
        args.set("count", FluentValue::from(if failed == 0 { done } else { failed } as i64));
        let key = match (done, failed) {
            (_, 0) => "notify-updates-done",
            (0, _) => "notify-updates-failed",
            _ => "notify-updates-mixed",
        };
        self.with_bundle(|bundle| format_message(bundle, key, Some(&args)))
    }
    pub fn notify_restart_manual(self) -> &'static str {
        self.strings(|s| s.notify_restart_manual)
    }
    pub fn btn_open(self) -> &'static str {
        self.strings(|s| s.btn_open)
    }
    pub fn btn_back(self) -> &'static str {
        self.strings(|s| s.btn_back)
    }
    pub fn btn_search(self) -> &'static str {
        self.strings(|s| s.btn_search)
    }
    pub fn btn_category(self) -> &'static str {
        self.strings(|s| s.btn_category)
    }
    pub fn btn_tabs(self) -> &'static str {
        self.strings(|s| s.btn_tabs)
    }
    pub fn btn_clear(self) -> &'static str {
        self.strings(|s| s.btn_clear)
    }
    pub fn tab_discover(self) -> &'static str {
        self.strings(|s| s.tab_discover)
    }
    pub fn tab_categories(self) -> &'static str {
        self.strings(|s| s.tab_categories)
    }
    pub fn tab_library(self) -> &'static str {
        self.strings(|s| s.tab_library)
    }
    pub fn tab_updates(self) -> &'static str {
        self.strings(|s| s.tab_updates)
    }
    pub fn tab_search(self) -> &'static str {
        self.strings(|s| s.tab_search)
    }
    pub fn rail_top(self) -> &'static str {
        self.strings(|s| s.rail_popular)
    }
    pub fn rail_popular(self) -> &'static str {
        self.strings(|s| s.rail_popular)
    }
    pub fn rail_new(self) -> &'static str {
        self.strings(|s| s.rail_new)
    }
    pub fn group_label(self, group: crate::input::ContentTypeGroup) -> &'static str {
        self.strings(|s| match group {
            crate::input::ContentTypeGroup::Home => s.group_home,
            crate::input::ContentTypeGroup::Games => s.group_games,
            crate::input::ContentTypeGroup::Apps => s.group_apps,
            crate::input::ContentTypeGroup::Emulators => s.group_emulators,
            crate::input::ContentTypeGroup::Plugins => s.group_plugins,
            crate::input::ContentTypeGroup::Themes => s.group_themes,
        })
    }
    pub fn sidebar_platform_label(self, cat: crate::data::Category) -> &'static str {
        self.strings(|s| match cat {
            crate::data::Category::PsGames => s.sidebar_ps_games,
            crate::data::Category::PsVitaGame => s.sidebar_vita,
            crate::data::Category::PspGame => s.sidebar_psp,
            crate::data::Category::Ps1Game => s.sidebar_ps1,
            crate::data::Category::Port => s.sidebar_ports,
            crate::data::Category::Original => s.sidebar_homebrew,
            other => match other {
                crate::data::Category::Emulator => s.category_emulator,
                crate::data::Category::Plugin => s.category_plugin,
                crate::data::Category::Theme => s.category_theme,
                crate::data::Category::Utility => s.category_utility,
                crate::data::Category::Tool => s.category_tool,
                crate::data::Category::Other => s.category_other,
                _ => s.category_other,
            },
        })
    }
    pub fn sidebar_featured(self) -> &'static str {
        self.strings(|s| s.sidebar_featured)
    }
    pub fn sidebar_downloads(self) -> &'static str {
        self.strings(|s| s.sidebar_downloads)
    }
    pub fn sidebar_recent(self) -> &'static str {
        self.strings(|s| s.sidebar_recent)
    }
    pub fn sidebar_favorites(self) -> &'static str {
        self.strings(|s| s.sidebar_favorites)
    }
    pub fn btn_sort(self) -> &'static str {
        self.strings(|s| s.btn_sort)
    }
    pub fn btn_filter(self) -> &'static str {
        self.strings(|s| s.btn_filter)
    }
    pub fn see_all(self) -> &'static str {
        self.strings(|s| s.see_all)
    }
    pub fn see_all_catalog(self) -> &'static str {
        self.strings(|s| s.see_all_catalog)
    }
    pub fn see_all_back(self) -> &'static str {
        self.strings(|s| s.see_all_back)
    }
    pub fn library_empty(self) -> &'static str {
        self.strings(|s| s.library_empty)
    }
    pub fn updates_empty(self) -> &'static str {
        self.strings(|s| s.updates_empty)
    }
    pub fn all_catalogs(self) -> &'static str {
        self.strings(|s| s.all_catalogs)
    }
    pub fn status_installed(self, count: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("count", count);
        self.with_bundle(|bundle| format_message(bundle, "status-installed", Some(&args)))
    }
    pub fn status_updates(self, count: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("count", count);
        self.with_bundle(|bundle| format_message(bundle, "status-updates", Some(&args)))
    }
    pub fn loading_msg(self) -> &'static str {
        self.strings(|s| s.loading_msg)
    }
    pub fn cancel_btn(self) -> &'static str {
        self.strings(|s| s.cancel_btn)
    }
    pub fn data_prompt_body(self) -> &'static str {
        self.strings(|s| s.data_prompt_body)
    }
    pub fn installed_version_value(self) -> &'static str {
        self.strings(|s| s.installed_version_value)
    }
}
fn build_bundle(locale: &str, source: &str) -> FluentBundle<FluentResource> {
    let langid: unic_langid::LanguageIdentifier =
        locale.parse().unwrap_or_else(|err| panic!("bad locale id {locale}: {err}"));
    let mut bundle = FluentBundle::new(vec![langid]);
    bundle.set_use_isolating(false);
    let base = FluentResource::try_new(EN_US_FTL.to_owned())
        .unwrap_or_else(|(_, errs)| panic!("bad English ftl: {errs:?}"));
    bundle.add_resource(base).unwrap_or_else(|errs| panic!("bad base ftl: {errs:?}"));
    if source != EN_US_FTL {
        let resource = FluentResource::try_new(source.to_owned())
            .unwrap_or_else(|(_, errs)| panic!("bad ftl syntax in {locale}: {errs:?}"));
        bundle.add_resource_overriding(resource);
    }
    bundle
}
fn format_message(bundle: &FluentBundle<FluentResource>, id: &str, args: Option<&FluentArgs>) -> String {
    // Missing keys fail loudly in debug/tests, but fall back to the key in release so a UI label never crashes Vita.
    let Some(pattern) = bundle.get_message(id).and_then(|msg| msg.value()) else {
        debug_assert!(false, "missing ftl id: {id}");
        return id.to_owned();
    };
    let mut errors = vec![];
    let formatted = bundle.format_pattern(pattern, args, &mut errors);
    debug_assert!(errors.is_empty(), "fluent format errors for {id}: {errors:?}");
    formatted.into_owned()
}
struct LocalizedStrings {
    category_all: &'static str,
    category_emulator: &'static str,
    category_original: &'static str,
    category_ps_vita_game: &'static str,
    category_ps1_game: &'static str,
    category_psp_game: &'static str,
    category_plugin: &'static str,
    category_theme: &'static str,
    category_port: &'static str,
    category_tool: &'static str,
    category_utility: &'static str,
    category_other: &'static str,
    sort_by_prefix: &'static str,
    sort_downloads: &'static str,
    sort_rating: &'static str,
    sort_recent: &'static str,
    sort_size: &'static str,
    sort_name: &'static str,
    search_placeholder: &'static str,
    no_results: &'static str,
    no_results_sub: &'static str,
    featured_label: &'static str,
    view_details_label: &'static str,
    install: &'static str,
    reinstall: &'static str,
    update: &'static str,
    installed: &'static str,
    update_available: &'static str,
    installed_version: &'static str,
    plugin_manual_note: &'static str,
    notify_restart_manual: &'static str,
    open_btn: &'static str,
    uninstall_btn: &'static str,
    uninstall_body: &'static str,
    report_btn: &'static str,
    get_btn: &'static str,
    about_app: &'static str,
    also_needs: &'static str,
    ready_to_play: &'static str,
    needs_your_files: &'static str,
    data_not_auto: &'static str,
    installed_reinstall: &'static str,
    release_page: &'static str,
    download: &'static str,
    requirements: &'static str,
    changelog: &'static str,
    needs_game_data: &'static str,
    game_data_badge: &'static str,
    overview: &'static str,
    needs_nonpdrm: &'static str,
    description: &'static str,
    technical_info: &'static str,
    version: &'static str,
    size: &'static str,
    downloads: &'static str,
    rating: &'static str,
    updated: &'static str,
    community: &'static str,
    your_rating: &'static str,
    ratings_count: &'static str,
    comments: &'static str,
    add_comment: &'static str,
    ago_now: &'static str,
    ago_min: &'static str,
    ago_hour: &'static str,
    ago_day: &'static str,
    verify_add: &'static str,
    verify_score_field: &'static str,
    verify_note_field: &'static str,
    verify_yours: &'static str,
    reply_comment: &'static str,
    no_verified_comments: &'static str,
    tab_community: &'static str,
    tab_verified: &'static str,
    game_score: &'static str,
    verify_button: &'static str,
    verify_submit: &'static str,
    verify_installs: &'static str,
    verify_works: &'static str,
    verifiers_count: &'static str,
    loading_comments: &'static str,
    no_comments_yet: &'static str,
    back: &'static str,
    btn_open: &'static str,
    btn_back: &'static str,
    btn_search: &'static str,
    btn_category: &'static str,
    btn_tabs: &'static str,
    btn_clear: &'static str,
    tab_discover: &'static str,
    tab_categories: &'static str,
    tab_library: &'static str,
    tab_updates: &'static str,
    tab_search: &'static str,
    rail_popular: &'static str,
    rail_new: &'static str,
    group_home: &'static str,
    group_games: &'static str,
    group_apps: &'static str,
    group_emulators: &'static str,
    group_plugins: &'static str,
    group_themes: &'static str,
    sidebar_ps_games: &'static str,
    sidebar_vita: &'static str,
    sidebar_psp: &'static str,
    sidebar_ps1: &'static str,
    sidebar_ports: &'static str,
    sidebar_homebrew: &'static str,
    sidebar_featured: &'static str,
    sidebar_downloads: &'static str,
    sidebar_recent: &'static str,
    sidebar_favorites: &'static str,
    btn_sort: &'static str,
    btn_filter: &'static str,
    see_all: &'static str,
    see_all_catalog: &'static str,
    see_all_back: &'static str,
    all_catalogs: &'static str,
    library_empty: &'static str,
    updates_empty: &'static str,
    loading_msg: &'static str,
    settings_title: &'static str,
    settings_credits: &'static str,
    credits_body: &'static str,
    language_label: &'static str,
    settings_account: &'static str,
    settings_general: &'static str,
    theme_tokyo_night: &'static str,
    theme_catppuccin: &'static str,
    theme_nord: &'static str,
    theme_gruvbox: &'static str,
    theme_dracula: &'static str,
    theme_rose_pine: &'static str,
    theme_everforest: &'static str,
    theme_kanagawa: &'static str,
    theme_daylight: &'static str,
    theme_paper: &'static str,
    theme_latte: &'static str,
    theme_vita_classic: &'static str,
    theme_graphite: &'static str,
    theme_forest: &'static str,
    theme_nebula: &'static str,
    theme_sakura: &'static str,
    theme_mocha: &'static str,
    settings_appearance: &'static str,
    settings_about: &'static str,
    settings_theme: &'static str,
    settings_theme_hint: &'static str,
    settings_theme_preview: &'static str,
    settings_language_hint: &'static str,
    settings_notifications_hint: &'static str,
    settings_cache: &'static str,
    settings_clear_icons_hint: &'static str,
    settings_clear_catalog_hint: &'static str,
    settings_purge_hint: &'static str,
    theme_midnight: &'static str,
    theme_obsidian: &'static str,
    theme_oled_black: &'static str,
    theme_aurora: &'static str,
    theme_sunset: &'static str,
    theme_high_contrast: &'static str,
    settings_purge_confirm: &'static str,
    cancel_confirm: &'static str,
    plugin_pending: &'static str,
    btn_settings: &'static str,
    btn_choose: &'static str,
    settings_free_space: &'static str,
    settings_storage: &'static str,
    settings_plugins: &'static str,
    settings_install_notifications: &'static str,
    settings_sound_effects: &'static str,
    settings_sound_effects_hint: &'static str,
    enabled: &'static str,
    disabled: &'static str,
    settings_version: &'static str,
    settings_catalog: &'static str,
    settings_icon_cache: &'static str,
    settings_catalog_cache: &'static str,
    settings_hash_cache: &'static str,
    settings_total: &'static str,
    settings_clear_icons: &'static str,
    settings_clear_catalog: &'static str,
    settings_purge_all: &'static str,
    settings_cleared_catalog: &'static str,
    cancel_btn: &'static str,
    data_prompt_body: &'static str,
    installed_version_value: &'static str,
}
impl LocalizedStrings {
    fn resolve(bundle: &FluentBundle<FluentResource>) -> Self {
        let r = |id: &str| -> &'static str {
            let text = format_message(bundle, id, None);
            Box::leak(text.into_boxed_str())
        };
        Self {
            category_all: r("category-all"),
            category_emulator: r("category-emulator"),
            category_original: r("category-original"),
            category_ps_vita_game: r("category-ps-vita-game"),
            category_ps1_game: r("category-ps1-game"),
            category_psp_game: r("category-psp-game"),
            category_plugin: r("category-plugin"),
            category_theme: r("category-theme"),
            category_port: r("category-port"),
            category_tool: r("category-tool"),
            category_utility: r("category-utility"),
            category_other: r("category-other"),
            sort_by_prefix: r("sort-by-prefix"),
            sort_downloads: r("sort-downloads"),
            sort_rating: r("sort-rating"),
            sort_recent: r("sort-recent"),
            sort_size: r("sort-size"),
            sort_name: r("sort-name"),
            search_placeholder: r("search-placeholder"),
            no_results: r("no-results"),
            no_results_sub: r("no-results-sub"),
            featured_label: r("featured-label"),
            view_details_label: r("view-details-label"),
            install: r("install-btn"),
            reinstall: r("reinstall-btn"),
            update: r("update-btn"),
            installed: r("installed-label"),
            update_available: r("update-available"),
            installed_version: r("installed-version-label"),
            plugin_manual_note: r("plugin-manual-note"),
            notify_restart_manual: r("notify-restart-manual"),
            open_btn: r("open-btn"),
            uninstall_btn: r("uninstall-btn"),
            uninstall_body: r("uninstall-body"),
            report_btn: r("report-btn"),
            get_btn: r("get-btn"),
            about_app: r("about-app"),
            also_needs: r("also-needs"),
            ready_to_play: r("ready-to-play"),
            needs_your_files: r("needs-your-files"),
            data_not_auto: r("data-not-auto"),
            installed_reinstall: r("installed-reinstall"),
            release_page: r("release-page"),
            download: r("download-btn"),
            requirements: r("requirements-label"),
            changelog: r("changelog-label"),
            needs_game_data: r("needs-game-data"),
            game_data_badge: r("game-data-badge"),
            overview: r("overview-label"),
            needs_nonpdrm: r("needs-nonpdrm"),
            description: r("description-label"),
            technical_info: r("technical-info"),
            version: r("version-label"),
            size: r("size-label"),
            downloads: r("downloads-label"),
            rating: r("rating-label"),
            updated: r("updated-label"),
            community: r("community-label"),
            your_rating: r("your-rating"),
            ratings_count: r("ratings-count"),
            comments: r("comments-label"),
            add_comment: r("add-comment"),
            ago_now: r("ago-now"),
            ago_min: r("ago-min"),
            ago_hour: r("ago-hour"),
            ago_day: r("ago-day"),
            verify_add: r("verify-add"),
            verify_score_field: r("verify-score-field"),
            verify_note_field: r("verify-note-field"),
            verify_yours: r("verify-yours"),
            reply_comment: r("reply-comment"),
            no_verified_comments: r("no-verified-comments"),
            tab_community: r("tab-community"),
            tab_verified: r("tab-verified"),
            game_score: r("game-score"),
            verify_button: r("verify-button"),
            verify_submit: r("verify-submit"),
            verify_installs: r("verify-installs"),
            verify_works: r("verify-works"),
            verifiers_count: r("verifiers-count"),
            loading_comments: r("loading-comments"),
            no_comments_yet: r("no-comments-yet"),
            back: r("back-label"),
            btn_open: r("btn-open"),
            btn_back: r("btn-back"),
            btn_search: r("btn-search"),
            btn_category: r("btn-category"),
            btn_tabs: r("btn-tabs"),
            btn_clear: r("btn-clear"),
            tab_discover: r("tab-discover"),
            tab_categories: r("tab-categories"),
            tab_library: r("tab-library"),
            tab_updates: r("tab-updates"),
            tab_search: r("tab-search"),
            rail_popular: r("rail-popular"),
            rail_new: r("rail-new"),
            group_home: r("group-home"),
            group_games: r("group-games"),
            group_apps: r("group-apps"),
            group_emulators: r("group-emulators"),
            group_plugins: r("group-plugins"),
            group_themes: r("group-themes"),
            sidebar_ps_games: r("sidebar-ps-games"),
            sidebar_vita: r("sidebar-vita"),
            sidebar_psp: r("sidebar-psp"),
            sidebar_ps1: r("sidebar-ps1"),
            sidebar_ports: r("sidebar-ports"),
            sidebar_homebrew: r("sidebar-homebrew"),
            sidebar_featured: r("sidebar-featured"),
            sidebar_downloads: r("sidebar-downloads"),
            sidebar_recent: r("sidebar-recent"),
            sidebar_favorites: r("sidebar-favorites"),
            btn_sort: r("btn-sort"),
            btn_filter: r("btn-filter"),
            see_all: r("see-all"),
            see_all_catalog: r("see-all-catalog"),
            see_all_back: r("see-all-back"),
            all_catalogs: r("all-catalogs"),
            library_empty: r("library-empty"),
            updates_empty: r("updates-empty"),
            loading_msg: r("loading-msg"),
            settings_title: r("settings-title"),
            settings_credits: r("settings-credits"),
            credits_body: r("credits-body"),
            language_label: r("language-label"),
            settings_account: r("settings-account"),
            settings_general: r("settings-general"),
            theme_tokyo_night: r("theme-tokyo-night"),
            theme_catppuccin: r("theme-catppuccin"),
            theme_nord: r("theme-nord"),
            theme_gruvbox: r("theme-gruvbox"),
            theme_dracula: r("theme-dracula"),
            theme_rose_pine: r("theme-rose-pine"),
            theme_everforest: r("theme-everforest"),
            theme_kanagawa: r("theme-kanagawa"),
            theme_daylight: r("theme-daylight"),
            theme_paper: r("theme-paper"),
            theme_latte: r("theme-latte"),
            theme_vita_classic: r("theme-vita-classic"),
            theme_graphite: r("theme-graphite"),
            theme_forest: r("theme-forest"),
            theme_nebula: r("theme-nebula"),
            theme_sakura: r("theme-sakura"),
            theme_mocha: r("theme-mocha"),
            settings_appearance: r("settings-appearance"),
            settings_about: r("settings-about"),
            settings_theme: r("settings-theme"),
            settings_theme_hint: r("settings-theme-hint"),
            settings_theme_preview: r("settings-theme-preview"),
            settings_language_hint: r("settings-language-hint"),
            settings_notifications_hint: r("settings-notifications-hint"),
            settings_cache: r("settings-cache"),
            settings_clear_icons_hint: r("settings-clear-icons-hint"),
            settings_clear_catalog_hint: r("settings-clear-catalog-hint"),
            settings_purge_hint: r("settings-purge-hint"),
            theme_midnight: r("theme-midnight"),
            theme_obsidian: r("theme-obsidian"),
            theme_oled_black: r("theme-oled-black"),
            theme_aurora: r("theme-aurora"),
            theme_sunset: r("theme-sunset"),
            theme_high_contrast: r("theme-high-contrast"),
            settings_purge_confirm: r("settings-purge-confirm"),
            cancel_confirm: r("cancel-confirm"),
            plugin_pending: r("plugin-pending"),
            btn_settings: r("btn-settings"),
            btn_choose: r("btn-choose"),
            settings_free_space: r("settings-free-space"),
            settings_storage: r("settings-storage"),
            settings_plugins: r("settings-plugins"),
            settings_install_notifications: r("settings-install-notifications"),
            settings_sound_effects: r("settings-sound-effects"),
            settings_sound_effects_hint: r("settings-sound-effects-hint"),
            enabled: r("enabled"),
            disabled: r("disabled"),
            settings_version: r("settings-version"),
            settings_catalog: r("settings-catalog"),
            settings_icon_cache: r("settings-icon-cache"),
            settings_catalog_cache: r("settings-catalog-cache"),
            settings_hash_cache: r("settings-hash-cache"),
            settings_total: r("settings-total"),
            settings_clear_icons: r("settings-clear-icons"),
            settings_clear_catalog: r("settings-clear-catalog"),
            settings_purge_all: r("settings-purge-all"),
            settings_cleared_catalog: r("settings-cleared-catalog"),
            cancel_btn: r("cancel-btn"),
            data_prompt_body: r("data-prompt-body"),
            installed_version_value: r("installed-version-value"),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn ids(ftl: &str) -> Vec<&str> {
        ftl.lines()
            .filter_map(|line| line.split_once(" ="))
            .map(|(id, _)| id)
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'))
            .collect()
    }
    #[test]
    /// A literal `tr("id")` / `tr_args("id", ..)` whose id the English ftl lacks panics at runtime
    /// (the detail page crashed on `detail-title-id` after a merge took master's ftl files).
    fn every_literal_id_in_the_code_exists() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let english = ids(EN_US_FTL);
        let mut files = Vec::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut missing = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for pat in [".tr(\"", ".tr_args(\""] {
                for (at, _) in text.match_indices(pat) {
                    let rest = &text[at + pat.len()..];
                    let id = &rest[..rest.find('"').unwrap_or(0)];
                    if !id.is_empty() && !english.contains(&id) {
                        missing.push(format!("{}: {id}", f.display()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "ids missing from en-US.ftl: {missing:#?}");
    }
    #[test]
    fn every_language_translates_every_message() {
        let english = ids(EN_US_FTL);
        for (locale, ftl) in [
            ("es-ES", ES_ES_FTL),
            ("fr-FR", FR_FR_FTL),
            ("it-IT", IT_IT_FTL),
            ("pt-PT", PT_PT_FTL),
            ("pt-BR", PT_BR_FTL),
            ("de-DE", DE_DE_FTL),
            ("ru-RU", RU_RU_FTL),
            ("zh-CN", ZH_CN_FTL),
        ] {
            let present = ids(ftl);
            let missing: Vec<_> = english.iter().filter(|id| !present.contains(id)).collect();
            assert!(missing.is_empty(), "{locale} is missing {missing:?}");
        }
        for lang in Language::ALL {
            assert!(!lang.tr("progress-extracting").is_empty());
            assert!(lang.tr_args("notify-install-failed", &[("title", "X"), ("reason", "y")]).contains('X'));
            assert_eq!(lang.tr("weekdays-short").split_whitespace().count(), 7, "{lang:?} weekdays-short");
            assert_eq!(lang.tr("months-short").split_whitespace().count(), 12, "{lang:?} months-short");
            for (code, _) in crate::data::api::REPORT_CATEGORIES {
                let id = format!("report-cat-{code}");
                let text = lang.tr(&id);
                assert!(!text.is_empty() && text != id, "{lang:?} missing {id}");
            }
        }
    }
    #[test]
    fn fixed_strings_match_both_languages() {
        assert_eq!(Language::English.install(), "INSTALL");
        assert_eq!(Language::Spanish.install(), "INSTALAR");
        assert_eq!(Language::English.update(), "UPDATE");
        assert_eq!(Language::Spanish.update(), "ACTUALIZAR");
        assert_eq!(Language::English.no_results(), "No homebrews found");
        assert_eq!(Language::Spanish.no_results(), "No se encontraron resultados");
        assert_eq!(Language::Spanish.genre_label("Platformer"), "Plataformas");
        assert_eq!(Language::Spanish.genre_label("RPG"), "Rol (RPG)");
        assert_eq!(Language::Spanish.genre_label("Simulator"), "Simulación");
        assert_eq!(Language::Spanish.genre_label("Sport"), "Deportes");
        assert_eq!(Language::Spanish.genre_label("Other"), "Otros");
        assert_eq!(Language::Spanish.region_label("Europe"), "Europa");
        assert_eq!(Language::Spanish.region_label("Spain"), "España");
        assert_eq!(Language::Chinese.region_label("Japan"), "日本");
    }
    #[test]
    fn interpolated_strings_substitute_args() {
        assert_eq!(Language::English.apps_count(42), "42 APPS");
        assert_eq!(Language::Spanish.apps_count(42), "42 APPS");
        assert_eq!(Language::English.by_author("josephinoo"), "by josephinoo");
        assert_eq!(Language::Spanish.by_author("josephinoo"), "por josephinoo");
        assert!(Language::English.settings_cleared_icons("2.0 MB").contains("2.0 MB"));
        assert!(Language::Spanish.settings_purged_all("1.5 MB").contains("1.5 MB"));
        assert!(!Language::English.settings_cleared_catalog().is_empty());
        assert!(!Language::English.settings_purge_all().is_empty());
    }
    #[test]
    fn sort_label_covers_every_variant() {
        for order in crate::data::SortOrder::ALL {
            assert!(!Language::English.sort_label(order).is_empty());
            assert!(!Language::Spanish.sort_label(order).is_empty());
        }
    }
    #[test]
    fn category_label_none_is_all() {
        assert_eq!(Language::English.category_label(None), "ALL");
        assert_eq!(Language::Spanish.category_label(None), "ALL");
    }
    #[test]
    fn detail_and_notice_strings_resolve_in_every_language() {
        for lang in Language::ALL {
            for text in [
                lang.settings_credits(),
                lang.credits_body(),
                lang.about_app(),
                lang.also_needs(),
                lang.ready_to_play(),
                lang.needs_your_files(),
                lang.data_not_auto(),
                lang.needs_game_data(),
                lang.game_data_badge(),
                lang.installed_reinstall(),
                lang.open_btn(),
                lang.uninstall_btn(),
                lang.uninstall_body(),
                lang.report_btn(),
                lang.get_btn(),
                lang.notify_restart_manual(),
            ] {
                assert!(!text.is_empty());
            }
            for text in [
                lang.update_to("1.2"),
                lang.uninstall_title("Game"),
                lang.no_space("5 MB"),
                lang.update_all(3),
                lang.notify_uninstalled("Game"),
                lang.notify_uninstall_failed("Game"),
                lang.notify_open_failed("Game"),
                lang.notify_updates_finished(2, 0),
                lang.notify_updates_finished(0, 2),
                lang.notify_updates_finished(2, 1),
            ] {
                assert!(!text.is_empty() && !text.contains('$'), "{text}");
            }
        }
    }
}
