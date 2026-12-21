//! GPUI가 제공하지 않는 Windows 연동: 창 핸들, 항상 위, 단일 인스턴스, 제어 파이프.

#[cfg(debug_assertions)]
use std::sync::mpsc::Receiver;
use std::sync::mpsc::{Sender, channel};

#[cfg(debug_assertions)]
use super::Control;
use super::{Instance, MAX_MESSAGE};

mod ocr;
pub use ocr::SystemOcr;
mod video;
pub use video::{AudioTrack, PlaybackState, VideoEngine, VideoError, VideoFrame, VideoOptions};

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

type Handle = isize;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowPos(
        hwnd: Handle,
        insert_after: Handle,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attributes: *const core::ffi::c_void, owner: i32, name: *const u16) -> Handle;
    fn GetLastError() -> u32;
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_buffer: u32,
        in_buffer: u32,
        timeout: u32,
        attributes: *const core::ffi::c_void,
    ) -> Handle;
    fn ConnectNamedPipe(pipe: Handle, overlapped: *mut core::ffi::c_void) -> i32;
    fn DisconnectNamedPipe(pipe: Handle) -> i32;
    fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn ReadFile(
        file: Handle,
        buffer: *mut u8,
        length: u32,
        read: *mut u32,
        overlapped: *mut core::ffi::c_void,
    ) -> i32;
}

const HWND_TOPMOST: Handle = -1;
const HWND_NOTOPMOST: Handle = -2;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOACTIVATE: u32 = 0x0010;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_PIPE_CONNECTED: u32 = 535;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;
/// 클라이언트가 서버의 `ConnectNamedPipe` 전에 이미 쓰고 닫았다. 버퍼의 내용은 읽을 수 있다.
const ERROR_NO_DATA: u32 = 232;
/// 두 번째 실행이 기존 인스턴스에 닿으려고 기다리는 최대 시간. 첫 인스턴스가 막 시작해
/// 아직 파이프를 만들지 않았거나, 탐색기에서 여러 파일을 한꺼번에 열어 인스턴스가 모두
/// 바쁠 때 새 창을 띄우지 않고 기다린다.
const FORWARD_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
/// 개발 전용 제어 파이프에서만 쓴다.
#[cfg(debug_assertions)]
const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const INVALID_HANDLE: Handle = -1;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 파이프 인스턴스를 하나 만든다. `first`면 같은 이름의 파이프를 다른 프로세스가 먼저
/// 만들었을 때 실패해 선점을 막는다(`FILE_FLAG_FIRST_PIPE_INSTANCE`). 그 뒤 인스턴스는
/// 같은 프로세스가 추가로 만드는 것이라 이 플래그를 쓰지 않는다.
/// `PIPE_REJECT_REMOTE_CLIENTS`는 파이프 모드 플래그다. 지원하지 않는 Windows가
/// `ERROR_INVALID_PARAMETER`로 거부하면 원격 차단 없이 다시 만든다.
fn create_pipe(
    name: &[u16],
    open_mode: u32,
    out_buffer: u32,
    in_buffer: u32,
    first: bool,
) -> Handle {
    let open_mode = if first {
        open_mode | FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        open_mode
    };
    let create = |pipe_mode: u32| {
        // SAFETY: NUL로 끝나는 이름과 상수 인자만 넘긴다.
        unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                out_buffer,
                in_buffer,
                0,
                core::ptr::null(),
            )
        }
    };
    let pipe = create(PIPE_REJECT_REMOTE_CLIENTS);
    if pipe != INVALID_HANDLE
        || unsafe {
            // SAFETY: 직전 CreateNamedPipeW 실패 이유를 읽는 부작용 없는 호출이다.
            GetLastError()
        } != ERROR_INVALID_PARAMETER
    {
        return pipe;
    }
    create(0)
}

/// 창의 HWND 값. 얻지 못하면 0이다.
/// HDR 출력을 켜면 GPUI가 DirectComposition 대신 hwnd 스왑체인을 쓰게 한다.
/// DWM이 composition 스왑체인의 FP16 scRGB 버퍼를 표시하지 못해서다(`docs/hdr-display.md` M2).
/// GPUI 플랫폼을 만들기 전에 불러야 한다.
pub fn prepare_hdr_output(enabled: bool) {
    gpui_renderer_d3d11::set_hdr_output(enabled);
}

/// HDR 출력 모드인지. 켜져 있을 때만 확장 범위 픽셀을 만든다.
pub fn hdr_output_enabled() -> bool {
    gpui_renderer_d3d11::hdr_output()
}

/// `RenderImage`(`image_id`)를 HDR 출력에서 RGBA f16 픽셀(sRGB 인코딩, 1.0 = SDR 흰색)로 그린다.
pub fn register_hdr_image(image_id: usize, width: u32, height: u32, rgba_f16: &[u16]) {
    gpui_renderer_d3d11::register_hdr_image(image_id, width, height, rgba_f16);
}

pub fn unregister_hdr_image(image_id: usize) {
    gpui_renderer_d3d11::unregister_hdr_image(image_id);
}

pub fn hwnd(window: &Window) -> isize {
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

/// 진단 정보에 실을 운영체제 표시 이름(예: `Windows 11 (build 22631)`).
///
/// `GetVersionEx`는 매니페스트에 따라 8.1로 고정되므로 커널이 알려 주는 값을 읽는다.
pub fn os_version() -> Option<String> {
    // RtlGetVersion이 기대하는 RTL_OSVERSIONINFOW 배치. 뒤쪽 필드는 읽지 않지만
    // 구조체 크기 안에 있어야 하므로 자리만 잡아 둔다.
    #[allow(dead_code)]
    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        csd_version: [u16; 128],
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
    }
    let mut info = OsVersionInfo {
        size: size_of::<OsVersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform_id: 0,
        csd_version: [0; 128],
    };
    // SAFETY: 구조체 크기를 채운 유효한 버퍼를 넘기며, 커널은 그 크기 안에서만 쓴다.
    let status = unsafe { RtlGetVersion(&raw mut info) };
    (status == 0).then(|| crate::diag::describe_windows_version(info.major, info.minor, info.build))
}

/// 이미지를 움직일 여유가 없을 때 왼쪽 드래그로 창을 옮긴다.
///
/// OS 이동 루프는 이 함수를 부른 마우스 처리가 끝난 뒤에 돌아야 한다.
/// `SendMessage`로 지금 들어가면 루프가 앱 상태를 빌린 채로 돌고, 그 안의
/// 그리기는 그 대여와 겹쳐 실패한다. 애니메이션은 드래그가 끝날 때까지
/// 멈춘 채로 보인다. 그래서 메시지를 포스트만 한다.
/// 더블클릭은 호출 전에 걸러야 한다.
pub fn start_window_drag(window: &Window) {
    const WM_SYSCOMMAND: u32 = 0x0112;
    /// `SC_MOVE | HTCAPTION`. 마우스가 눌려 있는 동안 OS가 창을 따라 옮긴다.
    const SC_MOVE_CAPTION: usize = 0xf012;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ReleaseCapture() -> i32;
        fn PostMessageW(hwnd: Handle, msg: u32, wparam: usize, lparam: isize) -> i32;
    }
    let hwnd = hwnd(window);
    if hwnd == 0 {
        return;
    }
    // SAFETY: 살아 있는 창의 HWND에 창 이동 명령만 포스트한다.
    unsafe {
        ReleaseCapture();
        PostMessageW(hwnd, WM_SYSCOMMAND, SC_MOVE_CAPTION, 0);
    }
}

/// 마우스 왼쪽 버튼이 실제로 눌려 있는지 물리 상태로 본다.
///
/// 다이얼로그가 열려 있으면 배경이 Windows에게 캡션(`HTCAPTION`)이라, 배경을 누르면
/// OS가 창 이동 루프를 돌리고 그 뗌(`WM_LBUTTONUP`)을 가져간다. 그래서 gpui는 그 뗌을
/// 보지 못한다. 배경 누름이 언제 끝났는지 확인할 때 이 물리 상태를 쓴다.
pub fn left_button_down() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    const VK_LBUTTON: i32 = 0x01;
    // SAFETY: 키보드·마우스의 물리 상태만 읽는다.
    unsafe { GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000 != 0 }
}

/// 창 테두리의 화면 좌표. 얻지 못하면 None이다.
///
/// 다이얼로그 배경은 캡션 판정이라 배경을 잡아 끌면 OS 이동 루프가 창을 옮긴다.
/// 누를 때와 견주면 그 누름이 창 이동 드래그였는지 알 수 있다.
pub fn window_origin(window: &Window) -> Option<(i32, i32)> {
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowRect(hwnd: Handle, rect: *mut Rect) -> i32;
    }
    let hwnd = hwnd(window);
    if hwnd == 0 {
        return None;
    }
    let mut rect = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: 살아 있는 창의 HWND와 그 크기만큼의 버퍼를 넘긴다.
    let ok = unsafe { GetWindowRect(hwnd, &raw mut rect) } != 0;
    ok.then_some((rect.left, rect.top))
}

/// 항상 위 기능을 이 OS에서 쓸 수 있는지.
pub const ALWAYS_ON_TOP_SUPPORTED: bool = true;

/// 글자 인식(OCR)을 이 OS에서 쓸 수 있는지.
pub const OCR_SUPPORTED: bool = true;

/// 창을 항상 위에 두거나 해제한다. 성공 여부를 돌려준다.
pub fn set_always_on_top(window: &Window, on_top: bool) -> bool {
    let hwnd = hwnd(window);
    if hwnd == 0 {
        return false;
    }
    let after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: 살아 있는 창의 HWND와 상수 플래그만 넘긴다. 위치와 크기는 플래그로 무시된다.
    unsafe {
        SetWindowPos(
            hwnd,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) != 0
    }
}

/// Windows 대비 테마(고대비)가 켜져 있는지.
pub fn high_contrast() -> bool {
    #[repr(C)]
    struct HighContrast {
        size: u32,
        flags: u32,
        default_scheme: *mut u16,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            data: *mut core::ffi::c_void,
            update: u32,
        ) -> i32;
    }
    const SPI_GETHIGHCONTRAST: u32 = 0x0042;
    const HCF_HIGHCONTRASTON: u32 = 0x0001;
    let mut info = HighContrast {
        size: size_of::<HighContrast>() as u32,
        flags: 0,
        default_scheme: core::ptr::null_mut(),
    };
    // SAFETY: 구조체 크기를 채운 유효한 버퍼를 넘기며, 함수는 그 크기 안에서만 쓴다.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, info.size, (&raw mut info).cast(), 0) != 0
    };
    ok && info.flags & HCF_HIGHCONTRASTON != 0
}

/// Windows "애니메이션 효과"가 꺼져 있는지(모션 최소화).
pub fn reduced_motion() -> bool {
    // 테스트는 실행하는 PC의 설정과 무관하게 재생 경로를 확인한다.
    if cfg!(test) {
        return false;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            data: *mut core::ffi::c_void,
            update: u32,
        ) -> i32;
    }
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut enabled: i32 = 1;
    // SAFETY: 이 조회는 BOOL 하나만 쓰며, 그 크기의 유효한 버퍼를 넘긴다.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0) != 0
    };
    ok && enabled == 0
}

/// 제어 파이프를 열고 앱과 주고받을 채널을 돌려준다.
#[cfg(debug_assertions)]
pub fn control_channel(identifier: &str) -> Control {
    let (requests_tx, requests) = channel();
    let (replies, replies_rx) = channel();
    let name = format!(r"\\.\pipe\{identifier}-control");
    std::thread::Builder::new()
        .name("araview-control-pipe".into())
        .spawn(move || serve_control(&name, requests_tx, replies_rx))
        .ok();
    Control { requests, replies }
}

/// 한 연결에서 요청 한 줄을 받아 앱에 넘기고, 응답 한 줄을 돌려준다.
/// 한 번에 한 클라이언트만 다루며, 응답이 오지 않으면 시간 안에 포기한다.
#[cfg(debug_assertions)]
fn serve_control(name: &str, requests: Sender<String>, replies: Receiver<String>) {
    const REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    let name = wide(name);
    let pipe = create_pipe(&name, PIPE_ACCESS_DUPLEX, 4096, 4096, true);
    if pipe == INVALID_HANDLE {
        log::warn!("[control] failed to create the control pipe");
        return;
    }
    loop {
        // SAFETY: 위에서 만든 유효한 파이프 핸들이며 동기 호출이라 overlapped는 null이다.
        let connected = unsafe {
            ConnectNamedPipe(pipe, core::ptr::null_mut()) != 0
                || GetLastError() == ERROR_PIPE_CONNECTED
        };
        if !connected {
            return;
        }
        let line = read_control_line(pipe);
        let reply = if line.is_empty() {
            String::new()
        } else if requests.send(line).is_err() {
            return;
        } else {
            match replies.recv_timeout(REPLY_TIMEOUT) {
                Ok(reply) => reply,
                Err(_) => r#"{"ok":false,"error":"the app did not reply"}"#.to_owned(),
            }
        };
        if !reply.is_empty() {
            write_control_line(pipe, &reply);
        }
        // SAFETY: 연결을 끊어 다음 클라이언트를 받을 수 있게 한다.
        unsafe { DisconnectNamedPipe(pipe) };
    }
}

/// 요청 한 줄을 읽는다. 개행까지 읽거나 상한에 닿으면 멈춘다.
#[cfg(debug_assertions)]
fn read_control_line(pipe: Handle) -> String {
    let mut line = Vec::new();
    let mut chunk = [0u8; 1024];
    while line.len() < MAX_MESSAGE {
        let mut read = 0u32;
        // SAFETY: 버퍼 포인터와 길이가 일치하고 `read`는 유효한 출력 위치다.
        let ok = unsafe {
            ReadFile(
                pipe,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut read,
                core::ptr::null_mut(),
            ) != 0
        };
        if !ok || read == 0 {
            break;
        }
        let bytes = &chunk[..read as usize];
        match bytes.iter().position(|byte| *byte == b'\n') {
            Some(end) => {
                line.extend_from_slice(&bytes[..end]);
                break;
            }
            None => line.extend_from_slice(bytes),
        }
    }
    String::from_utf8_lossy(&line).into_owned()
}

/// 응답 한 줄을 돌려준다. 클라이언트가 개행까지 받도록 밀어낸다.
#[cfg(debug_assertions)]
fn write_control_line(pipe: Handle, line: &str) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WriteFile(
            file: Handle,
            buffer: *const u8,
            length: u32,
            written: *mut u32,
            overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn FlushFileBuffers(file: Handle) -> i32;
    }
    let mut payload = line.as_bytes().to_vec();
    payload.push(b'\n');
    let mut written = 0u32;
    // SAFETY: 유효한 파이프 핸들과 버퍼의 실제 길이를 넘긴다.
    unsafe {
        WriteFile(
            pipe,
            payload.as_ptr(),
            payload.len() as u32,
            &mut written,
            core::ptr::null_mut(),
        );
        FlushFileBuffers(pipe);
    }
}

/// 두 번째 실행이면 경로를 기존 인스턴스에 넘기고, 첫 실행이면 수신 스레드를 띄운다.
pub fn single_instance(identifier: &str, path: Option<&str>) -> Instance {
    let pipe_name = format!(r"\\.\pipe\{identifier}");
    let mutex_name = wide(&format!("Local\\{identifier}-instance"));
    // SAFETY: NUL로 끝나는 유효한 이름 버퍼를 넘긴다. 뮤텍스 핸들은 프로세스가
    // 끝날 때까지 일부러 닫지 않아 단일 인스턴스 표식으로 남긴다.
    let already_running = unsafe {
        CreateMutexW(core::ptr::null(), 0, mutex_name.as_ptr());
        GetLastError() == ERROR_ALREADY_EXISTS
    };
    if already_running {
        if forward_to_running(&pipe_name, path.unwrap_or_default().as_bytes()) {
            return Instance::Forwarded;
        }
        // 기존 인스턴스가 받지 못하면(시작 중이거나 종료 중) 독립 창으로 연다.
        log::warn!("[instance] could not reach the running instance; opening a new window");
    }
    let (sender, receiver) = channel();
    std::thread::Builder::new()
        .name("araview-instance-pipe".into())
        .spawn(move || serve_pipe(&pipe_name, sender))
        .ok();
    Instance::Primary(receiver)
}

/// 실행 중인 인스턴스의 파이프로 경로를 보낸다. 인스턴스가 모두 바쁘면
/// (`ERROR_PIPE_BUSY`) `WaitNamedPipeW`로 빈 인스턴스를 기다리고, 파이프가 아직 없으면
/// (`ERROR_FILE_NOT_FOUND`, 첫 인스턴스가 막 시작함) 잠깐 쉬었다 다시 연다.
/// `FORWARD_WAIT` 안에 닿지 못하면 `false`다.
fn forward_to_running(pipe_name: &str, payload: &[u8]) -> bool {
    let wide_name = wide(pipe_name);
    let deadline = std::time::Instant::now() + FORWARD_WAIT;
    loop {
        match std::fs::OpenOptions::new().write(true).open(pipe_name) {
            Ok(mut pipe) => return std::io::Write::write_all(&mut pipe, payload).is_ok(),
            Err(error) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    log::warn!("[instance] gave up reaching the running instance: {error}");
                    return false;
                }
                let left = deadline - now;
                match error.raw_os_error() {
                    Some(ERROR_PIPE_BUSY) => {
                        let wait_ms = left.as_millis().clamp(1, 500) as u32;
                        // SAFETY: NUL로 끝나는 파이프 이름과 시간 제한(ms)만 넘긴다.
                        unsafe { WaitNamedPipeW(wide_name.as_ptr(), wait_ms) };
                    }
                    Some(ERROR_FILE_NOT_FOUND) => {
                        std::thread::sleep(left.min(std::time::Duration::from_millis(50)));
                    }
                    _ => {
                        log::warn!("[instance] could not open the instance pipe: {error}");
                        return false;
                    }
                }
            }
        }
    }
}

/// 단일 인스턴스 파이프 서버. 연결을 받자마자 다음 인스턴스를 만들어 두므로, 탐색기에서
/// 여러 파일을 Enter로 열거나 연속으로 더블클릭해 두 번째 실행이 한꺼번에 와도 각자 빈
/// 인스턴스에 연결한다. 인스턴스 하나를 재사용하면 첫 연결을 읽는 동안 다른 클라이언트가
/// `ERROR_PIPE_BUSY`로 실패해 새 창을 띄웠다.
fn serve_pipe(name: &str, sender: Sender<String>) {
    let name = wide(name);
    let mut pipe = create_pipe(&name, PIPE_ACCESS_INBOUND, 0, 4096, true);
    if pipe == INVALID_HANDLE {
        log::warn!("[instance] failed to create the instance pipe");
        return;
    }
    loop {
        // SAFETY: 위에서 만든 유효한 파이프 핸들이다. 동기 호출이라 overlapped는 null이다.
        let connected = unsafe {
            ConnectNamedPipe(pipe, core::ptr::null_mut()) != 0
                || matches!(GetLastError(), ERROR_PIPE_CONNECTED | ERROR_NO_DATA)
        };
        if !connected {
            // SAFETY: 실패한 연결을 정리하고 같은 인스턴스로 다시 기다린다.
            unsafe { DisconnectNamedPipe(pipe) };
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        }
        // 읽기 전에 다음 인스턴스를 만들어 동시에 온 클라이언트가 바로 연결하게 한다.
        let next = create_pipe(&name, PIPE_ACCESS_INBOUND, 0, 4096, false);
        let message = read_instance_message(pipe);
        // SAFETY: 연결을 끊는다. 다음 인스턴스가 있으면 이 핸들은 닫고, 없으면 재사용한다.
        unsafe { DisconnectNamedPipe(pipe) };
        if next != INVALID_HANDLE {
            // SAFETY: 더 쓰지 않는 이 인스턴스의 핸들을 닫는다.
            unsafe { CloseHandle(pipe) };
            pipe = next;
        } else {
            log::warn!("[instance] failed to create the next pipe instance; reusing this one");
        }
        if sender
            .send(String::from_utf8_lossy(&message).into_owned())
            .is_err()
        {
            return;
        }
    }
}

/// 연결된 인스턴스에서 클라이언트가 닫을 때까지 읽는다(최대 `MAX_MESSAGE`).
fn read_instance_message(pipe: Handle) -> Vec<u8> {
    let mut message = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        // SAFETY: 버퍼 포인터와 길이가 일치하고 `read`는 유효한 출력 위치다.
        let ok = unsafe {
            ReadFile(
                pipe,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut read,
                core::ptr::null_mut(),
            ) != 0
        };
        if !ok || read == 0 || message.len() > MAX_MESSAGE {
            break;
        }
        message.extend_from_slice(&chunk[..read as usize]);
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_second_instances_all_reach_the_running_one() {
        // 탐색기에서 여러 파일을 한꺼번에 열면 두 번째 실행이 동시에 여럿 온다. 인스턴스를
        // 하나만 두면 첫 연결을 읽는 동안 나머지가 `ERROR_PIPE_BUSY`로 실패해 새 창을 띄웠다.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let name = format!(r"\\.\pipe\araview-test-{}-{nonce}", std::process::id());
        let (sender, receiver) = channel();
        let server_name = name.clone();
        // 클라이언트가 먼저 출발해도 파이프가 생길 때까지 기다리는지 함께 본다.
        let clients: Vec<_> = (0..8)
            .map(|index| {
                let name = name.clone();
                std::thread::spawn(move || {
                    forward_to_running(&name, format!("file-{index}.png").as_bytes())
                })
            })
            .collect();
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::thread::spawn(move || serve_pipe(&server_name, sender));
        for client in clients {
            assert!(
                client.join().unwrap(),
                "a second instance could not reach the first"
            );
        }
        let mut received: Vec<String> = (0..8)
            .map(|_| {
                receiver
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap()
            })
            .collect();
        received.sort();
        let mut expected: Vec<String> = (0..8).map(|index| format!("file-{index}.png")).collect();
        expected.sort();
        assert_eq!(received, expected);
    }
}
