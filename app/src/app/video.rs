//! 동영상 재생 화면: 재생 세션, 하단 컨트롤, 자막, 단축키 동작(SPEC §7.6).
//!
//! 동영상은 이미지와 같은 페이지 경로를 탄다. 디코드 결과는 포스터 JPEG
//! sidecar(`araview_core::video`)라 목록·썸네일·캐시·양쪽/웹툰 보기는 그대로
//! 동작한다. 단일 보기에서 동영상 페이지가 화면에 올라오면 재생 세션을 열고,
//! 엔진이 넘긴 프레임을 포스터 자리(같은 맞춤·줌·팬)에 그린다. 다른 페이지로
//! 가거나 보기 모드를 바꾸면 세션을 닫는다.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use araview_core::file_identity::FileIdentity;
use araview_core::mkv_subtitle;
use araview_core::subtitle::{self, Subtitles};
use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::*;
use smallvec::smallvec;

use super::AraView;
use super::viewport::{frame_step_button, play_button, playback_panel};
use crate::assets::Ph;
use crate::i18n::{Language, language, t, t_with};
use crate::platform::{PlaybackState, VideoEngine, VideoError, VideoFrame, VideoOptions};
use crate::settings::{SettingsStore, VideoProgress, ViewMode};
use crate::toast::{Toast, WindowToast, push_timed_notification};

/// 이어보기 기록을 남기지 않는 앞부분과 끝부분(초). 처음 이만큼만 봤거나 끝까지
/// 이만큼 남았으면 다음에 처음부터 연다.
pub(super) const RESUME_MARGIN: f64 = 10.0;
/// 길이의 이 비율을 넘게 봤으면 다 본 것으로 친다.
pub(super) const RESUME_DONE_RATIO: f64 = 0.95;

/// 닫을 때 기록할 이어보기 위치. 앞부분이거나 거의 다 봤으면 `None`(기록을 지움).
pub(super) fn resume_point(position: f64, duration: f64) -> Option<f64> {
    if !position.is_finite() || !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    let done = position >= duration * RESUME_DONE_RATIO || duration - position < RESUME_MARGIN;
    (position >= RESUME_MARGIN && !done).then_some(position)
}

/// 단축키 한 번의 탐색 거리(초).
pub(super) const SEEK_STEP: f64 = 5.0;
/// 단축키·휠 한 번의 음량 변화.
const VOLUME_STEP: f64 = 0.05;
/// 자막 싱크 한 번의 조정(ms).
pub(super) const SUBTITLE_DELAY_STEP: i64 = 100;
/// 고를 수 있는 재생 속도.
pub(super) const SPEEDS: &[f64] = &[0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0];

/// 재생 위치·길이 표시. 한 시간이 넘는 영상은 시를 붙인다.
pub(super) fn format_time(seconds: f64, with_hours: bool) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.0).floor() as u64
    } else {
        0
    };
    let (hours, minutes, secs) = (total / 3600, (total / 60) % 60, total % 60);
    if with_hours {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{}:{secs:02}", total / 60)
    }
}

/// 재생 속도 표시(`1.25`, `2`).
pub(super) fn format_rate(rate: f64) -> String {
    let rounded = (rate * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{rounded}")
    }
}

/// 지금 속도에서 한 단계 빠르거나 느린 속도. 끝이면 그대로다.
pub(super) fn step_rate(current: f64, faster: bool) -> f64 {
    if faster {
        SPEEDS
            .iter()
            .copied()
            .find(|speed| *speed > current + 1e-6)
            .unwrap_or(current)
    } else {
        SPEEDS
            .iter()
            .rev()
            .copied()
            .find(|speed| *speed < current - 1e-6)
            .unwrap_or(current)
    }
}

/// 탐색 목표를 영상 안으로 자른다. 길이를 모르면 앞만 자른다.
pub(super) fn clamp_seek(target: f64, duration: f64) -> f64 {
    let target = target.max(0.0);
    if duration > 0.0 {
        target.min(duration)
    } else {
        target
    }
}

/// 음량을 한 단계 바꾼다. 0과 1 사이에서 5% 단위로 맞춘다.
pub(super) fn step_volume(current: f64, up: bool) -> f64 {
    let steps = (current / VOLUME_STEP).round();
    let next = if up { steps + 1.0 } else { steps - 1.0 };
    (next * VOLUME_STEP).clamp(0.0, 1.0)
}

/// 자막 싱크 표시(`+0.3`, `-1.2`, `0`).
pub(super) fn format_offset(offset_ms: i64) -> String {
    if offset_ms == 0 {
        return "0".into();
    }
    let sign = if offset_ms > 0 { "+" } else { "-" };
    format!(
        "{sign}{}.{}",
        offset_ms.unsigned_abs() / 1000,
        (offset_ms.unsigned_abs() % 1000) / 100
    )
}

/// 고를 수 있는 자막 하나.
#[derive(Clone)]
enum SubtitleTrack {
    /// 동영상 옆에서 찾았거나 직접 연 자막 파일.
    File(PathBuf),
    /// 영상 안에 든 자막 트랙. 세션을 열 때 내용까지 읽어 둔다.
    Embedded {
        number: u64,
        label: String,
        cues: Arc<Subtitles>,
    },
}

/// 자막 트랙을 가리키는 값. 켠 자막과 메뉴의 체크 표시를 맞춘다.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SubtitleKey {
    File(PathBuf),
    Embedded(u64),
}

impl SubtitleTrack {
    fn key(&self) -> SubtitleKey {
        match self {
            Self::File(path) => SubtitleKey::File(path.clone()),
            Self::Embedded { number, .. } => SubtitleKey::Embedded(*number),
        }
    }

    /// 자막 메뉴와 알림에 보일 이름.
    fn label(&self, source: &Path) -> String {
        match self {
            Self::File(path) => subtitle::sidecar_label(source, path),
            Self::Embedded { label, .. } => {
                t_with("viewer.video.subtitleEmbedded", &[("name", label)]).to_string()
            }
        }
    }
}

impl SubtitleKey {
    /// 진단에 싣는 값. 파일은 경로, 영상 안 자막은 `embedded:트랙 번호`다.
    fn describe(&self) -> String {
        match self {
            Self::File(path) => path.to_string_lossy().into_owned(),
            Self::Embedded(number) => format!("embedded:{number}"),
        }
    }
}

/// 버려지면 영상 안 자막 읽기를 멈추게 한다.
struct CancelOnDrop(Arc<AtomicBool>);

impl Default for CancelOnDrop {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// 자막 상태. 자막 파일과 영상 안 자막은 세션을 열 때 한 번 찾는다.
#[derive(Default)]
struct SubtitleState {
    /// 고를 수 있는 자막. 자막 파일이 먼저이고 영상 안 자막은 영상 속 순서다.
    tracks: Vec<SubtitleTrack>,
    /// 자동으로 켤 영상 안 자막(트랙 번호).
    preferred_embedded: Option<u64>,
    /// 지금 켠 자막과 그 내용.
    active: Option<(SubtitleKey, Arc<Subtitles>)>,
    /// 자막을 늦추는 시간(ms). 음수면 빠르게 보인다.
    offset_ms: i64,
    /// 늦게 끝난 읽기가 새 선택을 덮지 않게 한다.
    seq: u64,
    /// 사용자가 자막을 직접 켜거나 껐다. 그 뒤로는 자동으로 켜지 않는다.
    chosen: bool,
    /// 세션이 닫히면 영상 안 자막 읽기를 멈춘다.
    cancel: CancelOnDrop,
}

impl SubtitleState {
    /// `C`로 켤 자막: 첫 자막 파일, 없으면 고른 영상 안 자막.
    fn default_track(&self) -> Option<SubtitleTrack> {
        self.tracks
            .iter()
            .find(|track| matches!(track, SubtitleTrack::File(_)))
            .or_else(|| {
                self.tracks.iter().find(|track| {
                    matches!(track, SubtitleTrack::Embedded { number, .. }
                        if Some(*number) == self.preferred_embedded)
                })
            })
            .or(self.tracks.first())
            .cloned()
    }

    fn has_files(&self) -> bool {
        self.tracks
            .iter()
            .any(|track| matches!(track, SubtitleTrack::File(_)))
    }
}

/// 영상 안 자막을 자동으로 고를 때 앞세울 언어(UI 언어).
fn preferred_languages() -> &'static [&'static str] {
    match language() {
        Language::Ko => &["ko", "kor"],
        Language::En => &["en", "eng"],
    }
}

/// 화면에 올라온 동영상 하나의 재생 세션.
pub(super) struct VideoSession {
    list_gen: u64,
    index: usize,
    source: PathBuf,
    engine: VideoEngine,
    state: PlaybackState,
    /// 엔진이 마지막으로 넘긴 프레임(GPU 이미지)과 그 크기.
    frame: Option<Arc<RenderImage>>,
    /// 화면 크기 상한으로 엔진에 마지막으로 알린 값(기기 픽셀).
    hint: (u32, u32),
    timeline: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// 재생 위치 막대를 끄는 중이면 그 위치(초). 막대가 엔진 위치로 튀지 않게 한다.
    scrubbing: Option<f64>,
    subtitles: SubtitleState,
    /// 오류를 이미 알렸는지.
    error_reported: bool,
    _subscriptions: [Subscription; 2],
    _pump: Task<()>,
}

impl VideoSession {
    pub(super) fn playing(&self) -> bool {
        self.state.playing()
    }

    /// 지금 보일 자막 글자.
    fn subtitle_text(&self) -> Option<String> {
        let (_, cues) = self.subtitles.active.as_ref()?;
        let position = self.scrubbing.unwrap_or(self.state.position);
        let ms = (position * 1000.0).round() as i64 - self.subtitles.offset_ms;
        cues.text_at(ms)
    }

    /// 엔진 프레임 통계를 지운다(개발 빌드 제어 채널의 `resetFrames`).
    pub(super) fn reset_frame_stats(&self) {
        self.engine.reset_frame_stats();
    }

    /// 상태 진단(개발 빌드 제어 채널).
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        let stats = self.engine.frame_stats();
        serde_json::json!({
            "playing": self.state.playing(),
            "ready": self.state.ready,
            "ended": self.state.ended,
            "position": self.state.position,
            "duration": self.state.duration,
            "volume": self.state.volume,
            "muted": self.state.muted,
            "rate": self.state.rate,
            "loop": self.state.looping,
            "hasAudio": self.state.has_audio,
            "audioTracks": self.state.audio_tracks.len(),
            "frame": self.frame.as_ref().map(|image| {
                let size = image.size(0);
                serde_json::json!({ "width": size.width.0, "height": size.height.0 })
            }),
            "subtitle": self.subtitles.active.as_ref().map(|(key, _)| key.describe()),
            "subtitleTracks": self.subtitles.tracks.len(),
            "embeddedSubtitleTracks": self
                .subtitles
                .tracks
                .iter()
                .filter(|track| matches!(track, SubtitleTrack::Embedded { .. }))
                .count(),
            "subtitleOffsetMs": self.subtitles.offset_ms,
            "engineFrames": {
                "delivered": stats.delivered,
                "dropped": stats.dropped,
                "frameRate": self.state.frame_rate,
                "intervalAvgMs": stats.interval_avg_ms(),
                "intervalMaxMs": stats.interval_max_ms,
                "copyAvgMs": stats.copy_avg_ms(),
                "copyMaxMs": stats.copy_max_ms,
                "latencyAvgMs": stats.latency_avg_ms(),
                "latencyMaxMs": stats.latency_max_ms,
            },
            "error": self.state.error.as_ref().map(|error| format!("{error:?}")),
        })
    }
}

/// 엔진 프레임(BGRA)을 GPUI 이미지로 만든다.
fn frame_image(frame: VideoFrame) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(
        buffer
    )])))
}

fn slider_value(event: &SliderEvent) -> (f32, bool) {
    match event {
        SliderEvent::Change(value) => (value.start(), false),
        SliderEvent::Release(value) => (value.start(), true),
    }
}

impl AraView {
    /// 단일 보기에 올라온 동영상 페이지(목록 세대, 인덱스, 원본 경로).
    fn video_target(&self, cx: &App) -> Option<(u64, usize, PathBuf)> {
        if self.view_mode(cx) != ViewMode::Single {
            return None;
        }
        let info = self.info.as_ref()?;
        if !araview_core::video::is_video_mime(&info.mime_type) {
            return None;
        }
        let shown = *self.shown.first()?;
        Some((self.list_gen, shown, PathBuf::from(&info.source_path)))
    }

    /// 화면에 맞게 재생 세션을 열거나 닫는다. 렌더마다 부른다.
    pub(super) fn sync_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.video_target(cx);
        let current = self
            .video
            .as_ref()
            .map(|session| (session.list_gen, session.index, session.source.clone()));
        if target == current {
            return;
        }
        self.close_video(window, cx);
        if let Some((list_gen, index, source)) = target {
            self.open_video(list_gen, index, source, window, cx);
        }
    }

    /// 재생 세션을 닫고 마지막 프레임을 아틀라스에서 내린다.
    pub(super) fn close_video(&mut self, window: &mut Window, cx: &mut App) {
        self.remember_video_position(cx);
        if let Some(session) = self.video.take()
            && let Some(frame) = session.frame
        {
            cx.drop_image(frame, Some(window));
        }
    }

    /// 지금 재생 위치를 이어보기 기록에 남긴다(SPEC §7.6). 길이를 읽기 전이거나
    /// 오류가 난 세션은 기록을 건드리지 않는다.
    pub(super) fn remember_video_position(&self, cx: &mut App) {
        let Some(session) = self.video.as_ref() else {
            return;
        };
        if !SettingsStore::global(cx).settings.video_resume {
            return;
        }
        let state = &session.state;
        if !state.ready || state.error.is_some() || state.duration <= 0.0 {
            return;
        }
        let position = session.scrubbing.unwrap_or(state.position);
        let progress = resume_point(position, state.duration).map(|position| VideoProgress {
            position,
            duration: state.duration,
            identity: FileIdentity::capture(&session.source),
        });
        SettingsStore::set_video_progress(cx, &session.source.to_string_lossy(), progress);
    }

    fn open_video(
        &mut self,
        list_gen: u64,
        index: usize,
        source: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = SettingsStore::global(cx);
        let settings = &store.settings;
        let start_at = settings
            .video_resume
            .then(|| store.video_progress(&source.to_string_lossy()))
            .flatten()
            .filter(|progress| progress.matches_identity(FileIdentity::capture(&source)))
            .and_then(|progress| resume_point(progress.position, progress.duration));
        let options = VideoOptions {
            autoplay: settings.video_autoplay,
            volume: f64::from(settings.video_volume),
            muted: settings.video_muted,
            looping: settings.video_loop,
            start_at,
        };
        let auto_subtitles = settings.video_subtitles;
        let (sender, mut receiver) = futures::channel::mpsc::unbounded::<()>();
        let engine = VideoEngine::open(&source, options.clone(), move || {
            let _ = sender.unbounded_send(());
        });
        let pump = cx.spawn_in(window, async move |this, cx| {
            while receiver.next().await.is_some() {
                if this
                    .update_in(cx, |this, window, cx| this.video_wake(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let timeline = cx.new(|_| SliderState::new().min(0.0).max(1.0).step(0.1));
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value((options.volume * 100.0) as f32)
        });
        let timeline_sub =
            cx.subscribe_in(&timeline, window, |this, _, event: &SliderEvent, _, cx| {
                let (value, released) = slider_value(event);
                let Some(session) = this.video.as_mut() else {
                    return;
                };
                let target = clamp_seek(f64::from(value), session.state.duration);
                // 끄는 동안에는 가까운 키프레임으로 빨리 보여 주고, 놓으면 정확히 간다.
                session.engine.seek(target, released);
                session.scrubbing = (!released).then_some(target);
                this.bump_overlay();
                cx.notify();
            });
        let volume_sub = cx.subscribe_in(&volume, window, |this, _, event: &SliderEvent, _, cx| {
            let (value, released) = slider_value(event);
            let volume = f64::from(value / 100.0).clamp(0.0, 1.0);
            this.set_video_volume(volume, released, cx);
        });
        self.video = Some(VideoSession {
            list_gen,
            index,
            source: source.clone(),
            engine,
            state: PlaybackState {
                paused: !options.autoplay,
                volume: options.volume,
                muted: options.muted,
                rate: 1.0,
                looping: options.looping,
                ..PlaybackState::default()
            },
            frame: None,
            hint: (0, 0),
            timeline,
            volume,
            scrubbing: None,
            subtitles: SubtitleState::default(),
            error_reported: false,
            _subscriptions: [timeline_sub, volume_sub],
            _pump: pump,
        });
        self.bump_overlay();
        if let Some(position) = start_at {
            let entity = cx.entity();
            let time = format_time(position, position >= 3600.0);
            push_timed_notification(
                window,
                gpui_kit::component::notification::Notification::info(t_with(
                    "toast.video.resumed",
                    &[("time", &time)],
                ))
                .action(move |_, _, _| {
                    let entity = entity.clone();
                    Button::new("video-start-over")
                        .label(t("toast.archive.startOver"))
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |this, cx| this.restart_video(cx));
                        })
                }),
                cx,
            );
        }
        // 같은 이름의 자막 파일과 영상 안 자막을 찾는다. 설정이 켜져 있으면 첫
        // 자막 파일을, 없으면 영상 안 자막 하나를 켠다.
        let cancel = self
            .video
            .as_ref()
            .map(|session| session.subtitles.cancel.0.clone())
            .unwrap_or_default();
        let sidecars = cx.background_spawn({
            let source = source.clone();
            async move { subtitle::find_sidecars(&source) }
        });
        let embedded = mkv_subtitle::is_matroska(&source).then(|| {
            let source = source.clone();
            cx.background_spawn(async move { mkv_subtitle::read_tracks(&source, &cancel) })
        });
        cx.spawn_in(window, async move |this, cx| {
            let files = sidecars.await;
            this.update_in(cx, |this, window, cx| {
                let Some(session) = this
                    .video
                    .as_mut()
                    .filter(|s| s.index == index && s.source == source)
                else {
                    return;
                };
                let mut tracks: Vec<SubtitleTrack> =
                    files.into_iter().map(SubtitleTrack::File).collect();
                tracks.append(&mut session.subtitles.tracks);
                session.subtitles.tracks = tracks;
                if auto_subtitles
                    && !session.subtitles.chosen
                    && let Some(SubtitleTrack::File(first)) = session.subtitles.tracks.first()
                {
                    let first = first.clone();
                    this.load_subtitle(first, false, window, cx);
                }
                cx.notify();
            })
            .ok();
            let Some(embedded) = embedded else {
                return;
            };
            let result = embedded.await;
            this.update_in(cx, |this, _, cx| {
                let Some(session) = this
                    .video
                    .as_mut()
                    .filter(|s| s.index == index && s.source == source)
                else {
                    return;
                };
                let found = match result {
                    Ok(found) => found,
                    Err(error) => {
                        // 영상은 Media Engine이 따로 연다. 자막만 없이 둔다.
                        log::warn!("[video] embedded subtitles failed: {}", error.message);
                        return;
                    }
                };
                let subtitles = &mut session.subtitles;
                subtitles.preferred_embedded =
                    mkv_subtitle::preferred_track(&found, preferred_languages())
                        .map(|at| found[at].number);
                subtitles
                    .tracks
                    .extend(found.into_iter().map(|track| SubtitleTrack::Embedded {
                        number: track.number,
                        label: track.label(),
                        cues: Arc::new(track.subtitles),
                    }));
                if auto_subtitles
                    && !subtitles.chosen
                    && subtitles.active.is_none()
                    && !subtitles.has_files()
                    && let Some(track) = subtitles.default_track()
                    && let SubtitleTrack::Embedded { cues, .. } = &track
                {
                    subtitles.seq += 1;
                    subtitles.active = Some((track.key(), cues.clone()));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 엔진이 새 상태나 프레임을 알렸다.
    fn video_wake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.engine.acknowledge();
        session.state = session.engine.state();
        if let Some(image) = session.engine.take_frame().and_then(frame_image)
            && let Some(previous) = session.frame.replace(image)
        {
            cx.drop_image(previous, Some(window));
        }
        let duration = session.state.duration as f32;
        if duration > 0.0 && session.timeline.read(cx).max_value() != duration {
            session.timeline.update(cx, |slider, cx| {
                slider.set_max(duration, window, cx);
            });
        }
        if session.scrubbing.is_none() {
            let value = SliderValue::Single(session.state.position as f32);
            let current = session.timeline.read(cx).value();
            // 값이 거의 같으면 갱신하지 않는다. `set_value`가 항상 notify하기 때문이다.
            if (current.start() - value.start()).abs() >= 0.05 {
                session.timeline.update(cx, |slider, cx| {
                    slider.set_value(value, window, cx);
                });
            }
        }
        if let Some(error) = session.state.error.clone()
            && !session.error_reported
        {
            session.error_reported = true;
            let message = match &error {
                VideoError::Unsupported(_) => t("viewer.video.unsupported"),
                VideoError::Failed(_) => t("viewer.video.failed"),
            };
            window.toast(Toast::error(message), cx);
        }
        cx.notify();
    }

    /// 화면에 그릴 크기(기기 픽셀)를 엔진에 알린다. 바뀔 때만 보낸다.
    pub(super) fn hint_video_size(&mut self, width: f32, height: f32) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        let hint = (
            width.max(0.0).round() as u32,
            height.max(0.0).round() as u32,
        );
        // 창을 조금씩 끌 때마다 다시 만들지 않도록 8px 단위로 맞춘다.
        let hint = ((hint.0 + 7) & !7, (hint.1 + 7) & !7);
        if session.hint != hint {
            session.hint = hint;
            session.engine.set_output_hint(hint.0, hint.1);
        }
    }

    /// 지금 화면에 그릴 동영상 프레임.
    pub(super) fn video_frame_for(&self, index: usize) -> Option<Arc<RenderImage>> {
        let session = self.video.as_ref()?;
        (session.index == index)
            .then(|| session.frame.clone())
            .flatten()
    }

    /// 지금 화면의 기준 파일이 동영상인지(재생 세션이 없는 양쪽·웹툰 보기 포함).
    pub(super) fn showing_video(&self) -> bool {
        self.info
            .as_ref()
            .is_some_and(|info| araview_core::video::is_video_mime(&info.mime_type))
    }

    /// 재생 중인 동영상이 있는지.
    pub(super) fn video_active(&self) -> bool {
        self.video.is_some()
    }

    pub(super) fn video_playing(&self) -> bool {
        self.video.as_ref().is_some_and(VideoSession::playing)
    }

    pub(super) fn toggle_video_playback(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.video else {
            return;
        };
        if session.state.playing() {
            session.engine.pause();
        } else {
            session.engine.play();
        }
        cx.notify();
    }

    /// 이어보기를 버리고 처음부터 본다.
    fn restart_video(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.engine.seek(0.0, true);
        let key = session.source.to_string_lossy().into_owned();
        SettingsStore::set_video_progress(cx, &key, None);
        self.bump_overlay();
        cx.notify();
    }

    pub(super) fn step_video_frame(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(session) = &self.video {
            session.engine.step(forward);
            cx.notify();
        }
    }

    pub(super) fn seek_video_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        let Some(session) = &self.video else {
            return;
        };
        let target = clamp_seek(session.state.position + delta, session.state.duration);
        session.engine.seek(target, true);
        cx.notify();
    }

    fn set_video_volume(&mut self, volume: f64, persist: bool, cx: &mut Context<Self>) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.engine.set_volume(volume);
        session.state.volume = volume;
        if session.state.muted && volume > 0.0 {
            session.engine.set_muted(false);
            session.state.muted = false;
        }
        let muted = session.state.muted;
        if persist {
            SettingsStore::update(cx, |settings| {
                settings.video_volume = volume as f32;
                settings.video_muted = muted;
            });
        }
        self.bump_overlay();
        cx.notify();
    }

    pub(super) fn change_video_volume(
        &mut self,
        up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.video else {
            return;
        };
        let volume = step_volume(session.state.volume, up);
        let percent = (volume * 100.0).round() as u32;
        session.volume.update(cx, |slider, cx| {
            slider.set_value(SliderValue::Single(percent as f32), window, cx);
        });
        self.set_video_volume(volume, true, cx);
        window.toast(
            Toast::info(t_with("toast.video.volume", &[("percent", &percent)])),
            cx,
        );
    }

    pub(super) fn toggle_video_mute(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        let muted = !session.state.muted;
        session.engine.set_muted(muted);
        session.state.muted = muted;
        SettingsStore::update(cx, |settings| settings.video_muted = muted);
        if muted {
            window.toast(Toast::info(t("toast.video.muted")), cx);
        }
        cx.notify();
    }

    pub(super) fn set_video_rate(
        &mut self,
        rate: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.engine.set_rate(rate);
        session.state.rate = rate;
        window.toast(
            Toast::info(t_with("toast.video.speed", &[("rate", &format_rate(rate))])),
            cx,
        );
        cx.notify();
    }

    pub(super) fn step_video_rate(
        &mut self,
        faster: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &self.video else {
            return;
        };
        let rate = match faster {
            Some(faster) => step_rate(session.state.rate, faster),
            None => 1.0,
        };
        self.set_video_rate(rate, window, cx);
    }

    pub(super) fn toggle_video_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        let looping = !session.state.looping;
        session.engine.set_looping(looping);
        session.state.looping = looping;
        SettingsStore::update(cx, |settings| settings.video_loop = looping);
        let key = if looping {
            "toast.video.loopOn"
        } else {
            "toast.video.loopOff"
        };
        window.toast(Toast::info(t(key)), cx);
        cx.notify();
    }

    /// 자막을 끄거나, 꺼져 있으면 찾은 첫 자막 파일을 켠다.
    pub(super) fn toggle_video_subtitles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.subtitles.chosen = true;
        if session.subtitles.active.is_some() {
            session.subtitles.active = None;
            session.subtitles.seq += 1;
            window.toast(Toast::info(t("toast.video.subtitlesOff")), cx);
            cx.notify();
            return;
        }
        match session.subtitles.default_track() {
            Some(track) => self.use_subtitle(track, true, window, cx),
            None => window.toast(Toast::info(t("toast.video.subtitlesMissing")), cx),
        }
    }

    pub(super) fn shift_video_subtitles(
        &mut self,
        delta_ms: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.subtitles.offset_ms = if delta_ms == 0 {
            0
        } else {
            session.subtitles.offset_ms + delta_ms
        };
        let offset = format_offset(session.subtitles.offset_ms);
        window.toast(
            Toast::info(t_with("toast.video.subtitleDelay", &[("offset", &offset)])),
            cx,
        );
        cx.notify();
    }

    /// 자막 파일을 읽어 켠다. `announce`면 결과를 알린다.
    fn load_subtitle(
        &mut self,
        path: PathBuf,
        announce: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.subtitles.seq += 1;
        let (seq, index) = (session.subtitles.seq, session.index);
        let source = path.clone();
        let task = cx.background_spawn(async move { Subtitles::load(&source) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let Some(session) = this
                    .video
                    .as_mut()
                    .filter(|s| s.index == index && s.subtitles.seq == seq)
                else {
                    return;
                };
                match result {
                    Ok(cues) => {
                        let track = SubtitleTrack::File(path);
                        let key = track.key();
                        if !session.subtitles.tracks.iter().any(|t| t.key() == key) {
                            // 직접 연 파일은 다른 자막 파일 뒤, 영상 안 자막 앞에 둔다.
                            let at = session
                                .subtitles
                                .tracks
                                .iter()
                                .position(|t| matches!(t, SubtitleTrack::Embedded { .. }))
                                .unwrap_or(session.subtitles.tracks.len());
                            session.subtitles.tracks.insert(at, track.clone());
                        }
                        let name = track.label(&session.source);
                        session.subtitles.active = Some((key, Arc::new(cues)));
                        if announce {
                            window.toast(
                                Toast::info(t_with("toast.video.subtitlesOn", &[("name", &name)])),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        log::warn!("[video] subtitle failed: {}", error.message);
                        window.toast(
                            Toast::error(error.message).title(t("toast.video.subtitleFail")),
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 자막 파일을 직접 고른다.
    fn prompt_subtitle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut dialog = rfd::AsyncFileDialog::new()
            .add_filter(
                t("picker.subtitles").to_string(),
                subtitle::SUBTITLE_EXTENSIONS,
            )
            .set_parent(&*window);
        if let Some(dir) = self
            .video
            .as_ref()
            .and_then(|session| session.source.parent().map(Path::to_path_buf))
        {
            dialog = dialog.set_directory(dir);
        }
        let dialog = dialog.pick_file();
        cx.spawn_in(window, async move |this, cx| {
            let file = dialog.await?;
            let path = file.path().to_path_buf();
            this.update_in(cx, |this, window, cx| {
                this.use_subtitle(SubtitleTrack::File(path), true, window, cx)
            })
            .ok()
        })
        .detach();
    }

    /// 사용자가 고른 자막을 켠다. 자막 파일은 읽어서, 영상 안 자막은 바로 켠다.
    fn use_subtitle(
        &mut self,
        track: SubtitleTrack,
        announce: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.video.as_mut() else {
            return;
        };
        session.subtitles.chosen = true;
        match track {
            SubtitleTrack::File(path) => self.load_subtitle(path, announce, window, cx),
            SubtitleTrack::Embedded { ref cues, .. } => {
                let name = track.label(&session.source);
                session.subtitles.seq += 1;
                session.subtitles.active = Some((track.key(), cues.clone()));
                if announce {
                    window.toast(
                        Toast::info(t_with("toast.video.subtitlesOn", &[("name", &name)])),
                        cx,
                    );
                }
                cx.notify();
            }
        }
    }

    fn select_subtitle(
        &mut self,
        track: Option<SubtitleTrack>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match track {
            Some(track) => self.use_subtitle(track, true, window, cx),
            None => {
                if let Some(session) = self.video.as_mut() {
                    session.subtitles.chosen = true;
                    session.subtitles.active = None;
                    session.subtitles.seq += 1;
                }
                cx.notify();
            }
        }
    }

    /// 지금 보이는 프레임을 PNG로 클립보드에 복사한다. 프레임이 없으면 `false`.
    pub(super) fn copy_video_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(image) = self
            .video
            .as_ref()
            .and_then(|session| session.frame.clone())
        else {
            return false;
        };
        let task = cx.background_spawn(async move {
            let size = image.size(0);
            let mut rgba = image.as_bytes(0)?.to_vec();
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let mut png = Vec::new();
            image::ImageEncoder::write_image(
                image::codecs::png::PngEncoder::new(&mut png),
                &rgba,
                size.width.0 as u32,
                size.height.0 as u32,
                image::ExtendedColorType::Rgba8,
            )
            .ok()?;
            Some(png)
        });
        cx.spawn_in(window, async move |_, cx| {
            let png = task.await;
            cx.update(|window, cx| match png {
                Some(bytes) => {
                    cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
                        ImageFormat::Png,
                        bytes,
                    )));
                    window.toast(Toast::success(t("toast.video.copyFrame")), cx);
                }
                None => window.toast(Toast::error(t("toast.copy.fail")), cx),
            })
            .ok();
        })
        .detach();
        true
    }

    /// 자막 글자. 컨트롤이 보이면 그 위로 올린다.
    pub(super) fn render_video_subtitle(
        &self,
        controls_visible: bool,
        viewport_height: f32,
    ) -> Option<impl IntoElement + use<>> {
        let text = self.video.as_ref()?.subtitle_text()?;
        // 화면 높이에 맞춘 글자 크기. 작은 창에서도 읽히게 하한을 둔다.
        let size = (viewport_height * 0.045).clamp(16.0, 48.0);
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(if controls_visible { 64.0 } else { 24.0 }))
                .flex()
                .justify_center()
                .px_8()
                .child(
                    div()
                        .id("video-subtitle")
                        .debug_selector(|| "video-subtitle".to_owned())
                        .max_w(relative(0.9))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(hsla(0.0, 0.0, 0.0, 0.6))
                        .text_color(gpui_kit::white())
                        .text_size(px(size))
                        .line_height(relative(1.3))
                        .text_center()
                        .whitespace_normal()
                        .children(
                            text.lines()
                                .map(|line| div().child(line.to_owned()))
                                .collect::<Vec<_>>(),
                        ),
                ),
        )
    }

    /// 동영상 하단 컨트롤: 재생, 위치, 음량, 속도, 반복, 자막, 전체화면.
    pub(super) fn render_video_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let session = self.video.as_ref()?;
        let state = &session.state;
        let with_hours = state.duration >= 3600.0;
        let position = session.scrubbing.unwrap_or(state.position);
        let time = format!(
            "{} / {}",
            format_time(position, with_hours),
            format_time(state.duration, with_hours)
        );
        let (play_icon, play_label) = if state.playing() {
            (Ph::Pause, "viewer.video.pause")
        } else if state.ended {
            (Ph::ArrowCounterClockwise, "viewer.video.replay")
        } else {
            (Ph::Play, "viewer.video.play")
        };
        let volume_icon = if state.muted || state.volume <= 0.0 {
            Ph::SpeakerX
        } else if state.volume < 0.5 {
            Ph::SpeakerLow
        } else {
            Ph::SpeakerHigh
        };
        let view = cx.entity();
        let rate = state.rate;
        let tracks = state.audio_tracks.clone();
        let subtitle_tracks = session.subtitles.tracks.clone();
        let active_subtitle = session
            .subtitles
            .active
            .as_ref()
            .map(|(key, _)| key.clone());
        let offset_ms = session.subtitles.offset_ms;
        let source = session.source.clone();
        let fullscreen = window.is_fullscreen();
        Some(
            playback_panel(cx)
                .debug_selector(|| "video-controls".to_owned())
                .child(frame_step_button("video-prev-frame", false, cx))
                .child(play_button("video-play", play_icon, play_label, cx))
                .child(frame_step_button("video-next-frame", true, cx))
                .child(
                    div()
                        .whitespace_nowrap()
                        .font_features(super::viewport::tabular_figures())
                        .child(time),
                )
                .child(
                    div().flex_1().min_w(px(120.)).px_1().child(
                        Slider::new(&session.timeline)
                            .horizontal()
                            .accessibility_label(t("viewer.video.seek")),
                    ),
                )
                .child(
                    Button::new("video-mute")
                        .ghost()
                        .xsmall()
                        .icon(volume_icon)
                        .tooltip(super::shortcut_tooltip(
                            if state.muted {
                                "viewer.video.unmute"
                            } else {
                                "viewer.video.mute"
                            },
                            "videoToggleMute",
                            cx,
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run_action("videoToggleMute", window, cx)
                        })),
                )
                .child(
                    div()
                        .id("video-volume")
                        .w(px(72.))
                        // 음량 막대 위 휠로 음량을 바꾼다.
                        .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                            cx.stop_propagation();
                            let delta = event.delta.pixel_delta(px(20.)).y;
                            if delta != px(0.) {
                                this.change_video_volume(delta > px(0.), window, cx);
                            }
                        }))
                        .child(
                            Slider::new(&session.volume)
                                .horizontal()
                                .accessibility_label(t("viewer.video.volume")),
                        ),
                )
                .child(
                    Button::new("video-speed")
                        .ghost()
                        .xsmall()
                        .icon(Ph::Gauge)
                        .label(t_with(
                            "viewer.video.speedValue",
                            &[("rate", &format_rate(rate))],
                        ))
                        .tooltip(t("viewer.video.speed"))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, {
                            let view = view.clone();
                            move |menu, window, _| {
                                SPEEDS.iter().fold(menu, |menu, &speed| {
                                    menu.item(
                                        PopupMenuItem::new(t_with(
                                            "viewer.video.speedValue",
                                            &[("rate", &format_rate(speed))],
                                        ))
                                        .checked((speed - rate).abs() < 1e-6)
                                        .on_click(
                                            window.listener_for(
                                                &view,
                                                move |this, _, window, cx| {
                                                    this.set_video_rate(speed, window, cx)
                                                },
                                            ),
                                        ),
                                    )
                                })
                            }
                        }),
                )
                .child(
                    Button::new("video-loop")
                        .ghost()
                        .xsmall()
                        .icon(Ph::Repeat)
                        .selected(state.looping)
                        .tooltip(super::shortcut_tooltip(
                            if state.looping {
                                "viewer.video.loopOn"
                            } else {
                                "viewer.video.loopOff"
                            },
                            "videoToggleLoop",
                            cx,
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run_action("videoToggleLoop", window, cx)
                        })),
                )
                .child(
                    Button::new("video-subtitles")
                        .ghost()
                        .xsmall()
                        .icon(Ph::ClosedCaptioning)
                        .selected(active_subtitle.is_some())
                        .tooltip(super::shortcut_tooltip(
                            "viewer.video.subtitles",
                            "videoToggleSubtitles",
                            cx,
                        ))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, {
                            let view = view.clone();
                            move |menu, window, cx| {
                                subtitle_menu(
                                    menu,
                                    &view,
                                    &source,
                                    &subtitle_tracks,
                                    active_subtitle.as_ref(),
                                    offset_ms,
                                    &tracks,
                                    window,
                                    cx,
                                )
                            }
                        }),
                )
                .child(
                    Button::new("video-fullscreen")
                        .ghost()
                        .xsmall()
                        // 헤더의 화면 맞춤(ArrowsOut)과 겹치지 않게 모서리 아이콘을 쓰고,
                        // 전체화면이면 나가기 모양으로 바꾼다.
                        .icon(if fullscreen {
                            Ph::CornersIn
                        } else {
                            Ph::CornersOut
                        })
                        .selected(fullscreen)
                        .tooltip(super::shortcut_tooltip(
                            "viewer.video.fullscreen",
                            "toggleFullscreen",
                            cx,
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run_action("toggleFullscreen", window, cx)
                        })),
                ),
        )
    }
}

/// 자막·소리 트랙 메뉴.
#[allow(clippy::too_many_arguments)]
fn subtitle_menu(
    menu: PopupMenu,
    view: &Entity<AraView>,
    source: &Path,
    tracks: &[SubtitleTrack],
    active: Option<&SubtitleKey>,
    offset_ms: i64,
    audio: &[crate::platform::AudioTrack],
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let mut menu = menu.item(
        PopupMenuItem::new(t("viewer.video.subtitlesOff"))
            .checked(active.is_none())
            .on_click(window.listener_for(view, |this, _, window, cx| {
                this.select_subtitle(None, window, cx)
            })),
    );
    if tracks.is_empty() {
        menu = menu.item(PopupMenuItem::new(t("viewer.video.subtitleNone")).disabled(true));
    }
    for track in tracks {
        let label = track.label(source);
        let checked = active == Some(&track.key());
        let chosen = track.clone();
        menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
            window.listener_for(view, move |this, _, window, cx| {
                this.select_subtitle(Some(chosen.clone()), window, cx)
            }),
        ));
    }
    menu = menu
        .separator()
        .item(PopupMenuItem::new(t("viewer.video.subtitleOpen")).on_click(
            window.listener_for(view, |this, _, window, cx| this.prompt_subtitle(window, cx)),
        ));
    if active.is_some() {
        menu = menu
            .separator()
            .item(
                PopupMenuItem::new(t("menu.videoSubtitleDelayMinus")).on_click(
                    window.listener_for(view, |this, _, window, cx| {
                        this.shift_video_subtitles(-SUBTITLE_DELAY_STEP, window, cx)
                    }),
                ),
            )
            .item(
                PopupMenuItem::new(t("menu.videoSubtitleDelayPlus")).on_click(window.listener_for(
                    view,
                    |this, _, window, cx| {
                        this.shift_video_subtitles(SUBTITLE_DELAY_STEP, window, cx)
                    },
                )),
            )
            .item(
                PopupMenuItem::new(format!(
                    "{} ({})",
                    t("viewer.video.subtitleDelayReset"),
                    t_with(
                        "viewer.video.subtitleDelay",
                        &[("offset", &format_offset(offset_ms))]
                    )
                ))
                .disabled(offset_ms == 0)
                .on_click(window.listener_for(view, |this, _, window, cx| {
                    this.shift_video_subtitles(0, window, cx)
                })),
            );
    }
    if audio.len() > 1 {
        menu = menu
            .separator()
            .submenu(t("viewer.video.audioTrack"), window, cx, {
                let view = view.clone();
                let audio = audio.to_vec();
                move |submenu, window, _| {
                    audio
                        .iter()
                        .enumerate()
                        .fold(submenu, |submenu, (i, track)| {
                            let label = if track.label.is_empty() {
                                t_with("viewer.video.track", &[("index", &(i + 1))]).to_string()
                            } else {
                                format!(
                                    "{} ({})",
                                    t_with("viewer.video.track", &[("index", &(i + 1))]),
                                    track.label
                                )
                            };
                            let stream = track.stream;
                            submenu.item(
                                PopupMenuItem::new(label).checked(track.selected).on_click(
                                    window.listener_for(&view, move |this, _, _, cx| {
                                        if let Some(session) = &this.video {
                                            session.engine.select_audio_track(stream);
                                        }
                                        cx.notify();
                                    }),
                                ),
                            )
                        })
                }
            });
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::{
        RESUME_MARGIN, clamp_seek, format_offset, format_rate, format_time, resume_point,
        step_rate, step_volume,
    };

    #[test]
    fn resume_skips_the_opening_and_the_end() {
        // 처음 부분만 봤거나 길이를 모르면 기록하지 않는다.
        assert_eq!(resume_point(3.0, 600.0), None);
        assert_eq!(resume_point(120.0, 0.0), None);
        assert_eq!(resume_point(f64::NAN, 600.0), None);
        // 중간이면 그 위치를 남긴다.
        assert_eq!(resume_point(RESUME_MARGIN, 600.0), Some(RESUME_MARGIN));
        assert_eq!(resume_point(300.0, 600.0), Some(300.0));
        // 95%를 넘었거나 끝까지 10초가 안 남았으면 다 본 것이다.
        assert_eq!(resume_point(571.0, 600.0), None);
        assert_eq!(resume_point(600.0, 600.0), None);
        assert_eq!(resume_point(3_400.0, 3_600.0), Some(3_400.0));
        assert_eq!(resume_point(3_595.0, 3_600.0), None);
        // 아주 짧은 영상은 남길 위치가 없다.
        assert_eq!(resume_point(10.0, 15.0), None);
    }

    #[test]
    fn time_shows_hours_only_for_long_videos() {
        assert_eq!(format_time(0.0, false), "0:00");
        assert_eq!(format_time(65.9, false), "1:05");
        assert_eq!(format_time(3_725.0, true), "1:02:05");
        assert_eq!(format_time(65.0, true), "0:01:05");
        assert_eq!(format_time(f64::NAN, false), "0:00");
        assert_eq!(format_time(-3.0, false), "0:00");
    }

    #[test]
    fn rates_step_through_the_list_and_stop_at_the_ends() {
        assert_eq!(step_rate(1.0, true), 1.25);
        assert_eq!(step_rate(1.0, false), 0.75);
        assert_eq!(step_rate(4.0, true), 4.0);
        assert_eq!(step_rate(0.25, false), 0.25);
        // 목록에 없는 값에서도 가까운 다음 단계로 간다.
        assert_eq!(step_rate(1.1, true), 1.25);
        assert_eq!(step_rate(1.1, false), 1.0);
        assert_eq!(format_rate(1.0), "1");
        assert_eq!(format_rate(1.25), "1.25");
        assert_eq!(format_rate(0.5), "0.5");
    }

    #[test]
    fn seeks_and_volume_stay_in_range() {
        assert_eq!(clamp_seek(-3.0, 10.0), 0.0);
        assert_eq!(clamp_seek(12.0, 10.0), 10.0);
        assert_eq!(clamp_seek(12.0, 0.0), 12.0);
        assert!((step_volume(0.5, true) - 0.55).abs() < 1e-9);
        assert!((step_volume(0.52, false) - 0.45).abs() < 1e-9);
        assert_eq!(step_volume(1.0, true), 1.0);
        assert_eq!(step_volume(0.0, false), 0.0);
    }

    #[test]
    fn subtitle_offsets_read_in_tenths() {
        assert_eq!(format_offset(0), "0");
        assert_eq!(format_offset(300), "+0.3");
        assert_eq!(format_offset(-1_200), "-1.2");
        assert_eq!(format_offset(2_000), "+2.0");
    }
}
