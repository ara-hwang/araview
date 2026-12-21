//! 동영상 재생 엔진: Media Foundation Media Engine을 프레임 서버 모드로 돌린다
//! (SPEC §7.6).
//!
//! - 엔진마다 전용 스레드(COM MTA)가 Media Engine과 D3D11 장치를 가진다. 소리
//!   출력과 영상·소리 동기는 Media Engine이 맡고, 이 스레드는 새 영상 프레임이
//!   나오면(`OnVideoStreamTick`) BGRA 텍스처로 옮긴 뒤 CPU로 읽어 UI에 넘긴다.
//!   UI는 그 픽셀로 GPUI 이미지를 만들어 그림 자리에 그린다.
//! - 읽기는 GPU를 기다리지 않는다. 옮긴 프레임은 CPU 읽기용 텍스처 몇 장을 돌려
//!   가며 복사해 두고, 다음 틱에 GPU가 끝난 것만 기다림 없이(`DO_NOT_WAIT`) 꺼낸다.
//!   4K처럼 큰 프레임에서 복사가 끝나기를 기다리느라 다음 프레임을 놓치지 않는다.
//! - 명령(재생, 탐색, 음량 등)은 채널로 받고, 상태와 최신 프레임은 공유 슬롯에
//!   둔다. 새 소식이 있으면 `wake`를 한 번 부르고, UI가 읽을 때까지 다시 부르지
//!   않는다.
//! - 출력 크기는 영상 크기와 UI가 알려 준 화면 크기(기기 픽셀) 중 작은 쪽이다.
//!   큰 영상을 작은 창에서 볼 때 읽어 오는 바이트를 줄인다.
//! - 회전 메타데이터(휴대폰 세로 영상)는 Media Engine 출력이 이미 돌아 있지 않으면
//!   CPU에서 돌린다.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_FLAG_DO_NOT_WAIT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
    IMFMediaEngineClassFactory, IMFMediaEngineEx, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_EVENT_NOTIFYSTABLESTATE,
    MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE, MF_MEDIA_ENGINE_SEEK_MODE_NORMAL,
    MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_MT_MAJOR_TYPE, MF_SD_LANGUAGE, MF_SD_STREAM_NAME,
    MF_VERSION, MFARGB, MFCreateAttributes, MFCreateDXGIDeviceManager, MFMediaType_Audio,
    MFSTARTUP_LITE, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::SetEvent;
use windows::Win32::System::Variant::{VT_CLSID, VT_LPWSTR};
use windows::core::{BSTR, HRESULT, HSTRING, Interface, implement};

/// 새 프레임을 확인하는 간격. 120Hz 화면에서도 프레임을 놓치지 않는다.
const TICK: Duration = Duration::from_millis(4);
/// 정지 중에는 탐색 결과 프레임만 기다리므로 덜 자주 본다.
const IDLE_TICK: Duration = Duration::from_millis(16);
/// 재생 위치가 이만큼 움직이면 UI를 깨운다(프레임이 없는 소리 전용 구간 등).
const POSITION_WAKE: f64 = 0.25;
/// 출력 프레임 한 변 상한. 4K보다 큰 영상은 줄여서 읽는다.
const MAX_OUTPUT_SIDE: u32 = 4096;
/// GPU 복사가 끝나기를 기다리는 CPU 읽기용 텍스처 수. 셋이면 4K 60fps에서도
/// 두 틱 넘게 밀리지 않는다.
const READBACK_SLOTS: usize = 3;
/// 기다림 없이 매핑했는데 GPU가 아직 그리는 중이다(`DXGI_ERROR_WAS_STILL_DRAWING`).
const WAS_STILL_DRAWING: HRESULT = HRESULT(0x887a_000a_u32 as i32);

/// 열 때 정하는 재생 설정.
#[derive(Clone, Debug)]
pub struct VideoOptions {
    pub autoplay: bool,
    pub volume: f64,
    pub muted: bool,
    pub looping: bool,
    /// 이어보기 위치(초). 메타데이터를 읽은 뒤 이 위치로 옮기고 나서 재생을 시작한다.
    pub start_at: Option<f64>,
}

/// 소리 트랙 하나.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioTrack {
    /// Media Engine 스트림 번호.
    pub stream: u32,
    /// 언어나 이름. 없으면 빈 문자열이다.
    pub label: String,
    pub selected: bool,
}

/// 재생을 못 하는 이유.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoError {
    /// 코덱이나 컨테이너를 열 수 없다(Windows 확장이 없음 등).
    Unsupported(String),
    /// 그 밖의 실패.
    Failed(String),
}

/// UI가 읽는 재생 상태.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PlaybackState {
    /// 메타데이터를 읽어 길이와 크기를 안다.
    pub ready: bool,
    pub paused: bool,
    pub ended: bool,
    pub seeking: bool,
    /// 현재 위치와 길이(초). 길이를 모르면 0이다.
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub rate: f64,
    pub looping: bool,
    pub has_audio: bool,
    pub has_video: bool,
    /// 초당 프레임 수. 모르면 0이다.
    pub frame_rate: f64,
    pub audio_tracks: Vec<AudioTrack>,
    pub error: Option<VideoError>,
}

impl PlaybackState {
    /// 지금 재생 중인지(정지·끝·오류가 아님).
    pub fn playing(&self) -> bool {
        self.ready && !self.paused && !self.ended && self.error.is_none()
    }
}

/// 엔진 쪽 프레임 통계. 개발 빌드 진단과 점검 스크립트가 4K 재생을 잰다.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EngineFrameStats {
    /// UI로 넘긴 프레임 수.
    pub delivered: u64,
    /// 읽기 전에 다음 프레임에 밀려 버린 프레임 수(읽기 대기열이 찼거나, UI가
    /// 가져가기 전에 새 프레임이 왔다).
    pub dropped: u64,
    /// 넘긴 프레임 사이 간격(ms) 합과 최대.
    pub intervals: u64,
    pub interval_total_ms: f64,
    pub interval_max_ms: f64,
    /// 매핑한 텍스처를 CPU 메모리로 옮기는 데 걸린 시간(ms) 합과 최대.
    pub copy_total_ms: f64,
    pub copy_max_ms: f64,
    /// GPU에 복사를 넣고 꺼낼 때까지 걸린 시간(ms) 합과 최대.
    pub latency_total_ms: f64,
    pub latency_max_ms: f64,
}

impl EngineFrameStats {
    fn record(&mut self, interval: Option<Duration>, copy: Duration, latency: Duration) {
        self.delivered += 1;
        if let Some(interval) = interval {
            let ms = interval.as_secs_f64() * 1000.0;
            self.intervals += 1;
            self.interval_total_ms += ms;
            self.interval_max_ms = self.interval_max_ms.max(ms);
        }
        let copy = copy.as_secs_f64() * 1000.0;
        self.copy_total_ms += copy;
        self.copy_max_ms = self.copy_max_ms.max(copy);
        let latency = latency.as_secs_f64() * 1000.0;
        self.latency_total_ms += latency;
        self.latency_max_ms = self.latency_max_ms.max(latency);
    }

    /// 평균 간격(ms). 간격이 없으면 0이다.
    pub fn interval_avg_ms(&self) -> f64 {
        average(self.interval_total_ms, self.intervals)
    }

    pub fn copy_avg_ms(&self) -> f64 {
        average(self.copy_total_ms, self.delivered)
    }

    pub fn latency_avg_ms(&self) -> f64 {
        average(self.latency_total_ms, self.delivered)
    }
}

fn average(total: f64, count: u64) -> f64 {
    if count == 0 {
        0.0
    } else {
        total / count as f64
    }
}

/// 한 프레임의 BGRA 픽셀(알파 255).
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

enum Command {
    Play,
    Pause,
    /// 초 단위 위치. `exact`가 거짓이면 가까운 키프레임으로 빨리 간다(끌기 중).
    Seek {
        position: f64,
        exact: bool,
    },
    Volume(f64),
    Muted(bool),
    Rate(f64),
    Looping(bool),
    /// 정지하고 한 프레임 넘긴다. 뒤로는 한 프레임 길이만큼 정확히 탐색한다.
    Step(bool),
    AudioTrack(u32),
    /// 화면에 그릴 크기(기기 픽셀). 출력 크기 상한이 된다.
    OutputHint(u32, u32),
    Shutdown,
}

enum Message {
    Command(Command),
    /// Media Engine 알림 이벤트.
    Event(u32),
}

struct Shared {
    state: Mutex<PlaybackState>,
    frame: Mutex<Option<VideoFrame>>,
    stats: Mutex<EngineFrameStats>,
    /// UI가 아직 읽지 않은 소식이 있어 이미 깨웠는지.
    woken: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn notify(&self) {
        if !self.woken.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }
}

/// 재생기 하나. 버리면 스레드가 Media Engine을 닫고 끝난다.
pub struct VideoEngine {
    sender: Sender<Message>,
    shared: Arc<Shared>,
}

impl VideoEngine {
    /// 파일을 열고 재생 스레드를 시작한다. `wake`는 아무 스레드에서나 불린다.
    pub fn open(
        path: &Path,
        options: VideoOptions,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (sender, receiver) = channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(PlaybackState {
                paused: !options.autoplay,
                volume: options.volume,
                muted: options.muted,
                rate: 1.0,
                looping: options.looping,
                ..PlaybackState::default()
            }),
            frame: Mutex::new(None),
            stats: Mutex::new(EngineFrameStats::default()),
            woken: AtomicBool::new(false),
            wake: Box::new(wake),
        });
        let thread_shared = shared.clone();
        let thread_sender = sender.clone();
        let path = path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("araview-video".into())
            .spawn(move || run(path, options, thread_shared, thread_sender, receiver));
        if let Err(error) = spawned {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.error = Some(VideoError::Failed(error.to_string()));
            drop(state);
            shared.notify();
        }
        Self { sender, shared }
    }

    fn send(&self, command: Command) {
        let _ = self.sender.send(Message::Command(command));
    }

    pub fn play(&self) {
        self.send(Command::Play);
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    pub fn seek(&self, position: f64, exact: bool) {
        self.send(Command::Seek { position, exact });
    }

    pub fn set_volume(&self, volume: f64) {
        self.send(Command::Volume(volume));
    }

    pub fn set_muted(&self, muted: bool) {
        self.send(Command::Muted(muted));
    }

    pub fn set_rate(&self, rate: f64) {
        self.send(Command::Rate(rate));
    }

    pub fn set_looping(&self, looping: bool) {
        self.send(Command::Looping(looping));
    }

    pub fn step(&self, forward: bool) {
        self.send(Command::Step(forward));
    }

    pub fn select_audio_track(&self, stream: u32) {
        self.send(Command::AudioTrack(stream));
    }

    pub fn set_output_hint(&self, width: u32, height: u32) {
        self.send(Command::OutputHint(width, height));
    }

    /// 깨움을 받은 UI가 부른다. 다음 소식에서 다시 깨운다.
    pub fn acknowledge(&self) {
        self.shared.woken.store(false, Ordering::Release);
    }

    pub fn state(&self) -> PlaybackState {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 엔진 쪽 프레임 통계.
    pub fn frame_stats(&self) -> EngineFrameStats {
        *self.shared.stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 프레임 통계를 지운다(점검 스크립트가 측정을 새로 시작할 때).
    pub fn reset_frame_stats(&self) {
        *self.shared.stats.lock().unwrap_or_else(|e| e.into_inner()) = EngineFrameStats::default();
    }

    /// 아직 가져가지 않은 최신 프레임.
    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.shared
            .frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

impl Drop for VideoEngine {
    fn drop(&mut self) {
        let _ = self.sender.send(Message::Command(Command::Shutdown));
    }
}

/// Media Engine 알림을 재생 스레드로 넘긴다. MF 작업 스레드에서 불린다.
#[implement(IMFMediaEngineNotify)]
struct Notify {
    sender: Mutex<Sender<Message>>,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, param1: usize, _param2: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_NOTIFYSTABLESTATE.0 as u32 {
            // 이 알림은 param1의 이벤트를 신호해 줘야 엔진이 이어 간다.
            // SAFETY: Media Engine이 넘긴 이벤트 핸들이며 알림 동안 유효하다.
            unsafe {
                let _ = SetEvent(HANDLE(param1 as *mut core::ffi::c_void));
            }
            return Ok(());
        }
        if let Ok(sender) = self.sender.lock() {
            let _ = sender.send(Message::Event(event));
        }
        Ok(())
    }
}

/// 이 스레드의 COM과 Media Foundation 수명.
struct Apartment {
    com: bool,
    mf: bool,
}

impl Apartment {
    fn enter() -> Self {
        // SAFETY: 예약 인자는 None이다. 성공했을 때만 Drop에서 해제한다.
        let com =
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
        // SAFETY: 버전 상수와 플래그만 넘긴다. 성공하면 Drop에서 짝을 맞춘다.
        let mf = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.is_ok();
        Self { com, mf }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.mf {
            // SAFETY: `enter`에서 MFStartup이 성공했다.
            let _ = unsafe { MFShutdown() };
        }
        if self.com {
            // SAFETY: `enter`에서 이 스레드가 COM 초기화에 성공했다.
            unsafe { CoUninitialize() };
        }
    }
}

/// CPU 읽기용 텍스처 하나와, 복사를 넣었으면 그 프레임 정보.
struct Slot {
    texture: ID3D11Texture2D,
    pending: Option<Pending>,
}

/// GPU에 복사를 넣고 아직 꺼내지 않은 프레임.
#[derive(Clone, Copy)]
struct Pending {
    /// 넣은 차례. 작을수록 먼저 넣었다.
    order: u64,
    rotation: u32,
    queued_at: Instant,
}

/// 프레임을 옮겨 받을 렌더 대상과, 돌려 쓰는 CPU 읽기용 텍스처들.
struct Targets {
    width: u32,
    height: u32,
    render: ID3D11Texture2D,
    slots: Vec<Slot>,
}

/// 매핑한 텍스처를 빽빽한 BGRA로 옮기며 알파를 255로 채운다. 행마다 복사와
/// 알파 채우기를 함께 해 큰 프레임을 한 번만 훑는다.
fn copy_rows(src: &[u8], pitch: usize, width: usize, height: usize) -> Vec<u8> {
    let row = width * 4;
    let mut out = vec![0u8; row * height];
    if pitch < row || src.len() < pitch * height.saturating_sub(1) + row {
        return out;
    }
    for (y, dst) in out.chunks_exact_mut(row).enumerate() {
        dst.copy_from_slice(&src[y * pitch..y * pitch + row]);
        for pixel in dst.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    out
}

struct Player {
    engine: IMFMediaEngine,
    engine_ex: Option<IMFMediaEngineEx>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    targets: Option<Targets>,
    /// 마지막으로 옮긴 프레임 시각. 같은 프레임을 다시 읽지 않는다.
    last_pts: Option<i64>,
    /// 다음에 넣을 복사의 차례.
    next_order: u64,
    /// 마지막으로 UI에 넘긴 프레임의 차례와 시각.
    last_delivered: Option<(u64, Instant)>,
    hint: (u32, u32),
    /// 메타데이터의 회전과 표시 크기(코어 탐색 결과).
    rotation: u32,
    probe_size: (u32, u32),
    frame_rate: f64,
    _manager: IMFDXGIDeviceManager,
}

/// `collect_frame`의 결과.
#[derive(Default)]
struct Collected {
    frame: Option<VideoFrame>,
    dropped: u64,
    copy: Duration,
    latency: Duration,
}

fn failed(context: &str, error: windows::core::Error) -> VideoError {
    VideoError::Failed(format!("{context}: {error}"))
}

fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext), VideoError> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let attempt = |driver: D3D_DRIVER_TYPE, flags: D3D11_CREATE_DEVICE_FLAG| {
        let mut device = None;
        let mut context = None;
        // SAFETY: 출력 포인터는 지역 변수이고 기능 수준 배열은 호출 동안 살아 있다.
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .ok()?;
        Some((device?, context?))
    };
    let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    attempt(D3D_DRIVER_TYPE_HARDWARE, flags)
        .or_else(|| attempt(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT))
        .ok_or_else(|| VideoError::Failed("Direct3D 11 device is unavailable".into()))
}

impl Player {
    fn create(
        path: &Path,
        options: &VideoOptions,
        notify: IMFMediaEngineNotify,
    ) -> Result<Self, VideoError> {
        let (device, context) = create_device()?;
        // Media Foundation 작업 스레드가 같은 장치를 쓰므로 직렬화한다.
        if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
            // SAFETY: 살아 있는 장치의 다중 스레드 보호를 켠다.
            unsafe {
                let _ = multithread.SetMultithreadProtected(true);
            }
        }
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        // SAFETY: 출력 포인터는 지역 변수다.
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }
            .map_err(|e| failed("Failed to create DXGI manager", e))?;
        let manager = manager.ok_or_else(|| VideoError::Failed("No DXGI device manager".into()))?;
        // SAFETY: 위에서 만든 장치와 토큰을 넘긴다.
        unsafe { manager.ResetDevice(&device, token) }
            .map_err(|e| failed("Failed to attach device", e))?;

        let mut attributes: Option<IMFAttributes> = None;
        // SAFETY: 출력 포인터는 지역 변수다.
        unsafe { MFCreateAttributes(&mut attributes, 3) }
            .map_err(|e| failed("Failed to create attributes", e))?;
        let attributes =
            attributes.ok_or_else(|| VideoError::Failed("No attribute store".into()))?;
        // SAFETY: 살아 있는 속성 저장소에 GUID 키와 COM 객체·정수 값을 쓴다.
        unsafe {
            attributes
                .SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)
                .map_err(|e| failed("Failed to set DXGI manager", e))?;
            attributes
                .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)
                .map_err(|e| failed("Failed to set callback", e))?;
            attributes
                .SetUINT32(
                    &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                    DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
                )
                .map_err(|e| failed("Failed to set output format", e))?;
        }
        // SAFETY: 등록된 클래스 팩터리를 만든다.
        let factory: IMFMediaEngineClassFactory = unsafe {
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
        }
        .map_err(|e| failed("Media Engine is unavailable", e))?;
        // SAFETY: 위에서 채운 속성으로 엔진을 만든다(플래그 없음).
        let engine = unsafe { factory.CreateInstance(0, &attributes) }
            .map_err(|e| failed("Failed to create Media Engine", e))?;
        let engine_ex = engine.cast::<IMFMediaEngineEx>().ok();

        let probe = araview_core::video::probe(path).ok();
        // SAFETY: 살아 있는 엔진에 설정과 원본 경로를 넘긴다.
        unsafe {
            let _ = engine.SetVolume(options.volume.clamp(0.0, 1.0));
            let _ = engine.SetMuted(options.muted);
            let _ = engine.SetLoop(options.looping);
            // 이어볼 위치가 있으면 처음부터 소리가 나지 않게 자동 재생을 미루고,
            // 메타데이터를 읽은 뒤 위치를 옮기고 나서 재생한다(`run`).
            let _ = engine.SetAutoPlay(options.autoplay && options.start_at.is_none());
            let wide = HSTRING::from(path.as_os_str());
            engine
                .SetSource(&BSTR::from_wide(&wide))
                .map_err(|e| failed("Failed to open video", e))?;
        }
        Ok(Self {
            engine,
            engine_ex,
            device,
            context,
            targets: None,
            last_pts: None,
            next_order: 0,
            last_delivered: None,
            hint: (0, 0),
            rotation: probe.map_or(0, |p| p.rotation),
            probe_size: probe.map_or((0, 0), |p| (p.width, p.height)),
            frame_rate: probe.map_or(0.0, |p| p.frame_rate),
            _manager: manager,
        })
    }

    /// Media Engine이 알려 주는 영상 표시 크기(화소 비율 반영, 회전 전).
    fn native_display_size(&self) -> Option<(u32, u32)> {
        let (mut width, mut height) = (0u32, 0u32);
        // SAFETY: 출력 포인터는 지역 변수다.
        unsafe {
            self.engine
                .GetNativeVideoSize(Some(&mut width), Some(&mut height))
        }
        .ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        let (mut ax, mut ay) = (0u32, 0u32);
        // SAFETY: 출력 포인터는 지역 변수다.
        let aspect = unsafe {
            self.engine
                .GetVideoAspectRatio(Some(&mut ax), Some(&mut ay))
        };
        if aspect.is_ok() && ax > 0 && ay > 0 {
            let wanted = (f64::from(height) * f64::from(ax) / f64::from(ay)).round() as u32;
            // 화면비가 프레임 크기와 다를 때만(아나모픽) 가로를 맞춘다.
            if wanted.abs_diff(width) > 2 {
                width = wanted.max(1);
            }
        }
        Some((width, height))
    }

    /// CPU에서 더 돌려야 하는 회전. Media Engine 출력이 이미 돌아 있으면 0이다.
    fn pending_rotation(&self, native: (u32, u32)) -> u32 {
        match self.rotation {
            90 | 270 => {
                let (pw, ph) = self.probe_size;
                // 탐색 결과(회전 반영)와 엔진 출력의 가로세로가 같으면 이미 돌아 있다.
                let engine_portrait = native.1 > native.0;
                let probe_portrait = ph > pw;
                if pw > 0 && engine_portrait == probe_portrait {
                    0
                } else {
                    self.rotation
                }
            }
            rotation => rotation,
        }
    }

    fn ensure_targets(&mut self, width: u32, height: u32) -> Result<(), VideoError> {
        if self
            .targets
            .as_ref()
            .is_some_and(|t| t.width == width && t.height == height)
        {
            return Ok(());
        }
        // 크기가 바뀌면 아직 꺼내지 않은 프레임도 버린다. 새 크기로 다시 옮긴다.
        self.targets = None;
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut render = None;
        // SAFETY: 설명자는 지역 변수이고 출력 포인터도 지역 변수다.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut render)) }
            .map_err(|e| failed("Failed to create frame texture", e))?;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut slots = Vec::with_capacity(READBACK_SLOTS);
        for _ in 0..READBACK_SLOTS {
            let mut staging = None;
            // SAFETY: 위와 같다.
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) }
                .map_err(|e| failed("Failed to create readback texture", e))?;
            slots.push(Slot {
                texture: staging.ok_or_else(|| VideoError::Failed("No readback texture".into()))?,
                pending: None,
            });
        }
        self.targets = Some(Targets {
            width,
            height,
            render: render.ok_or_else(|| VideoError::Failed("No frame texture".into()))?,
            slots,
        });
        Ok(())
    }

    /// 새 프레임이 있으면 렌더 대상으로 옮기고 빈 읽기 텍스처에 복사를 넣는다.
    /// GPU를 기다리지 않는다. 빈 텍스처가 없으면 가장 오래된 프레임을 버린다.
    /// 버린 프레임 수를 돌려준다.
    fn queue_frame(&mut self) -> Result<u64, VideoError> {
        // SAFETY: 살아 있는 엔진에 묻는다. 새 프레임이 없어도 성공(S_FALSE)일 수 있어
        // 시각으로 구분한다.
        let Ok(pts) = (unsafe { self.engine.OnVideoStreamTick() }) else {
            return Ok(0);
        };
        if self.last_pts == Some(pts) {
            return Ok(0);
        }
        let Some(native) = self.native_display_size() else {
            return Ok(0);
        };
        let rotation = self.pending_rotation(native);
        let (width, height) = output_size(native, self.hint, rotation);
        self.ensure_targets(width, height)?;
        let order = self.next_order;
        let Some(targets) = &mut self.targets else {
            return Ok(0);
        };
        let rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        let border = MFARGB {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbAlpha: 255,
        };
        // SAFETY: 렌더 대상 텍스처와 사각형·테두리 값은 호출 동안 살아 있다.
        if unsafe {
            self.engine
                .TransferVideoFrame(&targets.render, None, &rect, Some(&border))
        }
        .is_err()
        {
            // 탐색 직후처럼 아직 옮길 프레임이 없을 수 있다. 다음 틱에 다시 본다.
            return Ok(0);
        }
        self.last_pts = Some(pts);
        self.next_order += 1;
        let free = targets.slots.iter().position(|slot| slot.pending.is_none());
        let (index, dropped) = match free {
            Some(index) => (index, 0),
            None => {
                let oldest = targets
                    .slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, slot)| slot.pending.map_or(u64::MAX, |p| p.order))
                    .map_or(0, |(index, _)| index);
                (oldest, 1)
            }
        };
        let slot = &mut targets.slots[index];
        // SAFETY: 같은 크기의 두 텍스처 사이에서 복사를 넣고, 바로 GPU에 보낸다.
        // 결과는 `collect_frame`이 기다림 없이 매핑해 꺼낸다.
        unsafe {
            self.context.CopyResource(&slot.texture, &targets.render);
            self.context.Flush();
        }
        slot.pending = Some(Pending {
            order,
            rotation,
            queued_at: Instant::now(),
        });
        Ok(dropped)
    }

    /// GPU 복사가 끝난 프레임 가운데 가장 새것을 기다림 없이 꺼낸다. 그보다
    /// 먼저 넣은 프레임은 이미 늦었으므로 버린다. 아직 끝나지 않은 프레임은
    /// 다음 틱에 다시 본다. 버린 프레임 수와 꺼낸 프레임, 복사 시간을 돌려준다.
    fn collect_frame(&mut self) -> Result<Collected, VideoError> {
        let mut collected = Collected::default();
        let Some(targets) = &mut self.targets else {
            return Ok(collected);
        };
        let (width, height) = (targets.width, targets.height);
        let mut order: Vec<usize> = (0..targets.slots.len())
            .filter(|&i| targets.slots[i].pending.is_some())
            .collect();
        // 새것부터 본다.
        order.sort_by_key(|&i| {
            std::cmp::Reverse(targets.slots[i].pending.map_or(0, |pending| pending.order))
        });
        let mut found: Option<(usize, Pending)> = None;
        for index in order {
            let slot = &mut targets.slots[index];
            let Some(pending) = slot.pending else {
                continue;
            };
            if let Some((_, newest)) = found {
                // 더 새 프레임을 꺼냈으니 이 프레임은 늦었다.
                if pending.order < newest.order {
                    slot.pending = None;
                    collected.dropped += 1;
                }
                continue;
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: 살아 있는 읽기 텍스처를 기다림 없이 매핑한다. 성공했을 때만
            // 매핑한 범위(행 간격 × 높이) 안에서 읽고 바로 푼다.
            let result = unsafe {
                self.context.Map(
                    &slot.texture,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&mut mapped),
                )
            };
            match result {
                Ok(()) => {}
                Err(error) if error.code() == WAS_STILL_DRAWING => continue,
                Err(error) => {
                    slot.pending = None;
                    return Err(failed("Failed to read frame", error));
                }
            }
            let started = Instant::now();
            let pitch = mapped.RowPitch as usize;
            let len = pitch * (height as usize).saturating_sub(1) + width as usize * 4;
            // SAFETY: 매핑이 성공했으므로 pData부터 행 간격 × (높이 − 1) + 한 행이
            // 읽을 수 있는 범위다. Unmap 전까지만 쓴다.
            let bgra = unsafe {
                let src = std::slice::from_raw_parts(mapped.pData as *const u8, len);
                let out = copy_rows(src, pitch, width as usize, height as usize);
                self.context.Unmap(&slot.texture, 0);
                out
            };
            collected.copy = started.elapsed();
            collected.latency = pending.queued_at.elapsed();
            slot.pending = None;
            found = Some((index, pending));
            collected.frame = Some(rotate_frame(
                VideoFrame {
                    width,
                    height,
                    bgra,
                },
                pending.rotation,
            ));
        }
        // 꺼낸 프레임보다 먼저 넣었는데 아직 GPU가 끝내지 않은 프레임도 늦었다.
        if let Some((_, newest)) = found {
            for slot in &mut targets.slots {
                if slot
                    .pending
                    .is_some_and(|pending| pending.order < newest.order)
                {
                    slot.pending = None;
                    collected.dropped += 1;
                }
            }
            self.last_delivered = Some((newest.order, Instant::now()));
        }
        Ok(collected)
    }

    fn read_state(&self, state: &mut PlaybackState) {
        // SAFETY: 살아 있는 엔진에서 값만 읽는다.
        unsafe {
            let ready = self.engine.GetReadyState() >= 1;
            state.ready = state.ready || ready;
            state.paused = self.engine.IsPaused().as_bool();
            state.ended = self.engine.IsEnded().as_bool();
            state.seeking = self.engine.IsSeeking().as_bool();
            state.position = finite(self.engine.GetCurrentTime());
            state.duration = finite(self.engine.GetDuration());
            state.volume = finite(self.engine.GetVolume());
            state.muted = self.engine.GetMuted().as_bool();
            state.rate = finite(self.engine.GetPlaybackRate()).max(0.0);
            state.looping = self.engine.GetLoop().as_bool();
            if ready {
                state.has_audio = self.engine.HasAudio().as_bool();
                state.has_video = self.engine.HasVideo().as_bool();
            }
        }
        state.frame_rate = self.frame_rate;
    }

    fn audio_tracks(&self) -> Vec<AudioTrack> {
        let Some(engine) = &self.engine_ex else {
            return Vec::new();
        };
        // SAFETY: 살아 있는 엔진에서 스트림 수와 속성을 읽는다. 읽은 PROPVARIANT는
        // 모두 `PropVariantClear`로 푼다.
        unsafe {
            let Ok(count) = engine.GetNumberOfStreams() else {
                return Vec::new();
            };
            let mut tracks = Vec::new();
            for stream in 0..count {
                let Ok(mut major) = engine.GetStreamAttribute(stream, &MF_MT_MAJOR_TYPE) else {
                    continue;
                };
                let inner = &major.Anonymous.Anonymous;
                let is_audio = inner.vt == VT_CLSID
                    && !inner.Anonymous.puuid.is_null()
                    && *inner.Anonymous.puuid == MFMediaType_Audio;
                let _ = PropVariantClear(&mut major);
                if !is_audio {
                    continue;
                }
                let label = [MF_SD_STREAM_NAME, MF_SD_LANGUAGE]
                    .iter()
                    .find_map(|key| {
                        let mut value = engine.GetStreamAttribute(stream, key).ok()?;
                        let text = read_wide(&value);
                        let _ = PropVariantClear(&mut value);
                        text.filter(|text| !text.is_empty())
                    })
                    .unwrap_or_default();
                let selected = engine
                    .GetStreamSelection(stream)
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
                tracks.push(AudioTrack {
                    stream,
                    label,
                    selected,
                });
            }
            tracks
        }
    }

    fn select_audio(&self, stream: u32, tracks: &[AudioTrack]) {
        let Some(engine) = &self.engine_ex else {
            return;
        };
        // SAFETY: 살아 있는 엔진의 스트림 선택을 바꾼다. 번호는 `audio_tracks`가 읽은 값이다.
        unsafe {
            for track in tracks {
                let _ = engine.SetStreamSelection(track.stream, track.stream == stream);
            }
            let _ = engine.ApplyStreamSelections();
        }
    }

    fn seek(&self, position: f64, exact: bool) {
        let position = position.max(0.0);
        // SAFETY: 살아 있는 엔진에 위치를 넘긴다.
        unsafe {
            match &self.engine_ex {
                Some(engine) => {
                    let mode = if exact {
                        MF_MEDIA_ENGINE_SEEK_MODE_NORMAL
                    } else {
                        MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE
                    };
                    let _ = engine.SetCurrentTimeEx(position, mode);
                }
                None => {
                    let _ = self.engine.SetCurrentTime(position);
                }
            }
        }
    }

    fn step(&self, forward: bool) {
        // SAFETY: 살아 있는 엔진을 정지하고 한 프레임 옮긴다.
        unsafe {
            let _ = self.engine.Pause();
            if forward
                && let Some(engine) = &self.engine_ex
                && engine.FrameStep(true).is_ok()
            {
                return;
            }
            let frame = if self.frame_rate > 0.0 {
                1.0 / self.frame_rate
            } else {
                1.0 / 30.0
            };
            let now = self.engine.GetCurrentTime();
            let target = if forward { now + frame } else { now - frame };
            self.seek(target, true);
        }
    }

    fn error(&self) -> VideoError {
        // SAFETY: 살아 있는 엔진에서 오류 객체를 읽는다.
        unsafe {
            match self.engine.GetError() {
                Ok(error) => {
                    let code = error.GetErrorCode();
                    let extended = error
                        .GetExtendedErrorCode()
                        .err()
                        .map(|e| format!(" ({e})"))
                        .unwrap_or_default();
                    // MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED(4)는 코덱·형식 문제다.
                    if code == 4 {
                        VideoError::Unsupported(format!("Unsupported video format{extended}"))
                    } else {
                        VideoError::Failed(format!("Playback failed: code {code}{extended}"))
                    }
                }
                Err(error) => VideoError::Failed(format!("Playback failed: {error}")),
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: 엔진을 닫아 작업 스레드와 소리 출력을 멈춘다. 이후 다른 호출은 없다.
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}

fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// VT_LPWSTR 문자열 값을 읽는다.
///
/// # Safety
/// `value`는 Media Foundation이 채운 PROPVARIANT여야 한다.
unsafe fn read_wide(value: &PROPVARIANT) -> Option<String> {
    // SAFETY: 호출자가 보장한다. VT_LPWSTR일 때만 문자열 포인터를 읽는다.
    unsafe {
        let inner = &value.Anonymous.Anonymous;
        if inner.vt != VT_LPWSTR || inner.Anonymous.pwszVal.is_null() {
            return None;
        }
        inner.Anonymous.pwszVal.to_string().ok()
    }
}

/// 출력할 프레임 크기. 영상 크기(회전 전)를 화면 크기 상한(회전 후 기준)과
/// `MAX_OUTPUT_SIDE` 안에 맞추고 짝수로 맞춘다. 키우지는 않는다.
pub fn output_size(native: (u32, u32), hint: (u32, u32), rotation: u32) -> (u32, u32) {
    let (width, height) = (native.0.max(2), native.1.max(2));
    // 화면 기준 상한을 회전 전 좌표로 돌린다.
    let (hint_w, hint_h) = if rotation % 180 == 90 {
        (hint.1, hint.0)
    } else {
        hint
    };
    let mut scale: f64 = 1.0;
    if hint_w > 0 && hint_h > 0 {
        scale = scale
            .min((f64::from(hint_w) / f64::from(width)).max(f64::from(hint_h) / f64::from(height)));
    }
    scale = scale
        .min(f64::from(MAX_OUTPUT_SIDE) / f64::from(width))
        .min(f64::from(MAX_OUTPUT_SIDE) / f64::from(height));
    let even = |value: f64| ((value.round() as u32).max(2) + 1) & !1;
    if scale >= 1.0 {
        (width & !1, height & !1)
    } else {
        (
            even(f64::from(width) * scale),
            even(f64::from(height) * scale),
        )
    }
}

/// 시계 방향으로 `rotation`도 돌린 프레임.
pub fn rotate_frame(frame: VideoFrame, rotation: u32) -> VideoFrame {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if !matches!(rotation % 360, 90 | 180 | 270) || frame.bgra.len() != w * h * 4 {
        return frame;
    }
    let src = frame.bgra.as_chunks::<4>().0;
    let mut out = vec![[0u8; 4]; w * h];
    let (out_w, out_h) = match rotation % 360 {
        90 => {
            for y in 0..h {
                for x in 0..w {
                    // (x, y) → (h-1-y, x)
                    out[x * h + (h - 1 - y)] = src[y * w + x];
                }
            }
            (h, w)
        }
        180 => {
            for (i, pixel) in src.iter().enumerate() {
                out[w * h - 1 - i] = *pixel;
            }
            (w, h)
        }
        _ => {
            for y in 0..h {
                for x in 0..w {
                    // (x, y) → (y, w-1-x)
                    out[(w - 1 - x) * h + y] = src[y * w + x];
                }
            }
            (h, w)
        }
    };
    VideoFrame {
        width: out_w as u32,
        height: out_h as u32,
        bgra: out.into_flattened(),
    }
}

fn run(
    path: PathBuf,
    options: VideoOptions,
    shared: Arc<Shared>,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
) {
    let _apartment = Apartment::enter();
    let notify: IMFMediaEngineNotify = Notify {
        sender: Mutex::new(sender),
    }
    .into();
    let mut player = match Player::create(&path, &options, notify) {
        Ok(player) => player,
        Err(error) => {
            log::warn!("[video] open failed: {error:?}");
            shared.state.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error);
            shared.notify();
            // 닫힐 때까지 명령만 받아 버린다.
            while let Ok(message) = receiver.recv() {
                if matches!(message, Message::Command(Command::Shutdown)) {
                    break;
                }
            }
            return;
        }
    };
    let mut last_woken_position = -1.0;
    let mut tracks: Vec<AudioTrack> = Vec::new();
    let mut pending_start = options
        .start_at
        .map(|position| (position, options.autoplay));
    let mut last_state_check = Instant::now();
    loop {
        let paused = shared
            .state
            .lock()
            .map(|state| !state.playing())
            .unwrap_or(true);
        let timeout = if paused { IDLE_TICK } else { TICK };
        let mut messages = Vec::new();
        match receiver.recv_timeout(timeout) {
            Ok(message) => messages.push(message),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        messages.extend(receiver.try_iter());
        let mut changed = false;
        let mut shutdown = false;
        for message in messages {
            match message {
                Message::Command(command) => {
                    changed = true;
                    // SAFETY: 살아 있는 엔진에 값을 넘긴다.
                    unsafe {
                        match command {
                            Command::Play => {
                                let _ = player.engine.Play();
                            }
                            Command::Pause => {
                                let _ = player.engine.Pause();
                            }
                            Command::Seek { position, exact } => player.seek(position, exact),
                            Command::Volume(volume) => {
                                let _ = player.engine.SetVolume(volume.clamp(0.0, 1.0));
                            }
                            Command::Muted(muted) => {
                                let _ = player.engine.SetMuted(muted);
                            }
                            Command::Rate(rate) => {
                                let rate = rate.clamp(0.1, 8.0);
                                let supported = player.engine_ex.as_ref().is_none_or(|engine| {
                                    engine.IsPlaybackRateSupported(rate).as_bool()
                                });
                                if supported {
                                    let _ = player.engine.SetDefaultPlaybackRate(rate);
                                    let _ = player.engine.SetPlaybackRate(rate);
                                }
                            }
                            Command::Looping(looping) => {
                                let _ = player.engine.SetLoop(looping);
                            }
                            Command::Step(forward) => player.step(forward),
                            Command::AudioTrack(stream) => {
                                player.select_audio(stream, &tracks);
                                tracks = player.audio_tracks();
                            }
                            Command::OutputHint(width, height) => {
                                if player.hint != (width, height) {
                                    player.hint = (width, height);
                                    // 크기가 바뀌었으니 정지 중이어도 같은 프레임을 다시 옮긴다.
                                    player.last_pts = None;
                                }
                            }
                            Command::Shutdown => shutdown = true,
                        }
                    }
                }
                Message::Event(event) => {
                    changed = true;
                    if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
                        let error = player.error();
                        log::warn!("[video] playback error: {error:?}");
                        shared.state.lock().unwrap_or_else(|e| e.into_inner()).error = Some(error);
                    }
                    // 메타데이터·트랙이 바뀌면 소리 트랙 목록을 다시 읽는다.
                    if matches!(event, 10 | 1010 | 1000) {
                        tracks = player.audio_tracks();
                    }
                    if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32
                        && let Some((position, autoplay)) = pending_start.take()
                    {
                        // SAFETY: 살아 있는 엔진의 길이를 읽고 재생을 시작한다.
                        let duration = unsafe { player.engine.GetDuration() };
                        if position.is_finite() && (!duration.is_finite() || position < duration) {
                            player.seek(position, true);
                        }
                        if autoplay {
                            // SAFETY: 위와 같다.
                            let _ = unsafe { player.engine.Play() };
                        }
                    }
                }
            }
        }
        if shutdown {
            break;
        }
        // 앞 틱에 넣은 복사를 먼저 꺼내고, 새 프레임의 복사를 넣는다. 넣은 복사는
        // 다음 틱에 꺼낸다(4~16ms 늦지만 GPU를 기다리며 프레임을 놓치지 않는다).
        let previous = player.last_delivered.map(|(_, at)| at);
        let mut dropped = 0;
        let collected = match player.collect_frame() {
            Ok(collected) => collected,
            Err(error) => {
                log::warn!("[video] frame failed: {error:?}");
                Collected::default()
            }
        };
        dropped += collected.dropped;
        match player.queue_frame() {
            Ok(count) => dropped += count,
            Err(error) => log::warn!("[video] frame failed: {error:?}"),
        }
        let got_frame = collected.frame.is_some();
        if let Some(frame) = collected.frame {
            let replaced = shared
                .frame
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(frame)
                .is_some();
            dropped += u64::from(replaced);
        }
        if got_frame || dropped > 0 {
            let mut stats = shared.stats.lock().unwrap_or_else(|e| e.into_inner());
            stats.dropped += dropped;
            if got_frame {
                let interval = previous.map(|at| at.elapsed());
                stats.record(interval, collected.copy, collected.latency);
            }
        }
        let check_state =
            changed || got_frame || last_state_check.elapsed() >= Duration::from_millis(100);
        if check_state {
            last_state_check = Instant::now();
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            let before = state.clone();
            player.read_state(&mut state);
            state.audio_tracks = tracks.clone();
            let moved = (state.position - last_woken_position).abs() >= POSITION_WAKE;
            let differs = PlaybackState {
                position: 0.0,
                ..state.clone()
            } != PlaybackState {
                position: 0.0,
                ..before
            };
            drop(state);
            if got_frame || differs || moved {
                if moved {
                    last_woken_position = shared
                        .state
                        .lock()
                        .map(|state| state.position)
                        .unwrap_or(last_woken_position);
                }
                shared.notify();
            }
        }
    }
    drop(player);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_size_never_upscales_and_stays_even() {
        assert_eq!(output_size((1920, 1080), (0, 0), 0), (1920, 1080));
        assert_eq!(output_size((1920, 1080), (3840, 2160), 0), (1920, 1080));
        // 화면이 작으면 맞춰 줄이되 화면을 덮는 쪽(큰 배율)을 고른다.
        assert_eq!(output_size((1920, 1080), (960, 540), 0), (960, 540));
        assert_eq!(output_size((1920, 1080), (960, 1000), 0), (1778, 1000));
        // 홀수 크기는 짝수로 내린다.
        assert_eq!(output_size((1281, 721), (0, 0), 0), (1280, 720));
        // 8K는 4096 상한으로 줄인다.
        assert_eq!(output_size((7680, 4320), (0, 0), 0), (4096, 2304));
    }

    #[test]
    fn output_size_reads_the_hint_after_rotation() {
        // 세로로 보일 1920x1080 영상: 화면 상한 540x960은 회전 전 960x540이다.
        assert_eq!(output_size((1920, 1080), (540, 960), 90), (960, 540));
    }

    #[test]
    fn frames_rotate_clockwise() {
        // 2x1: 왼쪽 A, 오른쪽 B.
        let frame = VideoFrame {
            width: 2,
            height: 1,
            bgra: vec![1, 1, 1, 1, 2, 2, 2, 2],
        };
        let turned = rotate_frame(frame, 90);
        assert_eq!((turned.width, turned.height), (1, 2));
        assert_eq!(turned.bgra, vec![1, 1, 1, 1, 2, 2, 2, 2]);
        let back = rotate_frame(turned, 270);
        assert_eq!((back.width, back.height), (2, 1));
        assert_eq!(back.bgra, vec![1, 1, 1, 1, 2, 2, 2, 2]);
        let flipped = rotate_frame(back, 180);
        assert_eq!(flipped.bgra, vec![2, 2, 2, 2, 1, 1, 1, 1]);
    }

    #[test]
    fn rows_drop_the_pitch_padding_and_fill_alpha() {
        // 2x2, 행 간격 12바이트(4바이트 덧붙임).
        let src = [
            1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, //
            7, 8, 9, 0, 10, 11, 12, 0,
        ];
        assert_eq!(
            copy_rows(&src, 12, 2, 2),
            vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
        // 행 간격이 한 행보다 짧으면 읽지 않는다.
        assert_eq!(copy_rows(&src, 4, 2, 2), vec![0; 16]);
    }

    #[test]
    fn frame_stats_average_intervals_and_copies() {
        let mut stats = EngineFrameStats::default();
        stats.record(None, Duration::from_millis(2), Duration::from_millis(6));
        stats.record(
            Some(Duration::from_millis(40)),
            Duration::from_millis(4),
            Duration::from_millis(10),
        );
        stats.record(
            Some(Duration::from_millis(20)),
            Duration::from_millis(3),
            Duration::from_millis(8),
        );
        assert_eq!(stats.delivered, 3);
        assert_eq!(stats.intervals, 2);
        assert!((stats.interval_avg_ms() - 30.0).abs() < 1e-6);
        assert!((stats.interval_max_ms - 40.0).abs() < 1e-6);
        assert!((stats.copy_avg_ms() - 3.0).abs() < 1e-6);
        assert!((stats.latency_max_ms - 10.0).abs() < 1e-6);
        assert_eq!(EngineFrameStats::default().interval_avg_ms(), 0.0);
    }

    #[test]
    fn playing_needs_a_ready_unpaused_clean_state() {
        let mut state = PlaybackState {
            ready: true,
            ..PlaybackState::default()
        };
        assert!(state.playing());
        state.paused = true;
        assert!(!state.playing());
        state.paused = false;
        state.error = Some(VideoError::Failed("x".into()));
        assert!(!state.playing());
    }
}
