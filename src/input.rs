use sdl2::controller::{Axis, Button, GameController};
use sdl2::event::Event;
use sdl2::keyboard::Keycode;
use sdl2::mouse::MouseButton;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputCommand {
    Back,
    Confirm,
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    CategoryPrev,
    CategoryNext,
}
/// Steps of the game data prompt, in order; later ones are skipped when not needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataStep {
    /// App only (VPK) or app + game data.
    #[default]
    Choice,
    /// Pick among `game_data_languages` (only when the game has any).
    Language,
    /// Heavy data only: download on the Vita or copy from a PC.
    Method,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTarget {
    Search,
    Comment,
    Report,
    ProfileName,
    AuthUsername,
    AuthPassword,
    AuthEmail,
    VerifyScore,
    VerifyNote,
    /// Index into `roms::ROM_CONSOLES`.
    RomsDir(u8),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailFocus {
    #[default]
    Primary,
    Author,
    Screenshots,
    Requirements,
    /// The like / report / comment row under the title.
    Like,
    Report,
    Comment,
    Verify,
    /// Star 1..=5 in the community rating row.
    Rating(u8),
    /// Community / Verified comments tab switcher.
    CommentTab,
    /// Index into top-level replyable comments of the active tab.
    CommentReply(usize),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StoreTab {
    #[default]
    Categories,
    Library,
    Updates,
    Roms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContentTypeGroup {
    #[default]
    Home,
    Games,
    Apps,
    Emulators,
    Plugins,
    Themes,
}

impl ContentTypeGroup {
    pub const ALL: [ContentTypeGroup; 6] = [
        ContentTypeGroup::Home,
        ContentTypeGroup::Games,
        ContentTypeGroup::Apps,
        ContentTypeGroup::Emulators,
        ContentTypeGroup::Plugins,
        ContentTypeGroup::Themes,
    ];

    pub fn contains(self, category: crate::data::Category) -> bool {
        use crate::data::Category;
        match self {
            ContentTypeGroup::Home => !matches!(
                category,
                Category::Theme
                    | Category::PsGames
                    | Category::PsVitaGame
                    | Category::PspGame
                    | Category::Ps1Game
            ),
            ContentTypeGroup::Games => matches!(
                category,
                Category::PsGames
                    | Category::PsVitaGame
                    | Category::Port
                    | Category::Original
                    | Category::PspGame
                    | Category::Ps1Game
            ),
            ContentTypeGroup::Apps => {
                matches!(category, Category::Utility | Category::Tool)
            }
            ContentTypeGroup::Emulators => matches!(category, Category::Emulator),
            ContentTypeGroup::Plugins => matches!(category, Category::Plugin),
            ContentTypeGroup::Themes => matches!(category, Category::Theme),
        }
    }

    pub fn sidebar_categories(self) -> &'static [crate::data::Category] {
        use crate::data::Category;
        match self {
            ContentTypeGroup::Home | ContentTypeGroup::Games => &[
                Category::PsGames,
                Category::Port,
                Category::Original,
            ],
            ContentTypeGroup::Apps => &[Category::Utility, Category::Tool],
            ContentTypeGroup::Emulators => &[Category::Emulator],
            ContentTypeGroup::Plugins => &[Category::Plugin],
            ContentTypeGroup::Themes => &[Category::Theme],
        }
    }

    /// Same grid width on every tab; a match so a tab can get its own later.
    pub fn grid_columns(self) -> usize {
        match self {
            _ => crate::app::ui::GRID_COLUMNS,
        }
    }

    /// Everything △ steps through: the sidebar rows plus the pills under "PS Games".
    pub fn categories(self) -> Vec<crate::data::Category> {
        use crate::data::Category;
        let mut all = Vec::new();
        for &category in self.sidebar_categories() {
            all.push(category);
            if category == Category::PsGames {
                all.extend(Category::PS);
            }
        }
        all
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AppCommand {
    Input(InputCommand),
    SetSearchQuery(String),
    RequestSearch,
    CloseSearch,
    SetCategoryFilter(Option<crate::data::Category>),
    SetContentTypeGroup(ContentTypeGroup),
    SetFavoritesFilter(bool),
    CycleCategoryFilter,
    SetGenreFilter(Option<String>),
    SetSortOrder(crate::data::SortOrder),
    FlipSortDirection,
    SelectApp { index: usize },
    SetStoreTab(StoreTab),
    RomsSelectConsole(String),
    RomsSetGenre(Option<String>),
    RomsSetRegion(Option<String>),
    RomsRetry,
    /// Row of the open filter list; 0 is "all".
    PickFilter(usize),
    CloseFilterPicker,
    RomsOpen(usize),
    MoreByAuthor(String),
    OpenScreenshot(usize),
    CloseScreenshot,
    BackToCatalog,
    InstallCurrent,
    DismissInstall,
    CancelInstall,
    /// Arms the cancel on the first press, cancels on the second (○ and the on-screen button).
    RequestCancelInstall,
    CancelDataPrompt,
    InstallAppOnly,
    /// Game data choice in the data prompt: 0 = default, i = extra language i - 1.
    SelectDataLanguage(usize),
    /// Choice step: the user wants the game data too.
    WantGameData,
    /// Leaves the language step and continues with the chosen data.
    ConfirmDataLanguage,
    OpenSettings,
    OpenDownloads,
    /// The Home tile: the list of news.
    OpenNews,
    /// Touch on a news row: open it for reading.
    NewsOpen(usize),
    CloseDownloads,
    /// Downloads modal: focus row i (touch).
    DownloadsFocus(usize),
    /// Downloads modal: pause/resume (false) or cancel (true) the focused row.
    DownloadsAct(bool),
    DownloadsClear,
    CloseSettings,
    /// Settings rail: jump to section i.
    SettingsSection(usize),
    /// Settings content: focus and activate row i of the current section.
    SettingsRow(usize),
    SetTheme(crate::app::ui::theme::ThemeId),
    SetLanguage(crate::app::i18n::Language),
    ToggleInstallNotifications,
    ToggleSoundEffects,
    ToggleReduceMotion,
    ToggleQueueWithoutAsking,
    TogglePspInstallTarget,
    TogglePspStorage,
    ClearIconCache,
    ClearCatalogCache,
    /// Settings → About: upload vitaforge.log / panic.log tails for support.
    SendLogs,
    /// Settings → About: test Wi-Fi, Catalog, GitHub and Archive.org reachability.
    RunNetTest,
    CloseNetTest,
    PurgeAllCache,
    ToggleLike,
    RateCurrent(u8),
    SetCommentTab(bool),
    RequestCommentEntry,
    RequestCommentReply(String),
    OpenVerifyModal,
    /// Touch on a modal row, or Cross on the focused one.
    VerifyActivate(usize),
    SubmitVerifyText(String),
    CloseVerifyEntry,
    SubmitVerification { score: i16, installs_ok: bool, works_ok: bool, note: String },
    RequestReport,
    ReportPick(usize),
    CloseReport,
    ReportSubmit,
    CloseReportEntry,
    SubmitReport(String),
    /// ✕ on the finished Send logs / Report problem progress dialog.
    CloseSendModal,
    CloseProfileEntry,
    SubmitProfileName(String),
    CloseCommentEntry,
    SubmitComment(String),
    RequestAuthInput(TextTarget),
    CloseAuthInput,
    SubmitAuthInput(String),
    AuthToggleMode,
    AuthSubmit,
    AuthLogout,
    /// SELECT: export a profile, report from a game's page, or open Updates / Downloads while browsing.
    SelectButton,
    VerifierApply,
    SelfUpdate,
    LaunchCurrent,
    UninstallCurrent,
    ConfirmUninstall,
    MarkUpdated,
    ConfirmClash,
    CancelClash,
    CancelUninstall,
    DismissSelfUpdate,
    ReportError,
    InstallDependency { id: String, dir: String, file: String },
    UpdateAll,
    ScreenshotStep(i32),
    SetDetailFocus(DetailFocus),
    SetDetailScroll(f32),
    SetDetailMaxScroll(f32),
    SetDetailRatingAt(f32),
    SecondaryAction,
    TertiaryAction,
}
impl From<InputCommand> for AppCommand {
    fn from(cmd: InputCommand) -> Self {
        AppCommand::Input(cmd)
    }
}
pub const FRONT_TOUCH_DEVICE_ID: i64 = 1;
pub fn map_keyboard_event(event: &Event) -> Option<AppCommand> {
    let Event::KeyDown { keycode: Some(key), repeat: false, .. } = event else {
        return None;
    };
    let command = match *key {
        Keycode::Escape => InputCommand::Back,
        Keycode::Return => InputCommand::Confirm,
        Keycode::Up => InputCommand::MoveUp,
        Keycode::Down => InputCommand::MoveDown,
        Keycode::Left => InputCommand::MoveLeft,
        Keycode::Right => InputCommand::MoveRight,
        Keycode::Q | Keycode::PageUp => InputCommand::CategoryPrev,
        Keycode::E | Keycode::PageDown => InputCommand::CategoryNext,
        Keycode::F | Keycode::Slash => return Some(AppCommand::RequestSearch),
        Keycode::L => return Some(AppCommand::ToggleLike),
        Keycode::C => return Some(AppCommand::RequestCommentEntry),
        Keycode::R => return Some(AppCommand::RequestReport),
        Keycode::S => return Some(AppCommand::FlipSortDirection),
        _ => return None,
    };
    Some(command.into())
}
/// Whether the Vita's system setting assigns ○ to confirm and ✕ to cancel.
pub fn circle_confirms() -> bool {
    static CIRCLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CIRCLE.get_or_init(|| {
        #[cfg(target_os = "vita")]
        {
            // SAFETY: zeroed init/boot structs and a live i32 out-pointer.
            unsafe {
                let mut init: vitasdk_sys::SceAppUtilInitParam = std::mem::zeroed();
                let mut boot: vitasdk_sys::SceAppUtilBootParam = std::mem::zeroed();
                let _ = vitasdk_sys::sceAppUtilInit(&mut init, &mut boot);
                let mut assign: i32 = 0;
                vitasdk_sys::sceAppUtilSystemParamGetInt(
                    vitasdk_sys::SCE_SYSTEM_PARAM_ID_ENTER_BUTTON as u32,
                    &mut assign,
                ) == 0
                    && assign as u32 == vitasdk_sys::SCE_SYSTEM_PARAM_ENTER_BUTTON_CIRCLE
            }
        }
        #[cfg(not(target_os = "vita"))]
        {
            false
        }
    })
}
pub fn map_controller_button_event(event: &Event) -> Option<AppCommand> {
    let Event::ControllerButtonDown { button, .. } = event else {
        return None;
    };
    map_controller_button(*button, circle_confirms())
}
fn map_controller_button(button: Button, circle_confirm: bool) -> Option<AppCommand> {
    let command = match button {
        Button::A => if circle_confirm { InputCommand::Back } else { InputCommand::Confirm },
        Button::B => if circle_confirm { InputCommand::Confirm } else { InputCommand::Back },
        Button::Y => return Some(AppCommand::CycleCategoryFilter),
        Button::Start => return Some(AppCommand::OpenSettings),
        Button::X => return Some(AppCommand::FlipSortDirection),
        // Select.
        Button::Back => return Some(AppCommand::SelectButton),
        Button::LeftShoulder => InputCommand::CategoryPrev,
        Button::RightShoulder => InputCommand::CategoryNext,
        // First press comes from the event so a tap shorter than a slow frame isn't lost; polling only repeats.
        Button::DPadUp => InputCommand::MoveUp,
        Button::DPadDown => InputCommand::MoveDown,
        Button::DPadLeft => InputCommand::MoveLeft,
        Button::DPadRight => InputCommand::MoveRight,
        _ => return None,
    };
    Some(command.into())
}
const STICK_DEADZONE: f32 = 0.6;
const STICK_RELEASE: f32 = 0.35;
const STICK_AXIS_BIAS: f32 = 1.3;
/// Left stick as a direction. `held` is last frame's answer: it keeps the axis
/// until clearly released or overtaken, so jitter and diagonals don't re-press.
pub fn stick_direction(x: f32, y: f32, held: Option<InputCommand>) -> Option<InputCommand> {
    use InputCommand::*;
    if let Some(dir) = held {
        let (along, across) = match dir {
            MoveUp => (-y, x),
            MoveDown => (y, x),
            MoveLeft => (-x, y),
            MoveRight => (x, y),
            _ => (0.0, 0.0),
        };
        if along >= STICK_RELEASE && across.abs() < along * STICK_AXIS_BIAS {
            return held;
        }
    }
    if x.abs().max(y.abs()) < STICK_DEADZONE {
        None
    } else if y.abs() >= x.abs() {
        Some(if y < 0.0 { MoveUp } else { MoveDown })
    } else {
        Some(if x < 0.0 { MoveLeft } else { MoveRight })
    }
}
/// `(direction, from_dpad)`. The D-pad wins so a drifting stick can't block it.
pub fn held_direction_of(controller: Option<&GameController>, held: Option<InputCommand>) -> Option<(InputCommand, bool)> {
    let controller = controller?;
    if let Some(dir) = held_dpad_direction(controller) {
        return Some((dir, true));
    }
    let x = controller.axis(Axis::LeftX) as f32 / i16::MAX as f32;
    let y = controller.axis(Axis::LeftY) as f32 / i16::MAX as f32;
    stick_direction(x, y, held).map(|dir| (dir, false))
}
fn held_dpad_direction(controller: &GameController) -> Option<InputCommand> {
    if controller.button(Button::DPadUp) {
        Some(InputCommand::MoveUp)
    } else if controller.button(Button::DPadDown) {
        Some(InputCommand::MoveDown)
    } else if controller.button(Button::DPadLeft) {
        Some(InputCommand::MoveLeft)
    } else if controller.button(Button::DPadRight) {
        Some(InputCommand::MoveRight)
    } else {
        None
    }
}
pub fn register_vita_controller_mapping(sdl: &sdl2::Sdl) -> Result<(), String> {
    let joystick = sdl.joystick()?;
    if joystick.num_joysticks().map_err(|e| e.to_string())? == 0 {
        return Ok(());
    }
    let guid = joystick.device_guid(0).map_err(|e| e.to_string())?;
    let mapping = format!(
        "{guid},PSVita Controller,\
         a:b2,b:b1,x:b3,y:b0,\
         back:b10,start:b11,\
         leftshoulder:b4,rightshoulder:b5,\
         leftstick:b14,rightstick:b15,\
         dpup:b8,dpdown:b6,dpleft:b7,dpright:b9,\
         leftx:a0,lefty:a1,rightx:a2,righty:a3,\
         lefttrigger:b12,righttrigger:b13,platform:PS Vita,"
    );
    sdl.game_controller()?.add_mapping(&mapping).map_err(|e| e.to_string())?;
    Ok(())
}
pub fn open_first_controller(subsystem: &sdl2::GameControllerSubsystem) -> Option<GameController> {
    let available = subsystem.num_joysticks().ok()?;
    (0..available).find_map(|id| subsystem.is_game_controller(id).then(|| subsystem.open(id).ok())?)
}
pub struct Pointer {
    pos: egui::Pos2,
    front_touch: i64,
    active_finger: Option<i64>,
    saw_finger: bool,
    release_pending: bool,
    cancel_pending: bool,
}
impl Pointer {
    pub fn new() -> Self {
        Self::for_touch_device(front_touch_device().unwrap_or(FRONT_TOUCH_DEVICE_ID))
    }
    fn for_touch_device(front_touch: i64) -> Self {
        Self {
            pos: egui::Pos2::ZERO,
            front_touch,
            active_finger: None,
            saw_finger: false,
            release_pending: false,
            cancel_pending: false,
        }
    }
    pub fn deferred(&mut self, out: &mut Vec<egui::Event>) {
        if std::mem::take(&mut self.cancel_pending) {
            let pos = self.pos;
            out.push(self.button_at(pos, egui::PointerButton::Primary, false));
        }
        if std::mem::take(&mut self.release_pending) {
            out.push(egui::Event::PointerGone);
        }
    }
    pub fn map_event(
        &mut self,
        event: &Event,
        screen_size: (f32, f32),
        pixels_per_point: f32,
        out: &mut Vec<egui::Event>,
    ) {
        match *event {
            Event::MouseMotion { which, x, y, .. } if !self.is_emulated(which) => {
                self.pos = mouse_to_screen_pos(x, y, pixels_per_point);
                out.push(egui::Event::PointerMoved(self.pos));
            }
            Event::MouseButtonDown { which, mouse_btn, x, y, .. } if !self.is_emulated(which) => {
                let pos = mouse_to_screen_pos(x, y, pixels_per_point);
                out.push(self.button_at(pos, map_mouse_button(mouse_btn), true));
            }
            Event::MouseButtonUp { which, mouse_btn, x, y, .. } if !self.is_emulated(which) => {
                let pos = mouse_to_screen_pos(x, y, pixels_per_point);
                out.push(self.button_at(pos, map_mouse_button(mouse_btn), false));
            }
            Event::FingerDown { touch_id, finger_id, x, y, .. } if self.is_front(touch_id) => {
                if self.active_finger.is_some() {
                    return; // a second finger must not yank the pointer away from the one dragging
                }
                self.active_finger = Some(finger_id);
                self.saw_finger = true;
                self.release_pending = false;
                let pos = touch_to_screen_pos(x, y, screen_size);
                self.pos = pos;
                out.push(egui::Event::PointerMoved(pos));
                out.push(self.button_at(pos, egui::PointerButton::Primary, true));
            }
            Event::FingerUp { touch_id, finger_id, x, y, .. }
                if self.is_front(touch_id) && self.active_finger == Some(finger_id) =>
            {
                self.active_finger = None;
                self.release_pending = true;
                let pos = touch_to_screen_pos(x, y, screen_size);
                out.push(self.button_at(pos, egui::PointerButton::Primary, false));
            }
            Event::FingerMotion { touch_id, finger_id, x, y, .. }
                if self.is_front(touch_id) && self.active_finger == Some(finger_id) =>
            {
                self.pos = touch_to_screen_pos(x, y, screen_size);
                out.push(egui::Event::PointerMoved(self.pos));
            }
            _ => {}
        }
    }
    pub fn forget_touch(&mut self) {
        self.cancel_pending = self.active_finger.take().is_some();
        self.release_pending = true;
    }
    fn is_front(&self, touch_id: i64) -> bool {
        touch_id == self.front_touch
    }
    fn is_emulated(&self, which: u32) -> bool {
        which == SDL_TOUCH_MOUSEID || self.saw_finger
    }
    fn button_at(&mut self, pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        self.pos = pos;
        egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::default() }
    }
}
impl Default for Pointer {
    fn default() -> Self {
        Self::new()
    }
}
const SDL_TOUCH_MOUSEID: u32 = u32::MAX;
fn front_touch_device() -> Option<i64> {
    // SAFETY: SDL is initialised before the first event, and these only read its device list.
    unsafe {
        let count = sdl2::sys::SDL_GetNumTouchDevices();
        (0..count).map(|index| sdl2::sys::SDL_GetTouchDevice(index)).find(|&id| {
            sdl2::sys::SDL_GetTouchDeviceType(id)
                == sdl2::sys::SDL_TouchDeviceType::SDL_TOUCH_DEVICE_DIRECT
        })
    }
}
fn mouse_to_screen_pos(x: i32, y: i32, pixels_per_point: f32) -> egui::Pos2 {
    egui::pos2(x as f32 / pixels_per_point, y as f32 / pixels_per_point)
}
fn touch_to_screen_pos(x: f32, y: f32, screen_size: (f32, f32)) -> egui::Pos2 {
    egui::pos2(x * screen_size.0, y * screen_size.1)
}
fn map_mouse_button(button: MouseButton) -> egui::PointerButton {
    match button {
        MouseButton::Right => egui::PointerButton::Secondary,
        MouseButton::Middle => egui::PointerButton::Middle,
        _ => egui::PointerButton::Primary,
    }
}

#[cfg(test)]
mod tests {
    use super::{Pointer, SDL_TOUCH_MOUSEID};
    use sdl2::event::Event;
    const SCREEN: (f32, f32) = (960.0, 544.0);
    fn finger(kind: u8, finger_id: i64, x: f32, y: f32) -> Event {
        match kind {
            0 => Event::FingerDown { timestamp: 0, touch_id: 7, finger_id, x, y, dx: 0.0, dy: 0.0, pressure: 1.0 },
            1 => Event::FingerMotion { timestamp: 0, touch_id: 7, finger_id, x, y, dx: 0.0, dy: 0.0, pressure: 1.0 },
            _ => Event::FingerUp { timestamp: 0, touch_id: 7, finger_id, x, y, dx: 0.0, dy: 0.0, pressure: 1.0 },
        }
    }
    fn drain(pointer: &mut Pointer, event: &Event) -> Vec<egui::Event> {
        let mut out = Vec::new();
        pointer.map_event(event, SCREEN, 1.0, &mut out);
        out
    }
    #[test]
    fn detail_focus_defaults_to_primary() {
        assert_eq!(super::DetailFocus::default(), super::DetailFocus::Primary);
    }

    #[test]
    fn a_press_moves_before_it_presses() {
        let mut pointer = Pointer::for_touch_device(7);
        let events = drain(&mut pointer, &finger(0, 1, 0.5, 0.5));
        assert!(matches!(events[0], egui::Event::PointerMoved(pos) if pos == egui::pos2(480.0, 272.0)));
        assert!(matches!(events[1], egui::Event::PointerButton { pressed: true, .. }));
    }
    #[test]
    fn a_second_finger_does_not_steal_the_drag() {
        let mut pointer = Pointer::for_touch_device(7);
        drain(&mut pointer, &finger(0, 1, 0.5, 0.5));
        assert!(drain(&mut pointer, &finger(0, 2, 0.1, 0.1)).is_empty());
        assert!(drain(&mut pointer, &finger(1, 2, 0.2, 0.2)).is_empty());
        assert!(!drain(&mut pointer, &finger(1, 1, 0.6, 0.6)).is_empty());
    }
    #[test]
    fn the_rear_pad_is_not_a_pointer() {
        let mut pointer = Pointer::for_touch_device(0);
        assert!(drain(&mut pointer, &finger(0, 1, 0.5, 0.5)).is_empty());
    }
    #[test]
    fn the_pointer_leaves_a_frame_after_the_finger_lifts() {
        let mut pointer = Pointer::for_touch_device(7);
        drain(&mut pointer, &finger(0, 1, 0.5, 0.5));
        let up = drain(&mut pointer, &finger(2, 1, 0.5, 0.5));
        assert!(matches!(up[..], [egui::Event::PointerButton { pressed: false, .. }]));
        let mut deferred = Vec::new();
        pointer.deferred(&mut deferred);
        assert!(matches!(deferred[..], [egui::Event::PointerGone]));
        let mut again = Vec::new();
        pointer.deferred(&mut again);
        assert!(again.is_empty());
    }
    #[test]
    fn touch_emulated_mouse_events_are_dropped() {
        let mut pointer = Pointer::for_touch_device(7);
        let emulated = Event::MouseMotion {
            timestamp: 0,
            window_id: 0,
            which: SDL_TOUCH_MOUSEID,
            mousestate: sdl2::mouse::MouseState::from_sdl_state(0),
            x: 10,
            y: 10,
            xrel: 0,
            yrel: 0,
        };
        assert!(drain(&mut pointer, &emulated).is_empty());
        let real = Event::MouseMotion {
            timestamp: 0,
            window_id: 0,
            which: 0,
            mousestate: sdl2::mouse::MouseState::from_sdl_state(0),
            x: 10,
            y: 10,
            xrel: 0,
            yrel: 0,
        };
        assert!(!drain(&mut pointer, &real).is_empty());
        drain(&mut pointer, &finger(0, 1, 0.5, 0.5));
        assert!(drain(&mut pointer, &real).is_empty()); // real fingers are in play now
    }
}

#[cfg(test)]
mod stick_tests {
    use super::InputCommand::*;
    use super::stick_direction;
    #[test]
    fn hysteresis_and_diagonals() {
        assert_eq!(stick_direction(0.0, 0.5, None), None);
        assert_eq!(stick_direction(0.0, 0.7, None), Some(MoveDown));
        assert_eq!(stick_direction(0.0, 0.5, Some(MoveDown)), Some(MoveDown));
        assert_eq!(stick_direction(0.0, 0.3, Some(MoveDown)), None);
        assert_eq!(stick_direction(0.75, 0.7, Some(MoveDown)), Some(MoveDown));
        assert_eq!(stick_direction(0.95, 0.4, Some(MoveDown)), Some(MoveRight));
    }
    #[test]
    fn confirm_and_back_follow_enter_button_assignment() {
        use super::{AppCommand, Button, map_controller_button};
        assert_eq!(map_controller_button(Button::A, false), Some(AppCommand::Input(Confirm)));
        assert_eq!(map_controller_button(Button::B, false), Some(AppCommand::Input(Back)));
        assert_eq!(map_controller_button(Button::A, true), Some(AppCommand::Input(Back)));
        assert_eq!(map_controller_button(Button::B, true), Some(AppCommand::Input(Confirm)));
    }
}
