use crate::app::i18n::Language;
use crate::app::ui::theme::*;
use crate::data::{Category, Platform, SortDirection, SortOrder};
use crate::install::installed::InstallState;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Glyph {
    Cross,
    Circle,
    Triangle,
    Square,
    Shoulders,
    Start,
    Select,
}

static BUTTON_TEXTURES: std::sync::OnceLock<[egui::TextureHandle; 4]> = std::sync::OnceLock::new();

fn button_texture_index(glyph: Glyph, circle_confirms: bool) -> Option<usize> {
    match glyph {
        Glyph::Cross => Some(usize::from(circle_confirms)),
        Glyph::Circle => Some(usize::from(!circle_confirms)),
        Glyph::Triangle => Some(2),
        Glyph::Square => Some(3),
        Glyph::Shoulders | Glyph::Start | Glyph::Select => None,
    }
}

pub(crate) fn button_texture(ctx: &egui::Context, glyph: Glyph) -> Option<egui::TextureHandle> {
    let textures = BUTTON_TEXTURES.get_or_init(|| {
        let decode = |name: &str, bytes: &[u8]| {
            let decoded = image::load_from_memory(bytes)
                .unwrap_or_else(|err| {
                    panic!(
                        "assets/buttons/{name} is bundled at compile time and must decode: {err}"
                    )
                })
                .to_rgba8();
            let size = [decoded.width() as usize, decoded.height() as usize];
            let color_image = egui::ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
            ctx.load_texture(name, color_image, egui::TextureOptions::LINEAR)
        };
        [
            decode(
                "ps-button-x",
                include_bytes!("../../../assets/buttons/ps-button-x.png"),
            ),
            decode(
                "ps-button-c",
                include_bytes!("../../../assets/buttons/ps-button-c.png"),
            ),
            decode(
                "ps-button-t",
                include_bytes!("../../../assets/buttons/ps-button-t.png"),
            ),
            decode(
                "ps-button-s",
                include_bytes!("../../../assets/buttons/ps-button-s.png"),
            ),
        ]
    });
    button_texture_index(glyph, crate::input::circle_confirms()).map(|i| textures[i].clone())
}

pub(crate) struct CardResponse {
    pub clicked: bool,
}

pub(crate) struct SearchFieldResponse {
    pub open_requested: bool,
    pub cleared: bool,
}

pub(crate) fn self_update_pill(ui: &mut egui::Ui, _lang: Language, tag: &str) -> bool {
    let tag = if tag.starts_with('v') || tag.starts_with('V') {
        tag.to_owned()
    } else {
        format!("v{tag}")
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(tag, font(FONT_SMALL), pal().text));
    let pad_x = 10.0;
    let icon_w = 12.0;
    let size = egui::vec2(
        galley.size().x + pad_x * 2.0 + icon_w + 5.0,
        TAB_PILL_HEIGHT,
    );
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let hover = response.hovered();
    let fill = if hover {
        pal().accent.gamma_multiply(0.25)
    } else {
        pal().accent.gamma_multiply(0.14)
    };
    ui.painter().rect_filled(rect, rect.height() / 2.0, fill);
    ui.painter().rect_stroke(
        rect,
        rect.height() / 2.0,
        egui::Stroke::new(1.2_f32, pal().accent),
        egui::StrokeKind::Inside,
    );
    let icon_c = egui::pos2(rect.left() + pad_x + icon_w * 0.5, rect.center().y);
    let tri = [
        egui::pos2(icon_c.x - 4.5, icon_c.y - 3.0),
        egui::pos2(icon_c.x + 4.5, icon_c.y - 3.0),
        egui::pos2(icon_c.x, icon_c.y + 4.5),
    ];
    ui.painter().add(egui::Shape::convex_polygon(
        tri.to_vec(),
        pal().accent,
        egui::Stroke::NONE,
    ));
    ui.painter().galley(
        egui::pos2(
            rect.left() + pad_x + icon_w + 5.0,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        pal().text,
    );
    response.clicked()
}

pub(crate) fn search_chip_sized(ui: &mut egui::Ui, label: &str, fill_width: Option<f32>) -> bool {
    use crate::app::ui::chrome_icons::{self, ChromeIcon};
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_SMALL), pal().text_dim));
    let icon = chrome_icons::SEARCH_ICON;
    let natural = galley.size().x + 16.0 + icon + 10.0;
    let width = fill_width.unwrap_or(natural).max(natural);
    let size = egui::vec2(width, TAB_PILL_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let fill = if response.hovered() {
        pal().bg_card_hover
    } else {
        pal().bg_card
    };
    ui.painter().rect_filled(rect, rect.height() / 2.0, fill);
    ui.painter().rect_stroke(
        rect,
        rect.height() / 2.0,
        egui::Stroke::new(1.0_f32, pal().separator),
        egui::StrokeKind::Inside,
    );
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 10.0 + icon * 0.5, rect.center().y),
        egui::vec2(icon, icon),
    );
    chrome_icons::paint(ui, ChromeIcon::Search, icon_rect, pal().text_dim);
    ui.painter().galley(
        egui::pos2(
            rect.left() + 10.0 + icon + 6.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        pal().text_dim,
    );
    response.clicked()
}

pub(crate) fn search_field(
    ui: &mut egui::Ui,
    query: &str,
    placeholder: &str,
    active: bool,
) -> SearchFieldResponse {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(SEARCH_FIELD_WIDTH, SEARCH_FIELD_HEIGHT),
        egui::Sense::click(),
    );
    let hover_t = if response.hovered() { 1.0_f32 } else { 0.0_f32 };
    let border = if active { pal().accent_soft } else { pal().separator };
    ui.painter().rect_filled(
        rect,
        RADIUS_SM,
        pal().bg_card.lerp_to_gamma(pal().bg_card_hover, hover_t),
    );
    ui.painter().rect_stroke(
        rect,
        6.0,
        egui::Stroke::new(if active { 2.0_f32 } else { 1.0_f32 }, border),
        egui::StrokeKind::Inside,
    );
    let has_query = !query.is_empty();
    let clear_rect = egui::Rect::from_center_size(
        egui::pos2(
            rect.right() - 6.0 - SEARCH_CLEAR_SIZE / 2.0,
            rect.center().y,
        ),
        egui::Vec2::splat(SEARCH_CLEAR_SIZE),
    );
    let text_limit = if has_query {
        clear_rect.left() - 6.0
    } else {
        rect.right() - 10.0
    };
    let (text, color) = if has_query {
        (query, pal().text)
    } else {
        (placeholder, pal().text_faint)
    };
    ui.painter()
        .with_clip_rect(egui::Rect::from_min_max(
            rect.min,
            egui::pos2(text_limit, rect.max.y),
        ))
        .text(
            egui::pos2(rect.left() + 10.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            font(FONT_BODY),
            color,
        );
    let mut cleared = false;
    if has_query {
        let clear_touch_rect = clear_rect.expand(5.0);
        let clear = ui.interact(clear_touch_rect, response.id.with("clear"), egui::Sense::click());
        let clear_hover = if clear.hovered() { 1.0_f32 } else { 0.0_f32 };
        ui.painter().circle_filled(
            clear_rect.center(),
            SEARCH_CLEAR_SIZE / 2.0,
            pal().separator.lerp_to_gamma(pal().bg_card_hover, clear_hover),
        );
        let arm = SEARCH_CLEAR_SIZE * 0.22;
        let center = clear_rect.center();
        let stroke = egui::Stroke::new(1.5_f32, pal().text);
        ui.painter().line_segment(
            [center - egui::vec2(arm, arm), center + egui::vec2(arm, arm)],
            stroke,
        );
        ui.painter().line_segment(
            [
                center + egui::vec2(arm, -arm),
                center + egui::vec2(-arm, arm),
            ],
            stroke,
        );
        cleared = clear.clicked();
    }
    SearchFieldResponse {
        open_requested: response.clicked() && !cleared,
        cleared,
    }
}

pub(crate) fn genre_dropdown(
    ui: &mut egui::Ui,
    lang: Language,
    genre_counts: &[(String, usize)],
    genre_filter: Option<&str>,
) -> Option<Option<String>> {
    filter_dropdown(ui, "genre_dropdown", &lang.all_genres_label(), genre_counts, genre_filter, |genre| lang.genre_label(genre))
}

/// The pill + popup list shared by Games and ROMs. `Some(None)` means "all".
pub(crate) fn filter_dropdown(
    ui: &mut egui::Ui,
    id: &str,
    all: &str,
    options: &[(String, usize)],
    current: Option<&str>,
    name: impl Fn(&str) -> String,
) -> Option<Option<String>> {
    let popup_id = ui.make_persistent_id(id);
    let mut label = current.map_or_else(|| all.to_owned(), &name);
    if label.chars().count() > 16 {
        label = format!("{}…", label.chars().take(15).collect::<String>());
    }
    let galley = ui.fonts(|f| f.layout_no_wrap(label, font(FONT_SMALL), pal().accent_soft));
    let size = egui::vec2((galley.size().x + 34.0).clamp(112.0, 156.0), 26.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let hover_t = if response.hovered() { 1.0_f32 } else { 0.0_f32 };
    let open = ui.memory(|mem| mem.is_popup_open(popup_id));
    ui.painter().rect_filled(
        rect,
        rect.height() / 2.0,
        pal().bg_card.lerp_to_gamma(pal().bg_card_hover, hover_t),
    );
    ui.painter().rect_stroke(
        rect,
        rect.height() / 2.0,
        egui::Stroke::new(
            1.0_f32,
            if open || current.is_some() {
                pal().accent_soft
            } else {
                pal().separator
            },
        ),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
        galley,
        pal().accent_soft,
    );
    chevron(
        ui.painter(),
        egui::pos2(rect.right() - 12.0, rect.center().y),
        open,
    );
    if response.clicked() {
        ui.memory_mut(|mem| mem.toggle_popup(popup_id));
    }
    let mut picked = None;
    egui::popup_below_widget(
        ui,
        popup_id,
        &response,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_width(176.0);
            egui::ScrollArea::vertical()
                .id_salt((id, "options"))
                .auto_shrink([false, true])
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if dropdown_row(ui, all, current.is_none()) {
                        picked = Some(None);
                    }
                    for (option, count) in options {
                        let row_label = format!("{} ({count})", name(option));
                        if dropdown_row(ui, &row_label, current == Some(option.as_str())) {
                            picked = Some(Some(option.clone()));
                        }
                    }
                });
        },
    );
    picked
}

pub(crate) fn sort_dropdown(
    ui: &mut egui::Ui,
    lang: Language,
    sort_order: SortOrder,
    sort_direction: SortDirection,
) -> Option<SortOrder> {
    let popup_id = ui.make_persistent_id("sort_dropdown");
    let label = lang.sort_label(sort_order);
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_SMALL), pal().text));
    let size = egui::vec2((galley.size().x + 40.0).max(110.0), 26.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let hover_t = if response.hovered() { 1.0_f32 } else { 0.0_f32 };
    let open = ui.memory(|mem| mem.is_popup_open(popup_id));
    ui.painter().rect_filled(
        rect,
        rect.height() / 2.0,
        pal().bg_card.lerp_to_gamma(pal().bg_card_hover, hover_t),
    );
    ui.painter().rect_stroke(
        rect,
        rect.height() / 2.0,
        egui::Stroke::new(1.0_f32, if open { pal().accent_soft } else { pal().separator }),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
        galley,
        pal().text,
    );
    sort_direction_triangle(
        ui.painter(),
        egui::pos2(rect.right() - 22.0, rect.center().y),
        sort_direction,
        pal().text_dim,
    );
    chevron(
        ui.painter(),
        egui::pos2(rect.right() - 10.0, rect.center().y),
        open,
    );
    if response.clicked() {
        ui.memory_mut(|mem| mem.toggle_popup(popup_id));
    }
    let mut picked = None;
    egui::popup_below_widget(
        ui,
        popup_id,
        &response,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(170.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            for sort in SortOrder::ALL {
                if dropdown_row(ui, lang.sort_label(sort), sort == sort_order) {
                    picked = Some(sort);
                }
            }
        },
    );
    picked
}

pub(crate) fn dropdown_row(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
    let hover_t = if response.hovered() { 1.0_f32 } else { 0.0_f32 };
    if active {
        ui.painter()
            .rect_filled(rect, RADIUS_XS, pal().accent.gamma_multiply(0.22));
    } else if hover_t > 0.0 {
        ui.painter()
            .rect_filled(rect, RADIUS_XS, pal().bg_card_hover.gamma_multiply(hover_t));
    }
    let text_color = if active { pal().accent_soft } else { pal().text };
    let mut job = egui::text::LayoutJob::simple(
        label.to_owned(),
        font(FONT_BODY),
        text_color,
        (rect.width() - 20.0).max(0.0),
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = false;
    job.wrap.overflow_character = Some('…');
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    ui.painter().galley(
        egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y * 0.5),
        galley,
        text_color,
    );
    response.clicked()
}

pub(crate) fn pill_button(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
    pill_button_focused(ui, label, active, false)
}

pub(crate) fn pill_button_focused(ui: &mut egui::Ui, label: &str, active: bool, focused: bool) -> bool {
    let galley_size = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_SMALL), pal().text)).size();
    let size = egui::vec2(galley_size.x + 22.0, 28.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let response = ui.interact(rect.expand2(egui::vec2(3.0, 4.0)), ui.id().with(label), egui::Sense::click());
    let text_color = focus_pill(ui.painter(), rect, active || focused || response.hovered());
    if focused && active {
        // Selected and focused: a ring tells the cursor apart from the chosen filter.
        ui.painter().rect_stroke(rect.expand(2.0), rect.height() / 2.0 + 2.0, egui::Stroke::new(FOCUS_STROKE, pal().focus), egui::StrokeKind::Outside);
    }
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_SMALL), text_color));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text_color);
    response.clicked()
}

/// Where the active top tab is this frame: (rect, is Home), written by `top_nav_button`.
pub(crate) const NAV_PILL: &str = "nav_active_pill";

pub(crate) fn top_nav_button(
    ui: &mut egui::Ui,
    icon: crate::app::ui::chrome_icons::ChromeIcon,
    label: &str,
    active: bool,
) -> bool {
    use crate::app::ui::chrome_icons;
    let color = if active { pal().text } else { pal().text_dim };
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_MICRO), color));
    let height = TAB_PILL_HEIGHT;
    let icon_pad = chrome_icons::NAV_ICON + 5.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2((galley.size().x + 10.0 + icon_pad).max(38.0), height),
        egui::Sense::click(),
    );
    let radius = height / 2.0;
    if active {
        // The header paints the active pill itself, sliding it from the last tab (header.rs).
        // Home rests over game art, so its pill stays neutral.
        let home = icon == chrome_icons::ChromeIcon::Home;
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(NAV_PILL), (rect, home)));
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, pal().bg_card_hover);
    }
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(
            rect.left() + 5.0 + chrome_icons::NAV_ICON * 0.5,
            rect.center().y,
        ),
        egui::vec2(chrome_icons::NAV_ICON, chrome_icons::NAV_ICON),
    );
    chrome_icons::paint(ui, icon, icon_rect, color);
    ui.painter().galley(
        egui::pos2(
            rect.left() + 5.0 + icon_pad,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    response.clicked()
}

pub(crate) fn back_button(ui: &mut egui::Ui, label: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(100.0, 38.0), egui::Sense::click());
    let press_t = if response.is_pointer_button_down_on() {
        1.0_f32
    } else {
        0.0_f32
    };
    let hover_t = if response.hovered() { 1.0_f32 } else { 0.0_f32 };
    let rect = rect.shrink(press_t * (PRESS_SHRINK * 0.6));
    ui.painter().rect_filled(
        rect,
        RADIUS_SM,
        pal().bg_card.lerp_to_gamma(pal().bg_card_hover, hover_t),
    );
    ui.painter().rect_stroke(
        rect,
        RADIUS_SM,
        egui::Stroke::new(1.0_f32, pal().separator),
        egui::StrokeKind::Inside,
    );
    let chevron_x = rect.left() + 20.0;
    let mid_y = rect.center().y;
    let stroke = egui::Stroke::new(2.0_f32, pal().accent_soft);
    ui.painter().line_segment(
        [
            egui::pos2(chevron_x + 4.0, mid_y - 6.0),
            egui::pos2(chevron_x - 3.0, mid_y),
        ],
        stroke,
    );
    ui.painter().line_segment(
        [
            egui::pos2(chevron_x - 3.0, mid_y),
            egui::pos2(chevron_x + 4.0, mid_y + 6.0),
        ],
        stroke,
    );
    ui.painter().text(
        egui::pos2(chevron_x + 12.0, mid_y),
        egui::Align2::LEFT_CENTER,
        label,
        font(FONT_BODY),
        pal().text,
    );
    response.clicked()
}

pub(crate) fn sort_direction_triangle(
    painter: &egui::Painter,
    center: egui::Pos2,
    direction: SortDirection,
    color: egui::Color32,
) {
    let (top, bottom) = match direction {
        SortDirection::Asc => (-3.0, 3.0),
        SortDirection::Desc => (3.0, -3.0),
    };
    painter.add(egui::Shape::convex_polygon(
        vec![
            center + egui::vec2(-3.5, top),
            center + egui::vec2(3.5, top),
            center + egui::vec2(0.0, bottom),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

pub(crate) fn chevron(painter: &egui::Painter, center: egui::Pos2, open: bool) {
    let stroke = egui::Stroke::new(1.6_f32, pal().text_dim);
    let (side_y, mid_y) = if open { (2.0, -2.0) } else { (-2.0, 2.0) };
    let left = center + egui::vec2(-4.0, side_y);
    let mid = center + egui::vec2(0.0, mid_y);
    let right = center + egui::vec2(4.0, side_y);
    painter.line_segment([left, mid], stroke);
    painter.line_segment([mid, right], stroke);
}

pub(crate) fn install_marker(ui: &egui::Ui, rect: egui::Rect, state: InstallState) {
    let (color, icon) = match state {
        InstallState::Absent => return,
        InstallState::Installed => (pal().success, crate::app::ui::chrome_icons::ChromeIcon::Check),
        InstallState::Outdated => (pal().warning, crate::app::ui::chrome_icons::ChromeIcon::UpdateAvailable),
    };
    let size = 18.0;
    let marker = egui::Rect::from_min_size(
        egui::pos2(rect.right() - size - 4.0, rect.top() + 4.0),
        egui::vec2(size, size),
    );
    ui.painter().rect_filled(marker, RADIUS_XS, color);
    crate::app::ui::chrome_icons::paint(
        ui,
        icon,
        marker.shrink(2.0),
        egui::Color32::BLACK,
    );
}

pub(crate) fn category_badge(ui: &mut egui::Ui, category: Category) {
    let color = category_color(category);
    let galley = ui.fonts(|f| {
        f.layout_no_wrap(
            category.label_upper().to_owned(),
            font(FONT_MICRO),
            pal().text,
        )
    });
    let size = egui::vec2(galley.size().x + 10.0, 14.0);
    let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
    ui.painter()
        .rect_filled(rect, RADIUS_XS, color.gamma_multiply(0.3));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, pal().text);
}

pub(crate) fn game_data_badge(ui: &mut egui::Ui, label: &str) {
    let galley = ui.fonts(|f| {
        f.layout_no_wrap(label.to_owned(), font(FONT_MICRO), pal().warning)
    });
    let size = egui::vec2(galley.size().x + 12.0, 14.0);
    let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
    ui.painter()
        .rect_filled(rect, RADIUS_XS, pal().warning.gamma_multiply(0.22));
    ui.painter().rect_stroke(
        rect,
        RADIUS_XS,
        egui::Stroke::new(1.0_f32, pal().warning.gamma_multiply(0.55)),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, pal().warning);
}

pub(crate) fn genre_badge(ui: &mut egui::Ui, lang: Language, genre: &str) {
    let galley = ui.fonts(|f| {
        f.layout_no_wrap(
            lang.genre_label(genre).to_uppercase(),
            font(FONT_MICRO),
            pal().text,
        )
    });
    let size = egui::vec2(galley.size().x + 10.0, 14.0);
    let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
    ui.painter()
        .rect_filled(rect, RADIUS_XS, pal().accent_soft.gamma_multiply(0.22));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, pal().text);
}

pub(crate) fn rating_stars(ui: &mut egui::Ui, rating: f32) {
    const FILLED: [&str; 6] = ["", "★", "★★", "★★★", "★★★★", "★★★★★"];
    const EMPTY: [&str; 6] = ["★★★★★", "★★★★", "★★★", "★★", "★", ""];
    let filled = ((rating + 0.5).floor().max(0.0) as usize).min(5);
    let font = font(FONT_SMALL);
    let gold = ui.fonts(|f| f.layout_no_wrap(FILLED[filled].to_owned(), font.clone(), STAR));
    let faint = ui.fonts(|f| f.layout_no_wrap(EMPTY[filled].to_owned(), font, pal().text_faint));
    let size = egui::vec2(
        gold.size().x + faint.size().x,
        gold.size().y.max(faint.size().y),
    );
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let gold_width = gold.size().x;
    ui.painter().galley(rect.left_top(), gold, STAR);
    ui.painter().galley(
        rect.left_top() + egui::vec2(gold_width, 0.0),
        faint,
        pal().text_faint,
    );
}

pub(crate) fn tappable_stars(ui: &mut egui::Ui, current: Option<u8>, focused_star: Option<u8>) -> Option<u8> {
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for star in 1..=5u8 {
            let active = focused_star.or(current);
            let filled = active.is_some_and(|c| star <= c);
            let color = if filled { pal().warning } else { pal().text_faint };
            let response = ui.add(
                egui::Button::new(egui::RichText::new("★").size(FONT_LARGE).color(color))
                    .frame(false),
            );
            if focused_star == Some(star) {
                ui.painter().rect_stroke(
                    response.rect.expand(2.0),
                    RADIUS_XS,
                    egui::Stroke::new(FOCUS_STROKE, pal().focus),
                    egui::StrokeKind::Outside,
                );
                scroll_on_focus_arrival(ui, &response);
            }
            if response.clicked() {
                chosen = Some(star);
            }
        }
    });
    chosen
}

pub(crate) fn like_button(ui: &mut egui::Ui, liked: bool, likes_count: u32) -> bool {
    let color = if liked {
        pal().danger
    } else {
        pal().text_dim
    };
    let glyph = if liked { "♥" } else { "♡" };
    let response = ui.add(
        egui::Button::new(
            egui::RichText::new(format!("{glyph} {likes_count}"))
                .size(FONT_BODY)
                .color(color),
        )
        .frame(false),
    );
    response.clicked()
}

pub(crate) fn platform_badge(ui: &mut egui::Ui, platform: Platform) {
    let galley =
        ui.fonts(|f| f.layout_no_wrap(platform.label().to_owned(), font(FONT_MICRO), pal().accent_soft));
    let size = egui::vec2(galley.size().x + 10.0, 14.0);
    let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
    ui.painter()
        .rect_filled(rect, RADIUS_XS, pal().accent_soft.gamma_multiply(0.22));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, pal().accent_soft);
}

pub(crate) fn region_badge(ui: &mut egui::Ui, region: &str) {
    let galley = ui.fonts(|f| f.layout_no_wrap(region.to_owned(), font(FONT_MICRO), pal().text));
    let size = egui::vec2(galley.size().x + 10.0, 14.0);
    let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
    ui.painter().rect_filled(
        rect,
        RADIUS_XS,
        egui::Color32::from_rgb(0xea, 0x58, 0x0c).gamma_multiply(0.8),
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, pal().text);
}

pub(crate) fn install_pill(ui: &mut egui::Ui, lang: Language, state: InstallState) {
    let (label, color) = match state {
        InstallState::Absent => return,
        InstallState::Installed => (lang.installed(), pal().success),
        InstallState::Outdated => (lang.update_available(), pal().warning),
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_MICRO), color));
    let size = egui::vec2(galley.size().x + 14.0, 16.0);
    let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
    ui.painter()
        .rect_filled(rect, RADIUS_XS, color.gamma_multiply(0.25));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
}

pub(crate) fn info_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).color(pal().text_dim).size(FONT_BODY));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(value)
                    .size(FONT_BODY)
                    .strong()
                    .color(pal().text),
            );
        });
    });
    ui.add_space(6.0);
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().min.y,
        egui::Stroke::new(1.0_f32, pal().separator),
    );
    ui.add_space(6.0);
}

/// Selectable line: radio + name, optional trailing value. `checked` is the
/// saved choice (solid radio), `focused` the d-pad cursor (ring); a modal that
/// applies on move passes the same flag for both.
pub(crate) fn radio_row(ui: &mut egui::Ui, name: &str, trailing: Option<&str>, checked: bool, focused: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.0), egui::Sense::click());
    let painter = ui.painter();
    let lift = if focused { 0.12 } else if response.hovered() { 0.09 } else { 0.06 };
    painter.rect_filled(rect, RADIUS_SM, pal().text.gamma_multiply(lift));
    if focused {
        painter.rect_stroke(rect, RADIUS_SM, egui::Stroke::new(2.0_f32, pal().focus), egui::StrokeKind::Inside);
        scroll_radio_on_focus_change(ui, &response);
    }
    let mid = rect.center().y;
    let dot = egui::pos2(rect.left() + 20.0, mid);
    if checked {
        painter.circle_filled(dot, 7.0, pal().primary);
        painter.circle_filled(dot, 2.5, egui::Color32::WHITE);
    } else {
        painter.circle_stroke(dot, 6.5, egui::Stroke::new(1.5_f32, pal().text_faint));
    }
    let color = if focused || checked { pal().text } else { pal().text_dim };
    painter.text(egui::pos2(rect.left() + 36.0, mid), egui::Align2::LEFT_CENTER, name, font(FONT_BODY), color);
    if let Some(trailing) = trailing {
        painter.text(egui::pos2(rect.right() - 14.0, mid), egui::Align2::RIGHT_CENTER, trailing, font(FONT_SMALL), pal().text_dim);
    }
    response.clicked()
}

/// `scroll_to_me` only on the frame focus arrives: repeating it every frame undoes finger drags.
pub(crate) fn scroll_on_focus_arrival(ui: &egui::Ui, response: &egui::Response) {
    let key = response.id.with("focus_pass");
    let pass = ui.ctx().cumulative_pass_nr();
    let previous = ui.ctx().data_mut(|d| {
        let previous = d.get_temp::<u64>(key);
        d.insert_temp(key, pass);
        previous
    });
    if previous.is_none_or(|p| p + 1 < pass) {
        response.scroll_to_me(None);
    }
}

fn scroll_radio_on_focus_change(ui: &egui::Ui, response: &egui::Response) {
    let key = egui::Id::new("radio_last_focus");
    let changed = ui.ctx().data_mut(|d| {
        let changed = d.get_temp::<egui::Id>(key) != Some(response.id);
        d.insert_temp(key, response.id);
        changed
    });
    if changed {
        response.scroll_to_me(None);
    }
}

#[cfg(test)]
mod focus_scroll_tests {
    #[test]
    fn a_drag_survives_a_focused_row() {
        let ctx = egui::Context::default();
        let at = |y| egui::pos2(100.0, y);
        let down = egui::Event::PointerButton { pos: at(150.0), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() };
        let frames = [vec![], vec![], vec![], vec![egui::Event::PointerMoved(at(150.0)), down], vec![egui::Event::PointerMoved(at(80.0))], vec![egui::Event::PointerMoved(at(20.0))]];
        let mut offset = 0.0;
        for (i, events) in frames.into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 200.0))),
                time: Some(i as f64 * 0.016),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    offset = egui::ScrollArea::vertical().show(ui, |ui| {
                        for row in 0..30 {
                            let (_, response) = ui.allocate_exact_size(egui::vec2(180.0, 30.0), egui::Sense::click());
                            if row == 0 {
                                super::scroll_on_focus_arrival(ui, &response);
                            }
                        }
                    }).state.offset.y;
                });
            });
        }
        assert!(offset > 50.0, "drag was snapped back: {offset}");
    }

    #[test]
    fn confirm_and_cancel_glyphs_swap_when_circle_confirms() {
        use super::{Glyph, button_texture_index};
        assert_eq!(button_texture_index(Glyph::Cross, false), Some(0));
        assert_eq!(button_texture_index(Glyph::Circle, false), Some(1));
        assert_eq!(button_texture_index(Glyph::Cross, true), Some(1));
        assert_eq!(button_texture_index(Glyph::Circle, true), Some(0));
        assert_eq!(button_texture_index(Glyph::Triangle, true), Some(2));
        assert_eq!(button_texture_index(Glyph::Square, true), Some(3));
    }
}

/// A row of buttons centred in a centred modal: `ui.horizontal` always packs to the left.
/// Uses last frame's width (painted every frame, so only the very first frame sits left).
pub(crate) fn centered_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let id = ui.id().with("centered_row");
    let width: f32 = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(0.0);
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
        let start = ui.cursor().min.x;
        add(ui);
        let used = ui.min_rect().max.x - start;
        ui.ctx().data_mut(|d| d.insert_temp(id, used));
    });
}
