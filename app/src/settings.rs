//! 설정, 최근 파일, 아카이브 이어보기 기록과 그 영속화(SPEC §12, §13).
//!
//! 파일 모양은 Tauri 앱의 `settings.json`과 같다: `settings`, `recentFiles`,
//! `archiveProgress` 세 키. 동영상 이어보기 기록(`videoProgress`)은 이 앱이 더한 키다. 저장 위치만 식별자가 달라 두 앱이 서로 덮어쓰지 않는다.

use std::collections::BTreeMap;
use std::path::PathBuf;

use araview_core::file_identity::FileIdentity;
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

#[path = "settings_writer.rs"]
mod writer;

pub const RECENT_FILES_LIMIT: usize = 20;
pub const ARCHIVE_PROGRESS_LIMIT: usize = 100;
pub const VIDEO_PROGRESS_LIMIT: usize = 100;
pub const PALETTE_MRU_LIMIT: usize = 5;

/// 이미지 미리 로드 전략(SPEC §9.1). 페이지 캐시의 바이트 상한은 `CacheMax`가 따로 정한다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheMode {
    #[serde(rename = "off")]
    Off,
    #[default]
    #[serde(rename = "nearby")]
    Nearby,
    #[serde(rename = "extended")]
    Extended,
    /// 현재 목록 전체를 가까운 순으로 미리 로드한다.
    #[serde(rename = "folder")]
    Folder,
    /// 예전 값. 불러올 때 `Folder` + 1GB로 옮긴다.
    #[serde(rename = "memory-1gb")]
    Memory1Gb,
    /// 예전 값. 불러올 때 `Folder` + 2GB로 옮긴다.
    #[serde(rename = "memory-2gb")]
    Memory2Gb,
}

impl CacheMode {
    /// 현재 목록 전체를 프리페치하는 모드인지.
    pub fn covers_folder(self) -> bool {
        matches!(self, Self::Folder | Self::Memory1Gb | Self::Memory2Gb)
    }
}

/// 페이지 캐시 바이트 상한(SPEC §9.1). 미리 로드 전략과 따로 고른다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheMax {
    #[serde(rename = "512mb")]
    Mb512,
    #[default]
    #[serde(rename = "1gb")]
    Gb1,
    #[serde(rename = "2gb")]
    Gb2,
}

impl CacheMax {
    pub fn bytes(self) -> u64 {
        const MB: u64 = 1024 * 1024;
        match self {
            Self::Mb512 => 512 * MB,
            Self::Gb1 => 1024 * MB,
            Self::Gb2 => 2 * 1024 * MB,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheStorageMode {
    Temporary,
    #[default]
    Persistent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaxResolution {
    #[default]
    #[serde(rename = "original")]
    Original,
    #[serde(rename = "4k")]
    FourK,
    #[serde(rename = "1080p")]
    FullHd,
}

impl MaxResolution {
    /// 긴 변 상한(px). 원본이면 `None`.
    pub fn max_side(self) -> Option<u32> {
        match self {
            Self::Original => None,
            Self::FourK => Some(3840),
            Self::FullHd => Some(1920),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageScalingMode {
    #[default]
    Auto,
    Smooth,
    Pixelated,
}

impl ImageScalingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Smooth => "smooth",
            Self::Pixelated => "pixelated",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewMode {
    #[default]
    Single,
    LeftToRight,
    RightToLeft,
    Webtoon,
}

impl ViewMode {
    pub fn is_dual(self) -> bool {
        matches!(self, Self::LeftToRight | Self::RightToLeft)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewerBackground {
    #[default]
    Theme,
    Black,
    White,
    Checker,
}

impl ViewerBackground {
    /// `B` 단축키 순환: theme → black → white → checker.
    pub fn next(self) -> Self {
        match self {
            Self::Theme => Self::Black,
            Self::Black => Self::White,
            Self::White => Self::Checker,
            Self::Checker => Self::Theme,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    #[default]
    Name,
    Date,
    Size,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    Width,
    Height,
    Screen,
    #[default]
    Auto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockPosition {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

impl DockPosition {
    pub fn is_horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

/// 앱 밝기. 설정 객체가 아니라 저장소의 별도 키로 둔다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// 마지막 창 위치와 크기(논리 픽셀).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockThumbSize {
    #[default]
    S,
    M,
    L,
}

impl DockThumbSize {
    /// 썸네일 한 변(px).
    pub fn side(self) -> f32 {
        match self {
            Self::S => 56.0,
            Self::M => 80.0,
            Self::L => 112.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WheelAction {
    Prev,
    Next,
    ZoomIn,
    ZoomOut,
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MouseAction {
    Pan,
    Prev,
    Next,
    ZoomIn,
    ZoomOut,
    ToggleFullscreen,
    ContextMenu,
    #[default]
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WheelMap {
    #[serde(rename = "wheelUp")]
    pub wheel_up: WheelAction,
    #[serde(rename = "wheelDown")]
    pub wheel_down: WheelAction,
    #[serde(rename = "ctrl+wheelUp")]
    pub ctrl_wheel_up: WheelAction,
    #[serde(rename = "ctrl+wheelDown")]
    pub ctrl_wheel_down: WheelAction,
    #[serde(rename = "shift+wheelUp")]
    pub shift_wheel_up: WheelAction,
    #[serde(rename = "shift+wheelDown")]
    pub shift_wheel_down: WheelAction,
    #[serde(rename = "alt+wheelUp")]
    pub alt_wheel_up: WheelAction,
    #[serde(rename = "alt+wheelDown")]
    pub alt_wheel_down: WheelAction,
}

impl Default for WheelMap {
    fn default() -> Self {
        Self {
            wheel_up: WheelAction::Prev,
            wheel_down: WheelAction::Next,
            ctrl_wheel_up: WheelAction::ZoomIn,
            ctrl_wheel_down: WheelAction::ZoomOut,
            shift_wheel_up: WheelAction::None,
            shift_wheel_down: WheelAction::None,
            alt_wheel_up: WheelAction::None,
            alt_wheel_down: WheelAction::None,
        }
    }
}

/// 수식키 없는 휠의 위/아래를 한 쌍으로 묶은 동작. 저장하지 않고 `WheelMap`에서
/// 끌어내므로 값이 두 곳에서 어긋나지 않는다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelMode {
    Navigate,
    Zoom,
}

impl WheelMap {
    /// 일반 휠이 이전/다음 또는 확대/축소로 맞춰져 있으면 그 묶음을 돌려준다.
    /// 위/아래가 서로 다른 동작이면 `None`이다.
    pub fn mode(&self) -> Option<WheelMode> {
        match (self.wheel_up, self.wheel_down) {
            (WheelAction::Prev, WheelAction::Next) => Some(WheelMode::Navigate),
            (WheelAction::ZoomIn, WheelAction::ZoomOut) => Some(WheelMode::Zoom),
            _ => None,
        }
    }

    /// 일반 휠 위/아래를 함께 바꾼다. 수식키 조합은 건드리지 않는다.
    pub fn set_mode(&mut self, mode: WheelMode) {
        let (up, down) = match mode {
            WheelMode::Navigate => (WheelAction::Prev, WheelAction::Next),
            WheelMode::Zoom => (WheelAction::ZoomIn, WheelAction::ZoomOut),
        };
        self.wheel_up = up;
        self.wheel_down = down;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MouseMap {
    pub left_drag: MouseAction,
    pub middle_click: MouseAction,
    pub double_click: MouseAction,
    pub right_click: MouseAction,
}

impl Default for MouseMap {
    fn default() -> Self {
        Self {
            left_drag: MouseAction::Pan,
            middle_click: MouseAction::None,
            double_click: MouseAction::ToggleFullscreen,
            right_click: MouseAction::ContextMenu,
        }
    }
}

/// 단축키 동작 ID와 기본 키(SPEC §14.1). 키 표기는 `Ctrl+Shift+E` 형식이다.
pub const DEFAULT_SHORTCUTS: &[(&str, &str)] = &[
    ("navigatePrev", "ArrowLeft"),
    ("navigateNext", "ArrowRight"),
    ("panLeft", "Ctrl+ArrowLeft"),
    ("panRight", "Ctrl+ArrowRight"),
    ("panUp", "ArrowUp"),
    ("panDown", "ArrowDown"),
    ("zoomIn", "="),
    ("zoomOut", "-"),
    ("resetView", "0"),
    ("fitWidth", "1"),
    ("fitHeight", "2"),
    ("fitScreen", "3"),
    ("openFile", "Ctrl+O"),
    ("closeImage", "Escape"),
    ("toggleExif", "I"),
    ("rotateCW", "R"),
    ("rotateCCW", "Shift+R"),
    ("flipH", "H"),
    ("flipV", "V"),
    ("toggleFullscreen", "F11"),
    ("toggleAlwaysOnTop", "T"),
    ("copyImage", "Ctrl+C"),
    ("trashFile", "Delete"),
    ("revealInExplorer", "Ctrl+Shift+E"),
    ("openExternal", "Ctrl+Shift+O"),
    ("cycleBackground", "B"),
    ("renameFile", "F2"),
    ("copyPath", "Ctrl+Shift+C"),
    ("ocr", "Ctrl+Shift+T"),
    ("ocrHighlight", "Ctrl+Shift+H"),
    ("togglePalette", "Ctrl+K"),
    ("jumpPrev10", "PageUp"),
    ("jumpNext10", "PageDown"),
    ("jumpFirst", "Home"),
    ("jumpLast", "End"),
    ("toggleGrid", "G"),
    ("toggleDockHidden", "D"),
    ("toggleGifPlayback", "Space"),
    ("gifPrevFrame", ","),
    ("gifNextFrame", "."),
    ("videoSeekBack", "Shift+ArrowLeft"),
    ("videoSeekForward", "Shift+ArrowRight"),
    ("videoVolumeUp", "Shift+ArrowUp"),
    ("videoVolumeDown", "Shift+ArrowDown"),
    ("videoToggleMute", "M"),
    ("videoSpeedDown", "["),
    ("videoSpeedUp", "]"),
    ("videoSpeedReset", "Backspace"),
    ("videoToggleLoop", "L"),
    ("videoToggleSubtitles", "C"),
    ("videoSubtitleDelayMinus", "Alt+["),
    ("videoSubtitleDelayPlus", "Alt+]"),
];

pub type ShortcutMap = BTreeMap<String, String>;

pub fn default_shortcuts() -> ShortcutMap {
    DEFAULT_SHORTCUTS
        .iter()
        .map(|(id, key)| ((*id).to_owned(), (*key).to_owned()))
        .collect()
}

/// 알 수 없는 동작은 버리고 빠진 동작은 기본값으로 채운다. 빈 문자열은 사용자가
/// 해제한 바인딩이라 그대로 둔다.
fn sanitize_shortcuts(saved: ShortcutMap) -> ShortcutMap {
    let mut map = default_shortcuts();
    for (id, key) in saved {
        // 쓸 수 없는 조합(Tab, Meta 등)이 저장돼 있으면 기본값을 유지한다.
        if let Some(slot) = map.get_mut(&id)
            && (key.is_empty() || crate::keys::is_valid_spec(&key))
        {
            *slot = key;
        }
    }
    map
}

/// 새 설정 키가 없는 기존 `settings.json`도 자동 확인 기본값(켜짐)을 유지한다.
fn default_auto_check_updates() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub language: Language,
    pub loop_navigation: bool,
    pub cache_mode: CacheMode,
    /// 페이지 캐시 바이트 상한. 미리 로드 전략과 따로 고른다(SPEC §9.1).
    pub cache_max: CacheMax,
    pub cache_storage_mode: CacheStorageMode,
    /// 켜면 클라우드 전용(온디맨드) 파일도 썸네일·옆 페이지를 미리 내려받는다.
    /// 끄면(기본) 실제로 화면에 들어온 파일만 내려받는다(SPEC §9.6).
    pub cloud_auto_download: bool,
    pub max_resolution: MaxResolution,
    pub image_scaling_mode: ImageScalingMode,
    pub view_mode: ViewMode,
    pub webtoon_page_boundaries: bool,
    pub webtoon_fit_width: bool,
    pub webtoon_show_progress: bool,
    pub webtoon_thumbnail_jump: bool,
    pub auto_open_last_file: bool,
    pub record_recent_files: bool,
    /// 삭제 요청을 받으면 확인 창 없이 바로 휴지통으로 보낸다.
    pub trash_without_confirm: bool,
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
    pub viewer_background: ViewerBackground,
    #[serde(rename = "autoHideUI")]
    pub auto_hide_ui: bool,
    pub menu_bar_hidden: bool,
    /// 읽는 동안 도크와 상태바를 그리지 않는다. 가장자리 호버로도 나타나지 않는다(SPEC §3.2).
    pub dock_hidden: bool,
    pub always_on_top: bool,
    pub sort_key: SortKey,
    pub sort_descending: bool,
    pub include_subfolders: bool,
    pub skip_broken_files: bool,
    pub resume_reading: bool,
    pub show_cover_alone: bool,
    pub show_wide_page_alone: bool,
    pub show_comic_info: bool,
    pub comic_auto_dual_view: bool,
    pub fit_mode: FitMode,
    pub dock_position: DockPosition,
    pub dock_visible: bool,
    pub dock_thumb_size: DockThumbSize,
    pub dock_show_name: bool,
    pub dock_show_index: bool,
    pub shortcuts: ShortcutMap,
    pub wheel: WheelMap,
    pub mouse: MouseMap,
    /// 동영상을 열면 바로 재생한다(SPEC §7.6).
    pub video_autoplay: bool,
    /// 동영상 음량(0~1). 재생 중 바꾸면 기억한다.
    pub video_volume: f32,
    pub video_muted: bool,
    /// 동영상을 끝에서 처음으로 이어 반복한다.
    pub video_loop: bool,
    /// 동영상과 같은 이름의 자막 파일을 자동으로 켠다.
    pub video_subtitles: bool,
    /// 동영상을 마지막으로 보던 위치부터 다시 재생한다(SPEC §7.6, §12).
    pub video_resume: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::Ko,
            loop_navigation: false,
            cache_mode: CacheMode::Nearby,
            cache_max: CacheMax::Gb1,
            cache_storage_mode: CacheStorageMode::Persistent,
            cloud_auto_download: false,
            max_resolution: MaxResolution::Original,
            image_scaling_mode: ImageScalingMode::Auto,
            view_mode: ViewMode::Single,
            webtoon_page_boundaries: false,
            webtoon_fit_width: false,
            webtoon_show_progress: true,
            webtoon_thumbnail_jump: true,
            auto_open_last_file: false,
            record_recent_files: true,
            trash_without_confirm: false,
            auto_check_updates: true,
            viewer_background: ViewerBackground::Theme,
            auto_hide_ui: false,
            menu_bar_hidden: false,
            dock_hidden: false,
            always_on_top: false,
            sort_key: SortKey::Name,
            sort_descending: false,
            include_subfolders: false,
            skip_broken_files: false,
            resume_reading: true,
            show_cover_alone: true,
            show_wide_page_alone: true,
            show_comic_info: true,
            comic_auto_dual_view: true,
            fit_mode: FitMode::Auto,
            dock_position: DockPosition::Bottom,
            dock_visible: true,
            dock_thumb_size: DockThumbSize::S,
            dock_show_name: false,
            dock_show_index: false,
            shortcuts: default_shortcuts(),
            wheel: WheelMap::default(),
            mouse: MouseMap::default(),
            video_autoplay: true,
            video_volume: 1.0,
            video_muted: false,
            video_loop: false,
            video_subtitles: true,
            video_resume: true,
        }
    }
}

impl Settings {
    fn sanitized(mut self) -> Self {
        // 예전 `memory-*` 캐시 모드는 폴더 전체 전략과 바이트 상한으로 나눠 옮긴다(SPEC §9.1).
        match self.cache_mode {
            CacheMode::Memory1Gb => {
                self.cache_mode = CacheMode::Folder;
                self.cache_max = CacheMax::Gb1;
            }
            CacheMode::Memory2Gb => {
                self.cache_mode = CacheMode::Folder;
                self.cache_max = CacheMax::Gb2;
            }
            _ => {}
        }
        self.shortcuts = sanitize_shortcuts(std::mem::take(&mut self.shortcuts));
        // 왼쪽 드래그는 pan 또는 none만 허용한다(SPEC §14.3).
        if !matches!(self.mouse.left_drag, MouseAction::Pan | MouseAction::None) {
            self.mouse.left_drag = MouseAction::Pan;
        }
        // 1.x(Tauri)는 같은 키에 0~100 백분율을 저장했다. 1보다 크면 백분율로 읽는다.
        self.video_volume = match self.video_volume {
            volume if !volume.is_finite() => 1.0,
            volume if volume > 1.0 => (volume / 100.0).clamp(0.0, 1.0),
            volume => volume.clamp(0.0, 1.0),
        };
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveProgress {
    pub entry: String,
    pub index: usize,
    pub total: usize,
    /// 파일 identity(SPEC §8). identity가 있는 기록만 지금 파일과 같은지 검증해
    /// 같은 경로의 아카이브가 내용만 교체되면 기록을 버린다. identity 없는
    /// 옛 기록은 한 번만 신뢰하고 다음 저장 때 identity를 기록한다(SPEC §12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<FileIdentity>,
}

/// 동영상 이어보기 기록(SPEC §7.6, §12). 위치와 길이는 초다.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoProgress {
    pub position: f64,
    pub duration: f64,
    /// 파일 identity(SPEC §8). 같은 경로의 파일이 바뀌었으면 기록을 쓰지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<FileIdentity>,
}

impl VideoProgress {
    /// 이 기록을 지금 파일에서 이어볼 수 있는지. 규칙은 아카이브 기록과 같다.
    pub fn matches_identity(&self, current: Option<FileIdentity>) -> bool {
        match (&self.identity, current) {
            (Some(stored), Some(current)) => *stored == current,
            _ => true,
        }
    }
}

impl ArchiveProgress {
    /// 이 기록을 지금 파일 identity에서도 이어볼 수 있는지. identity가 기록된
    /// 기록만 검증하고, 지금 파일을 못 읽는 경우(없어서 열기가 어차피 실패함)는
    /// 신뢰한다.
    pub fn matches_identity(&self, current: Option<FileIdentity>) -> bool {
        match (&self.identity, current) {
            (Some(stored), Some(current)) => *stored == current,
            _ => true,
        }
    }
}

/// 파일의 최상위 키. 어느 키든 모양이 어긋나면 그 키만 버린다. 한 키 때문에 문서
/// 전체가 손상으로 분류되면 멀쩡한 설정과 기록까지 기본값으로 돌아가기 때문이다.
#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StoreFile {
    settings: serde_json::Value,
    #[serde(deserialize_with = "lenient_strings")]
    recent_files: Vec<String>,
    /// 삽입 순서를 LRU로 쓰므로 (경로, 기록) 쌍 목록으로 들고, 파일에는 객체로 쓴다.
    #[serde(with = "progress_map")]
    archive_progress: Vec<(String, ArchiveProgress)>,
    #[serde(with = "progress_map")]
    video_progress: Vec<(String, VideoProgress)>,
    theme: serde_json::Value,
    window: serde_json::Value,
    #[serde(deserialize_with = "lenient_strings")]
    palette_mru: Vec<String>,
}

/// 문자열 배열을 읽되 어긋난 값은 버린다. 배열이 아니면 빈 목록이고, 문자열이 아닌
/// 원소는 건너뛴다.
fn lenient_strings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|item| match item {
                serde_json::Value::String(text) => Some(text),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

mod progress_map {
    use std::marker::PhantomData;

    use serde::de::DeserializeOwned;
    use serde::ser::SerializeMap as _;
    use serde::{Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize>(
        items: &[(String, T)],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(items.len()))?;
        for (path, progress) in items {
            map.serialize_entry(path, progress)?;
        }
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: DeserializeOwned>(
        deserializer: D,
    ) -> Result<Vec<(String, T)>, D::Error> {
        // serde_json의 preserve_order 없이도 파일 순서를 지키려고 직접 순회한다.
        struct Visitor<T>(PhantomData<T>);
        impl<'de, T: DeserializeOwned> serde::de::Visitor<'de> for Visitor<T> {
            type Value = Vec<(String, T)>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("progress map")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(key) = access.next_key::<String>()? {
                    // 한 항목이 깨져도 나머지 기록은 살린다.
                    let value = access.next_value::<serde_json::Value>()?;
                    if let Ok(progress) = serde_json::from_value::<T>(value) {
                        out.push((key, progress));
                    }
                }
                Ok(out)
            }
            // 객체가 아닌 값(null, 배열, 문자열 등)은 기록 없음으로 읽는다. 여기서
            // 실패하면 설정 문서 전체가 손상으로 분류된다.
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Vec::new())
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(Vec::new())
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(Vec::new())
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(Vec::new())
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(Vec::new())
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(Vec::new())
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                while access.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(Vec::new())
            }
        }
        deserializer.deserialize_any(Visitor(PhantomData))
    }
}

/// 앱 전역 설정 저장소.
pub struct SettingsStore {
    pub settings: Settings,
    pub recent_files: Vec<String>,
    pub theme: ThemeChoice,
    pub window: Option<WindowState>,
    /// 명령 팔레트에서 최근에 실행한 명령 ID(최신 먼저).
    pub palette_mru: Vec<String>,
    archive_progress: Vec<(String, ArchiveProgress)>,
    video_progress: Vec<(String, VideoProgress)>,
    writer: Option<writer::SettingsWriter>,
}

impl Global for SettingsStore {}

impl SettingsStore {
    /// `dir/settings.json`을 읽는다. 파일이 없거나 깨졌으면 기본값으로 시작하고,
    /// 필드 단위로 손상된 값만 기본값으로 되돌린다. JSON 손상은 로그에 남기고
    /// 다음 저장 전에 원본 바이트를 보존한다. 읽기 실패 시에는 덮어쓰지 않는다.
    pub fn load(dir: Option<PathBuf>) -> Self {
        let path = dir.map(|dir| dir.join("settings.json"));
        let mut damaged = None;
        let mut writable = true;
        let file = path
            .as_ref()
            .and_then(|path| match std::fs::read(path) {
                Ok(bytes) => match serde_json::from_slice::<StoreFile>(&bytes) {
                    Ok(file) => Some(file),
                    Err(error) => {
                        log::warn!(
                            "[settings] invalid JSON in {}: {error}; preserving original before save",
                            path.display()
                        );
                        damaged = Some(bytes);
                        None
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    log::warn!(
                        "[settings] failed to read {}: {error}; saving disabled for this session",
                        path.display()
                    );
                    writable = false;
                    None
                }
            })
            .unwrap_or_default();
        let writer = path.filter(|_| writable).and_then(|path| {
            writer::SettingsWriter::new(path, damaged, |path, error| {
                log::warn!("[settings] failed to save {}: {error}", path.display());
            })
            .map_err(|error| log::warn!("[settings] failed to start writer: {error}"))
            .ok()
        });
        let has_language = file.settings.get("language").is_some();
        let mut settings = restore_settings(file.settings).sanitized();
        if !has_language {
            settings.language = crate::i18n::detect_system_language();
        }
        // 손으로 고쳤거나 다른 버전이 쓴 파일이 한도를 넘어도 저장할 때와 같은 한도로 맞춘다.
        let mut recent_files = file.recent_files;
        recent_files.truncate(RECENT_FILES_LIMIT);
        let mut palette_mru = file.palette_mru;
        palette_mru.truncate(PALETTE_MRU_LIMIT);
        // 이어보기 기록은 뒤쪽이 최근이라 앞에서부터 덜어 낸다.
        let mut archive_progress = file.archive_progress;
        let overflow = archive_progress
            .len()
            .saturating_sub(ARCHIVE_PROGRESS_LIMIT);
        archive_progress.drain(..overflow);
        let mut video_progress = file.video_progress;
        let overflow = video_progress.len().saturating_sub(VIDEO_PROGRESS_LIMIT);
        video_progress.drain(..overflow);
        Self {
            settings,
            recent_files,
            // 손상된 값은 기본값으로 되돌린다.
            theme: serde_json::from_value(file.theme).unwrap_or_default(),
            window: serde_json::from_value(file.window).ok(),
            palette_mru,
            archive_progress,
            video_progress,
            writer,
        }
    }

    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// 설정을 고치고 단일 writer에 불변 스냅샷을 순서대로 보낸다.
    pub fn update(cx: &mut App, edit: impl FnOnce(&mut Settings)) {
        let store = cx.global_mut::<Self>();
        edit(&mut store.settings);
        store.save();
    }

    pub fn set_theme(cx: &mut App, theme: ThemeChoice) {
        let store = cx.global_mut::<Self>();
        store.theme = theme;
        store.save();
    }

    /// 창 상태는 리사이즈마다 바뀌므로 메모리에만 두고 `flush`에서 쓴다.
    pub fn set_window(cx: &mut App, window: WindowState) {
        cx.global_mut::<Self>().window = Some(window);
    }

    pub fn flush(cx: &App) {
        let store = cx.global::<Self>();
        store.save();
        if let Some(writer) = &store.writer
            && let Err(error) = writer.flush()
        {
            log::warn!("[settings] flush failed: {error}");
        }
    }

    pub fn push_palette_mru(cx: &mut App, command: &str) {
        let store = cx.global_mut::<Self>();
        store.palette_mru.retain(|item| item != command);
        store.palette_mru.insert(0, command.to_owned());
        store.palette_mru.truncate(PALETTE_MRU_LIMIT);
        store.save();
    }

    pub fn push_recent(cx: &mut App, path: &str) {
        let store = cx.global_mut::<Self>();
        // 이미 맨 앞이면 저장 요청을 생략한다.
        if store
            .recent_files
            .first()
            .is_some_and(|first| first == path)
        {
            return;
        }
        store.recent_files.retain(|item| item != path);
        store.recent_files.insert(0, path.to_owned());
        store.recent_files.truncate(RECENT_FILES_LIMIT);
        store.save();
    }

    pub fn remove_recent(cx: &mut App, path: &str) {
        let store = cx.global_mut::<Self>();
        store.recent_files.retain(|item| item != path);
        store.save();
    }

    pub fn replace_recent(cx: &mut App, old: &str, new: &str) {
        let store = cx.global_mut::<Self>();
        for item in &mut store.recent_files {
            if item == old {
                *item = new.to_owned();
            }
        }
        store.save();
    }

    pub fn clear_recent(cx: &mut App) {
        let store = cx.global_mut::<Self>();
        store.recent_files.clear();
        store.save();
    }

    pub fn archive_progress(&self, archive: &str) -> Option<&ArchiveProgress> {
        self.archive_progress
            .iter()
            .find(|(path, _)| path == archive)
            .map(|(_, progress)| progress)
    }

    pub fn set_archive_progress(cx: &mut App, archive: &str, progress: ArchiveProgress) {
        let store = cx.global_mut::<Self>();
        // 같은 위치를 다시 저장하면 저장 요청을 생략한다. 아카이브 웹툰에서
        // 중심 페이지가 바뀔 때마다 호출되므로 반복 저장을 아낀다.
        if store
            .archive_progress
            .iter()
            .any(|(path, existing)| path == archive && existing == &progress)
        {
            return;
        }
        store.archive_progress.retain(|(path, _)| path != archive);
        store.archive_progress.push((archive.to_owned(), progress));
        let overflow = store
            .archive_progress
            .len()
            .saturating_sub(ARCHIVE_PROGRESS_LIMIT);
        store.archive_progress.drain(..overflow);
        store.save();
    }

    pub fn video_progress(&self, video: &str) -> Option<&VideoProgress> {
        self.video_progress
            .iter()
            .find(|(path, _)| path == video)
            .map(|(_, progress)| progress)
    }

    /// 동영상 위치를 기록한다. `None`이면 기록을 지운다(끝까지 봤거나 처음 부분).
    pub fn set_video_progress(cx: &mut App, video: &str, progress: Option<VideoProgress>) {
        let store = cx.global_mut::<Self>();
        let existing = store.video_progress(video);
        if existing == progress.as_ref() {
            return;
        }
        store.video_progress.retain(|(path, _)| path != video);
        if let Some(progress) = progress {
            store.video_progress.push((video.to_owned(), progress));
            let overflow = store
                .video_progress
                .len()
                .saturating_sub(VIDEO_PROGRESS_LIMIT);
            store.video_progress.drain(..overflow);
        }
        store.save();
    }

    fn save(&self) {
        let Some(writer) = &self.writer else {
            return;
        };
        let file = StoreFile {
            settings: serde_json::to_value(&self.settings).unwrap_or_default(),
            recent_files: self.recent_files.clone(),
            archive_progress: self.archive_progress.clone(),
            video_progress: self.video_progress.clone(),
            theme: serde_json::to_value(self.theme).unwrap_or_default(),
            window: serde_json::to_value(self.window).unwrap_or_default(),
            palette_mru: self.palette_mru.clone(),
        };
        let result = serde_json::to_vec_pretty(&file)
            .map_err(std::io::Error::other)
            .and_then(|bytes| writer.save(bytes));
        if let Err(error) = result {
            log::warn!("[settings] failed to queue snapshot: {error}");
        }
    }
}

/// 저장된 객체에서 읽을 수 있는 필드만 살리고 나머지는 기본값으로 둔다.
fn restore_settings(saved: serde_json::Value) -> Settings {
    if let Ok(settings) = serde_json::from_value::<Settings>(saved.clone()) {
        return settings;
    }
    let serde_json::Value::Object(saved) = saved else {
        return Settings::default();
    };
    let mut merged = match serde_json::to_value(Settings::default()) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => return Settings::default(),
    };
    let readable = |merged: &serde_json::Map<String, serde_json::Value>| {
        serde_json::from_value::<Settings>(serde_json::Value::Object(merged.clone())).is_ok()
    };
    for (key, value) in saved {
        // 값을 하나씩 넣어 보고 역직렬화가 실패하면 그 키만 기본값으로 되돌린다.
        // 모르는 키는 역직렬화가 무시하므로 넣어도 해가 없다.
        let previous = merged.insert(key.clone(), value.clone());
        if readable(&merged) {
            continue;
        }
        match (previous, value) {
            // 묶음 설정(단축키, 휠, 마우스)은 어긋난 항목만 기본값으로 두고 나머지
            // 항목을 살린다. 한 항목 때문에 묶음 전체를 잃지 않는다.
            (Some(serde_json::Value::Object(mut entries)), serde_json::Value::Object(saved)) => {
                for (entry, value) in saved {
                    let previous = entries.insert(entry.clone(), value);
                    merged.insert(key.clone(), serde_json::Value::Object(entries.clone()));
                    if !readable(&merged) {
                        match previous {
                            Some(previous) => entries.insert(entry, previous),
                            None => entries.remove(&entry),
                        };
                    }
                }
                merged.insert(key, serde_json::Value::Object(entries));
            }
            (Some(previous), _) => {
                merged.insert(key, previous);
            }
            (None, _) => {
                merged.remove(&key);
            }
        }
    }
    serde_json::from_value(serde_json::Value::Object(merged)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_document_is_preserved_before_recovery_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = b"{not valid JSON\xff";
        std::fs::write(&path, original).unwrap();
        let store = SettingsStore::load(Some(dir.path().to_owned()));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        store.save();
        store.writer.as_ref().unwrap().flush().unwrap();
        let recovered: StoreFile = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(recovered.settings.is_object());
        let backups: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| entry != &path)
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read(&backups[0]).unwrap(), original);
    }

    #[test]
    fn unreadable_document_is_not_silently_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::create_dir(&path).unwrap();
        let store = SettingsStore::load(Some(dir.path().to_owned()));
        assert!(store.writer.is_none());
        store.save();
        assert!(path.is_dir());
    }

    #[test]
    fn asynchronous_round_trip_keeps_legacy_recovery_and_camel_case() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            br#"{"settings":{"loopNavigation":true,"trashWithoutConfirm":"broken"},"recentFiles":["C:/book.png"]}"#,
        )
        .unwrap();
        let store = SettingsStore::load(Some(dir.path().to_owned()));
        assert!(store.settings.loop_navigation);
        assert!(!store.settings.trash_without_confirm);
        assert_eq!(store.recent_files, ["C:/book.png"]);
        store.save();
        store.writer.as_ref().unwrap().flush().unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["settings"]["loopNavigation"], true);
        assert_eq!(saved["settings"]["trashWithoutConfirm"], false);
        assert!(saved.get("recentFiles").is_some());
        assert!(saved["settings"].get("loop_navigation").is_none());
    }

    /// 최상위 키 하나의 모양이 어긋나도 문서 전체를 손상으로 보지 않는다. 그 키만
    /// 버리고 설정과 나머지 기록은 그대로 읽으며, 원본 백업도 만들지 않는다(SPEC §12).
    #[test]
    fn a_malformed_top_level_key_only_drops_that_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            br#"{
                "settings": {"loopNavigation": true},
                "recentFiles": ["C:/a.png", 5, null, "C:/b.png"],
                "archiveProgress": [],
                "paletteMru": "openFile",
                "theme": "dark"
            }"#,
        )
        .unwrap();

        let store = SettingsStore::load(Some(dir.path().to_owned()));

        assert!(store.settings.loop_navigation);
        assert_eq!(store.theme, ThemeChoice::Dark);
        assert_eq!(store.recent_files, ["C:/a.png", "C:/b.png"]);
        assert!(store.palette_mru.is_empty());
        assert!(store.archive_progress.is_empty());
        store.save();
        store.writer.as_ref().unwrap().flush().unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        for (key, value) in [
            ("recentFiles", "null"),
            ("recentFiles", "{}"),
            ("archiveProgress", "null"),
            ("archiveProgress", "\"none\""),
            ("archiveProgress", "3"),
            ("videoProgress", "null"),
            ("videoProgress", "[1]"),
            ("paletteMru", "null"),
        ] {
            let document = format!(r#"{{"settings":{{"loopNavigation":true}},"{key}":{value}}}"#);
            let file: StoreFile = serde_json::from_str(&document)
                .unwrap_or_else(|error| panic!("{key}: {value}: {error}"));
            assert_eq!(file.settings["loopNavigation"], true, "{key}: {value}");
        }
    }

    /// 손으로 고친 파일이 한도를 넘어도 저장할 때와 같은 한도로 읽는다. 이어보기
    /// 기록은 최근 것(뒤쪽)을 남긴다.
    #[test]
    fn lists_over_their_limits_are_trimmed_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let progress: serde_json::Map<String, serde_json::Value> = (0..ARCHIVE_PROGRESS_LIMIT + 3)
            .map(|index| {
                (
                    format!("C:/book-{index:03}.cbz"),
                    serde_json::json!({"entry": "001.jpg", "index": 0, "total": 1}),
                )
            })
            .collect();
        let document = serde_json::json!({
            "paletteMru": ["a", "b", "c", "d", "e", "f", "g"],
            "archiveProgress": progress,
        });
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();

        let store = SettingsStore::load(Some(dir.path().to_owned()));

        assert_eq!(store.palette_mru, ["a", "b", "c", "d", "e"]);
        assert_eq!(store.archive_progress.len(), ARCHIVE_PROGRESS_LIMIT);
        assert_eq!(store.archive_progress[0].0, "C:/book-003.cbz");
        assert!(store.archive_progress("C:/book-102.cbz").is_some());
        assert!(store.archive_progress("C:/book-000.cbz").is_none());
    }

    /// 묶음 설정(단축키, 휠, 마우스)은 어긋난 항목만 기본값으로 돌아가고 나머지
    /// 항목은 저장한 값을 유지한다.
    #[test]
    fn a_malformed_entry_in_a_map_setting_keeps_the_other_entries() {
        let restored = restore_settings(serde_json::json!({
            "loopNavigation": true,
            "wheel": {"wheelUp": "zoomIn", "wheelDown": "bogus", "shift+wheelUp": "prev"},
            "mouse": {"rightClick": "none", "middleClick": 7},
            "shortcuts": {"zoomIn": 5, "navigateNext": "D"},
        }))
        .sanitized();
        let defaults = Settings::default();

        assert!(restored.loop_navigation);
        assert_eq!(restored.wheel.wheel_up, WheelAction::ZoomIn);
        assert_eq!(restored.wheel.shift_wheel_up, WheelAction::Prev);
        assert_eq!(restored.wheel.wheel_down, defaults.wheel.wheel_down);
        assert_eq!(restored.mouse.right_click, MouseAction::None);
        assert_eq!(restored.mouse.middle_click, defaults.mouse.middle_click);
        assert_eq!(
            restored.shortcuts.get("navigateNext").map(String::as_str),
            Some("D")
        );
        assert_eq!(
            restored.shortcuts.get("zoomIn"),
            defaults.shortcuts.get("zoomIn")
        );
        // 묶음 전체가 객체가 아니면 그 묶음만 기본값이다.
        let restored = restore_settings(serde_json::json!({
            "loopNavigation": true,
            "wheel": "zoom",
        }));
        assert!(restored.loop_navigation);
        assert_eq!(restored.wheel, defaults.wheel);
    }

    /// 삭제 확인 생략은 꺼짐이 기본이다(SPEC §13).
    #[test]
    fn trash_confirmation_is_kept_by_default() {
        assert!(!Settings::default().trash_without_confirm);
    }

    #[test]
    fn legacy_video_settings_map_onto_the_current_ones() {
        // 1.x(Tauri) 설정 모양. 같은 뜻의 키는 이어받고, 없어진 키는 버린다.
        let restored = restore_settings(serde_json::json!({
            "videoAutoplay": false,
            "videoVolume": 25.0,
            "showVideoInfo": false,
            "shortcuts": {
                "videoSeekBack": "J",
                "videoSeekFwd": "K",
                "videoSpeedDown": "[",
                "videoSpeedUp": "]",
                "videoMute": "N",
                "toggleGifPlayback": "Space"
            }
        }))
        .sanitized();

        assert!(!restored.video_autoplay);
        // 1.x는 음량을 백분율로 저장했다.
        assert!((restored.video_volume - 0.25).abs() < 1e-6);
        for id in ["videoSeekFwd", "videoMute"] {
            assert!(!restored.shortcuts.contains_key(id), "{id}");
        }
        let binding = |id: &str| restored.shortcuts.get(id).map(String::as_str);
        assert_eq!(binding("videoSeekBack"), Some("J"));
        assert_eq!(binding("videoSeekForward"), Some("Shift+ArrowRight"));
        assert_eq!(binding("videoToggleMute"), Some("M"));
        assert_eq!(binding("toggleGifPlayback"), Some("Space"));
        let saved = serde_json::to_value(&restored).expect("설정 직렬화");
        assert!(saved.get("showVideoInfo").is_none());
        assert_eq!(
            saved.get("videoVolume").and_then(|v| v.as_f64()),
            Some(0.25)
        );
    }

    /// 동영상 음량은 0~1이며 잘못된 값은 기본값(1)이나 범위 끝으로 맞춘다.
    #[test]
    fn video_volume_is_clamped_to_the_unit_range() {
        for (saved, expected) in [(0.5, 0.5), (-1.0, 0.0), (250.0, 1.0)] {
            let restored =
                restore_settings(serde_json::json!({ "videoVolume": saved })).sanitized();
            assert!((restored.video_volume - expected).abs() < 1e-6, "{saved}");
        }
    }

    /// 페이지 캐시 상한은 1GB가 기본이고 전략과 따로 저장된다(SPEC §9.1, §13).
    #[test]
    fn cache_mode_and_max_are_saved_separately() {
        let settings = Settings {
            cache_mode: CacheMode::Folder,
            cache_max: CacheMax::Mb512,
            ..Settings::default()
        };
        let saved = serde_json::to_value(&settings).expect("설정 직렬화");
        assert_eq!(saved["cacheMode"], serde_json::json!("folder"));
        assert_eq!(saved["cacheMax"], serde_json::json!("512mb"));
        let restored: Settings = serde_json::from_value(saved).expect("설정 복원");
        assert_eq!(restored.cache_mode, CacheMode::Folder);
        assert_eq!(restored.cache_max, CacheMax::Mb512);
    }

    /// 예전 memory 캐시 모드는 폴더 전체 전략과 바이트 상한으로 나눠 옮긴다(SPEC §9.1).
    #[test]
    fn legacy_memory_cache_modes_move_to_folder_and_max() {
        let restored =
            restore_settings(serde_json::json!({ "cacheMode": "memory-1gb" })).sanitized();
        assert_eq!(restored.cache_mode, CacheMode::Folder);
        assert_eq!(restored.cache_max, CacheMax::Gb1);

        let restored =
            restore_settings(serde_json::json!({ "cacheMode": "memory-2gb" })).sanitized();
        assert_eq!(restored.cache_mode, CacheMode::Folder);
        assert_eq!(restored.cache_max, CacheMax::Gb2);
    }

    /// 설정 파일의 키 이름은 camelCase로 저장된다(SPEC §13, `npm run docs:check`).
    #[test]
    fn trash_without_confirm_round_trips() {
        let settings = Settings {
            trash_without_confirm: true,
            ..Settings::default()
        };
        let saved = serde_json::to_value(&settings).expect("설정 직렬화");
        assert_eq!(saved["trashWithoutConfirm"], serde_json::json!(true));
        let restored: Settings = serde_json::from_value(saved).expect("설정 복원");
        assert!(restored.trash_without_confirm);
    }

    /// 저장값이 없으면 기본값(꺼짐) 그대로다.
    #[test]
    fn a_missing_trash_without_confirm_falls_back_to_the_default() {
        let restored = restore_settings(serde_json::json!({ "language": "en" }));
        assert!(!restored.trash_without_confirm);
    }

    /// 자동 업데이트 확인은 켜짐이 기본이다(SPEC §13, §20.1).
    #[test]
    fn auto_check_updates_is_on_by_default() {
        assert!(Settings::default().auto_check_updates);
    }

    /// 설정 파일의 키 이름은 camelCase로 저장된다(SPEC §13, `npm run docs:check`).
    #[test]
    fn auto_check_updates_round_trips() {
        let settings = Settings {
            auto_check_updates: false,
            ..Settings::default()
        };
        let saved = serde_json::to_value(&settings).expect("설정 직렬화");
        assert_eq!(saved["autoCheckUpdates"], serde_json::json!(false));
        let restored: Settings = serde_json::from_value(saved).expect("설정 복원");
        assert!(!restored.auto_check_updates);
    }

    /// 기존 설정 파일에 키가 없어도 자동 확인 기본값(켜짐)을 유지한다.
    #[test]
    fn a_missing_auto_check_updates_falls_back_to_on() {
        let restored = restore_settings(serde_json::json!({ "language": "en" }));
        assert!(restored.auto_check_updates);
    }

    /// 베타 채널을 없앤 뒤의 옛 설정 파일: 남아 있는 `updateChannel`과
    /// `updateChannelChosen`은 무시하고 다음 저장에서도 기록하지 않는다(SPEC §13, §20.1).
    #[test]
    fn a_removed_update_channel_is_ignored() {
        let restored = restore_settings(serde_json::json!({
            "language": "en",
            "updateChannel": "beta",
            "updateChannelChosen": true,
            "cacheMode": "nonsense",
        }));
        assert_eq!(restored.cache_mode, Settings::default().cache_mode);

        let saved = serde_json::to_value(&restored).expect("설정 직렬화");
        assert!(saved.get("updateChannel").is_none());
        assert!(saved.get("updateChannelChosen").is_none());
    }

    /// identity 없는 옛 `settings.json` 기록은 그대로 로드되고 한 번만
    /// 신뢰한다(SPEC §12).
    #[test]
    fn archive_progress_without_identity_loads_from_old_settings_files() {
        let progress: ArchiveProgress = serde_json::from_value(serde_json::json!({
            "entry": "001.jpg",
            "index": 3,
            "total": 12,
        }))
        .expect("이전 기록 복원");
        assert_eq!(progress.index, 3);
        assert!(progress.identity.is_none());
        assert!(progress.matches_identity(None));

        // 저장하면 identity가 함께 기록된다.
        let saved = serde_json::to_value(progress).expect("기록 직렬화");
        assert!(saved["identity"].is_null());
    }

    /// identity가 기록된 기록은 지금 파일과 같을 때만 이어보고, 같은 경로에
    /// 다른 내용이 들어오면 버린다(SPEC §8).
    #[test]
    fn archive_progress_validates_the_file_identity() {
        let identity = FileIdentity {
            size: 1024,
            modified_nanos: 42,
        };
        let progress = ArchiveProgress {
            entry: "001.jpg".to_owned(),
            index: 3,
            total: 12,
            identity: Some(identity),
        };
        assert!(progress.matches_identity(Some(identity)));
        assert!(!progress.matches_identity(Some(FileIdentity {
            size: 2048,
            modified_nanos: 42,
        })));
        // identity 직렬화 키는 camelCase다.
        let saved = serde_json::to_value(&progress).expect("기록 직렬화");
        assert_eq!(saved["identity"]["modifiedNanos"], serde_json::json!(42));
    }

    /// 동영상 이어보기 기록은 `videoProgress`에 경로별로 남고, 깨진 항목만 버리며
    /// 읽을 때 최근 기록을 상한까지 남긴다.
    #[test]
    fn video_progress_loads_trims_and_round_trips() {
        assert!(Settings::default().video_resume);
        let dir = tempfile::tempdir().unwrap();
        let mut progress: serde_json::Map<String, serde_json::Value> = (0..VIDEO_PROGRESS_LIMIT
            + 2)
            .map(|index| {
                (
                    format!("C:/clip-{index:03}.mp4"),
                    serde_json::json!({"position": 42.5, "duration": 600.0}),
                )
            })
            .collect();
        progress.insert(
            "C:/broken.mp4".to_owned(),
            serde_json::json!({"position": "x"}),
        );
        let document = serde_json::json!({ "videoProgress": progress });
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();

        let store = SettingsStore::load(Some(dir.path().to_owned()));

        assert_eq!(store.video_progress.len(), VIDEO_PROGRESS_LIMIT);
        assert!(store.video_progress("C:/clip-001.mp4").is_none());
        assert!(store.video_progress("C:/broken.mp4").is_none());
        let kept = store.video_progress("C:/clip-101.mp4").unwrap();
        assert_eq!(kept.position, 42.5);
        assert_eq!(kept.identity, None);

        let identity = FileIdentity {
            size: 7,
            modified_nanos: 9,
        };
        let saved = VideoProgress {
            position: 12.0,
            duration: 90.0,
            identity: Some(identity),
        };
        assert!(saved.matches_identity(Some(identity)));
        assert!(!saved.matches_identity(Some(FileIdentity {
            size: 8,
            modified_nanos: 9,
        })));
        let file = StoreFile {
            video_progress: vec![("C:/a.mp4".to_owned(), saved.clone())],
            ..StoreFile::default()
        };
        let text = serde_json::to_string(&file).unwrap();
        let back: StoreFile = serde_json::from_str(&text).unwrap();
        assert_eq!(back.video_progress, [("C:/a.mp4".to_owned(), saved)]);
        let value = serde_json::to_value(&file).unwrap();
        assert_eq!(value["videoProgress"]["C:/a.mp4"]["position"], 12.0);
    }

    /// 재생/정지는 `Space`가 기본이고(SPEC §14.1), 기본 단축키끼리 겹치지 않는다.
    #[test]
    fn playback_defaults_to_space_without_conflicts() {
        let shortcuts = default_shortcuts();
        assert_eq!(
            shortcuts.get("toggleGifPlayback").map(String::as_str),
            Some("Space")
        );
        assert!(crate::keys::is_valid_spec("Space"));
        for (action, spec) in &shortcuts {
            assert!(
                crate::keys::conflict(&shortcuts, action, spec).is_none(),
                "{action}의 {spec}가 다른 동작과 겹친다"
            );
        }
    }

    /// 일반 휠 위/아래가 한 쌍을 이루면 묶음 동작을 알아보고, 따로 놀면 없다(SPEC §14.2).
    #[test]
    fn wheel_mode_follows_the_plain_wheel_pair() {
        let mut wheel = WheelMap::default();
        assert_eq!(wheel.mode(), Some(WheelMode::Navigate));

        wheel.set_mode(WheelMode::Zoom);
        assert_eq!(wheel.mode(), Some(WheelMode::Zoom));

        wheel.wheel_down = WheelAction::None;
        assert_eq!(wheel.mode(), None);
    }

    /// 묶음 동작은 일반 휠만 바꾸고 수식키 조합은 남긴다.
    #[test]
    fn wheel_mode_keeps_modifier_slots() {
        let mut wheel = WheelMap::default();
        wheel.set_mode(WheelMode::Zoom);
        assert_eq!(wheel.ctrl_wheel_up, WheelAction::ZoomIn);
        assert_eq!(wheel.ctrl_wheel_down, WheelAction::ZoomOut);
        assert_eq!(wheel.shift_wheel_up, WheelAction::None);
    }
}
