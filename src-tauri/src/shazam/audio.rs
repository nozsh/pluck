// захват и декодирование аудио из медиапотока вперед от start_sec в PCM 16 kHz mono i16 в памяти:
// HLS (.m3u8, MPEG-TS и fMP4), DASH (.mpd), прямые MP4/MKV через HTTP Range-запросы,
// декодирование через symphonia и опциональный фолбэк на системный ffmpeg через stdout

use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use quick_xml::events::{BytesStart, Event as XmlEvent};
use quick_xml::{Reader as XmlReader, XmlVersion};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Time;
use url::Url;

use crate::i18n;
use crate::shazam::fingerprint::SHAZAM_SAMPLE_RATE;

const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MEDIA_TIMEOUT_SECS: u64 = 15;
// размер одного кешируемого блока для HTTP Range-запросов (256 КиБ)
const RANGE_CHUNK_SIZE: usize = 256 * 1024;
const RANGE_MAX_CACHED_CHUNKS: usize = 64;
// максимальная длительность захвата с небольшим запасом поверх 12 секунд
const MAX_FFMPEG_CAPTURE_SECS: f64 = 13.5;

/// ошибка этапа захвата аудио с выделением неподдерживаемого кодека и отмены
#[derive(Debug)]
pub enum AudioError {
    Cancelled,
    UnsupportedCodec(String),
    Fatal(String),
}

impl AudioError {
    /// преобразует ошибку в локализованную строку для IPC-ответа
    pub fn into_message(self) -> String {
        match self {
            AudioError::Cancelled => i18n::t("backend.shazam.err_cancelled"),
            AudioError::UnsupportedCodec(reason) => {
                i18n::tf("backend.shazam.err_codec_no_ffmpeg", &[("err", &reason)])
            }
            AudioError::Fatal(msg) => msg,
        }
    }
}

/// прогрессивный захватчик аудио: добирает PCM от start_sec до заданных рубежей (3с -> 7с -> 12с)
pub struct AudioCapture {
    stream_url: String,
    headers: HashMap<String, String>,
    start_sec: f64,
    cancel: Arc<AtomicBool>,
    backend: CaptureBackend,
    pcm: Vec<i16>,
    eof: bool,
    tried_ffmpeg: bool,
}

enum CaptureBackend {
    Hls(HlsCaptureState),
    Dash(DashCaptureState),
    Direct(DirectCaptureState),
    Ffmpeg(FfmpegCaptureState),
}

struct HlsCaptureState {
    client: reqwest::Client,
    headers: HeaderMap,
    init_segment: Option<Vec<u8>>,
    segments: Vec<MediaSegment>,
    next_index: usize,
    skip_secs_remaining: f64,
    resampler: StreamingResampler,
}

struct DashCaptureState {
    client: reqwest::Client,
    headers: HeaderMap,
    init_segment: Option<Vec<u8>>,
    segments: Vec<MediaSegment>,
    next_index: usize,
    skip_secs_remaining: f64,
    hint_ext: Option<String>,
    resampler: StreamingResampler,
}

struct DirectCaptureState {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_buf: Vec<f32>,
    resampler: StreamingResampler,
}

struct FfmpegCaptureState {
    child: Child,
    stdout: std::process::ChildStdout,
    carry_byte: Option<u8>,
}

impl Drop for FfmpegCaptureState {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Clone)]
struct MediaSegment {
    url: String,
    duration: f64,
    byte_range: Option<(u64, u64)>,
}

impl AudioCapture {
    /// открывает поток и выбирает pure-Rust движок (HLS/DASH/MP4/MKV) с автофолбэком на ffmpeg
    pub async fn open(
        stream_url: String,
        headers: HashMap<String, String>,
        start_sec: f64,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, AudioError> {
        check_cancel(&cancel)?;
        let start_sec = if start_sec.is_finite() && start_sec > 0.0 {
            start_sec
        } else {
            0.0
        };

        let header_map = build_header_map(&headers);
        let client = build_media_client(&stream_url)?;

        let pure_result =
            open_pure_rust_backend(&client, &stream_url, &header_map, start_sec, &cancel).await;

        match pure_result {
            Ok(backend) => Ok(Self {
                stream_url,
                headers,
                start_sec,
                cancel,
                backend,
                pcm: Vec::with_capacity(SHAZAM_SAMPLE_RATE as usize * 12),
                eof: false,
                tried_ffmpeg: false,
            }),
            Err(AudioError::Cancelled) => Err(AudioError::Cancelled),
            Err(AudioError::Fatal(msg)) => Err(AudioError::Fatal(msg)),
            Err(AudioError::UnsupportedCodec(reason)) => {
                // при неподдерживаемом контейнере/кодеке или отказе Range пробуем системный ffmpeg
                match open_ffmpeg_backend(&stream_url, &headers, start_sec) {
                    Ok(ff) => Ok(Self {
                        stream_url,
                        headers,
                        start_sec,
                        cancel,
                        backend: CaptureBackend::Ffmpeg(ff),
                        pcm: Vec::with_capacity(SHAZAM_SAMPLE_RATE as usize * 12),
                        eof: false,
                        tried_ffmpeg: true,
                    }),
                    Err(None) => Err(AudioError::UnsupportedCodec(reason)),
                    Err(Some(ff_err)) => Err(AudioError::Fatal(ff_err)),
                }
            }
        }
    }

    /// накапливает PCM вперед до target_secs (или до EOF потока)
    pub async fn capture_until(&mut self, target_secs: f64) -> Result<(), AudioError> {
        let target_samples = (target_secs * SHAZAM_SAMPLE_RATE as f64).ceil() as usize;
        if self.pcm.len() >= target_samples || self.eof {
            return Ok(());
        }

        let step_res = self.capture_step(target_samples).await;
        match step_res {
            Ok(()) => Ok(()),
            Err(AudioError::Cancelled) => Err(AudioError::Cancelled),
            Err(AudioError::UnsupportedCodec(reason)) if !self.tried_ffmpeg => {
                // если кодек проявился только на первом сегменте, переключаемся на ffmpeg
                self.tried_ffmpeg = true;
                match open_ffmpeg_backend(&self.stream_url, &self.headers, self.start_sec) {
                    Ok(ff) => {
                        self.pcm.clear();
                        self.eof = false;
                        self.backend = CaptureBackend::Ffmpeg(ff);
                        self.capture_step(target_samples).await
                    }
                    Err(None) => Err(AudioError::UnsupportedCodec(reason)),
                    Err(Some(ff_err)) => Err(AudioError::Fatal(ff_err)),
                }
            }
            Err(err) => Err(err),
        }
    }

    /// накопленные сэмплы PCM 16 kHz mono i16
    pub fn samples(&self) -> &[i16] {
        &self.pcm
    }

    /// длительность уже декодированного аудио в секундах
    pub fn duration_secs(&self) -> f64 {
        self.pcm.len() as f64 / SHAZAM_SAMPLE_RATE as f64
    }

    /// достигнут ли естественный конец потока
    pub fn is_eof(&self) -> bool {
        self.eof
    }

    async fn capture_step(&mut self, target_samples: usize) -> Result<(), AudioError> {
        match &mut self.backend {
            CaptureBackend::Hls(state) => {
                while self.pcm.len() < target_samples {
                    check_cancel(&self.cancel)?;
                    if state.next_index >= state.segments.len() {
                        self.eof = true;
                        break;
                    }
                    let seg = state.segments[state.next_index].clone();
                    state.next_index += 1;

                    let raw = fetch_segment_bytes(
                        &state.client,
                        &seg.url,
                        &state.headers,
                        seg.byte_range,
                        &self.cancel,
                    )
                    .await?;

                    let decoded = decode_hls_segment(
                        &raw,
                        state.init_segment.as_deref(),
                        &mut state.resampler,
                        &self.cancel,
                    )?;

                    append_with_skip(&mut self.pcm, &decoded, &mut state.skip_secs_remaining);
                }
                Ok(())
            }
            CaptureBackend::Dash(state) => {
                while self.pcm.len() < target_samples {
                    check_cancel(&self.cancel)?;
                    if state.next_index >= state.segments.len() {
                        self.eof = true;
                        break;
                    }
                    let seg = state.segments[state.next_index].clone();
                    state.next_index += 1;

                    let raw = fetch_segment_bytes(
                        &state.client,
                        &seg.url,
                        &state.headers,
                        seg.byte_range,
                        &self.cancel,
                    )
                    .await?;

                    let mut combined = Vec::with_capacity(
                        state.init_segment.as_ref().map_or(0, Vec::len) + raw.len(),
                    );
                    if let Some(init) = &state.init_segment {
                        combined.extend_from_slice(init);
                    }
                    combined.extend_from_slice(&raw);

                    let decoded = decode_bytes_with_symphonia(
                        combined,
                        state.hint_ext.as_deref(),
                        &mut state.resampler,
                        &self.cancel,
                    )?;

                    append_with_skip(&mut self.pcm, &decoded, &mut state.skip_secs_remaining);
                }
                Ok(())
            }
            CaptureBackend::Direct(_) => {
                // декодирование и HTTP Range-чтение блокирующие, выносим их в spawn_blocking
                let cancel = self.cancel.clone();
                let needed = target_samples.saturating_sub(self.pcm.len());
                let mut state = match std::mem::replace(
                    &mut self.backend,
                    CaptureBackend::Hls(empty_hls_placeholder()),
                ) {
                    CaptureBackend::Direct(s) => s,
                    _ => unreachable!(),
                };

                let join_res = tokio::task::spawn_blocking(move || {
                    let mut out = Vec::with_capacity(needed);
                    let mut eof = false;
                    let res =
                        decode_direct_packets(&mut state, needed, &mut out, &mut eof, &cancel);
                    (state, out, eof, res)
                })
                .await
                .map_err(|e| AudioError::Fatal(e.to_string()))?;

                let (state_back, out, eof, res) = join_res;
                self.backend = CaptureBackend::Direct(state_back);
                self.pcm.extend_from_slice(&out);
                if eof {
                    self.eof = true;
                }
                res
            }
            CaptureBackend::Ffmpeg(_) => {
                let cancel = self.cancel.clone();
                let needed = target_samples.saturating_sub(self.pcm.len());
                let has_prior_samples = !self.pcm.is_empty();
                let mut state = match std::mem::replace(
                    &mut self.backend,
                    CaptureBackend::Hls(empty_hls_placeholder()),
                ) {
                    CaptureBackend::Ffmpeg(s) => s,
                    _ => unreachable!(),
                };

                let join_res = tokio::task::spawn_blocking(move || {
                    let mut out = Vec::with_capacity(needed);
                    let mut eof = false;
                    let res = read_ffmpeg_samples(
                        &mut state,
                        needed,
                        has_prior_samples,
                        &mut out,
                        &mut eof,
                        &cancel,
                    );
                    (state, out, eof, res)
                })
                .await
                .map_err(|e| AudioError::Fatal(e.to_string()))?;

                let (state_back, out, eof, res) = join_res;
                self.backend = CaptureBackend::Ffmpeg(state_back);
                self.pcm.extend_from_slice(&out);
                if eof {
                    self.eof = true;
                }
                res
            }
        }
    }
}

fn empty_hls_placeholder() -> HlsCaptureState {
    HlsCaptureState {
        client: reqwest::Client::new(),
        headers: HeaderMap::new(),
        init_segment: None,
        segments: Vec::new(),
        next_index: 0,
        skip_secs_remaining: 0.0,
        resampler: StreamingResampler::new(),
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), AudioError> {
    if cancel.load(Ordering::Acquire) {
        Err(AudioError::Cancelled)
    } else {
        Ok(())
    }
}

// отдельный HTTP-клиент для медиапотоков: никогда не применяет use_proxy/proxy.list из init.conf
fn build_media_client(stream_url: &str) -> Result<reqwest::Client, AudioError> {
    let is_local = Url::parse(stream_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| h == "127.0.0.1" || h == "localhost" || h == "::1");

    let mut builder = reqwest::Client::builder()
        .user_agent(BROWSER_UA)
        .timeout(Duration::from_secs(MEDIA_TIMEOUT_SECS));

    if is_local {
        builder = builder.no_proxy();
    }

    builder
        .build()
        .map_err(|e| AudioError::Fatal(i18n::tf("backend.shazam.err_http_client", &[("err", &e)])))
}

// собирает безопасный набор HTTP-заголовков для балансеров
fn build_header_map(headers: &HashMap<String, String>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.trim().as_bytes()),
            HeaderValue::from_str(v.trim()),
        ) {
            map.insert(name, val);
        }
    }
    map
}

// добавляет декодированные сэмплы, пропуская начальный сдвиг внутри первого сегмента
fn append_with_skip(dst: &mut Vec<i16>, decoded: &[i16], skip_secs_remaining: &mut f64) {
    if *skip_secs_remaining > 0.0 {
        let skip_samples = (*skip_secs_remaining * SHAZAM_SAMPLE_RATE as f64).round() as usize;
        if skip_samples >= decoded.len() {
            *skip_secs_remaining -= decoded.len() as f64 / SHAZAM_SAMPLE_RATE as f64;
            return;
        }
        *skip_secs_remaining = 0.0;
        dst.extend_from_slice(&decoded[skip_samples..]);
    } else {
        dst.extend_from_slice(decoded);
    }
}

// определяет формат потока (HLS, DASH или прямой контейнер) и инициализирует pure-Rust захват
async fn open_pure_rust_backend(
    client: &reqwest::Client,
    stream_url: &str,
    headers: &HeaderMap,
    start_sec: f64,
    cancel: &Arc<AtomicBool>,
) -> Result<CaptureBackend, AudioError> {
    let lower = stream_url.to_ascii_lowercase();
    let looks_dash = lower.contains(".mpd") || lower.contains("manifest.mpd");
    let looks_hls = lower.contains(".m3u8") || lower.contains("m3u8") || lower.contains("/hls/");

    if looks_dash {
        let state = open_dash_backend(client, stream_url, headers, start_sec, cancel).await?;
        return Ok(CaptureBackend::Dash(state));
    }

    if looks_hls {
        let state = open_hls_backend(client, stream_url, headers, start_sec, cancel).await?;
        return Ok(CaptureBackend::Hls(state));
    }

    // для неочевидного URL проверяем первый блок через Range-запрос (он же пойдет в кеш)
    let probe = probe_initial_chunk(client, stream_url, headers, cancel).await?;
    let ct = probe
        .content_type
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let head = String::from_utf8_lossy(&probe.first_chunk[..probe.first_chunk.len().min(512)]);
    let head_trimmed = head.trim_start_matches('\u{feff}').trim_start();

    if ct.contains("dash+xml") || head_trimmed.starts_with("<MPD") || head_trimmed.contains("<MPD ")
    {
        let state = open_dash_backend(client, stream_url, headers, start_sec, cancel).await?;
        return Ok(CaptureBackend::Dash(state));
    }

    if ct.contains("mpegurl") || ct.contains("hls") || head_trimmed.starts_with("#EXTM3U") {
        let state = open_hls_backend(client, stream_url, headers, start_sec, cancel).await?;
        return Ok(CaptureBackend::Hls(state));
    }

    open_direct_backend(
        client.clone(),
        stream_url.to_string(),
        headers.clone(),
        probe,
        start_sec,
        cancel.clone(),
    )
    .await
}

// загрузка текста манифеста (HLS/DASH) с проверкой отмены
async fn fetch_text(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    cancel: &AtomicBool,
) -> Result<(String, String), AudioError> {
    check_cancel(cancel)?;
    let resp = client
        .get(url)
        .headers(headers.clone())
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|e| {
            AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
        })?
        .error_for_status()
        .map_err(|e| {
            AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
        })?;

    let final_url = resp.url().to_string();
    check_cancel(cancel)?;
    let text = resp.text().await.map_err(|e| {
        AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
    })?;
    Ok((final_url, text))
}

// скачивает сегмент HLS/DASH целиком или по byte-range
async fn fetch_segment_bytes(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    byte_range: Option<(u64, u64)>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, AudioError> {
    check_cancel(cancel)?;
    let mut req = client.get(url).headers(headers.clone());
    if let Some((start, len)) = byte_range {
        if len > 0 {
            let end = start + len - 1;
            req = req.header(reqwest::header::RANGE, format!("bytes={start}-{end}"));
        }
    }

    let resp = req
        .send()
        .await
        .map_err(|e| {
            AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
        })?
        .error_for_status()
        .map_err(|e| {
            AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
        })?;

    check_cancel(cancel)?;
    let bytes = resp.bytes().await.map_err(|e| {
        AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
    })?;
    Ok(bytes.to_vec())
}

// разрешает относительный URL относительно базового адреса плейлиста/манифеста
fn resolve_url(base: &str, relative: &str) -> String {
    let trimmed = relative.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }
    if let Ok(base_url) = Url::parse(base) {
        if let Ok(joined) = base_url.join(trimmed) {
            return joined.to_string();
        }
    }
    trimmed.to_string()
}

// ---------- HLS (.m3u8) ----------

// разбирает атрибуты вида KEY="VAL",KEY2=123 в тегах #EXT-X-*
fn parse_m3u8_attrs(line: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some((_, rest)) = line.split_once(':') else {
        return map;
    };
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            break;
        }
        let key = rest[key_start..i].trim().to_ascii_uppercase();
        i += 1;

        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let s = rest[val_start..i].to_string();
            if i < bytes.len() {
                i += 1;
            }
            s
        } else {
            let val_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            rest[val_start..i].trim().to_string()
        };
        map.insert(key, val);
    }
    map
}

// выбирает аудио-плейлист или вариант с наименьшим битрейтом из мастер-плейлиста HLS
fn pick_hls_media_playlist(master_url: &str, text: &str) -> Option<String> {
    let mut default_audio: Option<String> = None;
    let mut first_audio: Option<String> = None;
    let mut lowest_variant: Option<(u64, String)> = None;
    let mut pending_bw: Option<u64> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-MEDIA:") {
            let attrs = parse_m3u8_attrs(line);
            if attrs.get("TYPE").map(String::as_str) == Some("AUDIO") {
                if let Some(uri) = attrs.get("URI").filter(|u| !u.is_empty()) {
                    let resolved = resolve_url(master_url, uri);
                    if first_audio.is_none() {
                        first_audio = Some(resolved.clone());
                    }
                    if attrs.get("DEFAULT").map(String::as_str) == Some("YES")
                        || attrs.get("AUTOSELECT").map(String::as_str) == Some("YES")
                    {
                        if default_audio.is_none() {
                            default_audio = Some(resolved);
                        }
                    }
                }
            }
            continue;
        }
        if line.starts_with("#EXT-X-STREAM-INF:") {
            let attrs = parse_m3u8_attrs(line);
            let bw = attrs
                .get("BANDWIDTH")
                .and_then(|b| b.parse::<u64>().ok())
                .unwrap_or(u64::MAX);
            pending_bw = Some(bw);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(bw) = pending_bw.take() {
            let resolved = resolve_url(master_url, line);
            if lowest_variant
                .as_ref()
                .is_none_or(|(best_bw, _)| bw < *best_bw)
            {
                lowest_variant = Some((bw, resolved));
            }
        }
    }

    default_audio
        .or(first_audio)
        .or_else(|| lowest_variant.map(|(_, u)| u))
}

// парсит BYTERANGE вида length[@offset]
fn parse_byterange(raw: &str, prev_end: u64) -> Option<(u64, u64)> {
    let trimmed = raw.trim().trim_matches('"');
    if let Some((len_s, off_s)) = trimmed.split_once('@') {
        let len = len_s.parse::<u64>().ok()?;
        let off = off_s.parse::<u64>().ok()?;
        Some((off, len))
    } else {
        let len = trimmed.parse::<u64>().ok()?;
        Some((prev_end, len))
    }
}

async fn open_hls_backend(
    client: &reqwest::Client,
    stream_url: &str,
    headers: &HeaderMap,
    start_sec: f64,
    cancel: &AtomicBool,
) -> Result<HlsCaptureState, AudioError> {
    let (mut playlist_url, mut text) = fetch_text(client, stream_url, headers, cancel).await?;

    // если это мастер-плейлист, спускаемся на отдельную аудио-дорожку или легкий вариант
    if text.contains("#EXT-X-STREAM-INF") || text.contains("#EXT-X-MEDIA:") {
        if let Some(media_url) = pick_hls_media_playlist(&playlist_url, &text) {
            let (u, t) = fetch_text(client, &media_url, headers, cancel).await?;
            playlist_url = u;
            text = t;
        }
    }

    let mut init_info: Option<(String, Option<(u64, u64)>)> = None;
    let mut segments: Vec<MediaSegment> = Vec::new();
    let mut next_duration: f64 = 0.0;
    let mut next_byterange: Option<(u64, u64)> = None;
    let mut prev_range_end: u64 = 0;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-KEY:") {
            let attrs = parse_m3u8_attrs(line);
            if let Some(method) = attrs.get("METHOD") {
                if !method.eq_ignore_ascii_case("NONE") {
                    // зашифрованный HLS передаем в фолбэк ffmpeg
                    return Err(AudioError::UnsupportedCodec(format!(
                        "encrypted HLS ({method})"
                    )));
                }
            }
            continue;
        }
        if line.starts_with("#EXT-X-MAP:") {
            let attrs = parse_m3u8_attrs(line);
            if let Some(uri) = attrs.get("URI") {
                let br = attrs.get("BYTERANGE").and_then(|r| parse_byterange(r, 0));
                init_info = Some((resolve_url(&playlist_url, uri), br));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let dur_str = rest.split(',').next().unwrap_or("0").trim();
            next_duration = dur_str.parse::<f64>().unwrap_or(0.0).max(0.0);
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            if let Some((off, len)) = parse_byterange(rest, prev_range_end) {
                next_byterange = Some((off, len));
                prev_range_end = off + len;
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        segments.push(MediaSegment {
            url: resolve_url(&playlist_url, line),
            duration: if next_duration > 0.0 {
                next_duration
            } else {
                4.0
            },
            byte_range: next_byterange.take(),
        });
        next_duration = 0.0;
    }

    if segments.is_empty() {
        return Err(AudioError::Fatal(i18n::t(
            "backend.shazam.err_empty_playlist",
        )));
    }

    let init_segment = if let Some((url, br)) = init_info {
        Some(fetch_segment_bytes(client, &url, headers, br, cancel).await?)
    } else {
        None
    };

    // находим стартовый сегмент и смещение внутри него по сумме #EXTINF
    let (start_idx, intra_offset) = locate_segment_at(&segments, start_sec);

    Ok(HlsCaptureState {
        client: client.clone(),
        headers: headers.clone(),
        init_segment,
        segments,
        next_index: start_idx,
        skip_secs_remaining: intra_offset,
        resampler: StreamingResampler::new(),
    })
}

// вычисляет индекс сегмента и остаток секунд внутри него для заданного start_sec
fn locate_segment_at(segments: &[MediaSegment], start_sec: f64) -> (usize, f64) {
    let mut acc = 0.0;
    for (idx, seg) in segments.iter().enumerate() {
        let next_acc = acc + seg.duration;
        if start_sec < next_acc {
            return (idx, (start_sec - acc).max(0.0));
        }
        acc = next_acc;
    }
    // если start_sec в самом конце, берем последний сегмент (даст корректный EOF)
    (segments.len(), 0.0)
}

// декодирует HLS-сегмент: fMP4 (с init-сегментом), чистый ADTS/AAC или MPEG-TS
fn decode_hls_segment(
    raw: &[u8],
    init_segment: Option<&[u8]>,
    resampler: &mut StreamingResampler,
    cancel: &AtomicBool,
) -> Result<Vec<i16>, AudioError> {
    // fMP4-сегмент (с #EXT-X-MAP или с боксами styp/moof/ftyp)
    if init_segment.is_some() || looks_like_mp4(raw) {
        let mut buf = Vec::with_capacity(init_segment.map_or(0, <[u8]>::len) + raw.len());
        if let Some(init) = init_segment {
            buf.extend_from_slice(init);
        }
        buf.extend_from_slice(raw);
        return decode_bytes_with_symphonia(buf, Some("mp4"), resampler, cancel);
    }

    // сырой ADTS (сигнатура 0xFFFx) или ID3+ADTS
    if looks_like_adts(raw) {
        return decode_bytes_with_symphonia(raw.to_vec(), Some("aac"), resampler, cancel);
    }

    // MPEG-TS: извлекаем аудиопоток из TS-пакетов (ADTS/AAC или MP3)
    if looks_like_mpeg_ts(raw) {
        let (audio_bytes, ext) = demux_mpeg_ts_audio(raw)?;
        return decode_bytes_with_symphonia(audio_bytes, Some(ext), resampler, cancel);
    }

    decode_bytes_with_symphonia(raw.to_vec(), None, resampler, cancel)
}

fn looks_like_mp4(data: &[u8]) -> bool {
    if data.len() < 8 {
        return false;
    }
    matches!(&data[4..8], b"ftyp" | b"styp" | b"moof" | b"moov" | b"sidx")
}

fn looks_like_adts(data: &[u8]) -> bool {
    if data.len() >= 2 && data[0] == 0xFF && (data[1] & 0xF0) == 0xF0 {
        return true;
    }
    data.len() >= 3 && &data[..3] == b"ID3"
}

fn looks_like_mpeg_ts(data: &[u8]) -> bool {
    data.len() >= 188 * 2 && data[0] == 0x47 && data[188] == 0x47
}

// минимальный pure-Rust демуксер MPEG-TS: разбирает PAT/PMT и вытаскивает PES-нагрузку аудио-PID
fn demux_mpeg_ts_audio(data: &[u8]) -> Result<(Vec<u8>, &'static str), AudioError> {
    let mut offset = 0;
    // ищем первую синхрограницу 0x47
    while offset + 376 <= data.len() {
        if data[offset] == 0x47 && data[offset + 188] == 0x47 {
            break;
        }
        offset += 1;
    }

    let mut pmt_pid: Option<u16> = None;
    let mut audio_pid: Option<u16> = None;
    let mut audio_stream_type: u8 = 0;

    // первый проход: определяем PMT PID и аудио-PID
    let mut pos = offset;
    while pos + 188 <= data.len() {
        let pkt = &data[pos..pos + 188];
        pos += 188;
        if pkt[0] != 0x47 {
            continue;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let afc = (pkt[3] >> 4) & 0x03;
        if afc == 0 || afc == 2 {
            continue;
        }
        let mut payload_start = 4usize;
        if afc == 3 {
            let adapt_len = pkt[4] as usize;
            payload_start = 5 + adapt_len;
        }
        if payload_start >= 188 {
            continue;
        }
        let payload = &pkt[payload_start..];

        if pid == 0 && pusi && pmt_pid.is_none() {
            if let Some(found_pmt) = parse_pat(payload) {
                pmt_pid = Some(found_pmt);
            }
        } else if pmt_pid == Some(pid) && pusi {
            if let Some((a_pid, s_type)) = parse_pmt_audio(payload) {
                audio_pid = Some(a_pid);
                audio_stream_type = s_type;
                break;
            }
        }
    }

    let Some(target_pid) = audio_pid else {
        return Err(AudioError::UnsupportedCodec(
            "MPEG-TS audio track not found".to_string(),
        ));
    };

    // поддерживаем ADTS AAC (0x0F) и MPEG Audio (0x03/0x04); для AC3/EAC3/DTS отдаем в фолбэк ffmpeg
    let ext = match audio_stream_type {
        0x0F => "aac",
        0x03 | 0x04 => "mp3",
        other => {
            return Err(AudioError::UnsupportedCodec(format!(
                "MPEG-TS audio stream type 0x{other:02X}"
            )));
        }
    };

    // второй проход: собираем PES-пакеты выбранного аудио-PID и снимаем PES-заголовки
    let mut audio_out = Vec::with_capacity(data.len() / 8);
    let mut pes_buf: Vec<u8> = Vec::new();
    let mut in_pes = false;

    let mut pos = offset;
    while pos + 188 <= data.len() {
        let pkt = &data[pos..pos + 188];
        pos += 188;
        if pkt[0] != 0x47 {
            continue;
        }
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        if pid != target_pid {
            continue;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let afc = (pkt[3] >> 4) & 0x03;
        if afc == 0 || afc == 2 {
            continue;
        }
        let mut payload_start = 4usize;
        if afc == 3 {
            let adapt_len = pkt[4] as usize;
            payload_start = 5 + adapt_len;
        }
        if payload_start >= 188 {
            continue;
        }
        let payload = &pkt[payload_start..];

        if pusi {
            if in_pes && !pes_buf.is_empty() {
                strip_pes_header_into(&pes_buf, &mut audio_out);
                pes_buf.clear();
            }
            in_pes = true;
        }
        if in_pes {
            pes_buf.extend_from_slice(payload);
        }
    }

    if in_pes && !pes_buf.is_empty() {
        strip_pes_header_into(&pes_buf, &mut audio_out);
    }

    if audio_out.is_empty() {
        return Err(AudioError::UnsupportedCodec(
            "MPEG-TS empty audio elementary stream".to_string(),
        ));
    }

    Ok((audio_out, ext))
}

fn parse_pat(payload: &[u8]) -> Option<u16> {
    if payload.is_empty() {
        return None;
    }
    let pointer = payload[0] as usize;
    let sec = payload.get(1 + pointer..)?;
    if sec.len() < 12 || sec[0] != 0x00 {
        return None;
    }
    let section_len = (((sec[1] & 0x0F) as usize) << 8) | (sec[2] as usize);
    let end = (3 + section_len).saturating_sub(4).min(sec.len());
    let mut i = 8;
    while i + 4 <= end {
        let program_num = ((sec[i] as u16) << 8) | (sec[i + 1] as u16);
        let pid = (((sec[i + 2] & 0x1F) as u16) << 8) | (sec[i + 3] as u16);
        if program_num != 0 {
            return Some(pid);
        }
        i += 4;
    }
    None
}

fn parse_pmt_audio(payload: &[u8]) -> Option<(u16, u8)> {
    if payload.is_empty() {
        return None;
    }
    let pointer = payload[0] as usize;
    let sec = payload.get(1 + pointer..)?;
    if sec.len() < 16 || sec[0] != 0x02 {
        return None;
    }
    let section_len = (((sec[1] & 0x0F) as usize) << 8) | (sec[2] as usize);
    let program_info_len = (((sec[10] & 0x0F) as usize) << 8) | (sec[11] as usize);
    let end = (3 + section_len).saturating_sub(4).min(sec.len());
    let mut i = 12 + program_info_len;

    let mut fallback: Option<(u16, u8)> = None;
    while i + 5 <= end {
        let stream_type = sec[i];
        let elem_pid = (((sec[i + 1] & 0x1F) as u16) << 8) | (sec[i + 2] as u16);
        let es_info_len = (((sec[i + 3] & 0x0F) as usize) << 8) | (sec[i + 4] as usize);
        i += 5 + es_info_len;

        // отдаем приоритет поддерживаемым ADTS AAC и MPEG Audio
        if matches!(stream_type, 0x0F | 0x03 | 0x04) {
            return Some((elem_pid, stream_type));
        }
        // запоминаем неподдерживаемые аудио-типы (AC3/EAC3/LATM/DTS) для фолбэка
        if matches!(
            stream_type,
            0x11 | 0x81 | 0x82 | 0x83 | 0x84 | 0x85 | 0x86 | 0x87
        ) && fallback.is_none()
        {
            fallback = Some((elem_pid, stream_type));
        }
    }
    fallback
}

fn strip_pes_header_into(pes: &[u8], out: &mut Vec<u8>) {
    if pes.len() < 9 || pes[0] != 0x00 || pes[1] != 0x00 || pes[2] != 0x01 {
        return;
    }
    let header_data_len = pes[8] as usize;
    let data_start = 9 + header_data_len;
    if data_start < pes.len() {
        out.extend_from_slice(&pes[data_start..]);
    }
}

// ---------- DASH (.mpd) ----------

#[derive(Default, Clone)]
struct DashTemplate {
    initialization: Option<String>,
    media: Option<String>,
    timescale: u64,
    duration: Option<u64>,
    start_number: u64,
    timeline: Vec<(Option<u64>, u64, i64)>,
}

#[derive(Default, Clone)]
struct DashRep {
    id: String,
    codecs: String,
    mime_type: String,
    bandwidth: u64,
    base_url: Option<String>,
    template: Option<DashTemplate>,
    init_url: Option<String>,
    segment_urls: Vec<(String, Option<(u64, u64)>)>,
    segment_duration: f64,
}

fn xml_attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == name {
            if let Ok(v) = attr.normalized_value(XmlVersion::Implicit1_0) {
                return Some(v.into_owned());
            }
        }
    }
    None
}

// парсит ISO 8601 длительность вида PT1H23M45.5S в секунды
fn parse_iso8601_duration(raw: &str) -> Option<f64> {
    let s = raw.trim().strip_prefix("PT")?;
    let mut total = 0.0;
    let mut num = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
        } else {
            let val = num.parse::<f64>().ok()?;
            num.clear();
            match ch {
                'H' | 'h' => total += val * 3600.0,
                'M' | 'm' => total += val * 60.0,
                'S' | 's' => total += val,
                _ => {}
            }
        }
    }
    (total > 0.0).then_some(total)
}

// заменяет плейсхолдеры DASH ($RepresentationID$, $Number$, $Time$, включая форматирование %05d)
fn expand_dash_template(tpl: &str, rep_id: &str, number: Option<u64>, time: Option<u64>) -> String {
    let mut out = tpl.replace("$RepresentationID$", rep_id);
    if let Some(n) = number {
        out = replace_dash_numeric_token(&out, "Number", n);
    }
    if let Some(t) = time {
        out = replace_dash_numeric_token(&out, "Time", t);
    }
    out.replace("$$", "$")
}

fn replace_dash_numeric_token(input: &str, token: &str, value: u64) -> String {
    let plain = format!("${token}$");
    let mut s = input.replace(&plain, &value.to_string());
    let prefix = format!("${token}%");
    while let Some(start) = s.find(&prefix) {
        let after = &s[start + prefix.len()..];
        let Some(end_rel) = after.find('$') else {
            break;
        };
        let fmt = &after[..end_rel];
        let width = fmt
            .trim_start_matches('0')
            .trim_end_matches('d')
            .parse::<usize>()
            .unwrap_or(0);
        let formatted = if width > 0 {
            format!("{value:0width$}")
        } else {
            value.to_string()
        };
        s.replace_range(start..start + prefix.len() + end_rel + 1, &formatted);
    }
    s
}

async fn open_dash_backend(
    client: &reqwest::Client,
    stream_url: &str,
    headers: &HeaderMap,
    start_sec: f64,
    cancel: &AtomicBool,
) -> Result<DashCaptureState, AudioError> {
    let (mpd_url, xml) = fetch_text(client, stream_url, headers, cancel).await?;

    let mut reader = XmlReader::from_str(&xml);
    reader.config_mut().trim_text(true);

    let mut mpd_duration: Option<f64> = None;
    let mut mpd_base_url: Option<String> = None;
    let mut period_base_url: Option<String> = None;

    let mut in_audio_adaptation = false;
    let mut adapt_mime = String::new();
    let mut adapt_codecs = String::new();
    let mut adapt_base_url: Option<String> = None;
    let mut adapt_template: Option<DashTemplate> = None;

    let mut current_rep: Option<DashRep> = None;
    let mut current_template: Option<DashTemplate> = None;
    let mut in_segment_list = false;
    let mut seg_list_timescale: u64 = 1;
    let mut seg_list_duration: u64 = 0;

    let mut in_base_url = false;
    let mut base_url_scope: u8 = 0; // 0=mpd, 1=period, 2=adapt, 3=rep

    let mut audio_reps: Vec<DashRep> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(ref e)) => match e.name().as_ref() {
                "MPD" => {
                    mpd_duration = xml_attr(e, "mediaPresentationDuration")
                        .and_then(|d| parse_iso8601_duration(&d));
                }
                "Period" => {
                    period_base_url = None;
                }
                "AdaptationSet" => {
                    adapt_mime = xml_attr(e, "mimeType").unwrap_or_default();
                    adapt_codecs = xml_attr(e, "codecs").unwrap_or_default();
                    let content_type = xml_attr(e, "contentType").unwrap_or_default();
                    in_audio_adaptation = adapt_mime.starts_with("audio/")
                        || content_type.eq_ignore_ascii_case("audio");
                    adapt_base_url = None;
                    adapt_template = None;
                }
                "Representation" if in_audio_adaptation => {
                    let mime = xml_attr(e, "mimeType").unwrap_or_else(|| adapt_mime.clone());
                    let codecs = xml_attr(e, "codecs").unwrap_or_else(|| adapt_codecs.clone());
                    current_rep = Some(DashRep {
                        id: xml_attr(e, "id").unwrap_or_default(),
                        codecs,
                        mime_type: mime,
                        bandwidth: xml_attr(e, "bandwidth")
                            .and_then(|b| b.parse().ok())
                            .unwrap_or(0),
                        base_url: None,
                        template: adapt_template.clone(),
                        init_url: None,
                        segment_urls: Vec::new(),
                        segment_duration: 4.0,
                    });
                }
                "SegmentTemplate" if in_audio_adaptation => {
                    current_template = Some(parse_segment_template_attrs(e));
                }
                "SegmentList" if in_audio_adaptation => {
                    in_segment_list = true;
                    seg_list_timescale = xml_attr(e, "timescale")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1)
                        .max(1);
                    seg_list_duration = xml_attr(e, "duration")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                }
                "S" if current_template.is_some() => {
                    push_timeline_s(current_template.as_mut().unwrap(), e);
                }
                "Initialization" if in_segment_list => {
                    if let (Some(rep), Some(src)) = (current_rep.as_mut(), xml_attr(e, "sourceURL"))
                    {
                        rep.init_url = Some(src);
                    }
                }
                "SegmentURL" if in_segment_list => {
                    if let (Some(rep), Some(media)) = (current_rep.as_mut(), xml_attr(e, "media")) {
                        let br = xml_attr(e, "mediaRange").and_then(|r| parse_dash_range(&r));
                        rep.segment_urls.push((media, br));
                        if seg_list_duration > 0 {
                            rep.segment_duration =
                                seg_list_duration as f64 / seg_list_timescale as f64;
                        }
                    }
                }
                "BaseURL" => {
                    in_base_url = true;
                    base_url_scope = if current_rep.is_some() {
                        3
                    } else if in_audio_adaptation {
                        2
                    } else if mpd_base_url.is_some() || period_base_url.is_some() {
                        1
                    } else {
                        0
                    };
                }
                _ => {}
            },
            Ok(XmlEvent::Empty(ref e)) => match e.name().as_ref() {
                "SegmentTemplate" if in_audio_adaptation => {
                    let tpl = parse_segment_template_attrs(e);
                    if let Some(rep) = current_rep.as_mut() {
                        rep.template = Some(tpl);
                    } else {
                        adapt_template = Some(tpl);
                    }
                }
                "S" if current_template.is_some() => {
                    push_timeline_s(current_template.as_mut().unwrap(), e);
                }
                "Initialization" if in_segment_list => {
                    if let (Some(rep), Some(src)) = (current_rep.as_mut(), xml_attr(e, "sourceURL"))
                    {
                        rep.init_url = Some(src);
                    }
                }
                "SegmentURL" if in_segment_list => {
                    if let (Some(rep), Some(media)) = (current_rep.as_mut(), xml_attr(e, "media")) {
                        let br = xml_attr(e, "mediaRange").and_then(|r| parse_dash_range(&r));
                        rep.segment_urls.push((media, br));
                        if seg_list_duration > 0 {
                            rep.segment_duration =
                                seg_list_duration as f64 / seg_list_timescale as f64;
                        }
                    }
                }
                _ => {}
            },
            Ok(XmlEvent::Text(ref e)) if in_base_url => {
                let txt = e.xml_content(XmlVersion::Implicit1_0);
                let s = txt.trim().to_string();
                if !s.is_empty() {
                    match base_url_scope {
                        0 => mpd_base_url = Some(s),
                        1 => period_base_url = Some(s),
                        2 => adapt_base_url = Some(s),
                        3 => {
                            if let Some(rep) = current_rep.as_mut() {
                                rep.base_url = Some(s);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(XmlEvent::End(ref e)) => match e.name().as_ref() {
                "BaseURL" => in_base_url = false,
                "SegmentTemplate" if in_audio_adaptation => {
                    if let Some(tpl) = current_template.take() {
                        if let Some(rep) = current_rep.as_mut() {
                            rep.template = Some(tpl);
                        } else {
                            adapt_template = Some(tpl);
                        }
                    }
                }
                "SegmentList" => in_segment_list = false,
                "Representation" if in_audio_adaptation => {
                    if let Some(rep) = current_rep.take() {
                        audio_reps.push(rep);
                    }
                }
                "AdaptationSet" => {
                    in_audio_adaptation = false;
                    adapt_template = None;
                    adapt_base_url = None;
                }
                _ => {}
            },
            Ok(XmlEvent::Eof) => break,
            Err(e) => {
                return Err(AudioError::Fatal(i18n::tf(
                    "backend.shazam.err_stream_fetch",
                    &[("err", &e)],
                )));
            }
            _ => {}
        }
        buf.clear();
    }

    if audio_reps.is_empty() {
        return Err(AudioError::UnsupportedCodec(
            "DASH audio AdaptationSet not found".to_string(),
        ));
    }

    // сортируем аудио-представления по возрастанию битрейта, чтобы качать самый легкий поток
    audio_reps.sort_by_key(|r| {
        if r.bandwidth == 0 {
            u64::MAX
        } else {
            r.bandwidth
        }
    });

    // выбираем аудио-представление с поддерживаемым symphonia кодеком (AAC/MP3/Vorbis/FLAC)
    let picked = audio_reps
        .iter()
        .find(|r| {
            let c = r.codecs.to_ascii_lowercase();
            c.is_empty()
                || c.starts_with("mp4a")
                || c.contains("vorbis")
                || c.contains("flac")
                || c.contains("mp3")
        })
        .unwrap_or(&audio_reps[0])
        .clone();

    let mut effective_base = mpd_url.clone();
    for part in [
        mpd_base_url.as_deref(),
        period_base_url.as_deref(),
        adapt_base_url.as_deref(),
        picked.base_url.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        effective_base = resolve_url(&effective_base, part);
    }

    let hint_ext = if picked.mime_type.contains("webm") || picked.mime_type.contains("matroska") {
        Some("mkv".to_string())
    } else {
        Some("mp4".to_string())
    };

    let (init_url, segments) =
        build_dash_segments(&picked, &effective_base, mpd_duration, start_sec)?;

    let init_segment = if let Some(u) = init_url {
        Some(fetch_segment_bytes(client, &u, headers, None, cancel).await?)
    } else {
        None
    };

    let (start_idx, intra_offset) = locate_segment_at(&segments, start_sec);

    Ok(DashCaptureState {
        client: client.clone(),
        headers: headers.clone(),
        init_segment,
        segments,
        next_index: start_idx,
        skip_secs_remaining: intra_offset,
        hint_ext,
        resampler: StreamingResampler::new(),
    })
}

fn parse_segment_template_attrs(e: &BytesStart<'_>) -> DashTemplate {
    DashTemplate {
        initialization: xml_attr(e, "initialization"),
        media: xml_attr(e, "media"),
        timescale: xml_attr(e, "timescale")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1)
            .max(1),
        duration: xml_attr(e, "duration").and_then(|v| v.parse().ok()),
        start_number: xml_attr(e, "startNumber")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1),
        timeline: Vec::new(),
    }
}

fn push_timeline_s(tpl: &mut DashTemplate, e: &BytesStart<'_>) {
    let t = xml_attr(e, "t").and_then(|v| v.parse::<u64>().ok());
    let d = xml_attr(e, "d")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let r = xml_attr(e, "r")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    if d > 0 {
        tpl.timeline.push((t, d, r));
    }
}

fn parse_dash_range(raw: &str) -> Option<(u64, u64)> {
    let (a, b) = raw.trim().split_once('-')?;
    let start = a.parse::<u64>().ok()?;
    let end = b.parse::<u64>().ok()?;
    (end >= start).then_some((start, end - start + 1))
}

fn build_dash_segments(
    rep: &DashRep,
    base_url: &str,
    mpd_duration: Option<f64>,
    start_sec: f64,
) -> Result<(Option<String>, Vec<MediaSegment>), AudioError> {
    if let Some(tpl) = &rep.template {
        let init_url = tpl
            .initialization
            .as_deref()
            .map(|u| resolve_url(base_url, &expand_dash_template(u, &rep.id, None, None)));

        let Some(media_tpl) = tpl.media.as_deref() else {
            return Err(AudioError::UnsupportedCodec(
                "DASH SegmentTemplate missing media".to_string(),
            ));
        };

        let ts = tpl.timescale.max(1) as f64;
        let mut segments = Vec::new();

        if !tpl.timeline.is_empty() {
            let mut cur_t: u64 = 0;
            let mut seg_num = tpl.start_number;
            for &(t_opt, d, r) in &tpl.timeline {
                if let Some(t) = t_opt {
                    cur_t = t;
                }
                // для r < 0 разворачиваем сегменты до start_sec + 30с, не выходя за длительность MPD
                let repeats = if r < 0 {
                    let target_secs = match mpd_duration {
                        Some(dur) => dur.min(start_sec + 30.0),
                        None => start_sec + 30.0,
                    };
                    let cur_secs = cur_t as f64 / ts;
                    let seg_secs = (d as f64 / ts).max(0.1);
                    if cur_secs >= target_secs {
                        0
                    } else {
                        (((target_secs - cur_secs) / seg_secs).ceil() as usize).clamp(1, 50_000)
                    }
                } else {
                    (r as usize).min(50_000) + 1
                };
                for _ in 0..repeats {
                    let rel = expand_dash_template(media_tpl, &rep.id, Some(seg_num), Some(cur_t));
                    segments.push(MediaSegment {
                        url: resolve_url(base_url, &rel),
                        duration: d as f64 / ts,
                        byte_range: None,
                    });
                    cur_t = cur_t.saturating_add(d);
                    seg_num += 1;
                }
            }
            return Ok((init_url, segments));
        }

        if let Some(dur_units) = tpl.duration.filter(|&d| d > 0) {
            let seg_dur = dur_units as f64 / ts;
            let total_dur = mpd_duration.unwrap_or(start_sec + 60.0);
            let count = ((total_dur / seg_dur).ceil() as usize).clamp(1, 50_000);
            for i in 0..count {
                let seg_num = tpl.start_number + i as u64;
                let seg_t = (i as u64).saturating_mul(dur_units);
                let rel = expand_dash_template(media_tpl, &rep.id, Some(seg_num), Some(seg_t));
                segments.push(MediaSegment {
                    url: resolve_url(base_url, &rel),
                    duration: seg_dur,
                    byte_range: None,
                });
            }
            return Ok((init_url, segments));
        }
    }

    if !rep.segment_urls.is_empty() {
        let init_url = rep.init_url.as_deref().map(|u| resolve_url(base_url, u));
        let segments = rep
            .segment_urls
            .iter()
            .map(|(u, br)| MediaSegment {
                url: resolve_url(base_url, u),
                duration: rep.segment_duration,
                byte_range: *br,
            })
            .collect();
        return Ok((init_url, segments));
    }

    Err(AudioError::UnsupportedCodec(
        "DASH layout requires ffmpeg fallback".to_string(),
    ))
}

// ---------- Прямые MP4 / MKV через HTTP Range ----------

struct InitialProbe {
    final_url: String,
    content_type: Option<String>,
    total_len: Option<u64>,
    supports_range: bool,
    first_chunk: Vec<u8>,
}

// запрашивает первые 64 КиБ, чтобы определить тип потока и поддержку HTTP Range
async fn probe_initial_chunk(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    cancel: &AtomicBool,
) -> Result<InitialProbe, AudioError> {
    check_cancel(cancel)?;
    let resp = client
        .get(url)
        .headers(headers.clone())
        .header(reqwest::header::RANGE, "bytes=0-65535")
        .send()
        .await
        .map_err(|e| {
            AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
        })?
        .error_for_status()
        .map_err(|e| {
            AudioError::Fatal(i18n::tf("backend.shazam.err_stream_fetch", &[("err", &e)]))
        })?;

    let final_url = resp.url().to_string();
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let mut total_len = None;
    let supports_range = status == 206;
    if let Some(cr) = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
    {
        if let Some((_, total_s)) = cr.rsplit_once('/') {
            total_len = total_s.trim().parse::<u64>().ok();
        }
    }
    if total_len.is_none() && status == 200 {
        total_len = resp.content_length();
    }

    let mut first_chunk = Vec::new();
    let mut resp = resp;
    while first_chunk.len() < 65536 {
        check_cancel(cancel)?;
        match resp.chunk().await {
            Ok(Some(chunk)) => first_chunk.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(e) => {
                return Err(AudioError::Fatal(i18n::tf(
                    "backend.shazam.err_stream_fetch",
                    &[("err", &e)],
                )));
            }
        }
    }

    Ok(InitialProbe {
        final_url,
        content_type,
        total_len,
        supports_range,
        first_chunk,
    })
}

// источник MediaSource для symphonia, читающий MP4/MKV по HTTP Range-блокам с кешем в памяти
struct HttpRangeMediaSource {
    handle: tokio::runtime::Handle,
    client: reqwest::Client,
    url: String,
    headers: HeaderMap,
    total_len: u64,
    pos: u64,
    cache: HashMap<u64, Vec<u8>>,
    cache_order: VecDeque<u64>,
    cancel: Arc<AtomicBool>,
}

impl HttpRangeMediaSource {
    fn fetch_chunk(&mut self, chunk_idx: u64) -> std::io::Result<Vec<u8>> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ));
        }

        let start = chunk_idx * RANGE_CHUNK_SIZE as u64;
        if start >= self.total_len {
            return Ok(Vec::new());
        }
        let end = (start + RANGE_CHUNK_SIZE as u64 - 1).min(self.total_len - 1);

        let client = self.client.clone();
        let url = self.url.clone();
        let headers = self.headers.clone();

        let bytes = self.handle.block_on(async move {
            let resp = client
                .get(&url)
                .headers(headers)
                .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                .send()
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))?
                .error_for_status()
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            resp.bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| std::io::Error::other(e.to_string()))
        })?;

        if self.cache.len() >= RANGE_MAX_CACHED_CHUNKS {
            if let Some(old_idx) = self.cache_order.pop_front() {
                self.cache.remove(&old_idx);
            }
        }
        self.cache.insert(chunk_idx, bytes.clone());
        self.cache_order.push_back(chunk_idx);
        Ok(bytes)
    }
}

impl Read for HttpRangeMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ));
        }
        if self.pos >= self.total_len || buf.is_empty() {
            return Ok(0);
        }

        let chunk_idx = self.pos / RANGE_CHUNK_SIZE as u64;
        let offset_in_chunk = (self.pos % RANGE_CHUNK_SIZE as u64) as usize;

        let chunk = if let Some(cached) = self.cache.get(&chunk_idx) {
            cached.clone()
        } else {
            self.fetch_chunk(chunk_idx)?
        };

        if offset_in_chunk >= chunk.len() {
            return Ok(0);
        }

        let avail = chunk.len() - offset_in_chunk;
        let to_copy = avail.min(buf.len());
        buf[..to_copy].copy_from_slice(&chunk[offset_in_chunk..offset_in_chunk + to_copy]);
        self.pos += to_copy as u64;
        Ok(to_copy)
    }
}

impl Seek for HttpRangeMediaSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(delta) => self.total_len as i128 + delta as i128,
            SeekFrom::Current(delta) => self.pos as i128 + delta as i128,
        };
        if next < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "negative seek",
            ));
        }
        self.pos = (next as u64).min(self.total_len);
        Ok(self.pos)
    }
}

impl MediaSource for HttpRangeMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.total_len)
    }
}

async fn open_direct_backend(
    client: reqwest::Client,
    stream_url: String,
    headers: HeaderMap,
    probe: InitialProbe,
    start_sec: f64,
    cancel: Arc<AtomicBool>,
) -> Result<CaptureBackend, AudioError> {
    if !probe.supports_range {
        return Err(AudioError::UnsupportedCodec(
            "server does not support HTTP Range".to_string(),
        ));
    }
    let Some(total_len) = probe.total_len.filter(|&n| n > 0) else {
        return Err(AudioError::UnsupportedCodec(
            "unknown content length for Range stream".to_string(),
        ));
    };

    let handle = tokio::runtime::Handle::current();
    let ext_hint = guess_extension(
        &probe.final_url,
        probe.content_type.as_deref(),
        &probe.first_chunk,
    );

    tokio::task::spawn_blocking(move || {
        check_cancel(&cancel)?;

        let source = HttpRangeMediaSource {
            handle,
            client,
            url: probe.final_url,
            headers,
            total_len,
            pos: 0,
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cancel: cancel.clone(),
        };

        let mss = MediaSourceStream::new(Box::new(source), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = ext_hint {
            hint.with_extension(ext);
        }

        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| map_symphonia_err(e, &cancel))?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| AudioError::UnsupportedCodec("no audio track".to_string()))?;
        let track_id = track.id;
        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .cloned()
            .ok_or_else(|| {
                AudioError::UnsupportedCodec("missing audio codec params".to_string())
            })?;

        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
            .map_err(|e| map_symphonia_err(e, &cancel))?;

        if start_sec > 0.0 {
            if let Some(time) = Time::try_from_secs_f64(start_sec) {
                let _ = format.seek(
                    SeekMode::Accurate,
                    SeekTo::Time {
                        time,
                        track_id: Some(track_id),
                    },
                );
            }
        }

        let _ = stream_url;
        Ok(CaptureBackend::Direct(DirectCaptureState {
            format,
            decoder,
            track_id,
            sample_buf: Vec::new(),
            resampler: StreamingResampler::new(),
        }))
    })
    .await
    .map_err(|e| AudioError::Fatal(e.to_string()))?
}

fn guess_extension(url: &str, ct: Option<&str>, head: &[u8]) -> Option<&'static str> {
    if head.len() >= 4 && head[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return Some("mkv");
    }
    if looks_like_mp4(head) {
        return Some("mp4");
    }
    if let Some(ct) = ct {
        let low = ct.to_ascii_lowercase();
        if low.contains("matroska") || low.contains("webm") {
            return Some("mkv");
        }
        if low.contains("mp4") || low.contains("m4a") {
            return Some("mp4");
        }
        if low.contains("mpeg") {
            return Some("mp3");
        }
        if low.contains("ogg") {
            return Some("ogg");
        }
    }
    let path = Url::parse(url)
        .ok()
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_default();
    if path.ends_with(".mkv") || path.ends_with(".webm") {
        Some("mkv")
    } else if path.ends_with(".mp4") || path.ends_with(".m4a") || path.ends_with(".mov") {
        Some("mp4")
    } else if path.ends_with(".mp3") {
        Some("mp3")
    } else if path.ends_with(".aac") {
        Some("aac")
    } else if path.ends_with(".ogg") {
        Some("ogg")
    } else {
        None
    }
}

// ---------- Декодирование через symphonia + даунмикс и ресемплинг ----------

fn map_symphonia_err(err: SymphoniaError, cancel: &AtomicBool) -> AudioError {
    if cancel.load(Ordering::Acquire) {
        return AudioError::Cancelled;
    }
    match err {
        SymphoniaError::Unsupported(msg) => AudioError::UnsupportedCodec(msg.to_string()),
        SymphoniaError::IoError(ref io_err) if io_err.kind() == std::io::ErrorKind::Interrupted => {
            AudioError::Cancelled
        }
        other => AudioError::UnsupportedCodec(other.to_string()),
    }
}

fn decode_direct_packets(
    state: &mut DirectCaptureState,
    needed_samples: usize,
    out: &mut Vec<i16>,
    eof: &mut bool,
    cancel: &AtomicBool,
) -> Result<(), AudioError> {
    while out.len() < needed_samples {
        check_cancel(cancel)?;
        let packet = match state.format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => {
                *eof = true;
                break;
            }
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                *eof = true;
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(map_symphonia_err(e, cancel)),
        };

        if packet.track_id != state.track_id {
            continue;
        }

        match state.decoder.decode(&packet) {
            Ok(decoded) => {
                let rate = decoded.spec().rate();
                let ch = decoded.spec().channels().count();
                state.sample_buf.clear();
                decoded.copy_to_vec_interleaved(&mut state.sample_buf);
                let mono = downmix_to_mono(&state.sample_buf, ch);
                state.resampler.push_and_resample(&mono, rate, out);
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(map_symphonia_err(e, cancel)),
        }
    }
    Ok(())
}

// декодирует загруженный сегмент из памяти в PCM 16 kHz mono i16
fn decode_bytes_with_symphonia(
    bytes: Vec<u8>,
    ext_hint: Option<&str>,
    resampler: &mut StreamingResampler,
    cancel: &AtomicBool,
) -> Result<Vec<i16>, AudioError> {
    check_cancel(cancel)?;
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = ext_hint {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| map_symphonia_err(e, cancel))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| AudioError::UnsupportedCodec("segment has no audio track".to_string()))?;
    let track_id = track.id;
    let audio_params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .cloned()
        .ok_or_else(|| AudioError::UnsupportedCodec("missing audio codec params".to_string()))?;

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|e| map_symphonia_err(e, cancel))?;

    let mut sample_buf: Vec<f32> = Vec::new();
    let mut out = Vec::new();

    loop {
        check_cancel(cancel)?;
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(map_symphonia_err(e, cancel)),
        };

        if packet.track_id != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(decoded) => {
                let rate = decoded.spec().rate();
                let ch = decoded.spec().channels().count();
                sample_buf.clear();
                decoded.copy_to_vec_interleaved(&mut sample_buf);
                let mono = downmix_to_mono(&sample_buf, ch);
                resampler.push_and_resample(&mono, rate, &mut out);
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(map_symphonia_err(e, cancel)),
        }
    }

    Ok(out)
}

// сводит многоканальный PCM в моно:
// стерео -> (L + R) / 2; для 5.1 и 7.1 вес центрального канала C снижен, чтобы диалоги не заглушали музыку
fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 || interleaved.is_empty() {
        return Vec::new();
    }
    if channels == 1 {
        return interleaved.to_vec();
    }

    let frames = interleaved.len() / channels;
    let mut mono = Vec::with_capacity(frames);

    match channels {
        2 => {
            for frame in interleaved.chunks_exact(2) {
                mono.push((frame[0] + frame[1]) * 0.5);
            }
        }
        // стандартная раскладка 5.1: L, R, C, LFE, Ls, Rs
        6 => {
            for frame in interleaved.chunks_exact(6) {
                let s = frame[0] * 0.30
                    + frame[1] * 0.30
                    + frame[2] * 0.14
                    + frame[3] * 0.04
                    + frame[4] * 0.11
                    + frame[5] * 0.11;
                mono.push(s);
            }
        }
        // стандартная раскладка 7.1: L, R, C, LFE, BL, BR, SL, SR
        8 => {
            for frame in interleaved.chunks_exact(8) {
                let s = frame[0] * 0.26
                    + frame[1] * 0.26
                    + frame[2] * 0.12
                    + frame[3] * 0.04
                    + frame[4] * 0.08
                    + frame[5] * 0.08
                    + frame[6] * 0.08
                    + frame[7] * 0.08;
                mono.push(s);
            }
        }
        n => {
            for frame in interleaved.chunks_exact(n) {
                let mut sum = 0.0f32;
                let mut weight_sum = 0.0f32;
                for (idx, &val) in frame.iter().enumerate() {
                    let w = if idx == 2 { 0.5 } else { 1.0 };
                    sum += val * w;
                    weight_sum += w;
                }
                mono.push(sum / weight_sum.max(1.0));
            }
        }
    }

    mono
}

// потоковый антиалиасинговый ресемплер в 16 kHz i16 с окном Хэннинга (sinc FIR)
struct StreamingResampler {
    in_rate: u32,
    history: Vec<f32>,
    pos: f64,
}

impl StreamingResampler {
    fn new() -> Self {
        Self {
            in_rate: 0,
            history: Vec::new(),
            pos: 0.0,
        }
    }

    fn push_and_resample(&mut self, mono: &[f32], in_rate: u32, out: &mut Vec<i16>) {
        if mono.is_empty() || in_rate == 0 {
            return;
        }
        if self.in_rate != in_rate {
            self.in_rate = in_rate;
            self.history.clear();
            self.pos = 0.0;
        }

        if in_rate == SHAZAM_SAMPLE_RATE {
            for &s in mono {
                out.push(f32_to_i16(s));
            }
            return;
        }

        self.history.extend_from_slice(mono);
        let ratio = in_rate as f64 / SHAZAM_SAMPLE_RATE as f64;
        // половинная ширина ядра фильтра в отсчетах входного сигнала
        let cutoff = (0.45 / ratio).min(0.48);
        let radius = ((4.0 * ratio).ceil() as isize).clamp(4, 24);
        let radius_u = radius as usize;

        if self.history.len() <= radius_u * 2 {
            return;
        }

        let max_pos = (self.history.len() - radius_u - 1) as f64;
        if self.pos < radius_u as f64 {
            self.pos = radius_u as f64;
        }

        while self.pos <= max_pos {
            let center = self.pos.floor() as isize;
            let mut acc = 0.0f64;
            let mut norm = 0.0f64;

            for k in -radius..=radius {
                let idx = (center + k) as usize;
                let x = (center + k) as f64 - self.pos;
                let sinc = if x.abs() < 1e-9 {
                    1.0
                } else {
                    let arg = std::f64::consts::PI * 2.0 * cutoff * x;
                    arg.sin() / arg
                };
                // окно Хэннинга гасит боковые лепестки фильтра
                let win = 0.5 * (1.0 + (std::f64::consts::PI * x / (radius as f64 + 1.0)).cos());
                let w = sinc * win;
                acc += f64::from(self.history[idx]) * w;
                norm += w;
            }

            let sample = if norm.abs() > 1e-9 {
                (acc / norm) as f32
            } else {
                0.0
            };
            out.push(f32_to_i16(sample));
            self.pos += ratio;
        }

        // удаляем уже обработанный префикс буфера, сохраняя хвост для стыка со следующим пакетом
        let consume = (self.pos.floor() as usize).saturating_sub(radius_u);
        if consume > 0 && consume < self.history.len() {
            self.history.drain(0..consume);
            self.pos -= consume as f64;
        }
    }
}

fn f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

// ---------- Фолбэк на системный ffmpeg ----------

// ищет ffmpeg в PATH (по аналогии с поиском бинарника в vlc.rs)
fn find_ffmpeg() -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    #[cfg(target_os = "linux")]
    for raw in [
        "/usr/bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
        "/snap/bin/ffmpeg",
    ] {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
    }

    None
}

// запускает системный ffmpeg с выводом PCM 16 kHz mono s16le напрямую в stdout
// Err(None) означает, что ffmpeg не найден; Err(Some(msg)) - ошибка запуска
fn open_ffmpeg_backend(
    stream_url: &str,
    headers: &HashMap<String, String>,
    start_sec: f64,
) -> Result<FfmpegCaptureState, Option<String>> {
    let Some(ffmpeg_path) = find_ffmpeg() else {
        return Err(None);
    };

    let mut cmd = Command::new(&ffmpeg_path);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);

    if !headers.is_empty() {
        let mut raw_headers = String::new();
        for (k, v) in headers {
            if !k.contains('\r') && !k.contains('\n') && !v.contains('\r') && !v.contains('\n') {
                raw_headers.push_str(k.trim());
                raw_headers.push_str(": ");
                raw_headers.push_str(v.trim());
                raw_headers.push_str("\r\n");
            }
        }
        if !raw_headers.is_empty() {
            cmd.args(["-headers", &raw_headers]);
        }
    }

    if start_sec > 0.05 {
        cmd.args(["-ss", &format!("{start_sec:.3}")]);
    }

    cmd.args([
        "-t",
        &format!("{MAX_FFMPEG_CAPTURE_SECS:.1}"),
        "-i",
        stream_url,
        "-vn",
        "-sn",
        "-dn",
        "-ac",
        "1",
        "-ar",
        "16000",
        "-f",
        "s16le",
        "pipe:1",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| Some(i18n::tf("backend.shazam.err_ffmpeg_spawn", &[("err", &e)])))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Some(i18n::t("backend.shazam.err_ffmpeg_pipe")))?;

    Ok(FfmpegCaptureState {
        child,
        stdout,
        carry_byte: None,
    })
}

fn read_ffmpeg_samples(
    state: &mut FfmpegCaptureState,
    needed_samples: usize,
    has_prior_samples: bool,
    out: &mut Vec<i16>,
    eof: &mut bool,
    cancel: &AtomicBool,
) -> Result<(), AudioError> {
    let mut chunk = [0u8; 4096];
    while out.len() < needed_samples {
        if cancel.load(Ordering::Acquire) {
            let _ = state.child.kill();
            return Err(AudioError::Cancelled);
        }

        let max_bytes = ((needed_samples - out.len()) * 2).min(chunk.len());
        let n = state.stdout.read(&mut chunk[..max_bytes]).map_err(|e| {
            AudioError::Fatal(i18n::tf("backend.shazam.err_ffmpeg_read", &[("err", &e)]))
        })?;

        if n == 0 {
            // если ffmpeg завершился с ошибкой, не отдав ни одного сэмпла, возвращаем ошибку вместо пустого EOF
            if !has_prior_samples && out.is_empty() {
                if let Ok(status) = state.child.wait() {
                    if !status.success() {
                        return Err(AudioError::Fatal(i18n::tf(
                            "backend.shazam.err_ffmpeg_read",
                            &[("err", &status)],
                        )));
                    }
                }
            }
            *eof = true;
            break;
        }

        let mut slice = &chunk[..n];
        if let Some(prev) = state.carry_byte.take() {
            let sample = i16::from_le_bytes([prev, slice[0]]);
            out.push(sample);
            slice = &slice[1..];
        }

        let mut pairs = slice.chunks_exact(2);
        for pair in &mut pairs {
            out.push(i16::from_le_bytes([pair[0], pair[1]]));
        }
        if let Some(&rem) = pairs.remainder().first() {
            state.carry_byte = Some(rem);
        }
    }
    Ok(())
}
