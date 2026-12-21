//! MKV·WebM 안에 든 글자 자막 트랙을 읽는다(SPEC §7.6).
//!
//! - Matroska(EBML)를 직접 읽는다. 트랙 정보에서 글자 자막 트랙(SRT, ASS/SSA,
//!   WebVTT)을 찾고, 없으면 바로 끝낸다. 있으면 클러스터를 처음부터 끝까지 훑으며
//!   그 트랙의 블록만 읽고 영상·소리 블록은 건너뛴다.
//! - 그림 자막(PGS, VobSub, DVB)과 암호화한 트랙은 읽지 않는다. zlib 압축과
//!   머리말 떼기(header stripping) 압축은 푼다.
//! - 서식은 외부 자막처럼 지우고 글자만 남긴다. ASS의 `\N`은 줄바꿈이다.
//! - 크기를 모르는 Segment·Cluster(녹화 중 만든 WebM 등)도 읽는다.

use std::fs::File;
use std::io::{BufReader, ErrorKind, Read, Seek};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::app_error::{AppError, ErrorCode};
use crate::subtitle::{self, Cue, Subtitles};

/// 끝 시각을 모르는 자막을 보여 줄 시간(ms). 외부 SAMI와 같다.
const OPEN_END_MS: i64 = 5_000;
/// 자막 블록 하나의 크기 상한. 이보다 크면 글자 자막이 아니라고 보고 버린다.
const MAX_BLOCK_BYTES: u64 = 256 * 1024;
/// 트랙 정보 같은 작은 요소를 통째로 읽을 크기 상한.
const MAX_HEADER_BYTES: u64 = 4 * 1024 * 1024;

const ID_EBML: u32 = 0x1a45_dfa3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_INFO: u32 = 0x1549_a966;
const ID_TIMESTAMP_SCALE: u32 = 0x2a_d7b1;
const ID_TRACKS: u32 = 0x1654_ae6b;
const ID_TRACK_ENTRY: u32 = 0xae;
const ID_TRACK_NUMBER: u32 = 0xd7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CODEC_ID: u32 = 0x86;
const ID_LANGUAGE: u32 = 0x22_b59c;
const ID_LANGUAGE_BCP47: u32 = 0x22_b59d;
const ID_NAME: u32 = 0x536e;
const ID_FLAG_DEFAULT: u32 = 0x88;
const ID_FLAG_FORCED: u32 = 0x55aa;
const ID_FLAG_ENABLED: u32 = 0xb9;
const ID_DEFAULT_DURATION: u32 = 0x23_e383;
const ID_CONTENT_ENCODINGS: u32 = 0x6d80;
const ID_CONTENT_ENCODING: u32 = 0x6240;
const ID_CONTENT_ENCODING_TYPE: u32 = 0x5033;
const ID_CONTENT_COMPRESSION: u32 = 0x5034;
const ID_CONTENT_COMP_ALGO: u32 = 0x4254;
const ID_CONTENT_COMP_SETTINGS: u32 = 0x4255;
const ID_CLUSTER: u32 = 0x1f43_b675;
const ID_CLUSTER_TIMESTAMP: u32 = 0xe7;
const ID_SIMPLE_BLOCK: u32 = 0xa3;
const ID_BLOCK_GROUP: u32 = 0xa0;
const ID_BLOCK: u32 = 0xa1;
const ID_BLOCK_DURATION: u32 = 0x9b;

/// Cluster 안에 올 수 있는 요소. 크기를 모르는 Cluster에서 이 밖의 요소가 나오면
/// Cluster가 끝난 것이다.
const CLUSTER_CHILDREN: &[u32] = &[
    ID_CLUSTER_TIMESTAMP,
    ID_SIMPLE_BLOCK,
    ID_BLOCK_GROUP,
    0xa7,   // Position
    0xab,   // PrevSize
    0x5854, // SilentTracks
    0xaf,   // EncryptedBlock
    0xec,   // Void
    0xbf,   // CRC-32
];

/// Matroska 자막 트랙 종류.
const TRACK_TYPE_SUBTITLE: u64 = 0x11;

/// 읽을 수 있는 글자 자막 형식.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextCodec {
    /// `S_TEXT/UTF8`(SRT 글자).
    Plain,
    /// `S_TEXT/ASS`, `S_TEXT/SSA`.
    Ass,
    /// `S_TEXT/WEBVTT`, `D_WEBVTT/*`.
    WebVtt,
}

impl TextCodec {
    fn from_codec_id(codec: &str) -> Option<Self> {
        match codec {
            "S_TEXT/UTF8" | "S_TEXT/ASCII" => Some(Self::Plain),
            "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => Some(Self::Ass),
            "S_TEXT/WEBVTT" => Some(Self::WebVtt),
            _ if codec.starts_with("D_WEBVTT/") => Some(Self::WebVtt),
            _ => None,
        }
    }
}

/// 영상 안에 든 자막 트랙 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedTrack {
    /// Matroska 트랙 번호.
    pub number: u64,
    /// 트랙 이름. 없으면 빈 문자열이다.
    pub name: String,
    /// 언어 코드(`kor`, `en-US` 등). 모르면(`und`) 빈 문자열이다.
    pub language: String,
    pub codec: TextCodec,
    pub default: bool,
    pub forced: bool,
    pub subtitles: Subtitles,
}

impl EmbeddedTrack {
    /// 자막 메뉴에 보일 이름: `이름 (언어)`, 이름이나 언어 하나, 아니면 `#번호`.
    pub fn label(&self) -> String {
        match (self.name.trim(), self.language.as_str()) {
            ("", "") => format!("#{}", self.number),
            ("", language) => language.to_owned(),
            (name, "") => name.to_owned(),
            (name, language) => format!("{name} ({language})"),
        }
    }

    /// 언어 코드가 `codes`(소문자, `ko`·`kor` 같은 앞부분) 중 하나인지.
    pub fn speaks(&self, codes: &[&str]) -> bool {
        let primary = self
            .language
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        !primary.is_empty() && codes.contains(&primary.as_str())
    }
}

/// 자동으로 켤 트랙. 강제 자막(외국어 구간만)이 아닌 트랙 가운데 선호 언어,
/// 기본 표시 트랙, 처음 트랙 순이다. 강제 자막만 있으면 그 첫 트랙이다.
pub fn preferred_track(tracks: &[EmbeddedTrack], languages: &[&str]) -> Option<usize> {
    let full = |track: &&EmbeddedTrack| !track.forced;
    let position = |pred: &dyn Fn(&EmbeddedTrack) -> bool| tracks.iter().position(pred);
    position(&|track| full(&track) && track.speaks(languages))
        .or_else(|| position(&|track| full(&track) && track.default))
        .or_else(|| position(&|track| full(&track)))
        .or_else(|| (!tracks.is_empty()).then_some(0))
}

/// 확장자로 본 Matroska 파일인지(`mkv`, `webm`, `mk3d`).
pub fn is_matroska(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "mkv" | "webm" | "mk3d"))
}

/// 파일 안의 글자 자막 트랙을 모두 읽는다. 자막이 하나도 없는 트랙은 뺀다.
/// `cancel`이 켜지면 읽기를 멈추고 빈 목록을 돌려준다.
pub fn read_tracks(path: &Path, cancel: &AtomicBool) -> Result<Vec<EmbeddedTrack>, AppError> {
    let file = File::open(path)
        .map_err(|e| AppError::io("Failed to open video", e, ErrorCode::NotFound))?;
    let mut reader = Reader::new(BufReader::with_capacity(256 * 1024, file));
    read_from(&mut reader, cancel).map_err(|error| match error {
        ReadError::Io(e) => AppError::io("Failed to read video", e, ErrorCode::Corrupt),
        ReadError::Invalid(message) => AppError::corrupt(message),
    })
}

#[derive(Debug)]
enum ReadError {
    Io(std::io::Error),
    Invalid(&'static str),
}

impl From<std::io::Error> for ReadError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

type ReadResult<T> = Result<T, ReadError>;

/// 요소 머리: ID, 내용 크기(모르면 `None`), 내용이 시작하는 위치.
#[derive(Clone, Copy, Debug)]
struct Header {
    id: u32,
    size: Option<u64>,
    start: u64,
}

impl Header {
    fn end(&self) -> Option<u64> {
        self.size.map(|size| self.start.saturating_add(size))
    }
}

/// 위치를 세며 읽는 EBML 읽개.
struct Reader<R> {
    inner: R,
    pos: u64,
}

impl<R: Read + Seek> Reader<R> {
    fn new(inner: R) -> Self {
        Self { inner, pos: 0 }
    }

    fn byte(&mut self) -> ReadResult<Option<u8>> {
        let mut one = [0u8];
        loop {
            match self.inner.read(&mut one) {
                Ok(0) => return Ok(None),
                Ok(_) => {
                    self.pos += 1;
                    return Ok(Some(one[0]));
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn exact(&mut self, len: u64) -> ReadResult<Vec<u8>> {
        let mut buf = vec![
            0u8;
            usize::try_from(len)
                .map_err(|_| ReadError::Invalid("Element is too large"))?
        ];
        self.inner.read_exact(&mut buf)?;
        self.pos += len;
        Ok(buf)
    }

    fn skip_to(&mut self, target: u64) -> ReadResult<()> {
        if target > self.pos {
            let delta = i64::try_from(target - self.pos)
                .map_err(|_| ReadError::Invalid("Element is too large"))?;
            self.inner.seek_relative(delta)?;
            self.pos = target;
        }
        Ok(())
    }

    /// 요소 ID(표시 비트 포함, 1~4바이트). 깨끗한 파일 끝이면 `None`.
    fn id(&mut self) -> ReadResult<Option<u32>> {
        let Some(first) = self.byte()? else {
            return Ok(None);
        };
        let len = first.leading_zeros() + 1;
        if len > 4 {
            return Err(ReadError::Invalid("Invalid element ID"));
        }
        let mut id = u32::from(first);
        for _ in 1..len {
            let next = self
                .byte()?
                .ok_or(ReadError::Invalid("Truncated element ID"))?;
            id = (id << 8) | u32::from(next);
        }
        Ok(Some(id))
    }

    /// 가변 길이 정수(표시 비트 제거). 모든 값 비트가 1이면 크기를 모르는 것이다.
    fn vint(&mut self) -> ReadResult<Option<u64>> {
        let first = self
            .byte()?
            .ok_or(ReadError::Invalid("Truncated element size"))?;
        let len = first.leading_zeros() + 1;
        if len > 8 {
            return Err(ReadError::Invalid("Invalid element size"));
        }
        let mask = if len == 8 { 0 } else { 0xffu8 >> len };
        let mut value = u64::from(first & mask);
        let mut all_ones = (first & mask) == mask;
        for _ in 1..len {
            let next = self
                .byte()?
                .ok_or(ReadError::Invalid("Truncated element size"))?;
            all_ones &= next == 0xff;
            value = (value << 8) | u64::from(next);
        }
        Ok((!all_ones).then_some(value))
    }

    fn header(&mut self) -> ReadResult<Option<Header>> {
        let Some(id) = self.id()? else {
            return Ok(None);
        };
        let size = self.vint()?;
        Ok(Some(Header {
            id,
            size,
            start: self.pos,
        }))
    }

    /// 크기를 아는 요소의 내용을 통째로 읽는다.
    fn body(&mut self, header: &Header, limit: u64) -> ReadResult<Vec<u8>> {
        let size = header
            .size
            .ok_or(ReadError::Invalid("Element size is unknown"))?;
        if size > limit {
            return Err(ReadError::Invalid("Element is too large"));
        }
        self.exact(size)
    }
}

/// 메모리에 읽은 요소 내용의 자식들.
fn children(mut data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let (id, id_len) = mem_id(data)?;
        let (size, size_len) = mem_vint(&data[id_len..])?;
        let start = id_len + size_len;
        let size = usize::try_from(size?).ok()?;
        let end = start.checked_add(size).filter(|end| *end <= data.len())?;
        let body = &data[start..end];
        data = &data[end..];
        Some((id, body))
    })
}

fn mem_id(data: &[u8]) -> Option<(u32, usize)> {
    let first = *data.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || data.len() < len {
        return None;
    }
    Some((
        data[..len]
            .iter()
            .fold(0u32, |id, b| (id << 8) | u32::from(*b)),
        len,
    ))
}

/// 메모리의 가변 길이 정수. 크기를 모르면 안쪽 값이 `None`이다.
fn mem_vint(data: &[u8]) -> Option<(Option<u64>, usize)> {
    let first = *data.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || data.len() < len {
        return None;
    }
    let mask = if len == 8 { 0 } else { 0xffu8 >> len };
    let mut value = u64::from(first & mask);
    let mut all_ones = (first & mask) == mask;
    for b in &data[1..len] {
        all_ones &= *b == 0xff;
        value = (value << 8) | u64::from(*b);
    }
    Some(((!all_ones).then_some(value), len))
}

fn uint(data: &[u8]) -> u64 {
    data.iter()
        .take(8)
        .fold(0u64, |value, b| (value << 8) | u64::from(*b))
}

fn text(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).trim().to_owned()
}

/// 블록 내용에 거는 압축.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Compression {
    None,
    Zlib,
    /// 떼어 낸 머리말. 블록 앞에 다시 붙인다.
    HeaderStrip(Vec<u8>),
}

/// 트랙 정보에서 읽은 자막 트랙.
#[derive(Debug)]
struct TrackInfo {
    number: u64,
    name: String,
    language: String,
    codec: TextCodec,
    default: bool,
    forced: bool,
    default_duration_ns: u64,
    compression: Compression,
}

/// 한 블록에서 읽은 자막(트랙 시간 단위).
struct RawCue {
    time: i64,
    duration: Option<u64>,
    text: String,
}

/// TrackEntry 하나를 읽는다. 읽을 수 있는 글자 자막 트랙이 아니면 `None`.
fn parse_track(data: &[u8]) -> Option<TrackInfo> {
    let mut number = 0;
    let mut kind = 0;
    let mut codec_id = String::new();
    let mut name = String::new();
    let mut language = "eng".to_owned();
    let mut bcp47 = None;
    let mut default = true;
    let mut forced = false;
    let mut enabled = true;
    let mut default_duration_ns = 0;
    let mut compression = Compression::None;
    for (id, body) in children(data) {
        match id {
            ID_TRACK_NUMBER => number = uint(body),
            ID_TRACK_TYPE => kind = uint(body),
            ID_CODEC_ID => codec_id = text(body),
            ID_NAME => name = text(body),
            ID_LANGUAGE => language = text(body),
            ID_LANGUAGE_BCP47 => bcp47 = Some(text(body)),
            ID_FLAG_DEFAULT => default = uint(body) != 0,
            ID_FLAG_FORCED => forced = uint(body) != 0,
            ID_FLAG_ENABLED => enabled = uint(body) != 0,
            ID_DEFAULT_DURATION => default_duration_ns = uint(body),
            ID_CONTENT_ENCODINGS => compression = parse_encodings(body)?,
            _ => {}
        }
    }
    let codec = TextCodec::from_codec_id(&codec_id)?;
    if number == 0 || !enabled || (kind != TRACK_TYPE_SUBTITLE && !codec_id.starts_with("D_WEBVTT"))
    {
        return None;
    }
    let mut language = bcp47.filter(|tag| !tag.is_empty()).unwrap_or(language);
    if language.eq_ignore_ascii_case("und") {
        language.clear();
    }
    Some(TrackInfo {
        number,
        name,
        language,
        codec,
        default,
        forced,
        default_duration_ns,
        compression,
    })
}

/// ContentEncodings를 읽는다. 암호화나 모르는 압축이면 `None`(읽지 않는 트랙).
fn parse_encodings(data: &[u8]) -> Option<Compression> {
    let mut result = Compression::None;
    for (id, encoding) in children(data) {
        if id != ID_CONTENT_ENCODING {
            continue;
        }
        let mut kind = 0;
        let mut algo = 0;
        let mut settings = Vec::new();
        for (id, body) in children(encoding) {
            match id {
                ID_CONTENT_ENCODING_TYPE => kind = uint(body),
                ID_CONTENT_COMPRESSION => {
                    for (id, body) in children(body) {
                        match id {
                            ID_CONTENT_COMP_ALGO => algo = uint(body),
                            ID_CONTENT_COMP_SETTINGS => settings = body.to_vec(),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if kind != 0 || result != Compression::None {
            // 암호화했거나 압축을 겹쳐 걸었다.
            return None;
        }
        result = match algo {
            0 => Compression::Zlib,
            3 => Compression::HeaderStrip(settings),
            _ => return None,
        };
    }
    Some(result)
}

fn decompress(data: Vec<u8>, compression: &Compression) -> Option<Vec<u8>> {
    match compression {
        Compression::None => Some(data),
        Compression::HeaderStrip(prefix) => {
            let mut out = prefix.clone();
            out.extend_from_slice(&data);
            Some(out)
        }
        Compression::Zlib => {
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(data.as_slice())
                .take(MAX_BLOCK_BYTES * 4)
                .read_to_end(&mut out)
                .ok()?;
            Some(out)
        }
    }
}

/// 블록 내용을 화면에 보일 글자로 바꾼다.
fn cue_text(payload: &[u8], codec: TextCodec) -> String {
    let raw = subtitle::decode_text(payload)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    match codec {
        TextCodec::Plain | TextCodec::WebVtt => subtitle::clean_text(&raw),
        TextCodec::Ass => {
            // ReadOrder, Layer(Marked), Style, Name, MarginL, MarginR, MarginV, Effect, Text
            let dialogue = raw.splitn(9, ',').nth(8).unwrap_or(&raw);
            subtitle::clean_text(&ass_text(dialogue))
        }
    }
}

/// ASS 글자: `{...}` 서식과 그림 명령을 지우고 `\N`을 줄바꿈으로 바꾼다.
fn ass_text(dialogue: &str) -> String {
    let mut out = String::with_capacity(dialogue.len());
    let mut drawing = false;
    let mut chars = dialogue.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                let mut block = String::new();
                for next in chars.by_ref() {
                    if next == '}' {
                        break;
                    }
                    block.push(next);
                }
                // `\p1` 이상은 그림 모드, `\p0`은 글자로 돌아온다.
                let level = block
                    .rfind("\\p")
                    .and_then(|at| block[at + 2..].chars().next())
                    .and_then(|digit| digit.to_digit(10));
                if let Some(level) = level {
                    drawing = level > 0;
                }
            }
            '\\' if matches!(chars.peek(), Some('N' | 'n')) => {
                chars.next();
                if !drawing {
                    out.push('\n');
                }
            }
            '\\' if chars.peek() == Some(&'h') => {
                chars.next();
                if !drawing {
                    out.push(' ');
                }
            }
            _ if drawing => {}
            _ => out.push(c),
        }
    }
    out
}

/// 자막 트랙과 그 블록 모음.
struct Collected {
    info: TrackInfo,
    cues: Vec<RawCue>,
}

fn read_from<R: Read + Seek>(
    reader: &mut Reader<R>,
    cancel: &AtomicBool,
) -> ReadResult<Vec<EmbeddedTrack>> {
    let ebml = reader.header()?.ok_or(ReadError::Invalid("Empty file"))?;
    if ebml.id != ID_EBML {
        return Err(ReadError::Invalid("Not a Matroska file"));
    }
    reader.skip_to(
        ebml.end()
            .ok_or(ReadError::Invalid("Invalid EBML header"))?,
    )?;
    // EBML 머리 뒤의 Void 등을 건너 Segment를 찾는다.
    let segment = loop {
        let header = reader
            .header()?
            .ok_or(ReadError::Invalid("No Matroska segment"))?;
        if header.id == ID_SEGMENT {
            break header;
        }
        reader.skip_to(
            header
                .end()
                .ok_or(ReadError::Invalid("No Matroska segment"))?,
        )?;
    };
    let segment_end = segment.end();
    let mut scale: u64 = 1_000_000;
    let mut tracks: Option<Vec<Collected>> = None;
    let mut carried: Option<Header> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        if segment_end.is_some_and(|end| reader.pos >= end) {
            break;
        }
        let header = match carried.take() {
            Some(header) => header,
            None => match reader.header() {
                Ok(Some(header)) => header,
                Ok(None) => break,
                // 끝이 잘린 파일은 거기까지 읽은 자막을 쓴다.
                Err(ReadError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
                Err(ReadError::Invalid(_)) if tracks.is_some() => break,
                Err(error) => return Err(error),
            },
        };
        match header.id {
            ID_INFO => {
                let body = reader.body(&header, MAX_HEADER_BYTES)?;
                for (id, value) in children(&body) {
                    if id == ID_TIMESTAMP_SCALE && uint(value) > 0 {
                        scale = uint(value);
                    }
                }
            }
            ID_TRACKS => {
                let body = reader.body(&header, MAX_HEADER_BYTES)?;
                let found: Vec<Collected> = children(&body)
                    .filter(|(id, _)| *id == ID_TRACK_ENTRY)
                    .filter_map(|(_, entry)| parse_track(entry))
                    .map(|info| Collected {
                        info,
                        cues: Vec::new(),
                    })
                    .collect();
                if found.is_empty() {
                    // 글자 자막이 없으면 영상 전체를 훑지 않는다.
                    return Ok(Vec::new());
                }
                tracks = Some(found);
            }
            ID_CLUSTER => {
                let Some(collected) = tracks.as_mut() else {
                    // 트랙 정보가 클러스터 뒤에 있는 파일은 다루지 않는다.
                    return Ok(Vec::new());
                };
                match read_cluster(reader, &header, collected) {
                    Ok(next) => carried = next,
                    Err(ReadError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
                    Err(ReadError::Invalid(_)) => break,
                    Err(error) => return Err(error),
                }
            }
            _ => match header.end() {
                Some(end) => reader.skip_to(end)?,
                // 크기를 모르는 다른 요소는 더 읽을 수 없다.
                None => break,
            },
        }
    }
    let Some(collected) = tracks else {
        return Ok(Vec::new());
    };
    Ok(collected
        .into_iter()
        .filter_map(|track| finish(track, scale))
        .collect())
}

/// Cluster 하나를 읽는다. 크기를 모르는 Cluster가 다음 상위 요소를 만나 끝나면
/// 그 머리를 돌려준다.
fn read_cluster<R: Read + Seek>(
    reader: &mut Reader<R>,
    cluster: &Header,
    tracks: &mut [Collected],
) -> ReadResult<Option<Header>> {
    let end = cluster.end();
    let mut timestamp: i64 = 0;
    loop {
        if end.is_some_and(|end| reader.pos >= end) {
            return Ok(None);
        }
        let Some(header) = reader.header()? else {
            return Ok(None);
        };
        // 크기를 아는 Cluster 안의 모르는 요소는 아래에서 건너뛴다.
        if end.is_none() && !CLUSTER_CHILDREN.contains(&header.id) {
            return Ok(Some(header));
        }
        match header.id {
            ID_CLUSTER_TIMESTAMP => {
                let body = reader.body(&header, 8)?;
                timestamp = i64::try_from(uint(&body)).unwrap_or(i64::MAX);
            }
            ID_SIMPLE_BLOCK => {
                read_block(reader, &header, timestamp, tracks)?;
            }
            ID_BLOCK_GROUP => {
                let group_end = header
                    .end()
                    .ok_or(ReadError::Invalid("Block group size is unknown"))?;
                let mut block: Option<(usize, i64, Vec<u8>)> = None;
                let mut duration = None;
                while reader.pos < group_end {
                    let Some(child) = reader.header()? else {
                        break;
                    };
                    match child.id {
                        ID_BLOCK => block = read_block(reader, &child, timestamp, tracks)?,
                        ID_BLOCK_DURATION => duration = Some(uint(&reader.body(&child, 8)?)),
                        _ => {}
                    }
                    reader.skip_to(child.end().ok_or(ReadError::Invalid("Unknown size"))?)?;
                }
                if let Some((track, time, payload)) = block {
                    push_cue(&mut tracks[track], time, duration, payload);
                }
            }
            _ => {}
        }
        reader.skip_to(header.end().ok_or(ReadError::Invalid("Unknown size"))?)?;
    }
}

/// 블록 머리를 읽고 자막 트랙의 블록이면 내용을 읽는다. SimpleBlock은 바로 담고
/// `None`을, Block은 길이(BlockDuration)를 기다려야 하므로 담지 않고 돌려준다.
fn read_block<R: Read + Seek>(
    reader: &mut Reader<R>,
    header: &Header,
    cluster_time: i64,
    tracks: &mut [Collected],
) -> ReadResult<Option<(usize, i64, Vec<u8>)>> {
    let end = header
        .end()
        .ok_or(ReadError::Invalid("Block size is unknown"))?;
    let number = reader
        .vint()?
        .ok_or(ReadError::Invalid("Invalid block track"))?;
    let Some(index) = tracks.iter().position(|track| track.info.number == number) else {
        return Ok(None);
    };
    let head = reader.exact(3)?;
    let relative = i64::from(i16::from_be_bytes([head[0], head[1]]));
    let lacing = head[2] & 0x06;
    let remaining = end.saturating_sub(reader.pos);
    if lacing != 0 || remaining > MAX_BLOCK_BYTES {
        // 글자 자막은 묶음(lacing)으로 넣지 않는다. 이런 블록은 버린다.
        return Ok(None);
    }
    let payload = reader.exact(remaining)?;
    let time = cluster_time.saturating_add(relative);
    if header.id == ID_SIMPLE_BLOCK {
        push_cue(&mut tracks[index], time, None, payload);
        return Ok(None);
    }
    Ok(Some((index, time, payload)))
}

fn push_cue(track: &mut Collected, time: i64, duration: Option<u64>, payload: Vec<u8>) {
    let Some(payload) = decompress(payload, &track.info.compression) else {
        return;
    };
    let text = cue_text(&payload, track.info.codec);
    track.cues.push(RawCue {
        time,
        duration,
        text,
    });
}

/// 트랙 시간 단위를 ms로 바꾼다.
fn to_ms(value: i128, scale: u64) -> i64 {
    let ms = value * i128::from(scale) / 1_000_000;
    i64::try_from(ms).unwrap_or(if ms < 0 { i64::MIN } else { i64::MAX })
}

fn finish(track: Collected, scale: u64) -> Option<EmbeddedTrack> {
    let Collected { info, mut cues } = track;
    cues.sort_by_key(|cue| cue.time);
    let default_ms = (info.default_duration_ns > 0)
        .then(|| i64::try_from(info.default_duration_ns / 1_000_000).unwrap_or(OPEN_END_MS));
    let starts: Vec<i64> = cues
        .iter()
        .map(|cue| to_ms(i128::from(cue.time), scale))
        .collect();
    let cues: Vec<Cue> = cues
        .into_iter()
        .enumerate()
        .filter(|(_, cue)| !cue.text.is_empty())
        .map(|(i, cue)| {
            let start_ms = starts[i];
            let end_ms = match cue.duration {
                Some(duration) => start_ms.saturating_add(to_ms(i128::from(duration), scale)),
                None => {
                    let next = starts[i + 1..]
                        .iter()
                        .copied()
                        .find(|next| *next > start_ms);
                    let fallback = start_ms.saturating_add(default_ms.unwrap_or(OPEN_END_MS));
                    next.map_or(fallback, |next| next.min(fallback))
                }
            };
            Cue {
                start_ms,
                end_ms,
                text: cue.text,
            }
        })
        .collect();
    let subtitles = Subtitles::from_cues(cues);
    (!subtitles.is_empty()).then_some(EmbeddedTrack {
        number: info.number,
        name: info.name,
        language: info.language,
        codec: info.codec,
        default: info.default,
        forced: info.forced,
        subtitles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    /// EBML 요소 하나(크기는 8바이트 vint로 쓴다).
    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let id_bytes = id.to_be_bytes();
        let skip = id_bytes.iter().position(|b| *b != 0).unwrap_or(3);
        out.extend_from_slice(&id_bytes[skip..]);
        out.push(0x01);
        out.extend_from_slice(&(body.len() as u64).to_be_bytes()[1..]);
        out.extend_from_slice(body);
        out
    }

    /// 크기를 모르는 요소의 머리.
    fn unknown(id: u32) -> Vec<u8> {
        let mut out = id.to_be_bytes().to_vec();
        out.push(0xff);
        out
    }

    fn uint_el(id: u32, value: u64) -> Vec<u8> {
        el(id, &value.to_be_bytes())
    }

    fn block(track: u8, relative: i16, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x80 | track];
        out.extend_from_slice(&relative.to_be_bytes());
        out.push(0x80);
        out.extend_from_slice(payload);
        out
    }

    fn track(number: u64, kind: u64, codec: &str, extra: &[Vec<u8>]) -> Vec<u8> {
        let mut body = [
            uint_el(ID_TRACK_NUMBER, number),
            uint_el(ID_TRACK_TYPE, kind),
            el(ID_CODEC_ID, codec.as_bytes()),
        ]
        .concat();
        for part in extra {
            body.extend_from_slice(part);
        }
        el(ID_TRACK_ENTRY, &body)
    }

    fn file(segment: &[u8], sized: bool) -> Vec<u8> {
        let mut out = el(ID_EBML, &el(0x4282, b"matroska"));
        if sized {
            out.extend(el(ID_SEGMENT, segment));
        } else {
            out.extend(unknown(ID_SEGMENT));
            out.extend_from_slice(segment);
        }
        out
    }

    fn read(bytes: Vec<u8>) -> Vec<EmbeddedTrack> {
        let mut reader = Reader::new(Cursor::new(bytes));
        read_from(&mut reader, &AtomicBool::new(false)).expect("read")
    }

    fn texts(track: &EmbeddedTrack) -> Vec<(i64, i64, &str)> {
        track
            .subtitles
            .cues()
            .iter()
            .map(|cue| (cue.start_ms, cue.end_ms, cue.text.as_str()))
            .collect()
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn reads_srt_and_ass_tracks_with_durations() {
        let tracks = el(
            ID_TRACKS,
            &[
                track(1, 1, "V_MPEG4/ISO/AVC", &[]),
                track(
                    2,
                    0x11,
                    "S_TEXT/UTF8",
                    &[el(ID_LANGUAGE, b"kor"), el(ID_NAME, b"Korean")],
                ),
                track(
                    3,
                    0x11,
                    "S_TEXT/ASS",
                    &[
                        el(ID_LANGUAGE, b"eng"),
                        uint_el(ID_FLAG_DEFAULT, 0),
                        el(0x63a2, b"[Script Info]"),
                    ],
                ),
            ]
            .concat(),
        );
        let cluster = el(
            ID_CLUSTER,
            &[
                uint_el(ID_CLUSTER_TIMESTAMP, 1_000),
                el(ID_SIMPLE_BLOCK, &block(1, 0, &[0u8; 64])),
                el(
                    ID_BLOCK_GROUP,
                    &[
                        el(ID_BLOCK, &block(2, 0, "<i>안녕</i>\n하세요".as_bytes())),
                        uint_el(ID_BLOCK_DURATION, 1_500),
                    ]
                    .concat(),
                ),
                el(
                    ID_BLOCK_GROUP,
                    &[
                        el(
                            ID_BLOCK,
                            &block(3, 500, br"0,0,Default,,0,0,0,,{\i1}Hello\Nworld, again"),
                        ),
                        uint_el(ID_BLOCK_DURATION, 1_000),
                    ]
                    .concat(),
                ),
            ]
            .concat(),
        );
        let info = el(ID_INFO, &uint_el(ID_TIMESTAMP_SCALE, 1_000_000));
        let found = read(file(&[info, tracks, cluster].concat(), true));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].number, 2);
        assert_eq!(found[0].label(), "Korean (kor)");
        assert!(found[0].default && found[0].speaks(&["ko", "kor"]));
        assert_eq!(texts(&found[0]), vec![(1_000, 2_500, "안녕\n하세요")]);
        assert_eq!(found[1].codec, TextCodec::Ass);
        assert!(!found[1].default);
        assert_eq!(
            texts(&found[1]),
            vec![(1_500, 2_500, "Hello\nworld, again")]
        );
    }

    #[test]
    fn simple_blocks_end_at_the_next_cue_and_unknown_sizes_are_read() {
        let tracks = el(
            ID_TRACKS,
            &track(1, 0x11, "S_TEXT/WEBVTT", &[el(ID_LANGUAGE, b"und")]),
        );
        // 크기를 모르는 Cluster 둘. 두 번째 Cluster 머리가 첫 Cluster를 끝낸다.
        let mut segment = tracks;
        segment.extend(unknown(ID_CLUSTER));
        segment.extend(uint_el(ID_CLUSTER_TIMESTAMP, 0));
        segment.extend(el(ID_SIMPLE_BLOCK, &block(1, 100, b"one")));
        segment.extend(el(
            ID_SIMPLE_BLOCK,
            &block(1, 900, b"two &amp; <b>three</b>"),
        ));
        segment.extend(unknown(ID_CLUSTER));
        segment.extend(uint_el(ID_CLUSTER_TIMESTAMP, 20_000));
        segment.extend(el(ID_SIMPLE_BLOCK, &block(1, 0, b"last")));
        let found = read(file(&segment, false));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label(), "#1");
        assert_eq!(
            texts(&found[0]),
            vec![
                (100, 900, "one"),
                (900, 5_900, "two & three"),
                (20_000, 25_000, "last"),
            ]
        );
    }

    #[test]
    fn compressed_tracks_are_unpacked() {
        let zlib_track = track(
            1,
            0x11,
            "S_TEXT/UTF8",
            &[el(
                ID_CONTENT_ENCODINGS,
                &el(
                    ID_CONTENT_ENCODING,
                    &el(ID_CONTENT_COMPRESSION, &uint_el(ID_CONTENT_COMP_ALGO, 0)),
                ),
            )],
        );
        let strip_track = track(
            2,
            0x11,
            "S_TEXT/UTF8",
            &[el(
                ID_CONTENT_ENCODINGS,
                &el(
                    ID_CONTENT_ENCODING,
                    &el(
                        ID_CONTENT_COMPRESSION,
                        &[
                            uint_el(ID_CONTENT_COMP_ALGO, 3),
                            el(ID_CONTENT_COMP_SETTINGS, b"Hel"),
                        ]
                        .concat(),
                    ),
                ),
            )],
        );
        let encrypted = track(
            3,
            0x11,
            "S_TEXT/UTF8",
            &[el(
                ID_CONTENT_ENCODINGS,
                &el(ID_CONTENT_ENCODING, &uint_el(ID_CONTENT_ENCODING_TYPE, 1)),
            )],
        );
        let cluster = el(
            ID_CLUSTER,
            &[
                uint_el(ID_CLUSTER_TIMESTAMP, 0),
                el(
                    ID_BLOCK_GROUP,
                    &[
                        el(ID_BLOCK, &block(1, 0, &zlib("packed".as_bytes()))),
                        uint_el(ID_BLOCK_DURATION, 1_000),
                    ]
                    .concat(),
                ),
                el(
                    ID_BLOCK_GROUP,
                    &[
                        el(ID_BLOCK, &block(2, 0, b"lo")),
                        uint_el(ID_BLOCK_DURATION, 1_000),
                    ]
                    .concat(),
                ),
            ]
            .concat(),
        );
        let tracks = el(ID_TRACKS, &[zlib_track, strip_track, encrypted].concat());
        let found = read(file(&[tracks, cluster].concat(), true));
        assert_eq!(found.len(), 2);
        assert_eq!(texts(&found[0]), vec![(0, 1_000, "packed")]);
        assert_eq!(texts(&found[1]), vec![(0, 1_000, "Hello")]);
    }

    #[test]
    fn files_without_text_subtitles_stop_after_the_track_list() {
        let tracks = el(
            ID_TRACKS,
            &[track(1, 1, "V_VP9", &[]), track(2, 0x11, "S_HDMV/PGS", &[])].concat(),
        );
        // 트랙 정보 뒤는 읽지 않으므로 깨진 바이트가 있어도 된다.
        let segment = [tracks, vec![0x00, 0x00, 0x00]].concat();
        assert!(read(file(&segment, true)).is_empty());
        let mut reader = Reader::new(Cursor::new(b"RIFF....".to_vec()));
        assert!(read_from(&mut reader, &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn cancel_stops_reading() {
        let tracks = el(ID_TRACKS, &track(1, 0x11, "S_TEXT/UTF8", &[]));
        let cluster = el(
            ID_CLUSTER,
            &[
                uint_el(ID_CLUSTER_TIMESTAMP, 0),
                el(ID_SIMPLE_BLOCK, &block(1, 0, b"x")),
            ]
            .concat(),
        );
        let mut reader = Reader::new(Cursor::new(file(&[tracks, cluster].concat(), true)));
        assert!(read_from(&mut reader, &AtomicBool::new(true))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn ass_drawings_and_hard_spaces() {
        assert_eq!(ass_text(r"{\p1}m 0 0 l 10 10{\p0}Hi\hthere"), "Hi there");
        assert_eq!(cue_text(b"1,0,Sign,,0,0,0,,Line", TextCodec::Ass), "Line");
    }

    #[test]
    fn preferred_track_order() {
        let make = |number, language: &str, default, forced| EmbeddedTrack {
            number,
            name: String::new(),
            language: language.into(),
            codec: TextCodec::Plain,
            default,
            forced,
            subtitles: Subtitles::default(),
        };
        let tracks = vec![
            make(1, "kor", false, true),
            make(2, "eng", true, false),
            make(3, "ko-KR", false, false),
        ];
        assert_eq!(preferred_track(&tracks, &["ko", "kor"]), Some(2));
        assert_eq!(preferred_track(&tracks, &["ja", "jpn"]), Some(1));
        assert_eq!(preferred_track(&tracks[..1], &["ja"]), Some(0));
        assert_eq!(preferred_track(&[], &["ko"]), None);
    }

    #[test]
    fn sample_mkv_has_two_embedded_tracks() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/sample-subs.mkv");
        assert!(is_matroska(&path));
        let found = read_tracks(&path, &AtomicBool::new(false)).expect("sample");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].label(), "한국어 (kor)");
        assert_eq!(found[0].codec, TextCodec::Plain);
        assert_eq!(
            found[0].subtitles.text_at(1_000).as_deref(),
            Some("내장 자막 1번")
        );
        assert_eq!(found[1].codec, TextCodec::Ass);
        assert_eq!(
            found[1].subtitles.text_at(1_000).as_deref(),
            Some("Embedded cue 1")
        );
        assert_eq!(preferred_track(&found, &["ko", "kor"]), Some(0));
        assert_eq!(preferred_track(&found, &["en", "eng"]), Some(1));
    }
}
