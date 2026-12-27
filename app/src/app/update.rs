//! 업데이트 확인·설치와 서드파티 라이선스 화면(SPEC §20.1).

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::smooth::SmoothScroll;
use crate::toast::{Toast, WindowToast};
use base64::Engine as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::AraView;
use crate::dialog::centered;
use crate::i18n::{t, t_with};
use crate::settings::SettingsStore;

/// 확인 요청은 30초, 다운로드 요청은 10분이 전체 기한이다.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// 시작 후 자동 확인까지 기다리는 시간. 창과 첫 화면이 자리 잡은 뒤 조용히 확인한다.
const AUTO_CHECK_DELAY: Duration = Duration::from_secs(5);
/// 업데이트 피드. 최신 정식 릴리스의 자산을 가리킨다. `releases/latest`는
/// 프리릴리스를 제외하므로 정식 릴리스만 안내한다.
const UPDATE_FEED: &str =
    "https://github.com/ara-hwang/araview/releases/latest/download/update-feed.json";
const RELEASE_PAGE: &str = "https://github.com/ara-hwang/araview/releases";
/// 앱 안에서 내려받아 설치할 플랫폼 키. 피드에 이 항목이 없으면 대화상자는
/// 릴리스 페이지 버튼만 두고 새 파일을 직접 받게 한다.
const PLATFORM: &str = "windows-x86_64";
/// 설치 프로그램 크기 상한. 넘으면 받지 않는다.
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
#[path = "update_io.rs"]
mod update_io;
use update_io::DownloadProgress;
#[cfg(test)]
use update_io::{DOWNLOAD_CHUNK, read_with_progress};
/// 다운로드 대화상자의 진행 표시를 다시 그리는 간격.
const PROGRESS_TICK: Duration = Duration::from_millis(100);
/// 업데이트 서명 공개키(minisign, base64). 기존 1.x 릴리스와 같은 키를 쓴다.
const UPDATE_PUBKEY: &str = include_str!("../../update-pubkey.txt");

#[derive(Clone, serde::Deserialize)]
struct Asset {
    url: String,
    signature: String,
}

#[derive(serde::Deserialize)]
struct UpdateFeed {
    version: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    platforms: HashMap<String, Asset>,
}

impl DownloadProgress {
    fn label(&self) -> SharedString {
        let received = super::format_bytes(self.received.load(Ordering::Relaxed));
        match self.percent() {
            Some(percent) => t_with(
                "dialog.update.downloadedOfTotal",
                &[
                    ("downloaded", &received),
                    (
                        "total",
                        &super::format_bytes(self.total.load(Ordering::Relaxed)),
                    ),
                    ("pct", &format!("{percent:.0}")),
                ],
            ),
            None => t_with("dialog.update.downloadedBytes", &[("size", &received)]),
        }
    }
}

/// 업데이트 작업의 현재 단계. 한 번에 하나만 돈다(중복 확인과 다운로드는 무시한다).
#[derive(Default)]
enum UpdateState {
    /// 아무 작업도 없다.
    #[default]
    Idle,
    /// 피드를 확인하는 중. `auto`는 시작 시 자동 확인인지(실패와 최신을 알리지 않는다).
    Checking { auto: bool },
    /// 설치 프로그램을 받는 중. 진행 대화상자와 배경 작업이 같은 진행 상태를 본다.
    Downloading(Arc<DownloadProgress>),
}

/// 업데이트 확인과 다운로드의 상태(SPEC §20.1). `AraView`가 하나를 들고, 전이는 이 타입의
/// 메서드로만 한다.
#[derive(Default)]
pub(super) struct UpdateStatus {
    state: UpdateState,
    /// 이번 실행에서 수동 확인이 성공적으로 끝났는지. 끝났으면 시작 시 자동 확인을 건너뛴다.
    checked: bool,
}

impl UpdateStatus {
    /// 확인이나 다운로드가 진행 중인지. 설정 화면은 이 동안 확인 버튼 대신 로딩을 보인다.
    pub(super) fn is_busy(&self) -> bool {
        !matches!(self.state, UpdateState::Idle)
    }

    /// 확인을 시작한다. 다른 작업이 진행 중이면(중복 확인), 또는 자동 확인인데 이번 실행에서
    /// 수동 확인이 이미 끝났으면 시작하지 않고 false를 돌려준다.
    fn begin_check(&mut self, auto: bool) -> bool {
        if self.is_busy() || (auto && self.checked) {
            return false;
        }
        self.state = UpdateState::Checking { auto };
        true
    }

    /// 확인이 끝났다. 수동 확인이 성공했으면 아직 기다리는 자동 확인을 건너뛰게 표시한다.
    fn finish_check(&mut self, succeeded: bool) {
        let UpdateState::Checking { auto } = self.state else {
            return;
        };
        self.state = UpdateState::Idle;
        if !auto && succeeded {
            self.checked = true;
        }
    }

    /// 다운로드를 시작한다. 다른 작업이 진행 중이면 None이다.
    fn begin_download(&mut self) -> Option<Arc<DownloadProgress>> {
        if self.is_busy() {
            return None;
        }
        let progress = Arc::new(DownloadProgress::default());
        self.state = UpdateState::Downloading(progress.clone());
        Some(progress)
    }

    /// `progress`가 지금 진행 중인 다운로드인지.
    fn is_downloading(&self, progress: &Arc<DownloadProgress>) -> bool {
        matches!(&self.state, UpdateState::Downloading(current) if Arc::ptr_eq(current, progress))
    }

    /// 진행 중인 다운로드를 취소한다. 배경 작업이 끝나기를 기다리지 않고 바로 다음 확인과
    /// 다운로드를 받을 수 있게 한다. 늦게 끝난 결과는 `finish_download`가 버린다.
    fn cancel_download(&mut self, progress: &Arc<DownloadProgress>) {
        progress.cancel();
        if self.is_downloading(progress) {
            self.state = UpdateState::Idle;
        }
    }

    /// 다운로드 작업이 끝났다. 결과를 써도 되면(취소되지 않은 지금의 다운로드) true이고,
    /// 취소된 늦은 결과면 상태를 건드리지 않고 false다. 그 사이 시작한 다른 작업을 지키기 위해서다.
    fn finish_download(&mut self, progress: &Arc<DownloadProgress>) -> bool {
        if progress.is_cancelled() || !self.is_downloading(progress) {
            return false;
        }
        self.state = UpdateState::Idle;
        true
    }
}

/// 비교 가능한 버전. `1.2.10`, `2.7.0-beta.2` 같은 값을 다룬다.
/// 앞의 `v`와 뒤의 빌드 메타데이터(`+...`)는 무시한다.
#[derive(Debug, PartialEq, Eq)]
struct Version<'a> {
    core: [u64; 3],
    pre: Option<Vec<&'a str>>,
}

fn parse_version(version: &str) -> Option<Version<'_>> {
    let version = version.trim();
    let version = version.strip_prefix('v').unwrap_or(version);
    let version = version.split('+').next().unwrap_or(version);
    let (core, pre): (&str, Option<Vec<&str>>) = match version.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre.split('.').collect())),
        Some(_) => return None,
        None => (version, None),
    };
    let mut parts = core.split('.');
    let core = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    if parts.next().is_some() {
        return None;
    }
    if pre
        .as_ref()
        .is_some_and(|parts| parts.iter().any(|part| part.is_empty()))
    {
        return None;
    }
    Some(Version { core, pre })
}

/// 세미버전 규칙으로 프리릴리스 식별자를 비교한다. 숫자 식별자는 수로, 문자 식별자는
/// 사전순으로 비교하고 숫자가 항상 문자보다 작다. 앞부분이 같으면 짧은 쪽이 작다.
fn compare_identifier(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

fn compare_versions(candidate: &str, current: &str) -> Option<std::cmp::Ordering> {
    let candidate = parse_version(candidate)?;
    let current = parse_version(current)?;
    let order = candidate.core.cmp(&current.core);
    if order != std::cmp::Ordering::Equal {
        return Some(order);
    }
    Some(match (candidate.pre.as_deref(), current.pre.as_deref()) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => {
            for (a, b) in a.iter().zip(b) {
                let order = compare_identifier(a, b);
                if order != std::cmp::Ordering::Equal {
                    return Some(order);
                }
            }
            a.len().cmp(&b.len())
        }
    })
}

fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(std::cmp::Ordering::Greater)
}

fn decode_base64_text(value: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

/// 내려받은 설치 프로그램이 릴리스 키로 서명됐는지 확인한다. 피드의 서명과 설정의
/// 공개키는 각각 minisign 파일 내용을 base64로 감싼 값이다.
fn verify_signature(bytes: &[u8], signature: &str, public_key: &str) -> Result<(), String> {
    let key = minisign_verify::PublicKey::decode(&decode_base64_text(public_key)?)
        .map_err(|error| error.to_string())?;
    let signature = minisign_verify::Signature::decode(&decode_base64_text(signature)?)
        .map_err(|error| error.to_string())?;
    key.verify(bytes, &signature, true)
        .map_err(|error| error.to_string())
}

/// 피드 주소. 디버그 빌드는 로컬 검증용으로 환경 변수 하나로 바꿀 수 있다.
fn feed_url() -> String {
    if cfg!(debug_assertions)
        && let Ok(url) = std::env::var("ARAVIEW_UPDATE_FEED")
    {
        return url;
    }
    UPDATE_FEED.to_owned()
}

/// 피드를 읽어 최신 릴리스 정보를 돌려준다. 피드가 없으면(404) `None`이다.
fn fetch_latest() -> Result<Option<UpdateFeed>, String> {
    fetch_feed(&feed_url())
}

fn release_public_key() -> Result<String, String> {
    // 디버그 빌드는 로컬 검증용 키를 환경 변수로 받을 수 있다. 릴리스 빌드는 항상 릴리스 키다.
    if cfg!(debug_assertions)
        && let Ok(key) = std::env::var("ARAVIEW_UPDATE_PUBKEY")
    {
        return Ok(key);
    }
    let key = UPDATE_PUBKEY.trim();
    if key.is_empty() {
        return Err("updater public key is missing".to_owned());
    }
    Ok(key.to_owned())
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(timeout))
        .build()
        .into()
}

/// OS trust roots and request-wide timeout are enforced only in this production adapter.
struct SystemHttp;

impl update_io::Http for SystemHttp {
    fn get<T>(
        &self,
        url: &str,
        timeout: Duration,
        consume: impl FnOnce(u64, &mut dyn std::io::Read) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        let mut response = match agent(timeout).get(url).call() {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let total = response.body().content_length().unwrap_or(0);
        consume(total, &mut response.body_mut().as_reader()).map(Some)
    }
}

/// 피드가 없으면(404) 최신으로 본다. 가짜 HTTP도 같은 파싱 경로를 거친다.
fn fetch_feed_with(http: &impl update_io::Http, url: &str) -> Result<Option<UpdateFeed>, String> {
    http.get(url, CHECK_TIMEOUT, |_, reader| {
        let mut body = String::new();
        reader
            .take(10 * 1024 * 1024)
            .read_to_string(&mut body)
            .map_err(|error| error.to_string())?;
        serde_json::from_str(&body).map_err(|error| error.to_string())
    })
}

fn fetch_feed(url: &str) -> Result<Option<UpdateFeed>, String> {
    fetch_feed_with(&SystemHttp, url)
}

/// 릴리스 노트의 링크로 열어도 되는 주소인지. 노트는 서명하지 않은 피드에서 온 글이라
/// 웹 주소(`https://`, `http://`)만 연다. 그 밖의 대상(`file:` 주소, 로컬·UNC 경로, 다른
/// 프로그램을 여는 프로토콜)은 셸에 넘기면 실행 파일이나 임의 핸들러가 열릴 수 있다.
fn is_web_link(url: &str) -> bool {
    let has_scheme = |scheme: &str| {
        url.get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    };
    (has_scheme("https://") || has_scheme("http://")) && !url.chars().any(char::is_control)
}

/// 설치 프로그램은 HTTPS에서만 받는다. 디버그 빌드는 로컬 피드 검증을 위해
/// HTTP도 허용한다.
fn is_allowed_asset_url(url: &str) -> bool {
    url.starts_with("https://") || (cfg!(debug_assertions) && url.starts_with("http://"))
}

/// 설치 프로그램을 내려받아 서명을 확인하고 임시 폴더에 저장한다. 취소되면 None이다.
fn download_installer(
    asset: &Asset,
    public_key: &str,
    progress: &DownloadProgress,
) -> Result<Option<PathBuf>, String> {
    if !is_allowed_asset_url(&asset.url) {
        return Err("update URL must use HTTPS".to_owned());
    }
    update_io::download(
        &SystemHttp,
        &SystemInstaller,
        &asset.url,
        DOWNLOAD_TIMEOUT,
        MAX_INSTALLER_BYTES,
        progress,
        |bytes| verify_signature(bytes, &asset.signature, public_key),
    )
}

struct SystemInstaller;

impl update_io::Installer for SystemInstaller {
    fn save(&self, bytes: &[u8]) -> Result<PathBuf, String> {
        // Never derive a local filename from the untrusted URL.
        let mut file = tempfile::Builder::new()
            .prefix("araview-update-")
            .suffix(".exe")
            .tempfile_in(std::env::temp_dir())
            .map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        let (_, path) = file.keep().map_err(|error| error.error.to_string())?;
        Ok(path)
    }

    fn read(&self, path: &std::path::Path) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|error| error.to_string())
    }

    fn launch(&self, path: &std::path::Path) -> Result<(), String> {
        std::process::Command::new(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn discard(&self, path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
    }
}

/// 취소된 다운로드의 결과를 버린다. 다 받아 서명까지 확인한 뒤에 취소됐으면 임시 폴더에 남은
/// 설치 프로그램을 지운다(SPEC §20.1 "취소하면 받던 내용을 버린다").
fn discard_cancelled_download(result: &Result<Option<PathBuf>, String>) {
    if let Ok(Some(installer)) = result
        && let Err(error) = std::fs::remove_file(installer)
    {
        log::warn!(
            "[update] failed to remove cancelled installer {}: {error}",
            installer.display()
        );
    }
}

impl AraView {
    /// 수동 업데이트 확인. 설정에서 자동 확인을 끄더라도 버튼과 팔레트는 항상 동작한다.
    pub(super) fn check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.update_status.begin_check(false) {
            // 중복 확인은 무시한다.
            return;
        }
        let task = cx.background_spawn(async move { fetch_latest() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                // 성공했으면 이번 실행에서 이미 확인했으므로 아직 기다리는 시작 시 자동 확인은
                // 건너뛴다. 그러지 않으면 5초 안에 끝난 수동 확인의 대화상자 위에 같은 대화상자가
                // 또 뜬다.
                this.update_status.finish_check(result.is_ok());
                // 열린 설정 대화상자가 있으면 확인 버튼을 원래대로 되돌린다.
                window.refresh();
                match result {
                    Ok(Some(feed)) if is_newer(&feed.version, env!("CARGO_PKG_VERSION")) => {
                        this.show_update(feed, window, cx)
                    }
                    Ok(_) => window.toast(Toast::success(t("toast.update.latest")), cx),
                    Err(error) => {
                        window.toast(Toast::error(error).title(t("toast.update.checkFail")), cx)
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// 시작 시 1회 자동 확인. 설정이 켜져 있을 때만 창이 자리 잡은 뒤 조용히 확인하고,
    /// 새 버전이 있을 때만 대화상자를 띄운다. 최신이거나 실패하면 알리지 않는다.
    /// 그 전에 수동 확인이 끝났으면 다시 확인하지 않는다.
    pub(super) fn maybe_auto_check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !SettingsStore::global(cx).settings.auto_check_updates {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(AUTO_CHECK_DELAY).await;
            let started = this
                .update_in(cx, |this, _, cx| {
                    SettingsStore::global(cx).settings.auto_check_updates
                        && this.update_status.begin_check(true)
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            let result = cx.background_spawn(async move { fetch_latest() }).await;
            this.update_in(cx, |this, window, cx| {
                this.update_status.finish_check(result.is_ok());
                // 자동 확인 중 설정을 열었다면 확인 버튼을 원래대로 되돌린다.
                window.refresh();
                match result {
                    Ok(Some(feed)) if is_newer(&feed.version, env!("CARGO_PKG_VERSION")) => {
                        this.show_update(feed, window, cx)
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log::warn!("[update] automatic check failed: {error}");
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_update(&mut self, feed: UpdateFeed, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let asset = feed.platforms.get(PLATFORM).cloned();
        let version = feed.version;
        let notes = feed.notes;
        let notes_scroll = SmoothScroll::default();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let notes = if notes.trim().is_empty() {
                t("dialog.update.noNotes").to_string()
            } else {
                notes.clone()
            };
            let view = view.clone();
            let asset = asset.clone();
            let download_version = version.clone();
            centered(dialog)
                .title(t_with(
                    "dialog.update.availableTitle",
                    &[("version", &version)],
                ))
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t("dialog.update.availableDesc")),
                        )
                        .child(
                            notes_scroll
                                .area(
                                    "update-notes",
                                    div().pr_3().text_sm().child(
                                        TextView::markdown("update-notes-text", notes.clone())
                                            .selectable(true)
                                            // 우클릭과 길게 누르기는 열기가 아니다(기본 링크
                                            // 동작과 같다).
                                            .on_link_click(|url, event, _, cx| {
                                                if !event.is_secondary() && is_web_link(url) {
                                                    cx.open_url(url);
                                                }
                                            }),
                                    ),
                                )
                                .h(px(220.)),
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            Button::new("update-later")
                                .outline()
                                .label(t("dialog.update.later"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("update-page")
                                .outline()
                                .label(t("dialog.update.releasePage"))
                                .on_click(|_, _, cx| cx.open_url(RELEASE_PAGE)),
                        )
                        .when_some(asset, |footer, asset| {
                            footer.child(
                                Button::new("update-download")
                                    .primary()
                                    .label(t("dialog.update.download"))
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        view.update(cx, |this, cx| {
                                            this.download_update(
                                                asset.clone(),
                                                download_version.clone(),
                                                window,
                                                cx,
                                            )
                                        });
                                    }),
                            )
                        }),
                )
        });
    }

    /// 다운로드가 끝날 때까지 떠 있는 진행 대화상자. 닫는 길은 취소 버튼뿐이고,
    /// 다운로드가 끝나면 `download_update`가 닫는다.
    fn show_download(
        progress: Arc<DownloadProgress>,
        version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let percent = progress.percent();
            let cancel = progress.clone();
            let view = view.clone();
            centered(dialog)
                .close_button(false)
                .keyboard(false)
                .title(t("dialog.update.downloading"))
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t_with(
                                    "dialog.update.downloadingDesc",
                                    &[("version", &version)],
                                )),
                        )
                        .child(
                            Progress::new("update-progress")
                                .accessibility_label(t("dialog.update.downloading"))
                                .loading(percent.is_none())
                                .value(percent.unwrap_or(0.)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(progress.label()),
                        ),
                )
                .footer(
                    DialogFooter::new().child(
                        Button::new("update-cancel")
                            .outline()
                            .label(t("dialog.cancel"))
                            .on_click(move |_, window, cx| {
                                // 앱 상태를 못 읽어도(창이 닫히는 중) 배경 작업은 멈추게 먼저 표시한다.
                                cancel.cancel();
                                window.close_dialog(cx);
                                // 응답이 멈춘 다운로드는 기한(10분)까지 끝나지 않는다. 끝나기를
                                // 기다리지 않고 바로 다음 확인과 다운로드를 받을 수 있게 한다.
                                // 늦게 끝난 결과는 `download_update`가 버린다.
                                view.update(cx, |this, _| {
                                    this.update_status.cancel_download(&cancel)
                                })
                                .ok();
                            }),
                    ),
                )
        });
    }

    /// 설치 프로그램을 내려받아 실행하고 앱을 종료한다. 설치와 새 버전 재실행은
    /// 설치 프로그램이 맡는다.
    fn download_update(
        &mut self,
        asset: Asset,
        version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.update_status.is_busy() {
            return;
        }
        let public_key = match release_public_key() {
            Ok(key) => key,
            Err(error) => {
                window.toast(Toast::error(error).title(t("toast.update.checkFail")), cx);
                return;
            }
        };
        let Some(progress) = self.update_status.begin_download() else {
            return;
        };
        let signature = asset.signature.clone();
        Self::show_download(progress.clone(), version, window, cx);
        // 받은 양은 배경 스레드가 기록하므로, 대화상자는 일정 간격으로 다시 그린다.
        let refresh = cx.spawn_in(window, {
            let progress = progress.clone();
            async move |_, cx| {
                loop {
                    cx.background_executor().timer(PROGRESS_TICK).await;
                    // 취소하면 대화상자가 없으니 다시 그릴 것도 없다.
                    if progress.is_cancelled() || cx.update(|window, _| window.refresh()).is_err() {
                        break;
                    }
                }
            }
        });
        let task = cx.background_spawn({
            let progress = progress.clone();
            let public_key = public_key.clone();
            async move { download_installer(&asset, &public_key, &progress) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            drop(refresh);
            // 취소 버튼이 이미 대화상자를 닫고 확인 상태를 풀었다. 그 뒤에 시작한 확인이나
            // 다운로드가 있을 수 있으니 상태와 대화상자를 건드리지 않고 결과만 버린다.
            if progress.is_cancelled() {
                discard_cancelled_download(&result);
                return;
            }
            this.update_in(cx, |this, window, cx| {
                if !this.update_status.finish_download(&progress) {
                    discard_cancelled_download(&result);
                    return;
                }
                window.close_dialog(cx);
                let launched = result.and_then(|installer| {
                    let installer = installer.ok_or("download was cancelled")?;
                    update_io::launch_verified(&SystemInstaller, &installer, |bytes| {
                        verify_signature(bytes, &signature, &public_key)
                    })
                });
                match launched {
                    Ok(_) => {
                        window.toast(
                            Toast::info(t("dialog.update.installingDesc"))
                                .title(t("dialog.update.installingTitle")),
                            cx,
                        );
                        this.remember_video_position(cx);
                        crate::settings::SettingsStore::flush(cx);
                        cx.quit();
                    }
                    Err(error) => window.toast(
                        Toast::error(error).title(t("dialog.update.downloadFail")),
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }

    /// 대화상자 없이 최신 버전을 바로 내려받아 설치를 시작한다. 디버그 빌드의
    /// 런타임 검증 통로(`action:installUpdate`)에서만 쓴다.
    pub(super) fn install_latest_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move { fetch_latest() });
        cx.spawn_in(window, async move |this, cx| {
            let feed = task.await.ok().flatten()?;
            let asset = feed.platforms.get(PLATFORM).cloned()?;
            this.update_in(cx, |this, window, cx| {
                if is_newer(&feed.version, env!("CARGO_PKG_VERSION")) {
                    this.download_update(asset, feed.version, window, cx);
                }
            })
            .ok()
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    // `super::*`는 gpui의 `test` 매크로까지 끌어와 `#[test]`를 가린다.
    use super::{
        DOWNLOAD_CHUNK, DownloadProgress, Ordering, UPDATE_FEED, compare_versions, feed_url,
        is_allowed_asset_url, is_newer, is_web_link, parse_version, read_with_progress,
        verify_signature,
    };
    use base64::Engine as _;

    #[test]
    #[ignore = "connects to the live update feed; run explicitly for TLS verification"]
    fn live_update_feed_uses_trusted_roots() {
        super::fetch_latest().expect("update feed TLS verification");
    }

    #[test]
    fn installer_signature_rejects_modified_bytes() {
        let bytes = b"installer contents";
        let keys = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        let signature = minisign::sign(
            Some(&keys.pk),
            &keys.sk,
            std::io::Cursor::new(bytes),
            None,
            None,
        )
        .unwrap();
        let encode = |value: String| base64::engine::general_purpose::STANDARD.encode(value);
        let signature = encode(signature.to_string());
        let public_key = encode(keys.pk.to_box().unwrap().to_string());

        assert!(verify_signature(bytes, &signature, &public_key).is_ok());
        assert!(verify_signature(b"modified installer", &signature, &public_key).is_err());

        struct BytesHttp<'a>(&'a [u8]);
        impl super::update_io::Http for BytesHttp<'_> {
            fn get<T>(
                &self,
                _: &str,
                _: std::time::Duration,
                consume: impl FnOnce(u64, &mut dyn std::io::Read) -> Result<T, String>,
            ) -> Result<Option<T>, String> {
                let mut body = self.0;
                consume(body.len() as u64, &mut body).map(Some)
            }
        }
        // Real minisign verification and production persistence, fake HTTP, no process launch.
        let download = |body| {
            super::update_io::download(
                &BytesHttp(body),
                &super::SystemInstaller,
                "https://example.invalid/setup.exe",
                super::DOWNLOAD_TIMEOUT,
                super::MAX_INSTALLER_BYTES,
                &DownloadProgress::default(),
                |bytes| verify_signature(bytes, &signature, &public_key),
            )
        };
        let path = download(bytes).unwrap().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(path).unwrap();
        assert!(download(b"modified installer").is_err());
    }

    #[test]
    fn fake_http_exercises_feed_status_timeout_and_parsing() {
        struct FeedHttp(Result<Option<&'static str>, String>);
        impl super::update_io::Http for FeedHttp {
            fn get<T>(
                &self,
                url: &str,
                timeout: std::time::Duration,
                consume: impl FnOnce(u64, &mut dyn std::io::Read) -> Result<T, String>,
            ) -> Result<Option<T>, String> {
                assert_eq!(url, "https://example.invalid/feed");
                assert_eq!(timeout, super::CHECK_TIMEOUT);
                self.0
                    .clone()?
                    .map(|body| consume(body.len() as u64, &mut body.as_bytes()))
                    .transpose()
            }
        }
        let fetch =
            |reply| super::fetch_feed_with(&FeedHttp(reply), "https://example.invalid/feed");
        assert!(fetch(Ok(None)).unwrap().is_none());
        assert!(fetch(Err("deadline exceeded".into())).is_err());
        assert!(fetch(Ok(Some("truncated {"))).is_err());
        let feed = fetch(Ok(Some(r#"{"version":"99.0.0","notes":"test"}"#)))
            .unwrap()
            .unwrap();
        assert_eq!(feed.version, "99.0.0");
        assert!(feed.platforms.is_empty());
    }

    /// 피드 주소는 최신 정식 릴리스의 자산을 가리킨다(SPEC §20.1).
    #[test]
    fn the_feed_points_at_the_latest_release() {
        if std::env::var("ARAVIEW_UPDATE_FEED").is_ok() {
            return;
        }
        assert_eq!(feed_url(), UPDATE_FEED);
        assert!(feed_url().ends_with("/releases/latest/download/update-feed.json"));
    }

    /// 릴리스 노트의 링크는 웹 주소만 연다. 셸이 프로그램을 실행할 수 있는 대상은 막는다.
    #[test]
    fn release_note_links_open_web_addresses_only() {
        for url in [
            "https://github.com/ara-hwang/araview/releases",
            "http://example.com/notes",
            "HTTPS://Example.com/Notes",
        ] {
            assert!(is_web_link(url), "{url}");
        }
        for url in [
            "",
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "\\\\host\\share\\setup.exe",
            "ms-settings:privacy",
            "javascript:alert(1)",
            "mailto:someone@example.com",
            "//example.com/notes",
            "example.com",
            " https://example.com",
            "https:/example.com",
            "https://example.com/\nfile:///C:/x.exe",
        ] {
            assert!(!is_web_link(url), "{url}");
        }
    }

    #[test]
    fn asset_urls_must_be_https() {
        assert!(is_allowed_asset_url("https://example.com/araview.exe"));
        assert!(!is_allowed_asset_url("file:///C:/araview.exe"));
        assert!(!is_allowed_asset_url("ftp://example.com/araview.exe"));
    }

    #[test]
    fn read_records_received_bytes() {
        let progress = DownloadProgress::default();
        let body = vec![7u8; DOWNLOAD_CHUNK * 2 + 5];
        progress.total.store(body.len() as u64, Ordering::Relaxed);
        let bytes = read_with_progress(body.as_slice(), &progress).unwrap();
        assert_eq!(bytes, Some(body.clone()));
        assert_eq!(progress.received.load(Ordering::Relaxed), body.len() as u64);
        assert_eq!(progress.percent(), Some(100.));
    }

    #[test]
    fn read_stops_when_cancelled() {
        let progress = DownloadProgress::default();
        progress.cancelled.store(true, Ordering::Relaxed);
        assert_eq!(read_with_progress([1u8, 2].as_slice(), &progress), Ok(None));
        assert_eq!(progress.received.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn percent_needs_a_known_total() {
        let progress = DownloadProgress::default();
        progress.received.store(50, Ordering::Relaxed);
        assert_eq!(progress.percent(), None);
        progress.total.store(200, Ordering::Relaxed);
        assert_eq!(progress.percent(), Some(25.));
    }

    #[test]
    fn numeric_version_parts_compare_as_numbers() {
        assert!(is_newer("1.2.10", "1.2.9"));
        assert!(is_newer("2.7.0", "2.6.99"));
        assert!(!is_newer("2.6.1", "2.6.1"));
        assert!(!is_newer("2.5.9", "2.6.0"));
    }

    /// 날짜 버전(`YY.MMDD.R`, docs/releasing.md)은 옛 번호보다 높고 날짜와 순서대로 올라간다.
    #[test]
    fn date_versions_follow_old_numbers_and_the_calendar() {
        // 옛 번호에서 넘어오기
        assert!(is_newer("26.1227.1", "2.10.0"));
        assert!(!is_newer("2.11.0", "26.1227.1"));
        // 같은 날 다시 낸 릴리스
        assert!(is_newer("26.1227.2", "26.1227.1"));
        assert!(is_newer("26.1227.10", "26.1227.9"));
        assert!(is_newer("26.1228.1", "26.1227.10"));
        // 해가 바뀌고, 앞자리 0을 뺀 1~9월
        assert!(is_newer("27.105.1", "26.1231.3"));
        assert!(is_newer("27.201.1", "27.131.1"));
        assert!(is_newer("27.1001.1", "27.930.1"));
        assert!(!is_newer("27.930.1", "27.1001.1"));
    }

    /// 베타 시절 버전이 설치된 사용자도 정식 릴리스로 올라갈 수 있게 프리릴리스 순서를 지킨다.
    #[test]
    fn prerelease_versions_compare_in_order() {
        assert!(is_newer("2.7.0-beta.2", "2.7.0-beta.1"));
        assert!(is_newer("2.7.0-beta.10", "2.7.0-beta.9"));
        assert!(!is_newer("2.7.0-beta.1", "2.7.0-beta.1"));
        assert!(!is_newer("2.7.0-beta.1", "2.7.0"));
        assert!(is_newer("2.7.0", "2.7.0-beta.1"));
        assert!(is_newer("2.8.0-beta.1", "2.7.0"));
    }

    #[test]
    fn build_metadata_and_v_prefix_are_ignored() {
        assert_eq!(
            compare_versions("v2.7.0+build.7", "2.7.0"),
            Some(std::cmp::Ordering::Equal)
        );
        assert!(is_newer("v2.7.0", "v2.6.1"));
    }

    #[test]
    fn malformed_versions_are_never_newer() {
        assert_eq!(parse_version("2.7"), None);
        assert_eq!(parse_version("2.7.0-"), None);
        assert_eq!(parse_version("2.7.0-beta."), None);
        assert!(!is_newer("not-a-version", "2.6.1"));
        assert!(!is_newer("2.6.1", "not-a-version"));
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::discard_cancelled_download;

    /// 다 받은 뒤 취소된 설치 프로그램은 임시 폴더에 남지 않는다.
    #[test]
    fn a_cancelled_finished_download_is_removed() {
        let dir = tempfile::tempdir().expect("임시 폴더");
        let installer = dir.path().join("araview-update-test.exe");
        std::fs::write(&installer, b"installer").unwrap();
        discard_cancelled_download(&Ok(Some(installer.clone())));
        assert!(!installer.exists());
    }

    /// 도중에 멈춘 취소나 실패는 지울 파일이 없고, 이미 없는 파일도 문제없이 넘어간다.
    #[test]
    fn other_cancelled_results_leave_nothing_to_remove() {
        discard_cancelled_download(&Ok(None));
        discard_cancelled_download(&Err("network".to_owned()));
        let dir = tempfile::tempdir().expect("임시 폴더");
        discard_cancelled_download(&Ok(Some(dir.path().join("missing.exe"))));
    }
}

#[cfg(test)]
mod gpui_state_tests {
    use super::UpdateStatus;
    use gpui::AppContext as _;
    use gpui_kit as gpui;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    // Own application scenario using GPUI's Apache-2.0 public testing API; no Zed
    // application code. The token/state logic is also covered by the pure tests below.
    #[gpui::test(seeds(1, 7, 42))]
    fn late_download_completion_preserves_replacement_entity_state(cx: &mut gpui::TestAppContext) {
        let status = cx.new(|_| UpdateStatus::default());
        let first = status.update(cx, |status, _| status.begin_download().unwrap());
        let old = first.clone();
        let background = cx.background_spawn(async move { old });
        let completed = Arc::new(AtomicBool::new(false));
        let seen = completed.clone();
        let replacement = status.update(cx, |status, cx| {
            cx.spawn(async move |status, cx| {
                let old = background.await;
                status
                    .update(cx, |status, _| {
                        assert!(!status.finish_download(&old));
                    })
                    .unwrap();
                seen.store(true, Ordering::Relaxed);
            })
            .detach();
            status.cancel_download(&first);
            status.begin_download().unwrap()
        });
        cx.run_until_parked();
        assert!(
            completed.load(Ordering::Relaxed),
            "the executor must apply the old result"
        );
        status.update(cx, |status, _| {
            assert!(status.is_busy());
            assert!(status.is_downloading(&replacement));
            assert!(status.finish_download(&replacement));
            assert!(!status.is_busy());
        });
    }
}

#[cfg(test)]
mod state_tests {
    use super::UpdateStatus;

    /// 확인 중에는 다른 확인도, 다운로드도 시작하지 않는다(중복 확인 무시).
    #[test]
    fn a_running_check_blocks_other_work() {
        let mut status = UpdateStatus::default();
        assert!(!status.is_busy());
        assert!(status.begin_check(true));
        assert!(status.is_busy());
        assert!(!status.begin_check(false));
        assert!(!status.begin_check(true));
        assert!(status.begin_download().is_none());
        status.finish_check(false);
        assert!(!status.is_busy());
    }

    /// 성공한 수동 확인 뒤에는 시작 시 자동 확인을 건너뛰지만, 수동 확인은 다시 할 수 있다.
    #[test]
    fn a_finished_manual_check_skips_the_auto_check() {
        let mut status = UpdateStatus::default();
        assert!(status.begin_check(false));
        status.finish_check(true);
        assert!(!status.begin_check(true));
        assert!(!status.is_busy());
        assert!(status.begin_check(false));
    }

    /// 실패한 수동 확인이나 자동 확인은 자동 확인을 막지 않는다.
    #[test]
    fn failed_or_automatic_checks_do_not_mark_checked() {
        let mut status = UpdateStatus::default();
        assert!(status.begin_check(false));
        status.finish_check(false);
        assert!(status.begin_check(true));
        status.finish_check(true);
        assert!(status.begin_check(true));
    }

    /// 다운로드 중에는 확인과 다른 다운로드를 받지 않고, 끝나면 결과를 쓴다.
    #[test]
    fn a_download_runs_alone_and_finishes() {
        let mut status = UpdateStatus::default();
        let progress = status.begin_download().expect("다운로드 시작");
        assert!(status.is_busy());
        assert!(!status.begin_check(false));
        assert!(status.begin_download().is_none());
        assert!(status.finish_download(&progress));
        assert!(!status.is_busy());
    }

    /// 취소하면 바로 다음 작업을 받고, 늦게 끝난 결과는 버리며 그 사이 시작한 작업을 건드리지
    /// 않는다.
    #[test]
    fn a_cancelled_download_frees_the_state_and_drops_its_late_result() {
        let mut status = UpdateStatus::default();
        let first = status.begin_download().expect("첫 다운로드");
        status.cancel_download(&first);
        assert!(first.is_cancelled());
        assert!(!status.is_busy());

        let second = status.begin_download().expect("취소 뒤 바로 다시 다운로드");
        assert!(!status.finish_download(&first));
        assert!(status.is_busy(), "늦은 결과가 새 다운로드를 끝내면 안 된다");
        assert!(status.finish_download(&second));
        assert!(!status.is_busy());
    }

    /// 취소 뒤에 시작한 확인도 늦은 다운로드 결과가 끝내지 않는다.
    #[test]
    fn a_late_download_result_leaves_a_new_check_alone() {
        let mut status = UpdateStatus::default();
        let progress = status.begin_download().expect("다운로드 시작");
        status.cancel_download(&progress);
        assert!(status.begin_check(false));
        assert!(!status.finish_download(&progress));
        assert!(status.is_busy());
        // 이미 끝난 다운로드를 다시 취소해도 진행 중인 확인은 그대로다.
        status.cancel_download(&progress);
        assert!(status.is_busy());
    }
}
