//! 동영상 파일 판별과 포스터 프레임(SPEC §2.1, §7.6).
//!
//! 재생은 앱(`app/src/platform/windows/video.rs`)이 Media Foundation Media Engine으로
//! 맡는다. 코어는 이미지와 같은 경로를 태우는 데 필요한 것만 둔다:
//! - 확장자와 MIME. 동영상은 `SUPPORTED_EXTENSIONS`(이미지·아카이브, 파일 연결과
//!   탐색기 썸네일 등록 대상)와 따로 두고, 폴더 목록과 파일 선택 창에만 더한다.
//! - 포스터: 영상 트랙의 한 프레임을 RGB로 디코드해 HEIC/PSD/RAW와 같은 JPEG
//!   sidecar 규칙(`SPEC`)에 얹는다. 뷰어는 재생 전과 양쪽·웹툰 보기에서 이
//!   포스터를 그림으로 쓰고, 썸네일·히스토그램도 같은 sidecar를 쓴다.
//! - 포스터 위치는 영상 길이의 10%(최대 30초)다. 그 프레임이 거의 검으면 조금
//!   뒤를 두 번 더 본다. 첫 프레임은 검은 화면인 영상이 많기 때문이다.

use std::path::Path;

use crate::app_error::AppError;
use crate::sidecar::{Rgb8, SidecarSpec};

/// 재생을 지원하는 동영상 확장자. Media Foundation이 기본으로 여는 컨테이너다.
/// 코덱(HEVC, VP9, AV1 등)은 Windows에 설치된 확장에 따라 열리지 않을 수 있다.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "asf", "mpg", "mpeg", "ts", "m2ts", "mts",
    "3gp", "3g2",
];

/// 확장자(소문자)로 동영상 MIME을 고른다.
pub(crate) fn mime_for_extension(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "mp4" => "video/mp4",
        "m4v" => "video/x-m4v",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "asf" => "video/x-ms-asf",
        "mpg" | "mpeg" => "video/mpeg",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "3gp" => "video/3gpp",
        "3g2" => "video/3gpp2",
        _ => return None,
    })
}

/// 동영상 MIME인지.
pub fn is_video_mime(mime: &str) -> bool {
    mime.starts_with("video/")
}

/// 확장자로 본 동영상 파일인지.
pub fn is_video_file(path: &Path) -> bool {
    crate::image::get_mime_type(path).is_some_and(is_video_mime)
}

/// 포스터 sidecar 규칙. `transcode`가 디코더별로 골라 쓴다.
pub(crate) static SPEC: SidecarSpec = SidecarSpec {
    label: "Video poster lock",
    paint_prefix: "video-",
    thumb_prefix: "video-thumb-",
    decode: decode_poster,
};

/// 포스터를 고를 위치(초). 길이를 모르면 처음이다.
pub fn poster_time(duration_secs: f64) -> f64 {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0.0;
    }
    (duration_secs * 0.1).min(30.0)
}

/// 포스터 후보가 너무 어두우면 다음 후보로 넘어가는 평균 밝기(0~255).
const DARK_MEAN: u64 = 16;

/// RGB 평균 밝기가 거의 검은지. 표본으로 1024픽셀만 본다.
pub fn is_mostly_dark(rgb: &Rgb8) -> bool {
    let pixels = rgb.bytes.len() / 3;
    if pixels == 0 {
        return true;
    }
    let step = (pixels / 1024).max(1);
    let (mut sum, mut count) = (0u64, 0u64);
    for chunk in rgb.bytes.as_chunks::<3>().0.iter().step_by(step) {
        sum += (u64::from(chunk[0]) + u64::from(chunk[1]) + u64::from(chunk[2])) / 3;
        count += 1;
    }
    count == 0 || sum / count < DARK_MEAN
}

/// 영상 트랙의 한 프레임을 RGB로 디코드한다.
fn decode_poster(source: &Path) -> Result<Rgb8, AppError> {
    #[cfg(windows)]
    {
        mf::decode_poster(source)
    }
    #[cfg(not(windows))]
    {
        let _ = source;
        Err(AppError::unsupported("Video decoding needs Windows"))
    }
}

/// 영상 정보. 상세 패널과 재생기가 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VideoProbe {
    /// 화면 비율과 회전을 반영한 표시 크기.
    pub width: u32,
    pub height: u32,
    /// 길이(초). 모르면 0이다.
    pub duration_secs: f64,
    /// 시계 방향 회전(0, 90, 180, 270).
    pub rotation: u32,
    /// 초당 프레임 수. 모르면 0이다.
    pub frame_rate: f64,
}

/// 영상 트랙의 크기, 길이, 회전을 읽는다.
pub fn probe(source: &Path) -> Result<VideoProbe, AppError> {
    #[cfg(windows)]
    {
        mf::probe(source)
    }
    #[cfg(not(windows))]
    {
        let _ = source;
        Err(AppError::unsupported("Video decoding needs Windows"))
    }
}

/// 디코드한 프레임 크기에 화소 비율(PAR)과 회전을 적용한 표시 크기.
pub fn display_size(width: u32, height: u32, par: (u32, u32), rotation: u32) -> (u32, u32) {
    let (num, den) = par;
    let width = if num > 0 && den > 0 && num != den {
        ((u64::from(width) * u64::from(num) + u64::from(den) / 2) / u64::from(den)).max(1) as u32
    } else {
        width
    };
    if rotation % 180 == 90 {
        (height, width)
    } else {
        (width, height)
    }
}

/// 시계 방향으로 `rotation`도 돌린 RGB 이미지.
pub fn rotate_rgb8(rgb: Rgb8, rotation: u32) -> Rgb8 {
    let Some(image) = image::RgbImage::from_raw(rgb.width, rgb.height, rgb.bytes.clone()) else {
        return rgb;
    };
    let rotated = match rotation % 360 {
        90 => image::imageops::rotate90(&image),
        180 => image::imageops::rotate180(&image),
        270 => image::imageops::rotate270(&image),
        _ => return rgb,
    };
    let (width, height) = rotated.dimensions();
    Rgb8 {
        width,
        height,
        bytes: rotated.into_raw(),
    }
}

#[cfg(windows)]
mod mf {
    //! Media Foundation Source Reader로 포스터 프레임을 읽는다.

    use std::path::Path;

    use windows::core::{GUID, HSTRING};
    use windows::Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMFAttributes, IMFSample, IMFSourceReader, MFCreateAttributes,
        MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup,
        MFVideoFormat_RGB32, MFSTARTUP_LITE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_MT_VIDEO_ROTATION, MF_PD_DURATION, MF_SOURCE_READERF_ENDOFSTREAM,
        MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Variant::{VT_I8, VT_UI8};

    use super::{display_size, is_mostly_dark, poster_time, rotate_rgb8, VideoProbe};
    use crate::app_error::AppError;
    use crate::sidecar::Rgb8;

    /// 디코드 허용 픽셀 상한. 표시·클립보드 경로와 같은 값이다.
    const MAX_DECODE_PIXELS: u64 = 100_000_000;
    /// 포스터 후보 수. 너무 어두우면 다음 후보를 본다.
    const POSTER_TRIES: usize = 3;
    /// 한 후보에서 읽어 볼 최대 샘플 수. 빈 샘플(스트림 틈)을 건너뛴다.
    const MAX_READS: usize = 8;

    const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    const ALL_STREAMS: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
    const MEDIA_SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

    /// 이 스레드의 COM(MTA)과 Media Foundation 수명. 성공한 것만 같은 스레드에서 되돌린다.
    struct MfSession {
        com: bool,
        mf: bool,
    }

    impl MfSession {
        fn enter() -> Result<Self, AppError> {
            // SAFETY: 예약 인자는 None이다. 이미 다른 모드로 초기화된 스레드면
            // 실패(RPC_E_CHANGED_MODE)하며 그때는 해제하지 않는다.
            let com =
                unsafe { CoInitializeEx(None, COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE) }
                    .is_ok();
            // SAFETY: 버전 상수와 플래그만 넘긴다. 성공하면 Drop에서 짝을 맞춘다.
            let mf = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) };
            if let Err(error) = mf {
                if com {
                    // SAFETY: 위에서 이 스레드가 초기화에 성공했다.
                    unsafe { CoUninitialize() };
                }
                return Err(AppError::unsupported(format!(
                    "Media Foundation is unavailable: {error}"
                )));
            }
            Ok(Self { com, mf: true })
        }
    }

    impl Drop for MfSession {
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

    fn mf_error(context: &str, error: windows::core::Error) -> AppError {
        AppError::unsupported(format!("{context}: {error}"))
    }

    /// 영상 트랙을 RGB32로 내보내는 Source Reader를 연다.
    fn open_reader(source: &Path) -> Result<IMFSourceReader, AppError> {
        let mut attributes: Option<IMFAttributes> = None;
        // SAFETY: 출력 포인터는 지역 변수이고 성공하면 인터페이스가 채워진다.
        unsafe { MFCreateAttributes(&mut attributes, 1) }
            .map_err(|e| mf_error("Failed to create attributes", e))?;
        let attributes = attributes
            .ok_or_else(|| AppError::unknown("Media Foundation returned no attributes"))?;
        // SAFETY: 살아 있는 속성 저장소에 GUID 키와 값을 쓴다.
        unsafe { attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }
            .map_err(|e| mf_error("Failed to enable video processing", e))?;
        let url = HSTRING::from(source.as_os_str());
        // SAFETY: 경로는 소유한 HSTRING이고 속성은 위에서 만들었다.
        let reader = unsafe { MFCreateSourceReaderFromURL(&url, &attributes) }
            .map_err(|e| mf_error("Failed to open video", e))?;
        // SAFETY: 아래 호출은 모두 살아 있는 reader에 상수 인자를 넘긴다.
        unsafe {
            reader
                .SetStreamSelection(ALL_STREAMS, false)
                .map_err(|e| mf_error("Failed to reset streams", e))?;
            reader
                .SetStreamSelection(FIRST_VIDEO, true)
                .map_err(|_| AppError::unsupported("No video stream"))?;
            let wanted = MFCreateMediaType().map_err(|e| mf_error("Failed to create type", e))?;
            wanted
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| mf_error("Failed to set major type", e))?;
            wanted
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| mf_error("Failed to set subtype", e))?;
            reader
                .SetCurrentMediaType(FIRST_VIDEO, None, &wanted)
                .map_err(|e| mf_error("Unsupported video codec", e))?;
        }
        Ok(reader)
    }

    /// 출력 형식에서 읽은 프레임 배치.
    struct Layout {
        width: u32,
        height: u32,
        /// 기본 행 간격. 음수면 아래에서 위로 놓인 프레임이다.
        stride: i32,
        par: (u32, u32),
        rotation: u32,
        frame_rate: f64,
    }

    fn split_u64(value: u64) -> (u32, u32) {
        ((value >> 32) as u32, value as u32)
    }

    fn layout(reader: &IMFSourceReader) -> Result<Layout, AppError> {
        // SAFETY: 살아 있는 reader와 그 형식 객체에서 값만 읽는다.
        unsafe {
            let current = reader
                .GetCurrentMediaType(FIRST_VIDEO)
                .map_err(|e| mf_error("Failed to read video type", e))?;
            let (width, height) = split_u64(
                current
                    .GetUINT64(&MF_MT_FRAME_SIZE)
                    .map_err(|e| mf_error("Video has no frame size", e))?,
            );
            if width == 0 || height == 0 {
                return Err(AppError::corrupt("Video frame size is empty"));
            }
            if u64::from(width) * u64::from(height) > MAX_DECODE_PIXELS {
                return Err(AppError::too_large("Video frame is too large"));
            }
            let stride = current
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|value| value as i32)
                .unwrap_or((width * 4) as i32);
            let par = current
                .GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO)
                .map(split_u64)
                .unwrap_or((1, 1));
            let frame_rate = current
                .GetUINT64(&MF_MT_FRAME_RATE)
                .map(split_u64)
                .ok()
                .filter(|(_, den)| *den > 0)
                .map_or(0.0, |(num, den)| f64::from(num) / f64::from(den));
            // 회전은 디코더 출력이 아니라 원래 트랙 형식에 실린다.
            let rotation = reader
                .GetNativeMediaType(FIRST_VIDEO, 0)
                .ok()
                .and_then(|native| native.GetUINT32(&MF_MT_VIDEO_ROTATION).ok())
                .unwrap_or(0)
                % 360;
            Ok(Layout {
                width,
                height,
                stride,
                par,
                rotation,
                frame_rate,
            })
        }
    }

    /// 길이(초). 모르면 0이다.
    fn duration_secs(reader: &IMFSourceReader) -> f64 {
        // SAFETY: 살아 있는 reader에서 PROPVARIANT 값을 읽는다. 정수형만 읽으므로
        // 해제할 자원이 없다.
        unsafe {
            let Ok(value) = reader.GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION) else {
                return 0.0;
            };
            let inner = &value.Anonymous.Anonymous;
            if inner.vt == VT_UI8 {
                inner.Anonymous.uhVal as f64 / 10_000_000.0
            } else {
                0.0
            }
        }
    }

    fn seek(reader: &IMFSourceReader, seconds: f64) {
        if seconds <= 0.0 {
            return;
        }
        let mut position = PROPVARIANT::default();
        // SAFETY: 기본값(VT_EMPTY)인 PROPVARIANT를 VT_I8 정수로 채운다. 포인터 멤버를
        // 쓰지 않으므로 해제할 것이 없다.
        unsafe {
            let inner = &mut position.Anonymous.Anonymous;
            inner.vt = VT_I8;
            inner.Anonymous.hVal = (seconds * 10_000_000.0) as i64;
            // 실패하면 처음부터 읽는다(탐색할 수 없는 스트림).
            let _ = reader.SetCurrentPosition(&GUID::zeroed(), &position);
        }
    }

    /// 다음 영상 샘플을 읽는다. 스트림 끝이면 `None`이다.
    fn read_sample(reader: &IMFSourceReader) -> Result<Option<IMFSample>, AppError> {
        for _ in 0..MAX_READS {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: 출력 포인터는 모두 지역 변수다.
            unsafe {
                reader.ReadSample(
                    FIRST_VIDEO,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample),
                )
            }
            .map_err(|e| mf_error("Failed to decode video frame", e))?;
            if sample.is_some() {
                return Ok(sample);
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
        Ok(None)
    }

    /// RGB32(BGRX) 샘플을 RGB8로 옮긴다.
    fn sample_rgb(sample: &IMFSample, layout: &Layout) -> Result<Rgb8, AppError> {
        let (width, height) = (layout.width as usize, layout.height as usize);
        let mut bytes = vec![0u8; width * height * 3];
        // SAFETY: 잠근 버퍼 범위 안에서만 읽고, 같은 범위에서 곧바로 푼다.
        unsafe {
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| mf_error("Failed to read frame buffer", e))?;
            let (base, pitch, locked_2d) =
                match windows::core::Interface::cast::<IMF2DBuffer>(&buffer) {
                    Ok(buffer2d) => {
                        let mut scan0 = std::ptr::null_mut();
                        let mut pitch = 0i32;
                        buffer2d
                            .Lock2D(&mut scan0, &mut pitch)
                            .map_err(|e| mf_error("Failed to lock frame", e))?;
                        (scan0, pitch, Some(buffer2d))
                    }
                    Err(_) => {
                        let mut data = std::ptr::null_mut();
                        let mut length = 0u32;
                        buffer
                            .Lock(&mut data, None, Some(&mut length))
                            .map_err(|e| mf_error("Failed to lock frame", e))?;
                        let stride = layout.stride;
                        let needed = stride.unsigned_abs() as usize * height;
                        if (length as usize) < needed {
                            let _ = buffer.Unlock();
                            return Err(AppError::corrupt("Video frame buffer is short"));
                        }
                        // 아래에서 위로 놓인 프레임은 마지막 행이 버퍼 처음에 있다.
                        let base = if stride < 0 {
                            data.add(stride.unsigned_abs() as usize * (height - 1))
                        } else {
                            data
                        };
                        (base, stride, None)
                    }
                };
            if pitch.unsigned_abs() as usize >= width * 4 {
                for y in 0..height {
                    let row = base.offset(pitch as isize * y as isize);
                    let src = std::slice::from_raw_parts(row, width * 4);
                    let dst = &mut bytes[y * width * 3..(y + 1) * width * 3];
                    for (out, pixel) in dst
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(src.as_chunks::<4>().0)
                    {
                        out[0] = pixel[2];
                        out[1] = pixel[1];
                        out[2] = pixel[0];
                    }
                }
            }
            match locked_2d {
                Some(buffer2d) => {
                    let _ = buffer2d.Unlock2D();
                }
                None => {
                    let _ = buffer.Unlock();
                }
            }
        }
        Ok(Rgb8 {
            width: layout.width,
            height: layout.height,
            bytes,
        })
    }

    /// 화소 비율과 회전을 반영한다.
    fn shape(rgb: Rgb8, layout: &Layout) -> Rgb8 {
        let (display_w, display_h) = display_size(layout.width, layout.height, layout.par, 0);
        let rgb = if (display_w, display_h) != (rgb.width, rgb.height) {
            crate::linear_resize::resize_rgb8(rgb, display_w, display_h)
        } else {
            rgb
        };
        rotate_rgb8(rgb, layout.rotation)
    }

    pub(super) fn decode_poster(source: &Path) -> Result<Rgb8, AppError> {
        let _session = MfSession::enter()?;
        let reader = open_reader(source)?;
        let layout = layout(&reader)?;
        let duration = duration_secs(&reader);
        let first = poster_time(duration);
        let mut fallback = None;
        for attempt in 0..POSTER_TRIES {
            // 다음 후보는 길이의 5%씩 뒤다. 길이를 모르면 처음 프레임만 본다.
            let at = first + duration * 0.05 * attempt as f64;
            if attempt > 0 && (duration <= 0.0 || at >= duration) {
                break;
            }
            seek(&reader, at);
            let Some(sample) = read_sample(&reader)? else {
                break;
            };
            let rgb = sample_rgb(&sample, &layout)?;
            if !is_mostly_dark(&rgb) {
                return Ok(shape(rgb, &layout));
            }
            fallback.get_or_insert(rgb);
        }
        if fallback.is_none() && first > 0.0 {
            // 탐색 뒤에 읽을 프레임이 없었다(색인이 깨진 파일 등). 처음부터 다시 본다.
            let reader = open_reader(source)?;
            if let Some(sample) = read_sample(&reader)? {
                fallback = Some(sample_rgb(&sample, &layout)?);
            }
        }
        fallback
            .map(|rgb| shape(rgb, &layout))
            .ok_or_else(|| AppError::corrupt("Video has no decodable frame"))
    }

    pub(super) fn probe(source: &Path) -> Result<VideoProbe, AppError> {
        let _session = MfSession::enter()?;
        let reader = open_reader(source)?;
        let layout = layout(&reader)?;
        let (width, height) =
            display_size(layout.width, layout.height, layout.par, layout.rotation);
        Ok(VideoProbe {
            width,
            height,
            duration_secs: duration_secs(&reader),
            rotation: layout.rotation,
            frame_rate: layout.frame_rate,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_extensions_map_to_video_mimes() {
        for ext in VIDEO_EXTENSIONS {
            let mime = mime_for_extension(ext).unwrap_or_else(|| panic!("{ext}"));
            assert!(is_video_mime(mime), "{ext}");
            let path = Path::new("clip").with_extension(ext.to_uppercase());
            assert!(is_video_file(&path), "{ext}");
        }
        assert!(!is_video_file(Path::new("photo.png")));
        assert!(!is_video_file(Path::new("comic.cbz")));
    }

    #[test]
    fn poster_time_is_ten_percent_capped_at_thirty_seconds() {
        assert_eq!(poster_time(0.0), 0.0);
        assert_eq!(poster_time(f64::NAN), 0.0);
        assert!((poster_time(20.0) - 2.0).abs() < 1e-9);
        assert_eq!(poster_time(7200.0), 30.0);
    }

    #[test]
    fn dark_frames_are_detected_from_the_mean() {
        let dark = Rgb8 {
            width: 4,
            height: 4,
            bytes: vec![5; 48],
        };
        let bright = Rgb8 {
            width: 4,
            height: 4,
            bytes: vec![120; 48],
        };
        assert!(is_mostly_dark(&dark));
        assert!(!is_mostly_dark(&bright));
    }

    #[test]
    fn display_size_applies_pixel_aspect_and_rotation() {
        assert_eq!(display_size(1920, 1080, (1, 1), 0), (1920, 1080));
        // 720x480 NTSC 와이드(PAR 32:27)는 853x480으로 보인다.
        assert_eq!(display_size(720, 480, (32, 27), 0), (853, 480));
        assert_eq!(display_size(1920, 1080, (1, 1), 90), (1080, 1920));
        assert_eq!(display_size(1920, 1080, (0, 0), 270), (1080, 1920));
        assert_eq!(display_size(1920, 1080, (1, 1), 180), (1920, 1080));
    }

    #[test]
    fn rotation_turns_the_pixels_clockwise() {
        // 2x1: 왼쪽 빨강, 오른쪽 파랑. 시계 방향 90도면 위가 빨강, 아래가 파랑이다.
        let rgb = Rgb8 {
            width: 2,
            height: 1,
            bytes: vec![255, 0, 0, 0, 0, 255],
        };
        let turned = rotate_rgb8(rgb, 90);
        assert_eq!((turned.width, turned.height), (1, 2));
        assert_eq!(turned.bytes, vec![255, 0, 0, 0, 0, 255]);
        let back = rotate_rgb8(turned, 270);
        assert_eq!((back.width, back.height), (2, 1));
        assert_eq!(back.bytes, vec![255, 0, 0, 0, 0, 255]);
    }

    #[cfg(windows)]
    fn sample(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../samples")
            .join(name)
    }

    #[cfg(windows)]
    #[test]
    fn repo_landscape_sample_probes_and_decodes_a_poster() {
        let source = sample("sample.mp4");
        let info = probe(&source).expect("probe sample.mp4");
        assert_eq!((info.width, info.height, info.rotation), (320, 180, 0));
        assert!((info.duration_secs - 30.0).abs() < 0.2, "{info:?}");
        assert!((info.frame_rate - 24.0).abs() < 0.1, "{info:?}");
        let poster = decode_poster(&source).expect("poster of sample.mp4");
        assert_eq!((poster.width, poster.height), (320, 180));
        assert!(!is_mostly_dark(&poster));
    }

    #[cfg(windows)]
    #[test]
    fn repo_portrait_sample_poster_stands_upright() {
        // 휴대폰 세로 영상처럼 가로로 눕혀 저장하고 회전 행렬(시계 방향 90도)을 붙인 샘플이다.
        // 바르게 세우면 위쪽 1/4이 노란 띠, 나머지가 파랑이다.
        let source = sample("sample-portrait.mp4");
        let info = probe(&source).expect("probe sample-portrait.mp4");
        assert_eq!((info.width, info.height), (180, 320), "{info:?}");
        let poster = decode_poster(&source).expect("poster of sample-portrait.mp4");
        assert_eq!((poster.width, poster.height), (180, 320));
        let pixel = |x: u32, y: u32| {
            let at = ((y * poster.width + x) * 3) as usize;
            [poster.bytes[at], poster.bytes[at + 1], poster.bytes[at + 2]]
        };
        let is_yellow = |[r, g, b]: [u8; 3]| r > 200 && g > 170 && b < 90;
        let is_blue = |[r, _, b]: [u8; 3]| b > 100 && r < 90;
        for (x, y) in [(8, 8), (171, 8), (8, 70), (171, 70)] {
            assert!(
                is_yellow(pixel(x, y)),
                "({x}, {y}) {:?} should be yellow",
                pixel(x, y)
            );
        }
        for (x, y) in [(8, 120), (171, 120), (8, 250), (171, 250)] {
            assert!(
                is_blue(pixel(x, y)),
                "({x}, {y}) {:?} should be blue",
                pixel(x, y)
            );
        }
    }
}
