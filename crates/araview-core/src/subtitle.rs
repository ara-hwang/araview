//! 동영상 옆의 자막 파일(SRT, WebVTT, SAMI)을 읽는다(SPEC §7.6).
//!
//! - 자막은 동영상과 같은 폴더에서 이름으로 찾는다: `영상.srt`처럼 이름이 같거나
//!   `영상.ko.srt`처럼 이름 뒤에 점과 꼬리표가 붙은 파일이다.
//! - 문자 인코딩은 BOM(UTF-8, UTF-16)을 먼저 보고, 없으면 UTF-8로 읽되 올바른
//!   UTF-8이 아니면 CP949(한국어 Windows 기본)로 읽는다.
//! - 서식 태그(`<i>`, `<font>`, `{\an8}` 등)는 지우고 글자만 남긴다. 위치·색 같은
//!   서식은 따르지 않는다.
//! - SAMI에 언어 클래스가 여럿이면 한국어(`KR`/`KO`가 든 클래스)를 고르고, 없으면
//!   처음 나온 클래스를 쓴다.

use std::path::{Path, PathBuf};

use crate::app_error::{AppError, ErrorCode};

/// 읽을 자막 파일 크기 상한.
const MAX_SUBTITLE_BYTES: u64 = 16 * 1024 * 1024;

/// SAMI의 마지막 자막처럼 끝 시각이 없는 줄을 보여 줄 시간(ms).
const OPEN_END_MS: i64 = 5_000;

/// 자막 파일 확장자.
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "vtt", "smi", "sami"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Srt,
    Vtt,
    Smi,
}

/// 확장자로 자막 형식을 고른다.
pub fn format_for(path: &Path) -> Option<Format> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "srt" => Some(Format::Srt),
        "vtt" => Some(Format::Vtt),
        "smi" | "sami" => Some(Format::Smi),
        _ => None,
    }
}

/// 자막 한 줄(여러 행일 수 있다).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// 시작 시각 순으로 정렬한 자막.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subtitles {
    cues: Vec<Cue>,
}

impl Subtitles {
    pub fn from_cues(mut cues: Vec<Cue>) -> Self {
        cues.retain(|cue| cue.end_ms > cue.start_ms && !cue.text.trim().is_empty());
        cues.sort_by_key(|cue| (cue.start_ms, cue.end_ms));
        Self { cues }
    }

    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    /// `ms` 시각에 보일 글자. 겹친 줄은 시작 순서대로 행을 나눠 잇는다.
    pub fn text_at(&self, ms: i64) -> Option<String> {
        let end = self.cues.partition_point(|cue| cue.start_ms <= ms);
        // 겹침은 드물다. 바로 앞 몇 줄만 보면 된다.
        let first = end.saturating_sub(16);
        let lines: Vec<&str> = self.cues[first..end]
            .iter()
            .filter(|cue| cue.end_ms > ms)
            .map(|cue| cue.text.as_str())
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// 파일을 읽어 형식에 맞게 해석한다.
    pub fn load(path: &Path) -> Result<Self, AppError> {
        let format =
            format_for(path).ok_or_else(|| AppError::unsupported("Unsupported subtitle format"))?;
        let metadata = std::fs::metadata(path)
            .map_err(|e| AppError::io("Failed to read subtitle", e, ErrorCode::NotFound))?;
        if metadata.len() > MAX_SUBTITLE_BYTES {
            return Err(AppError::too_large("Subtitle file is too large"));
        }
        let bytes = std::fs::read(path)
            .map_err(|e| AppError::io("Failed to read subtitle", e, ErrorCode::NotFound))?;
        let subtitles = parse(&decode_text(&bytes), format);
        if subtitles.is_empty() {
            return Err(AppError::corrupt("Subtitle has no cues"));
        }
        Ok(subtitles)
    }
}

/// 형식에 맞게 해석한다. 읽을 수 없는 줄은 건너뛴다.
pub fn parse(text: &str, format: Format) -> Subtitles {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    match format {
        Format::Srt | Format::Vtt => parse_blocks(&text),
        Format::Smi => parse_smi(&text),
    }
}

/// BOM과 UTF-8 유효성을 보고 글자로 바꾼다. 아니면 CP949로 읽는다.
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom..])
            .0
            .into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        // encoding_rs의 EUC-KR은 WHATWG 정의대로 CP949(UHC) 전체를 읽는다.
        Err(_) => encoding_rs::EUC_KR
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

/// `[hh:]mm:ss[.,]mmm`을 밀리초로 바꾼다.
fn parse_timestamp(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let (clock, fraction) = match raw.rfind(['.', ',']) {
        Some(at) => (&raw[..at], &raw[at + 1..]),
        None => (raw, ""),
    };
    let mut parts = clock.split(':').map(|part| part.trim().parse::<i64>().ok());
    let (hours, minutes, seconds) = match clock.split(':').count() {
        3 => (parts.next()??, parts.next()??, parts.next()??),
        2 => (0, parts.next()??, parts.next()??),
        _ => return None,
    };
    if !(0..60).contains(&minutes) || !(0..60).contains(&seconds) || hours < 0 {
        return None;
    }
    let digits: String = fraction.chars().take_while(char::is_ascii_digit).collect();
    let millis = match digits.len() {
        0 => 0,
        1 => digits.parse::<i64>().ok()? * 100,
        2 => digits.parse::<i64>().ok()? * 10,
        _ => digits[..3].parse::<i64>().ok()?,
    };
    Some(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis)
}

/// `시작 --> 끝 [설정]` 줄을 읽는다.
fn parse_timing(line: &str) -> Option<(i64, i64)> {
    let (start, rest) = line.split_once("-->")?;
    let end = rest.split_whitespace().next()?;
    Some((parse_timestamp(start)?, parse_timestamp(end)?))
}

/// SRT와 WebVTT: 빈 줄로 나뉜 블록마다 시간 줄과 글자 줄이 있다.
fn parse_blocks(text: &str) -> Subtitles {
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines().skip_while(|line| line.trim().is_empty());
        // 시간 줄이 나올 때까지 번호(SRT)나 이름(VTT) 줄을 건너뛴다. VTT의 머리말,
        // NOTE, STYLE, REGION 블록에는 시간 줄이 없어 그대로 버려진다.
        let Some((start_ms, end_ms)) = lines
            .by_ref()
            .take(3)
            .find_map(|line| line.contains("-->").then(|| parse_timing(line)).flatten())
        else {
            continue;
        };
        let text = clean_lines(lines.map(str::to_owned));
        cues.push(Cue {
            start_ms,
            end_ms,
            text,
        });
    }
    Subtitles::from_cues(cues)
}

/// 여러 행 글자의 서식을 지우고 빈 행을 버린다. 영상 안 자막(`mkv_subtitle`)도 쓴다.
pub(crate) fn clean_text(text: &str) -> String {
    clean_lines(text.lines().map(str::to_owned))
}

/// 행마다 서식을 지우고 빈 행을 버린다.
fn clean_lines(lines: impl Iterator<Item = String>) -> String {
    lines
        .map(|line| decode_entities(&strip_markup(&line)).trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `<태그>`와 `{\서식}`을 지운다.
fn strip_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' if line.contains('>') => {
                for next in chars.by_ref() {
                    if next == '>' {
                        break;
                    }
                }
            }
            '{' if chars.peek() == Some(&'\\') => {
                for next in chars.by_ref() {
                    if next == '}' {
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let Some(end) = tail[..tail.len().min(12)].find(';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let name = &tail[1..end];
        let decoded = match name.to_ascii_lowercase().as_str() {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            other => other
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| other.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// SAMI 한 동기점.
struct SyncPoint {
    start_ms: i64,
    class: String,
    text: String,
}

/// `name=값` 속성 값을 읽는다. 따옴표는 있어도 없어도 된다.
fn attribute<'a>(tag: &'a str, lower_tag: &str, name: &str) -> Option<&'a str> {
    let at = lower_tag.find(name)? + name.len();
    let rest = tag[at..].trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let value = match rest.chars().next()? {
        quote @ ('"' | '\'') => {
            let inner = &rest[1..];
            &inner[..inner.find(quote).unwrap_or(inner.len())]
        }
        _ => {
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(rest.len());
            &rest[..end]
        }
    };
    Some(value)
}

/// SAMI: `<SYNC Start=ms>` 뒤의 글자가 다음 동기점까지 보인다. `&nbsp;`만 있으면 지운다.
fn parse_smi(text: &str) -> Subtitles {
    // ASCII 소문자화는 바이트 위치를 바꾸지 않는다.
    let lower = text.to_ascii_lowercase();
    let mut starts: Vec<usize> = lower.match_indices("<sync").map(|(at, _)| at).collect();
    let body_end = lower.rfind("</body").unwrap_or(text.len());
    starts.retain(|at| *at < body_end);
    let mut points = Vec::new();
    for (i, &at) in starts.iter().enumerate() {
        let Some(tag_len) = lower[at..].find('>') else {
            continue;
        };
        let tag = &text[at..at + tag_len];
        let Some(start_ms) = attribute(tag, &lower[at..at + tag_len], "start")
            .and_then(|value| value.trim().parse::<i64>().ok())
        else {
            continue;
        };
        let content_start = at + tag_len + 1;
        let content_end = starts.get(i + 1).copied().unwrap_or(body_end);
        let content = &text[content_start.min(content_end)..content_end];
        let content_lower = &lower[content_start.min(content_end)..content_end];
        let class = content_lower
            .find("<p")
            .and_then(|p| {
                let tag_end = content_lower[p..].find('>')? + p;
                attribute(&content[p..tag_end], &content_lower[p..tag_end], "class")
            })
            .unwrap_or("")
            .to_ascii_lowercase();
        points.push(SyncPoint {
            start_ms,
            class,
            text: smi_text(content),
        });
    }
    let classes: Vec<&str> = {
        let mut seen: Vec<&str> = Vec::new();
        for point in &points {
            if !point.class.is_empty() && !seen.contains(&point.class.as_str()) {
                seen.push(&point.class);
            }
        }
        seen
    };
    let chosen = classes
        .iter()
        .find(|class| class.contains("kr") || class.contains("ko"))
        .or(classes.first())
        .map(|class| (*class).to_owned());
    let mut chosen_points: Vec<&SyncPoint> = points
        .iter()
        .filter(|point| {
            point.class.is_empty() || chosen.as_deref().is_none_or(|class| point.class == class)
        })
        .collect();
    chosen_points.sort_by_key(|point| point.start_ms);
    let mut cues = Vec::new();
    for (i, point) in chosen_points.iter().enumerate() {
        if point.text.is_empty() {
            continue;
        }
        let end_ms = chosen_points
            .get(i + 1)
            .map(|next| next.start_ms)
            .unwrap_or(point.start_ms + OPEN_END_MS);
        cues.push(Cue {
            start_ms: point.start_ms,
            end_ms,
            text: point.text.clone(),
        });
    }
    Subtitles::from_cues(cues)
}

/// SAMI 본문은 HTML이다. 줄바꿈은 공백이고 `<br>`이 행을 나눈다.
fn smi_text(content: &str) -> String {
    let flat = content.replace('\n', " ");
    let mut broken = String::with_capacity(flat.len());
    let lower = flat.to_ascii_lowercase();
    let mut last = 0;
    for (at, _) in lower.match_indices("<br") {
        broken.push_str(&flat[last..at]);
        broken.push('\n');
        last = lower[at..].find('>').map_or(flat.len(), |end| at + end + 1);
    }
    broken.push_str(&flat[last.min(flat.len())..]);
    clean_lines(broken.lines().map(|line| {
        let cleaned = decode_entities(&strip_markup(line));
        cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
    }))
}

/// 동영상과 같은 폴더의 자막 파일. 이름이 같은 파일을 먼저, 나머지는 이름순이다.
pub fn find_sidecars(video: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (video.parent(), video.file_stem().and_then(|s| s.to_str()))
    else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let stem_lower = stem.to_lowercase();
    let mut found: Vec<(bool, crate::natural_sort::NaturalKey, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            format_for(&path)?;
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let sub_stem = path.file_stem()?.to_str()?.to_lowercase();
            let exact = sub_stem == stem_lower;
            let tagged = sub_stem
                .strip_prefix(&stem_lower)
                .is_some_and(|rest| rest.starts_with('.'));
            (exact || tagged).then(|| {
                let key = crate::natural_sort::natural_key(&path.to_string_lossy());
                (!exact, key, path)
            })
        })
        .collect();
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    found.into_iter().map(|(_, _, path)| path).collect()
}

/// 자막 선택 메뉴에 보일 이름. 동영상 이름을 뺀 꼬리표와 확장자다(`ko.srt`).
pub fn sidecar_label(video: &Path, subtitle: &Path) -> String {
    let name = subtitle
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = video
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.get(..stem.len()) {
        Some(prefix) if !stem.is_empty() && prefix.eq_ignore_ascii_case(&stem) => {
            name[stem.len()..].trim_start_matches('.').to_owned()
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_accept_srt_and_vtt_forms() {
        assert_eq!(parse_timestamp("00:00:01,500"), Some(1_500));
        assert_eq!(parse_timestamp("01:02:03.004"), Some(3_723_004));
        assert_eq!(parse_timestamp("02:03.4"), Some(123_400));
        assert_eq!(parse_timestamp("00:61:00,000"), None);
        assert_eq!(parse_timestamp("abc"), None);
    }

    #[test]
    fn srt_blocks_become_cues_without_markup() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Hello</i>\r\n{\\an8}world\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\nA &amp; B\r\n\r\nbroken block\r\n";
        let subs = parse(srt, Format::Srt);
        assert_eq!(
            subs.cues(),
            &[
                Cue {
                    start_ms: 1_000,
                    end_ms: 2_500,
                    text: "Hello\nworld".into()
                },
                Cue {
                    start_ms: 3_000,
                    end_ms: 4_000,
                    text: "A & B".into()
                },
            ]
        );
        assert_eq!(subs.text_at(999), None);
        assert_eq!(subs.text_at(1_000).as_deref(), Some("Hello\nworld"));
        assert_eq!(subs.text_at(2_500), None);
        assert_eq!(subs.text_at(3_500).as_deref(), Some("A & B"));
    }

    #[test]
    fn vtt_skips_header_notes_and_cue_settings() {
        let vtt = "WEBVTT\n\nNOTE this is ignored\n\nintro\n00:01.000 --> 00:02.000 align:start\n<v Ann>Hi</v>\n\n00:01.500 --> 00:03.000\nThere\n";
        let subs = parse(vtt, Format::Vtt);
        assert_eq!(subs.cues().len(), 2);
        // 겹친 줄은 시작 순으로 함께 보인다.
        assert_eq!(subs.text_at(1_600).as_deref(), Some("Hi\nThere"));
        assert_eq!(subs.text_at(2_500).as_deref(), Some("There"));
    }

    #[test]
    fn smi_prefers_the_korean_class_and_clears_on_nbsp() {
        let smi = "<SAMI><BODY>\n<SYNC Start=1000><P Class=ENCC>Hello\n<SYNC Start=1000><P Class=KRCC>안녕<br>하세요\n<SYNC Start=3000><P Class=KRCC>&nbsp;\n<SYNC Start=3000><P Class=ENCC>&nbsp;\n<SYNC Start=5000><P Class=KRCC>끝\n</BODY></SAMI>";
        let subs = parse(smi, Format::Smi);
        assert_eq!(
            subs.cues(),
            &[
                Cue {
                    start_ms: 1_000,
                    end_ms: 3_000,
                    text: "안녕\n하세요".into()
                },
                Cue {
                    start_ms: 5_000,
                    end_ms: 5_000 + OPEN_END_MS,
                    text: "끝".into()
                },
            ]
        );
    }

    #[test]
    fn text_decoding_follows_bom_then_utf8_then_cp949() {
        assert_eq!(decode_text("자막".as_bytes()), "자막");
        let mut bom = vec![0xef, 0xbb, 0xbf];
        bom.extend_from_slice("자막".as_bytes());
        assert_eq!(decode_text(&bom), "자막");
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("자막".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode_text(&utf16), "자막");
        // "자막"의 CP949 바이트.
        assert_eq!(decode_text(&[0xc0, 0xda, 0xb8, 0xb7]), "자막");
    }

    #[test]
    fn sidecars_match_the_video_name_and_tags() {
        let dir = tempfile::tempdir().expect("임시 디렉터리");
        let video = dir.path().join("Movie.mp4");
        for name in [
            "Movie.mp4",
            "Movie.srt",
            "Movie.ko.smi",
            "movie.en.vtt",
            "Movie2.srt",
            "Other.srt",
            "Movie.txt",
        ] {
            std::fs::write(dir.path().join(name), b"x").expect("파일 쓰기");
        }
        let names: Vec<String> = find_sidecars(&video)
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Movie.srt", "movie.en.vtt", "Movie.ko.smi"]);
        assert_eq!(
            sidecar_label(&video, &dir.path().join("Movie.ko.smi")),
            "ko.smi"
        );
        assert_eq!(sidecar_label(&video, &dir.path().join("Movie.srt")), "srt");
    }

    #[test]
    fn loading_rejects_files_without_cues() {
        let dir = tempfile::tempdir().expect("임시 디렉터리");
        let path = dir.path().join("empty.srt");
        std::fs::write(&path, b"nothing here").expect("파일 쓰기");
        assert!(Subtitles::load(&path).is_err());
        let good = dir.path().join("good.srt");
        std::fs::write(&good, b"1\n00:00:00,000 --> 00:00:01,000\nok\n").expect("파일 쓰기");
        assert_eq!(Subtitles::load(&good).unwrap().cues().len(), 1);
    }

    #[test]
    fn repo_samples_pair_both_subtitle_files_with_the_video() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
        let names: Vec<String> = find_sidecars(&samples.join("sample.mp4"))
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["sample.srt", "sample.ko.smi"]);

        let srt = Subtitles::load(&samples.join("sample.srt")).expect("SRT 샘플");
        assert_eq!(srt.cues().len(), 6);
        assert_eq!(
            srt.text_at(1_000).as_deref(),
            Some("SRT 자막 1번 (0초~4초)")
        );
        assert_eq!(srt.text_at(4_500), None);

        // SAMI 샘플은 CP949로 저장했다. 한국어 클래스만 남고 &nbsp; 줄에서 지워진다.
        let smi_path = samples.join("sample.ko.smi");
        assert!(std::str::from_utf8(&std::fs::read(&smi_path).expect("SMI 읽기")).is_err());
        let smi = Subtitles::load(&smi_path).expect("SMI 샘플");
        assert_eq!(smi.cues().len(), 6);
        assert_eq!(
            smi.text_at(26_000).as_deref(),
            Some("SMI 자막 6번 (25초~29초)")
        );
        assert_eq!(smi.text_at(29_500), None);
    }
}
