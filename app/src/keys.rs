//! 단축키 표기와 매칭(SPEC §14).
//!
//! 뷰어 단축키는 GPUI 키맵에 바인딩하지 않고 뷰어 루트의 키 입력에서 직접 찾는다.
//! 설정에서 재할당하면 바로 반영된다. 루트는 다이얼로그·입력 포커스를 먼저
//! 검사하고 그리드 또는 뷰어로 전달한다.

use gpui_kit::component::kbd::Kbd;
use gpui_kit::{Keystroke, OperatingSystem, SharedString};

use crate::settings::ShortcutMap;

#[path = "key_routing.rs"]
mod routing;
pub(crate) use routing::{KeyRoute, key_route};

/// 동작 ID와 그 이름의 번역 키.
pub const ACTION_LABELS: &[(&str, &str)] = &[
    ("navigatePrev", "menu.prev"),
    ("navigateNext", "menu.next"),
    ("panLeft", "menu.panLeft"),
    ("panRight", "menu.panRight"),
    ("panUp", "menu.panUp"),
    ("panDown", "menu.panDown"),
    ("zoomIn", "menu.zoomIn"),
    ("zoomOut", "menu.zoomOut"),
    ("resetView", "menu.actualSize"),
    ("fitWidth", "menu.fitWidth"),
    ("fitHeight", "menu.fitHeight"),
    ("fitScreen", "menu.fitScreen"),
    ("openFile", "menu.open"),
    ("closeImage", "menu.closeImage"),
    ("toggleExif", "menu.toggleExif"),
    ("rotateCW", "menu.rotateCw"),
    ("rotateCCW", "menu.rotateCcw"),
    ("flipH", "menu.flipH"),
    ("flipV", "menu.flipV"),
    ("toggleFullscreen", "menu.toggleFullscreen"),
    ("toggleAlwaysOnTop", "menu.toggleAlwaysOnTop"),
    ("copyImage", "menu.copyImage"),
    ("trashFile", "menu.trash"),
    ("revealInExplorer", "menu.reveal"),
    ("openExternal", "menu.openExternal"),
    ("cycleBackground", "menu.cycleBg"),
    ("renameFile", "menu.rename"),
    ("copyPath", "menu.copyPath"),
    ("ocr", "menu.ocr"),
    ("ocrHighlight", "menu.ocrHighlight"),
    ("togglePalette", "palette.open"),
    ("jumpPrev10", "menu.jumpPrev10"),
    ("jumpNext10", "menu.jumpNext10"),
    ("jumpFirst", "menu.jumpFirst"),
    ("jumpLast", "menu.jumpLast"),
    ("toggleGrid", "menu.toggleGrid"),
    ("toggleDockHidden", "menu.toggleDockHidden"),
    ("toggleGifPlayback", "menu.gifPlayPause"),
    ("gifPrevFrame", "menu.gifPrevFrame"),
    ("gifNextFrame", "menu.gifNextFrame"),
    ("videoSeekBack", "menu.videoSeekBack"),
    ("videoSeekForward", "menu.videoSeekForward"),
    ("videoVolumeUp", "menu.videoVolumeUp"),
    ("videoVolumeDown", "menu.videoVolumeDown"),
    ("videoToggleMute", "menu.videoToggleMute"),
    ("videoSpeedDown", "menu.videoSpeedDown"),
    ("videoSpeedUp", "menu.videoSpeedUp"),
    ("videoSpeedReset", "menu.videoSpeedReset"),
    ("videoToggleLoop", "menu.videoToggleLoop"),
    ("videoToggleSubtitles", "menu.videoToggleSubtitles"),
    ("videoSubtitleDelayMinus", "menu.videoSubtitleDelayMinus"),
    ("videoSubtitleDelayPlus", "menu.videoSubtitleDelayPlus"),
];

pub fn label_key(action: &str) -> Option<&'static str> {
    ACTION_LABELS
        .iter()
        .find(|(id, _)| *id == action)
        .map(|(_, key)| *key)
}

/// GPUI 키 이름과 설정 표기(`ArrowLeft` 등)의 대응.
const KEY_NAMES: &[(&str, &str)] = &[
    ("left", "ArrowLeft"),
    ("right", "ArrowRight"),
    ("up", "ArrowUp"),
    ("down", "ArrowDown"),
    ("escape", "Escape"),
    ("delete", "Delete"),
    ("backspace", "Backspace"),
    ("enter", "Enter"),
    ("pageup", "PageUp"),
    ("pagedown", "PageDown"),
    ("home", "Home"),
    ("end", "End"),
    ("insert", "Insert"),
    ("space", "Space"),
];

/// 키 입력을 설정 표기(`Ctrl+Shift+E`)로 바꾼다. 수식키만 눌렀거나 허용하지 않는
/// 조합(`Meta`, `Tab`, §14.3)이면 `None`이다.
pub fn spec_from_keystroke(keystroke: &Keystroke) -> Option<String> {
    let modifiers = keystroke.modifiers;
    // 플랫폼 키(Windows 키)와 Fn 키는 단축키로 쓰지 않는다(§14.3).
    if modifiers.platform || modifiers.function {
        return None;
    }
    let key = keystroke.key.as_str();
    if key.is_empty() || matches!(key, "tab" | "control" | "shift" | "alt" | "capslock") {
        return None;
    }
    let name = match KEY_NAMES.iter().find(|(gpui, _)| *gpui == key) {
        Some((_, display)) => (*display).to_owned(),
        None if key.len() > 1 && key.starts_with('f') && key[1..].parse::<u8>().is_ok() => {
            key.to_ascii_uppercase()
        }
        None if key.chars().count() == 1 => key.to_uppercase(),
        None => return None,
    };
    let mut spec = String::new();
    if modifiers.control {
        spec.push_str("Ctrl+");
    }
    if modifiers.shift {
        spec.push_str("Shift+");
    }
    if modifiers.alt {
        spec.push_str("Alt+");
    }
    spec.push_str(&name);
    Some(spec)
}

/// 비교용 정규형: 수식키 순서를 고정하고 대소문자를 무시한다.
fn canonical(spec: &str) -> Option<String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = spec.split('+').collect();
    // 키 자체가 `+`면 마지막 조각이 비어 있다.
    let key = match parts.pop()? {
        "" if parts.last().is_some_and(|part| part.is_empty()) => {
            parts.pop();
            "+".to_owned()
        }
        "" => return None,
        key => key.trim().to_ascii_lowercase(),
    };
    let (mut ctrl, mut shift, mut alt) = (false, false, false);
    for part in parts {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" => alt = true,
            _ => return None,
        }
    }
    if matches!(key.as_str(), "tab" | "meta") {
        return None;
    }
    Some(format!(
        "{}{}{}{key}",
        if ctrl { "ctrl+" } else { "" },
        if shift { "shift+" } else { "" },
        if alt { "alt+" } else { "" },
    ))
}

/// 설정에 쓸 수 있는 표기인지(§14.3).
pub fn is_valid_spec(spec: &str) -> bool {
    canonical(spec).is_some()
}

/// 키 입력에 할당된 동작 ID.
pub fn action_for<'a>(shortcuts: &'a ShortcutMap, keystroke: &Keystroke) -> Option<&'a str> {
    let pressed = canonical(&spec_from_keystroke(keystroke)?)?;
    shortcuts
        .iter()
        .find(|(_, spec)| canonical(spec).as_deref() == Some(pressed.as_str()))
        .map(|(id, _)| id.as_str())
}

/// `spec`을 이미 쓰고 있는 다른 동작.
pub fn conflict<'a>(shortcuts: &'a ShortcutMap, action: &str, spec: &str) -> Option<&'a str> {
    let wanted = canonical(spec)?;
    shortcuts
        .iter()
        .find(|(id, other)| {
            id.as_str() != action && canonical(other).as_deref() == Some(wanted.as_str())
        })
        .map(|(id, _)| id.as_str())
}

/// 설정 표기(`Ctrl+Shift+E`, `ArrowLeft`, `F11`)를 gpui `Keystroke`로 바꾼다.
/// `Kbd` 표시용이다. 파싱할 수 없으면 `None`이다.
pub fn keystroke_for_spec(spec: &str) -> Option<Keystroke> {
    let canonical = canonical(spec)?;
    let mut parts: Vec<&str> = canonical.split('+').collect();
    let key = parts.pop()?;
    // `canonical`은 키를 소문자로 내리며, 키 자체가 `+`면 마지막 조각이 `+`다.
    let key = if key.is_empty() { "+" } else { key };
    let gpui_key = match key {
        "arrowleft" => "left",
        "arrowright" => "right",
        "arrowup" => "up",
        "arrowdown" => "down",
        "escape" | "delete" | "backspace" | "enter" | "space" | "tab" | "home" | "end"
        | "pageup" | "pagedown" | "insert" => key,
        _ => key,
    };
    let mut stroke = String::new();
    for part in parts {
        stroke.push_str(part);
        stroke.push('-');
    }
    stroke.push_str(gpui_key);
    // 설정 표기는 `Secondary`를 쓰지 않아 OS에 따라 달라지지 않는다.
    Keystroke::parse_with_os(&stroke, host_os()).ok()
}

/// 이 빌드가 따르는 키보드 규약의 OS. `Keystroke::parse_with_os`가 요구한다.
fn host_os() -> OperatingSystem {
    OperatingSystem::Windows
}

/// 설정 표기를 `Kbd` 표시 요소로 바꾼다. 파싱할 수 없으면 `None`이다.
pub fn kbd_for_spec(spec: &str) -> Option<Kbd> {
    keystroke_for_spec(spec).map(Kbd::new)
}

/// 툴팁 문구 뒤에 키를 괄호로 붙인다(`썸네일 그리드 (G)`). 버튼 툴팁의 단축키
/// 표기는 모두 이 형식을 쓴다. 키를 읽을 수 없으면 문구만 돌려준다.
pub fn tooltip_with_spec(label: SharedString, spec: &str) -> SharedString {
    match keystroke_for_spec(spec) {
        Some(stroke) => format!("{label} ({})", Kbd::format(&stroke)).into(),
        None => label,
    }
}

/// 툴팁 문구 뒤에 `action`에 지금 할당된 단축키를 붙인다. 재할당하면 바로
/// 따라가고, 키를 해제했으면 문구만 남는다(SPEC §14.1).
pub fn tooltip_with_shortcut(
    label: SharedString,
    shortcuts: &ShortcutMap,
    action: &str,
) -> SharedString {
    match shortcuts.get(action) {
        Some(spec) => tooltip_with_spec(label, spec),
        None => label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystroke_for_spec_maps_common_specs() {
        let cases = [
            ("Ctrl+O", "ctrl-o"),
            ("Ctrl+Shift+E", "ctrl-shift-e"),
            ("Shift+R", "shift-r"),
            ("ArrowLeft", "left"),
            ("Ctrl+ArrowLeft", "ctrl-left"),
            ("PageUp", "pageup"),
            ("Space", "space"),
            ("F11", "f11"),
            ("I", "i"),
            ("=", "="),
        ];
        for (spec, want) in cases {
            let stroke =
                keystroke_for_spec(spec).unwrap_or_else(|| panic!("{spec}를 파싱하지 못했다"));
            assert_eq!(stroke.unparse(host_os()), want, "{spec}");
        }
    }

    #[test]
    fn keystroke_for_spec_rejects_invalid_specs() {
        for spec in ["", "Tab", "Meta", "Ctrl+Tab", "Ctrl+Foo+Bar"] {
            assert!(keystroke_for_spec(spec).is_none(), "{spec}");
        }
    }

    #[test]
    fn tooltips_append_the_current_key_or_stay_bare() {
        let mut shortcuts = ShortcutMap::new();
        shortcuts.insert("toggleGrid".to_owned(), "G".to_owned());
        shortcuts.insert("openFile".to_owned(), "Ctrl+O".to_owned());
        shortcuts.insert("zoomIn".to_owned(), String::new());
        let tip = |action: &str| tooltip_with_shortcut("Label".into(), &shortcuts, action);
        assert_eq!(tip("toggleGrid").as_ref(), "Label (G)");
        assert_eq!(tip("openFile").as_ref(), "Label (Ctrl+O)");
        // 해제한 키와 할당이 없는 동작은 문구만 남는다.
        assert_eq!(tip("zoomIn").as_ref(), "Label");
        assert_eq!(tip("flipH").as_ref(), "Label");
        assert_eq!(
            tooltip_with_spec("Close".into(), "Escape").as_ref(),
            format!(
                "Close ({})",
                Kbd::format(&keystroke_for_spec("Escape").unwrap())
            )
        );
    }

    #[test]
    fn plus_key_specs_are_valid_and_canonical() {
        for (spec, expected) in [("+", "+"), ("Ctrl++", "ctrl++"), ("Shift++", "shift++")] {
            assert_eq!(canonical(spec).as_deref(), Some(expected), "{spec}");
            assert!(is_valid_spec(spec), "{spec}");
        }
        assert!(canonical("Ctrl+").is_none());
        assert!(canonical("++").is_none());
    }
}
