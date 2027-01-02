//! 화면 공유 화질: 코덱 고르기, 비트레이트 상한, 업로드가 모자랄 때 낮추는 방식, 통계.
//!
//! - 코덱: 기본([`ShareCodec::Auto`])은 H.264를 먼저 고른다. Mac은 VideoToolbox 하드웨어 인코더를 쓰고,
//!   하드웨어 인코더가 없는 컴퓨터는 OpenH264 소프트웨어 인코더를 쓴다. 이 컴퓨터에 H.264 인코더가
//!   아예 없으면 VP8을 먼저 고른다. 실제 코덱은 두 기기가 협상해서 정한다(응답하는 쪽 순서가 이긴다).
//!   둘 다 기본값이면 H.264가 된다.
//! - 대역폭: libwebrtc의 혼잡 제어(GCC)가 잰 업로드에 맞춰 보내는 양을 계속 바꾼다. 그 안에서
//!   [`ShareQuality`]가 해상도와 프레임 중 무엇을 먼저 낮출지 정한다. 상한은 기본 3Mbps.
//! - 통계: [`CallStats`]로 실제 해상도, fps, 비트레이트, 쓰는 인코더, 화질을 낮춘 까닭을 본다.

use libwebrtc::peer_connection_factory::PeerConnectionFactory;
use libwebrtc::rtp_parameters::{DegradationPreference, RtpCodecCapability, RtpCodecParameters};
use libwebrtc::rtp_sender::VideoEncoderBackend;
use libwebrtc::stats::{CandidatePairStats, OutboundRtpStats, QualityLimitationReason, RtcStats};
use libwebrtc::video_codec::VideoCodec;
use libwebrtc::MediaType;

use crate::call::CAMERA_TRACK;

/// 화면 공유 코덱 고르기.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShareCodec {
    /// H.264를 먼저 (이 컴퓨터에 H.264 인코더가 없으면 VP8을 먼저)
    #[default]
    Auto,
    H264,
    Vp8,
    Vp9,
    Av1,
}

impl ShareCodec {
    /// SDP 코덱 이름 (대문자). 자동이면 `None`.
    pub fn sdp_name(self) -> Option<&'static str> {
        match self {
            ShareCodec::Auto => None,
            ShareCodec::H264 => Some("H264"),
            ShareCodec::Vp8 => Some("VP8"),
            ShareCodec::Vp9 => Some("VP9"),
            ShareCodec::Av1 => Some("AV1"),
        }
    }
}

/// 업로드가 모자랄 때 무엇을 먼저 낮출지.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShareQuality {
    /// 해상도와 프레임을 골고루 낮춘다 (기본)
    #[default]
    Balanced,
    /// 글자가 흐려지지 않게 해상도를 지키고 프레임을 낮춘다 (문서, 코드)
    Sharp,
    /// 움직임이 끊기지 않게 프레임을 지키고 해상도를 낮춘다 (영상, 게임)
    Smooth,
}

impl ShareQuality {
    pub(crate) fn degradation(self) -> DegradationPreference {
        // libwebrtc 이름은 "지킬 것" 기준이다:
        // MaintainFramerate = 해상도를 낮춰 프레임 유지, MaintainResolution = 프레임을 낮춰 해상도 유지.
        match self {
            ShareQuality::Balanced => DegradationPreference::Balanced,
            ShareQuality::Sharp => DegradationPreference::MaintainResolution,
            ShareQuality::Smooth => DegradationPreference::MaintainFramerate,
        }
    }
}

/// 화면 공유 화질 설정. 통화를 시작할 때 정한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSettings {
    pub codec: ShareCodec,
    pub quality: ShareQuality,
    /// 화면 공유 최대 비트레이트 (bps). `max_bitrate_auto`이면 1080p 30fps일 때의 값이고,
    /// 실제 상한은 화면 크기와 fps에 맞춰 바뀐다 ([`ShareSettings::max_bitrate_for`]).
    pub max_bitrate_bps: u64,
    /// 상한을 화면 크기와 fps에 맞출지. 사용자가 상한을 직접 정하면 `false`.
    pub max_bitrate_auto: bool,
    /// 연결 직후 대역폭 추정을 시작할 값 (bps). 너무 낮으면 처음 몇 초가 흐리다.
    pub start_bitrate_bps: u64,
    /// 내 업로드 속도 (bps)를 직접 정함. 비워 두면 통화 중에 잰 값을 쓴다.
    /// 화면 공유 포워딩(M5)에서 누가 대신 보낼지 정할 때 쓴다.
    pub upload_bps: Option<u64>,
}

/// 화면 공유 기본 최대 비트레이트.
pub const DEFAULT_MAX_BITRATE_BPS: u64 = 3_000_000;

impl Default for ShareSettings {
    fn default() -> Self {
        Self {
            codec: ShareCodec::Auto,
            quality: ShareQuality::Balanced,
            max_bitrate_bps: DEFAULT_MAX_BITRATE_BPS,
            max_bitrate_auto: true,
            start_bitrate_bps: 1_000_000,
            upload_bps: None,
        }
    }
}

/// 자동 상한의 범위 (bps).
const AUTO_MAX_BITRATE_RANGE: (u64, u64) = (1_000_000, 6_000_000);

/// 이만큼 볼 때까지는 상한을 그대로 쓴다. 더 적으면 남는 몫을 나눠 가진다 (#247).
/// 공유 업로드를 모두 합친 것이 5명 통화(보는 사람 4명)에서 쓰는 양을 넘지 않는다.
const BUSY_VIEWERS: u64 = 4;
/// 잰 업로드 여유 가운데 화면이 이 비율까지만 쓴다. 나머지는 소리가 밀리지 않게 비워 둔다.
const ROOM_SHARE: f64 = 0.8;

/// 보는 사람이 `viewers`명일 때 한 명에게 쓸 수 있는 가장 큰 비트레이트 (bps).
/// `base`는 늘 쓰는 상한([`ShareSettings::max_bitrate_for`])이고, 많아야 그 5/3배다.
pub(crate) fn most_bitrate(base: u64, viewers: usize) -> u64 {
    (base * BUSY_VIEWERS / viewers.max(1) as u64).clamp(base, base * 5 / 3)
}

/// 여유(`room_bps`)를 보고 `base`와 `most` 사이에서 정한 상한 (bps). `was`는 지금 상한이다.
///
/// 잰 여유는 가만히 있어도 1초마다 10~20%씩 흔들린다. 그때마다 바꾸지 않으려고 `base`의
/// 1/12(1080p 60fps에서 0.5Mbps)씩 끊어 올리고, `was`가 여유에 들어가는 동안은 내리지 않는다.
///
/// 여유는 연결마다 따로 재서, 같은 업로드의 남는 몫이 보는 사람 모두에게 보인다.
/// 그래서 `base`를 넘는 몫은 `viewers`명이 함께 더 써도 들어갈 만큼만 준다.
pub(crate) fn roomy_bitrate(base: u64, most: u64, room_bps: f64, was: u64, viewers: usize) -> u64 {
    let viewers = viewers.max(1) as u64;
    let step = (base / 12).max(1);
    let room = room_bps.max(0.0) as u64;
    let spare = ((room as f64 * ROOM_SHARE) as u64).saturating_sub(base) / viewers;
    let fits = (base + spare) / step * step;
    let together = base + was.saturating_sub(base) * viewers;
    let keep = if together <= room { was } else { 0 };
    fits.max(keep).clamp(base, most)
}

/// 공유를 시작할 때 거는 비트레이트 바닥을 이만큼 뒤에 푼다.
///
/// 시작 비트레이트만 다시 정해서는 libwebrtc의 낮아진 추정이 그대로라서, 잠깐 바닥(최소 비트레이트)을
/// 걸어 인코더가 낮은 목표에서 fps를 깎지 않게 한다. 그동안 실제로 보낸 양으로 추정이 올라오면 푼다.
pub const START_FLOOR_FOR: std::time::Duration = std::time::Duration::from_secs(5);

/// 공유 시작 비트레이트 바닥을 언제 풀지 기억한다.
#[derive(Debug, Default)]
pub struct StartFloor {
    until: Option<std::time::Instant>,
}

impl StartFloor {
    /// 바닥을 걸었다.
    pub fn begin(&mut self, now: std::time::Instant) {
        self.until = Some(now + START_FLOOR_FOR);
    }

    /// 아직 걸려 있는지 (시험용)
    #[cfg(test)]
    pub(crate) fn pending(&self) -> bool {
        self.until.is_some()
    }

    /// 풀 때가 됐으면 `true`를 한 번만 돌려준다.
    pub fn take_expired(&mut self, now: std::time::Instant) -> bool {
        match self.until {
            Some(t) if now >= t => {
                self.until = None;
                true
            }
            _ => false,
        }
    }
}

/// 공유를 시작할 때 혼잡 제어 추정을 이보다 낮게 두지 않는다 (bps).
pub const MIN_START_BITRATE_BPS: u64 = 300_000;

/// 화면 공유를 시작할 때 친구 한 명과의 연결에 줄 시작 비트레이트 (bps).
///
/// 잰 업로드(`uplink`)가 있으면 보는 사람 수로 나눈 몫, 없으면 `fallback`.
/// 공유 상한(`cap`)과 TURN 상한(`relayed_cap`)을 넘지 않고, 너무 낮게 시작하지 않는다.
pub fn share_start_bitrate(
    uplink: Option<u64>,
    viewers: usize,
    cap: u64,
    relayed_cap: Option<u64>,
    fallback: u64,
) -> u64 {
    let base = match uplink {
        Some(bps) => bps / viewers.max(1) as u64,
        None => fallback,
    };
    let mut v = base.min(cap);
    if let Some(turn) = relayed_cap {
        v = v.min(turn);
    }
    v.max(MIN_START_BITRATE_BPS)
}

impl ShareSettings {
    /// 지금 공유하는 화면 크기(`size`, 모르면 1080p로 본다)와 fps에서 쓸 비트레이트 상한 (bps).
    ///
    /// 자동이면 1080p 30fps의 `max_bitrate_bps`를 기준으로 화소 수 × fps에 비례해 정하고 1~6Mbps 안으로
    /// 맞춘다. 화면 공유는 libwebrtc가 해상도를 지키고 fps를 낮추므로, 1080p 60fps에 30fps 기준 상한을
    /// 쓰면 fps가 떨어진다 (#104, #130).
    ///
    /// 업로드가 모자란지, 친구가 대신 보낼지는 이 값으로 정한다. 보는 사람이 적고 여유가 있을 때
    /// 더 보내는 몫은 [`most_bitrate`]가 정한다.
    pub fn max_bitrate_for(&self, size: Option<(u32, u32)>, fps: u32) -> u64 {
        if !self.max_bitrate_auto {
            return self.max_bitrate_bps;
        }
        let (w, h) = size.unwrap_or((1920, 1080));
        let scale = (w as f64 * h as f64 * fps.max(1) as f64) / (1920.0 * 1080.0 * 30.0);
        let bps = (self.max_bitrate_bps as f64 * scale).round() as u64;
        bps.clamp(AUTO_MAX_BITRATE_RANGE.0, AUTO_MAX_BITRATE_RANGE.1)
    }
}

/// 이 컴퓨터에서 쓸 수 있는 영상 인코더.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EncoderInfo {
    /// 하드웨어 인코더가 지원하는 코덱 (Mac: VideoToolbox)
    pub hardware: Vec<String>,
    /// 소프트웨어 인코더가 지원하는 코덱
    pub software: Vec<String>,
    /// libwebrtc가 이 컴퓨터에서 찾은 인코더 종류
    pub backends: Vec<String>,
}

impl EncoderInfo {
    pub fn has(&self, codec: &str) -> bool {
        self.hardware
            .iter()
            .chain(&self.software)
            .any(|c| c == codec)
    }
}

/// 이 컴퓨터의 영상 인코더 목록을 읽는다.
pub fn encoder_info() -> EncoderInfo {
    encoder_info_from(&PeerConnectionFactory::default())
}

pub(crate) fn encoder_info_from(factory: &PeerConnectionFactory) -> EncoderInfo {
    let names = |codecs: Vec<VideoCodec>| -> Vec<String> {
        codecs.iter().map(|c| codec_name(*c).to_owned()).collect()
    };
    let backends: Vec<VideoEncoderBackend> =
        VideoEncoderBackend::list_available().into_iter().collect();
    let hardware = if backends.contains(&VideoEncoderBackend::Hardware) {
        names(factory.video_encoder_codecs(VideoEncoderBackend::Hardware))
    } else {
        vec![]
    };
    EncoderInfo {
        hardware,
        software: names(factory.video_encoder_codecs(VideoEncoderBackend::Software)),
        backends: backends.iter().map(|b| format!("{b:?}")).collect(),
    }
}

fn codec_name(c: VideoCodec) -> &'static str {
    match c {
        VideoCodec::VP8 => "VP8",
        VideoCodec::VP9 => "VP9",
        VideoCodec::AV1 => "AV1",
        VideoCodec::H264 => "H264",
        VideoCodec::H265 => "H265",
        _ => "?",
    }
}

/// 코덱 고르기에 따라 먼저 쓸 코덱 이름 순서 (SDP 이름, 대문자).
pub(crate) fn codec_order(choice: ShareCodec, info: &EncoderInfo) -> Vec<&'static str> {
    let first = match choice {
        ShareCodec::Auto if info.has("H264") => "H264",
        ShareCodec::Auto => "VP8",
        ShareCodec::H264 => "H264",
        ShareCodec::Vp8 => "VP8",
        ShareCodec::Vp9 => "VP9",
        ShareCodec::Av1 => "AV1",
    };
    let mut order = vec![first];
    for name in ["H264", "VP8", "VP9", "AV1"] {
        if !order.contains(&name) {
            order.push(name);
        }
    }
    order
}

/// 받을 수 있는 코덱 목록을 `order` 순서로 다시 줄 세운다.
/// 재전송(rtx)·오류 정정(red, ulpfec) 같은 보조 항목은 맨 뒤에 둔다.
/// H.264끼리는 [`h264_rank`] 순서로, 나머지는 원래 순서를 지킨다.
///
/// libwebrtc는 상대가 SDP에 적은 순서에서 처음 맞는 코덱으로 보낸다. 그래서 이 순서는
/// "상대가 나에게 무엇으로 보내 주면 좋은지"를 정한다.
pub(crate) fn sort_codecs(
    mut caps: Vec<RtpCodecCapability>,
    order: &[&str],
) -> Vec<RtpCodecCapability> {
    let rank = |c: &RtpCodecCapability| {
        let name = cap_name(c);
        let first = match order.iter().position(|o| *o == name) {
            Some(i) => i,
            None if is_helper(&name) => usize::MAX,
            None => order.len(),
        };
        let second = if name == "H264" { h264_rank(c) } else { 0 };
        (first, second)
    };
    caps.sort_by_key(rank);
    caps
}

fn cap_name(c: &RtpCodecCapability) -> String {
    c.mime_type
        .split_once('/')
        .map(|(_, n)| n.to_ascii_uppercase())
        .unwrap_or_default()
}

fn is_helper(name: &str) -> bool {
    ["RTX", "RED", "ULPFEC", "FLEXFEC-03"].contains(&name)
}

/// H.264 형식끼리의 순서. 작을수록 먼저.
///
/// Constrained Baseline(`42e0..`), packetization-mode=1을 맨 앞에 둔다. Mac의 VideoToolbox 하드웨어
/// 인코더와 OpenH264, 그리고 받는 쪽의 VideoToolbox·FFmpeg 디코더가 모두 이 형식을 쓸 수 있다.
/// 하드웨어 인코더가 없는 컴퓨터(Windows, Linux)는 받을 수 있는 목록 맨 앞에 Baseline(`4200..`)을
/// 두는데, VideoToolbox는 Baseline을 만들지 못해 Mac이 소프트웨어 인코더(OpenH264)로 넘어갔다.
fn h264_rank(c: &RtpCodecCapability) -> u8 {
    let fmtp = c
        .sdp_fmtp_line
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let param = |key: &str| {
        fmtp.split(';')
            .find_map(|kv| kv.trim().strip_prefix(key)?.strip_prefix('='))
            .unwrap_or("")
            .to_owned()
    };
    let mode = if param("packetization-mode") == "1" {
        0
    } else {
        10
    };
    let profile = param("profile-level-id");
    let profile = match profile.get(..4).unwrap_or("") {
        "42e0" => 0, // Constrained Baseline
        "640c" => 1, // Constrained High
        "4200" => 2, // Baseline
        "4d00" => 3, // Main
        "6400" => 4, // High
        _ => 5,
    };
    mode + profile
}

/// 화면 공유 트랙에 정할 코덱 순서.
///
/// - 내가 제안(offer)하는 쪽이면 `offer`는 `None`이다. 내가 고른 코덱(자동이면 H.264)을 먼저 둔다.
/// - 내가 응답(answer)하는 쪽이면 `offer`에 상대가 고른 코덱과 제안에 들어 있는 코덱 이름이 온다.
///   누군가 코덱을 직접 골랐으면(내 것이 먼저) 그 코덱만 남긴다. 응답에 하나만 남으면 두 방향 모두
///   그 코덱으로 오간다. 그러지 않으면 libwebrtc가 상대가 적은 순서로 보내서, 공유하는 사람이 고른
///   코덱이 무시된다. 제안에 그 코덱이 없으면 남기지 않고 평소 순서를 쓴다.
pub(crate) fn screen_codecs(
    caps: Vec<RtpCodecCapability>,
    mine: ShareCodec,
    info: &EncoderInfo,
    offer: Option<(Option<&str>, &[String])>,
) -> Vec<RtpCodecCapability> {
    let sorted = sort_codecs(caps, &codec_order(mine, info));
    let Some((theirs, offered)) = offer else {
        return sorted;
    };
    let chosen = match (mine.sdp_name(), theirs) {
        (Some(m), Some(t)) if !m.eq_ignore_ascii_case(t) => {
            log::warn!("두 사람이 고른 화면 공유 코덱이 달라요 ({m}, {t}). {m}로 맞춰요");
            Some(m.to_owned())
        }
        (Some(m), _) => Some(m.to_owned()),
        (None, Some(t)) => Some(t.to_ascii_uppercase()),
        (None, None) => None,
    };
    // 제안에 없거나, 내가 받을 수 없거나, 보조 항목(rtx 등)이면 남길 진짜 코덱이 없으므로 평소 순서를 쓴다.
    let usable = |c: &String| {
        !is_helper(c)
            && offered.iter().any(|o| o.eq_ignore_ascii_case(c))
            && sorted.iter().any(|cap| cap_name(cap) == *c)
    };
    let Some(chosen) = chosen.filter(usable) else {
        return sorted;
    };
    sorted
        .into_iter()
        .filter(|c| {
            let name = cap_name(c);
            name == chosen || is_helper(&name)
        })
        .collect()
}

/// SDP의 영상 줄(`m=video`)에서 `codec` 이름의 페이로드 번호를 맨 앞으로 옮긴다.
/// 그 코덱이 없거나 영상 줄이 없으면 그대로 돌려준다. 줄바꿈(`\r\n`)은 지킨다.
pub(crate) fn move_video_codec_first(sdp: &str, codec: &str) -> String {
    // 영상 줄마다 rtpmap에서 그 코덱의 페이로드 번호를 모은다.
    let lines: Vec<&str> = sdp.split_inclusive('\n').collect();
    let mut out = String::with_capacity(sdp.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if !line.starts_with("m=video") {
            out.push_str(line);
            i += 1;
            continue;
        }
        // 이 영상 줄의 끝(다음 m= 앞)까지
        let end = lines[i + 1..]
            .iter()
            .position(|l| l.starts_with("m="))
            .map(|p| i + 1 + p)
            .unwrap_or(lines.len());
        let wanted: Vec<String> = lines[i + 1..end]
            .iter()
            .filter_map(|l| {
                let rest = l.trim_end().strip_prefix("a=rtpmap:")?;
                let (pt, enc) = rest.split_once(' ')?;
                let name = enc.split('/').next()?;
                name.eq_ignore_ascii_case(codec).then(|| pt.to_owned())
            })
            .collect();
        let body = line.trim_end_matches(['\r', '\n']);
        let eol = &line[body.len()..];
        let mut parts: Vec<&str> = body.split(' ').collect();
        if parts.len() > 3 && !wanted.is_empty() {
            let (head, pts) = parts.split_at_mut(3);
            let mut sorted: Vec<&str> = pts.to_vec();
            sorted.sort_by_key(|p| !wanted.iter().any(|w| w == p));
            out.push_str(&head.join(" "));
            for p in sorted {
                out.push(' ');
                out.push_str(p);
            }
            out.push_str(eol);
        } else {
            out.push_str(line);
        }
        for l in &lines[i + 1..end] {
            out.push_str(l);
        }
        i = end;
    }
    out
}

/// SDP(제안)의 영상 줄에 들어 있는 코덱 이름들 (대문자).
pub(crate) fn sdp_video_codecs(sdp: &str) -> Vec<String> {
    let mut in_video = false;
    let mut out = Vec::new();
    for line in sdp.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("m=") {
            in_video = rest.starts_with("video");
        } else if in_video {
            if let Some(rest) = line.strip_prefix("a=rtpmap:") {
                if let Some(name) = rest
                    .split_whitespace()
                    .nth(1)
                    .and_then(|e| e.split('/').next())
                {
                    let name = name.to_ascii_uppercase();
                    if !out.contains(&name) {
                        out.push(name);
                    }
                }
            }
        }
    }
    out
}

/// 화면을 VP9로 보낼 때 보는 사람 한 명에게 잡는 CPU 스레드 수. 친구마다 따로 압축한다.
pub(crate) const VP9_THREADS_PER_VIEWER: usize = 3;

/// 내 화면을 보낼 코덱의 페이로드 번호. `None`이면 협상한 첫 코덱으로 보낸다.
///
/// 하드웨어 H.264 인코더가 없으면 협상한 첫 코덱(H.264)은 OpenH264가 압축한다. 화면용 OpenH264는
/// 화질을 일정 아래로 낮추지 않고, 비트레이트에 안 들어가는 장을 건너뛴다. 창을 끌면 60fps가 10fps
/// 아래로 떨어진다. VP9는 같은 비트레이트에서 60fps를 지키므로 그때는 VP9로 보낸다 (#199).
///
/// - `negotiated`: 이 연결에서 협상한 코덱. 상대가 VP9를 못 받으면 들어 있지 않다.
/// - `viewers`: 내 화면을 보는 사람 수, `threads`: 이 컴퓨터의 CPU 스레드 수. VP9는 크게 움직일 때
///   CPU를 두 배쯤 더 쓰고 친구마다 따로 압축하므로, 모자라면 H.264로 보낸다.
pub(crate) fn sending_codec(
    mine: ShareCodec,
    info: &EncoderInfo,
    negotiated: &[RtpCodecParameters],
    viewers: usize,
    threads: usize,
) -> Option<u8> {
    let has = |list: &[String], name: &str| list.iter().any(|c| c == name);
    if mine != ShareCodec::Auto || has(&info.hardware, "H264") || !has(&info.software, "VP9") {
        return None;
    }
    if threads < viewers.max(1) * VP9_THREADS_PER_VIEWER {
        return None;
    }
    negotiated
        .iter()
        .find(|c| {
            // 프로파일 0이 8비트 4:2:0이다. 적혀 있지 않으면 0이다.
            let profile = c.parameters.iter().find(|(k, _)| k == "profile-id");
            c.mime_type.eq_ignore_ascii_case("video/VP9") && profile.is_none_or(|(_, v)| v == "0")
        })
        .map(|c| c.payload_type)
}

/// 내 카메라를 보낼 코덱의 페이로드 번호. 하드웨어 H.264가 있으면 그것, 없으면 VP8.
///
/// VP8은 30fps를 가장 적은 CPU로 지킨다. 소프트웨어 H.264(OpenH264)는 장을 건너뛰고, VP9는 친구마다
/// 따로 압축하기에 무겁다. 코덱을 정하지 못하면 `None`(협상한 첫 코덱).
pub(crate) fn camera_codec(info: &EncoderInfo, negotiated: &[RtpCodecParameters]) -> Option<u8> {
    let find = |name: &str| {
        negotiated
            .iter()
            .find(|c| c.mime_type.eq_ignore_ascii_case(name))
            .map(|c| c.payload_type)
    };
    let hardware = info.hardware.iter().any(|c| c == "H264");
    hardware
        .then(|| find("video/H264"))
        .flatten()
        .or_else(|| find("video/VP8"))
}

/// 받을 수 있는 영상 코덱 목록.
pub(crate) fn receiver_video_codecs(factory: &PeerConnectionFactory) -> Vec<RtpCodecCapability> {
    factory
        .get_rtp_receiver_capabilities(MediaType::Video)
        .codecs
}

/// 내가 보내는 화면 공유 영상.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoSendStats {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// 지난번에 읽은 뒤로 실제로 보낸 비트레이트 (bps). 아직 모르면 0이고 `bitrate_known`이 거짓.
    pub bitrate_bps: f64,
    /// 비트레이트를 잴 수 있었는지 (첫 측정이면 거짓)
    pub bitrate_known: bool,
    /// 혼잡 제어가 인코더에 준 목표 비트레이트 (bps)
    pub target_bitrate_bps: f64,
    /// 인코더 이름 (예: "VideoToolbox", "OpenH264", "libvpx")
    pub encoder: String,
    /// 하드웨어(전력 효율) 인코더인지
    pub hardware: bool,
    /// 화질을 낮춘 까닭: "대역폭", "CPU", "기타" (낮추지 않았으면 빈 문자열)
    pub limited_by: String,
    /// 코덱 (예: "video/H264")
    pub codec: String,
    /// 지난번에 읽은 뒤로 한 장을 압축하는 데 걸린 평균 시간 (밀리초). 압축한 장이 없으면 `None`.
    pub encode_ms: Option<f64>,
    /// 지난번에 읽은 뒤로 압축한 장의 평균 양자화 값 (H.264는 0~51, 클수록 흐리다)
    pub qp: Option<f64>,
}

/// 받는 화면 공유 영상.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoRecvStats {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub bitrate_bps: f64,
    pub decoder: String,
    pub hardware: bool,
    pub frames_dropped: u32,
    /// 화면이 멈춘 횟수
    pub freezes: u32,
    pub codec: String,
}

impl VideoSendStats {
    /// 영상 하나의 요약.
    fn line(&self) -> String {
        let bitrate = if self.bitrate_known {
            format!("{:.2}Mbps", self.bitrate_bps / 1e6)
        } else {
            "비트레이트 재는 중".to_owned()
        };
        let mut line = format!(
            "{}x{} {:.0}fps {} (목표 {:.2}Mbps) {} {}{}",
            self.width,
            self.height,
            self.fps,
            bitrate,
            self.target_bitrate_bps / 1e6,
            short_codec(&self.codec),
            self.encoder,
            if self.hardware { "(하드웨어)" } else { "" }
        );
        if let (Some(ms), Some(qp)) = (self.encode_ms, self.qp) {
            line.push_str(&format!(", 압축 {ms:.1}ms QP {qp:.0}"));
        }
        if !self.limited_by.is_empty() {
            line.push_str(&format!(", {} 때문에 낮춤", self.limited_by));
        }
        line
    }
}

impl VideoRecvStats {
    /// 영상 하나의 요약.
    fn line(&self) -> String {
        format!(
            "{}x{} {:.0}fps {:.2}Mbps {} {}{}",
            self.width,
            self.height,
            self.fps,
            self.bitrate_bps / 1e6,
            short_codec(&self.codec),
            self.decoder,
            if self.hardware { "(하드웨어)" } else { "" }
        )
    }

    /// 매끄럽지 않았으면 그 숫자.
    fn trouble(&self) -> String {
        if self.freezes == 0 && self.frames_dropped == 0 {
            return String::new();
        }
        format!(
            ", 멈춤 {}번, 버린 프레임 {}",
            self.freezes, self.frames_dropped
        )
    }
}

/// 통화 숫자 한 묶음.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallStats {
    /// 내가 보내는 화면 (공유한 적이 없으면 비어 있을 수 있다)
    pub video_send: Option<VideoSendStats>,
    /// 받는 화면
    pub video_recv: Option<VideoRecvStats>,
    /// 내가 보내는 카메라 (켠 적이 없으면 비어 있을 수 있다)
    pub camera_send: Option<VideoSendStats>,
    /// 받는 카메라
    pub camera_recv: Option<VideoRecvStats>,
    /// 혼잡 제어가 잰 이 연결의 업로드 여유 (bps)
    pub available_outgoing_bps: Option<f64>,
    /// 왕복 시간 (밀리초)
    pub rtt_ms: Option<f64>,
    /// 지금 쓰는 길: 내 쪽 후보 종류 ("host" 같은 공유기 안 직접, "srflx" 공유기 밖 직접, "relay" TURN 중계)
    pub route: Option<String>,
    /// 지금 쓰는 길의 상대 쪽 후보 종류
    pub remote_route: Option<String>,
    /// 내 쪽 망 종류 (libwebrtc가 알려 준 "wifi", "ethernet", "cellular", "vpn" 등)
    pub network: Option<String>,
    /// 받는 쪽이 알려 준 내 화면의 손실률 (%)
    pub loss_pct: Option<f64>,
    /// 지난번에 읽은 뒤로 이 친구의 목소리가 나에게 들린 크기 (0.0~1.0). libwebrtc가
    /// 10ms마다 잰 가장 큰 값의 평균이다.
    pub voice_level: Option<f64>,
    /// 이 친구의 공유 소리가 나에게 들린 크기. 공유 소리 크기를 바꾸면 따라 바뀐다.
    pub share_level: Option<f64>,
}

impl CallStats {
    /// 이어진 길을 쉬운 말로 (예: "같은 망 직접(와이파이)"). 모르면 `None`. IP 주소는 넣지 않는다.
    pub fn route_line(&self) -> Option<String> {
        let local = self.route.as_deref()?;
        let remote = self.remote_route.as_deref().unwrap_or("");
        let way = if local == "relay" || remote == "relay" {
            "TURN 중계"
        } else if local == "host" && remote == "host" {
            "같은 망 직접"
        } else if local == "srflx" || remote == "srflx" {
            "공유기 밖 직접"
        } else {
            "직접"
        };
        let network = match self.network.as_deref() {
            Some("wifi") => Some("와이파이"),
            Some("ethernet") => Some("유선"),
            Some("cellular") => Some("휴대폰 망"),
            Some("vpn") => Some("VPN"),
            _ => None,
        };
        Some(match network {
            Some(n) => format!("{way}({n})"),
            None => way.to_owned(),
        })
    }

    /// 오가는 카메라의 한 줄 요약들 (예: "보냄 640x360 30fps 0.50Mbps (목표 0.60Mbps) VP8 libvpx").
    pub fn camera_lines(&self) -> Vec<String> {
        let sent = self.camera_send.as_ref();
        let got = self.camera_recv.as_ref();
        let sent = sent.filter(|s| s.width > 0 && s.fps > 0.0);
        let got = got.filter(|r| r.width > 0);
        let sent = sent.map(|s| format!("보냄 {}", s.line()));
        let got = got.map(|r| format!("받음 {}{}", r.line(), r.trouble()));
        sent.into_iter().chain(got).collect()
    }

    /// 보내는 화면 한 줄 요약 (예: "1920x1080 30fps 2.1Mbps H264 VideoToolbox(하드웨어)").
    pub fn send_line(&self) -> Option<String> {
        let s = self.video_send.as_ref().filter(|s| s.width > 0)?;
        let mut line = s.line();
        if let Some(bps) = self.available_outgoing_bps {
            line.push_str(&format!(", 업로드 여유 {:.1}Mbps", bps / 1e6));
        }
        if let Some(rtt) = self.rtt_ms {
            line.push_str(&format!(", 왕복 {rtt:.0}ms"));
        }
        if let Some(loss) = self.loss_pct {
            line.push_str(&format!(", 손실 {loss:.1}%"));
        }
        if let Some(route) = self.route_line() {
            line.push_str(&format!(", {route}"));
        }
        Some(line)
    }

    /// 받는 화면 한 줄 요약.
    pub fn recv_line(&self) -> Option<String> {
        let r = self.video_recv.as_ref().filter(|r| r.width > 0)?;
        let mut line = r.line();
        if let Some(level) = self.share_level {
            line.push_str(&format!(", 소리 {level:.2}"));
        }
        line.push_str(&r.trouble());
        if let Some(rtt) = self.rtt_ms {
            line.push_str(&format!(", 왕복 {rtt:.0}ms"));
        }
        if let Some(route) = self.route_line() {
            line.push_str(&format!(", {route}"));
        }
        Some(line)
    }
}

fn short_codec(mime: &str) -> &str {
    mime.split_once('/').map(|(_, n)| n).unwrap_or(mime)
}

/// 비트레이트를 계산하려고 지난번 값을 기억한다.
#[derive(Debug, Default)]
pub(crate) struct StatsHistory {
    /// 보내는 영상 스트림(통계 id)별 지난 값
    sent: std::collections::HashMap<String, RateSample>,
    /// 보내는 영상 스트림별로 지금까지 압축한 장 수, 걸린 시간 합(초), 양자화 값 합
    encoded: std::collections::HashMap<String, (u32, f64, u64)>,
    recv: Option<(i64, u64)>,
    camera_recv: Option<(i64, u64)>,
    /// 받는 소리 스트림별로 지금까지 들린 소리의 세기 합과 시간(초)
    heard: std::collections::HashMap<String, (f64, f64)>,
}

/// 지난번에 읽은 뒤로 들린 (목소리, 공유 소리)의 크기. `share`는 공유 소리 트랙의 이름이다.
pub(crate) fn heard_levels(
    stats: &[RtcStats],
    share: Option<&str>,
    history: &mut StatsHistory,
) -> (Option<f64>, Option<f64>) {
    let mut out = (None, None);
    for s in stats {
        let RtcStats::InboundRtp(i) = s else { continue };
        if i.stream.kind != "audio" {
            continue;
        }
        let (id, sound) = (&i.rtc.id, &i.inbound);
        let now = (sound.total_audio_energy, sound.total_samples_duration);
        let before = history.heard.insert(id.clone(), now).unwrap_or_default();
        let level = heard_level(before, now);
        if share == Some(sound.track_identifier.as_str()) {
            out.1 = level;
        } else {
            out.0 = level;
        }
    }
    out
}

/// 두 번 읽은 사이에 들린 소리의 평균 크기 (0.0~1.0). 그사이 들은 시간이 없으면 `None`.
fn heard_level(before: (f64, f64), now: (f64, f64)) -> Option<f64> {
    let (energy, secs) = (now.0 - before.0, now.1 - before.1);
    (energy >= 0.0 && secs > 0.0).then(|| (energy / secs).sqrt())
}

/// 비트레이트를 계산하려고 기억해 두는 지난 측정.
#[derive(Debug, Clone, Copy)]
struct RateSample {
    ts_us: i64,
    bytes: u64,
    /// 지난번에 계산한 비트레이트. 처음이면 `None`.
    bps: Option<f64>,
}

/// 지난 측정과 비교해 비트레이트를 낸다. 처음이면 `None`.
/// libwebrtc는 통계를 잠깐 기억해 두므로, 같은 시각의 통계가 다시 오면 지난번 값을 그대로 낸다.
fn sample_rate(prev: &mut Option<RateSample>, ts_us: i64, bytes: u64) -> Option<f64> {
    let bps = match *prev {
        Some(p) if ts_us == p.ts_us => return p.bps,
        Some(p) if ts_us > p.ts_us && bytes >= p.bytes => {
            Some((bytes - p.bytes) as f64 * 8.0 / ((ts_us - p.ts_us) as f64 / 1_000_000.0))
        }
        _ => None,
    };
    *prev = Some(RateSample { ts_us, bytes, bps });
    bps
}

/// 지난 값과 견줘 한 장에 걸린 압축 시간(밀리초)과 평균 양자화 값. 새로 압축한 장이 없으면 `None`.
fn per_frame(before: (u32, f64, u64), now: (u32, f64, u64)) -> (Option<f64>, Option<f64>) {
    let frames = now.0.saturating_sub(before.0);
    if frames == 0 || now.1 < before.1 || now.2 < before.2 {
        return (None, None);
    }
    let frames = frames as f64;
    (
        Some((now.1 - before.1) * 1000.0 / frames),
        Some((now.2 - before.2) as f64 / frames),
    )
}

fn rate(prev: &mut Option<(i64, u64)>, ts_us: i64, bytes: u64) -> f64 {
    let r = match *prev {
        Some((t, b)) if ts_us > t && bytes >= b => {
            (bytes - b) as f64 * 8.0 / ((ts_us - t) as f64 / 1_000_000.0)
        }
        _ => 0.0,
    };
    *prev = Some((ts_us, bytes));
    r
}

/// 지금 쓰는 길 (고른 후보 쌍). 아직 정해지지 않았으면 `None`.
///
/// 길이 바뀌면 옛 길도 `nominated`로 남아서 그것만으로는 모른다 (#245).
fn path_in_use(stats: &[RtcStats]) -> Option<&CandidatePairStats> {
    let pairs = || {
        stats.iter().filter_map(|s| match s {
            RtcStats::CandidatePair(c) => Some(c),
            _ => None,
        })
    };
    let chosen = stats.iter().find_map(|s| match s {
        RtcStats::Transport(t) => {
            pairs().find(|p| p.rtc.id == t.transport.selected_candidate_pair_id)
        }
        _ => None,
    });
    chosen.or_else(|| pairs().find(|p| p.candidate_pair.nominated))
}

/// [`link_sample`]이 보낸 양을 재려고 지난번에 읽은 것.
#[derive(Debug, Default)]
pub(crate) struct PathHistory {
    /// 어느 길의 숫자인지. 길마다 따로 세므로 바뀌면 처음부터 다시 잰다.
    path: String,
    sent: Option<(i64, u64)>,
}

/// libwebrtc 통계에서 화면 공유에 필요한 숫자만 뽑는다.
///
/// `camera`는 카메라 영상 자리의 이름(mid)이다. 나머지 영상은 화면이다.
pub(crate) fn summarize(
    stats: &[RtcStats],
    camera: Option<&str>,
    history: &mut StatsHistory,
) -> CallStats {
    let codec_of = |id: &str| {
        stats
            .iter()
            .find_map(|s| match s {
                RtcStats::Codec(c) if c.rtc.id == id => Some(c.codec.mime_type.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let mut out = CallStats::default();
    // 보내는 영상 스트림이 둘 이상이면(예: 멈춘 옛 스트림) 쓰는 중인 스트림, 그중 많이 보낸 쪽을 본다.
    let is_camera = |mid: &str| camera == Some(mid);
    let best = |face: bool| {
        stats
            .iter()
            .filter_map(|s| match s {
                RtcStats::OutboundRtp(o) if o.stream.kind == "video" => Some(o),
                _ => None,
            })
            .filter(|o| is_camera(&o.outbound.mid) == face)
            .max_by_key(|o| (o.outbound.active, o.sent.bytes_sent))
    };
    let mut sent = |o: &OutboundRtpStats| {
        let limited_by = match o.outbound.quality_limitation_reason {
            QualityLimitationReason::None => "",
            QualityLimitationReason::Bandwidth => "대역폭",
            QualityLimitationReason::Cpu => "CPU",
            QualityLimitationReason::Other => "기타",
        };
        let mut prev = history.sent.get(&o.rtc.id).copied();
        let bps = sample_rate(&mut prev, o.rtc.timestamp, o.sent.bytes_sent);
        if let Some(p) = prev {
            history.sent.insert(o.rtc.id.clone(), p);
        }
        let now = (
            o.outbound.frames_encoded,
            o.outbound.total_encode_time,
            o.outbound.qp_sum,
        );
        let before = history.encoded.insert(o.rtc.id.clone(), now);
        let (encode_ms, qp) = per_frame(before.unwrap_or_default(), now);
        VideoSendStats {
            encode_ms,
            qp,
            width: o.outbound.frame_width,
            height: o.outbound.frame_height,
            fps: o.outbound.frames_per_second,
            bitrate_bps: bps.unwrap_or(0.0),
            bitrate_known: bps.is_some(),
            target_bitrate_bps: o.outbound.target_bitrate,
            encoder: o.outbound.encoder_implementation.clone(),
            hardware: o.outbound.power_efficient_encoder,
            limited_by: limited_by.into(),
            codec: codec_of(&o.stream.codec_id),
        }
    };
    let (screen, face) = (best(false), best(true));
    out.video_send = screen.map(&mut sent);
    out.camera_send = face.map(&mut sent);
    let face_id = face.map(|o| o.rtc.id.as_str());
    let path = path_in_use(stats).map(|c| &c.candidate_pair);
    if let Some(p) = path {
        if p.available_outgoing_bitrate > 0.0 {
            out.available_outgoing_bps = Some(p.available_outgoing_bitrate);
        }
        if p.current_round_trip_time > 0.0 {
            out.rtt_ms = Some(p.current_round_trip_time * 1000.0);
        }
    }
    for s in stats {
        match s {
            RtcStats::InboundRtp(i) if i.stream.kind == "video" => {
                let (slot, before) = if is_camera(&i.inbound.mid) {
                    (&mut out.camera_recv, &mut history.camera_recv)
                } else {
                    (&mut out.video_recv, &mut history.recv)
                };
                *slot = Some(VideoRecvStats {
                    width: i.inbound.frame_width,
                    height: i.inbound.frame_height,
                    fps: i.inbound.frames_per_second,
                    bitrate_bps: rate(before, i.rtc.timestamp, i.inbound.bytes_received),
                    decoder: i.inbound.decoder_implementation.clone(),
                    hardware: i.inbound.power_efficient_decoder,
                    frames_dropped: i.inbound.frames_dropped,
                    freezes: i.inbound.freeze_count,
                    codec: codec_of(&i.stream.codec_id),
                });
            }
            // 받는 쪽이 알려 준 내 화면의 손실 (소리와 카메라는 보지 않는다)
            RtcStats::RemoteInboundRtp(r)
                if r.stream.kind == "video"
                    && face_id != Some(r.remote_inbound.local_id.as_str()) =>
            {
                out.loss_pct = Some(r.remote_inbound.fraction_lost * 100.0);
            }
            _ => {}
        }
    }
    // 후보의 종류와 망 종류만 본다 (주소와 포트는 로그에 남기지 않는다).
    if let Some(id) = path.map(|p| &p.local_candidate_id) {
        if let Some(c) = stats.iter().find_map(|s| match s {
            RtcStats::LocalCandidate(c) if c.rtc.id == *id => Some(&c.local_candidate),
            _ => None,
        }) {
            out.route = c.candidate_type.map(|t| format!("{t:?}").to_lowercase());
            out.network = c.network_type.clone().filter(|n| !n.is_empty());
        }
    }
    if let Some(id) = path.map(|p| &p.remote_candidate_id) {
        out.remote_route = stats.iter().find_map(|s| match s {
            RtcStats::RemoteCandidate(c) if c.rtc.id == *id => c
                .remote_candidate
                .candidate_type
                .map(|t| format!("{t:?}").to_lowercase()),
            _ => None,
        });
    }
    out
}

/// 업로드 재기용: 지금 쓰는 연결의 혼잡 제어 추정값과 실제로 보낸 양, TURN 여부.
/// 연결이 아직 정해지지 않았으면 `None`.
///
/// 화면을 보내는 중에 혼잡 제어가 인코더에 준 목표가 `cap_bps`의 70%보다 낮거나 libwebrtc가
/// 대역폭 때문에 화질을 낮추고 있으면 `video_limited`. 공유를 막 시작하면 목표가 낮게 시작하므로
/// 부르는 쪽이 몇 초 이어지는지 본다. 카메라(`camera` 자리)가 흐린 것은 세지 않는다.
pub(crate) fn link_sample(
    stats: &[RtcStats],
    camera: Option<&str>,
    history: &mut PathHistory,
    cap_bps: f64,
) -> Option<crate::relay::LinkSample> {
    let pair = path_in_use(stats)?;
    if history.path != pair.rtc.id {
        *history = PathHistory {
            path: pair.rtc.id.clone(),
            sent: None,
        };
    }
    let p = &pair.candidate_pair;
    let relayed = stats.iter().any(|s| match s {
        RtcStats::LocalCandidate(c) if c.rtc.id == p.local_candidate_id => c
            .local_candidate
            .candidate_type
            .map(|t| format!("{t:?}").eq_ignore_ascii_case("relay"))
            .unwrap_or(false),
        _ => false,
    });
    // 화면이 바뀌지 않으면 인코더가 적게 내고 혼잡 제어 목표도 낮게 머무르므로, 목표가 낮은 것만으로는
    // 모자란다고 보지 않는다. 목표가 낮으면서 찍은 프레임을 제대로 못 보낼 때만 모자란 것으로 본다.
    let source_fps = stats
        .iter()
        .filter_map(|s| match s {
            RtcStats::MediaSource(m)
                if m.source.kind == "video" && m.source.track_identifier != CAMERA_TRACK =>
            {
                Some(m.video.frames_per_second)
            }
            _ => None,
        })
        .fold(0.0_f64, f64::max);
    let video_limited = stats.iter().any(|s| match s {
        RtcStats::OutboundRtp(o)
            if o.stream.kind == "video" && o.outbound.active && camera != Some(&o.outbound.mid) =>
        {
            let out = &o.outbound;
            out.quality_limitation_reason == QualityLimitationReason::Bandwidth
                || (out.target_bitrate > 0.0
                    && out.target_bitrate < cap_bps * 0.7
                    && source_fps > 0.0
                    && out.frames_per_second < source_fps * 0.7)
        }
        _ => false,
    });
    Some(crate::relay::LinkSample {
        available_bps: p.available_outgoing_bitrate.max(0.0),
        sent_bps: rate(&mut history.sent, pair.rtc.timestamp, p.bytes_sent),
        relayed,
        video_limited,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(mime: &str) -> RtpCodecCapability {
        RtpCodecCapability {
            channels: None,
            clock_rate: Some(90_000),
            mime_type: mime.into(),
            sdp_fmtp_line: None,
        }
    }

    fn info(software: &[&str]) -> EncoderInfo {
        EncoderInfo {
            hardware: vec![],
            software: software.iter().map(|s| s.to_string()).collect(),
            backends: vec![],
        }
    }

    /// 협상한 코덱 목록: 이름, 페이로드 번호, VP9 프로파일.
    fn negotiated(list: &[(&str, u8, &str)]) -> Vec<RtpCodecParameters> {
        list.iter()
            .map(|(name, pt, profile)| {
                let mut c = RtpCodecParameters::default();
                c.payload_type = *pt;
                c.mime_type = format!("video/{name}");
                if !profile.is_empty() {
                    c.parameters.push(("profile-id".into(), (*profile).into()));
                }
                c
            })
            .collect()
    }

    #[test]
    fn software_h264_is_replaced_by_vp9() {
        let soft = info(&["VP8", "VP9", "H264"]);
        let mac = EncoderInfo {
            hardware: vec!["H264".into()],
            ..soft.clone()
        };
        let all = negotiated(&[("H264", 102, ""), ("VP8", 96, ""), ("VP9", 98, "0")]);
        let pick = |mine, info: &EncoderInfo, codecs: &[RtpCodecParameters]| {
            sending_codec(mine, info, codecs, 1, 12)
        };
        assert_eq!(pick(ShareCodec::Auto, &soft, &all), Some(98));
        // 하드웨어 H.264가 있으면 그대로
        assert_eq!(pick(ShareCodec::Auto, &mac, &all), None);
        // 직접 고른 코덱은 바꾸지 않는다
        for mine in [ShareCodec::H264, ShareCodec::Vp8, ShareCodec::Av1] {
            assert_eq!(pick(mine, &soft, &all), None, "{mine:?}");
        }
        // 이 컴퓨터가 VP9를 만들지 못하거나 상대가 받지 못하면 그대로
        assert_eq!(pick(ShareCodec::Auto, &info(&["VP8", "H264"]), &all), None);
        let no_vp9 = negotiated(&[("H264", 102, ""), ("VP8", 96, "")]);
        assert_eq!(pick(ShareCodec::Auto, &soft, &no_vp9), None);
        assert_eq!(pick(ShareCodec::Auto, &soft, &[]), None);
    }

    #[test]
    fn only_the_8_bit_vp9_profile_is_used() {
        let soft = info(&["VP8", "VP9", "H264"]);
        let pick =
            |codecs: &[RtpCodecParameters]| sending_codec(ShareCodec::Auto, &soft, codecs, 1, 12);
        let ten_bit_first = negotiated(&[("H264", 102, ""), ("VP9", 100, "2"), ("VP9", 98, "0")]);
        assert_eq!(pick(&ten_bit_first), Some(98));
        assert_eq!(pick(&negotiated(&[("VP9", 100, "2")])), None);
        // 프로파일이 적혀 있지 않으면 0이다
        assert_eq!(pick(&negotiated(&[("VP9", 98, "")])), Some(98));
    }

    #[test]
    fn vp9_needs_enough_cpu_for_every_viewer() {
        let soft = info(&["VP8", "VP9", "H264"]);
        let codecs = negotiated(&[("H264", 102, ""), ("VP9", 98, "0")]);
        let vp9 = |viewers, threads| {
            sending_codec(ShareCodec::Auto, &soft, &codecs, viewers, threads).is_some()
        };
        for (threads, most) in [(4, 1), (8, 2), (12, 4), (16, 5), (24, 8)] {
            for viewers in 1..=8 {
                assert_eq!(
                    vp9(viewers, threads),
                    viewers <= most,
                    "{threads}스레드, {viewers}명"
                );
            }
        }
        // 아직 아무도 없을 때는 한 명으로 본다
        assert!(vp9(0, 4) && !vp9(0, 2));
    }

    #[test]
    fn encode_time_and_qp_are_averages_since_the_last_reading() {
        for (before, now, ms, qp) in [
            ((0, 0.0, 0), (10, 0.05, 300), 5.0, 30.0),
            ((10, 0.05, 300), (14, 0.15, 460), 25.0, 40.0),
        ] {
            let (got_ms, got_qp) = per_frame(before, now);
            assert!((got_ms.unwrap() - ms).abs() < 1e-9, "{got_ms:?}");
            assert_eq!(got_qp, Some(qp));
        }
        // 새로 압축한 장이 없거나 숫자가 처음부터 다시 시작하면 모른다
        for before in [(14, 0.15, 460), (20, 0.0, 0), (3, 0.2, 0), (3, 0.0, 900)] {
            assert_eq!(per_frame(before, (14, 0.15, 460)), (None, None));
        }
    }

    #[test]
    fn send_line_tells_encode_time_and_qp_when_known() {
        let line = |encode_ms, qp| {
            CallStats {
                video_send: Some(VideoSendStats {
                    width: 1920,
                    height: 1080,
                    encode_ms,
                    qp,
                    ..Default::default()
                }),
                ..Default::default()
            }
            .send_line()
            .unwrap()
        };
        assert!(line(Some(13.75), Some(98.4)).contains(", 압축 13.8ms QP 98"));
        assert!(!line(None, None).contains("압축"));
    }

    #[test]
    fn auto_prefers_h264_when_available() {
        assert_eq!(
            codec_order(ShareCodec::Auto, &info(&["VP8", "H264"])),
            ["H264", "VP8", "VP9", "AV1"]
        );
        assert_eq!(
            codec_order(ShareCodec::Auto, &info(&["VP8", "VP9"]))[0],
            "VP8"
        );
        assert_eq!(
            codec_order(ShareCodec::Vp9, &info(&["VP8", "H264"])),
            ["VP9", "H264", "VP8", "AV1"]
        );
    }

    #[test]
    fn codecs_are_sorted_with_helpers_last() {
        let caps = vec![
            cap("video/VP8"),
            cap("video/rtx"),
            cap("video/VP9"),
            cap("video/H264"),
            cap("video/red"),
            cap("video/H264"),
            cap("video/AV1"),
        ];
        let sorted: Vec<_> = sort_codecs(caps, &["H264", "VP8", "VP9", "AV1"])
            .into_iter()
            .map(|c| c.mime_type)
            .collect();
        assert_eq!(
            sorted,
            [
                "video/H264",
                "video/H264",
                "video/VP8",
                "video/VP9",
                "video/AV1",
                "video/rtx",
                "video/red"
            ]
        );
    }

    fn h264(fmtp: &str) -> RtpCodecCapability {
        RtpCodecCapability {
            sdp_fmtp_line: Some(fmtp.into()),
            ..cap("video/H264")
        }
    }

    /// Windows·Linux(하드웨어 인코더 없음)가 받을 수 있다고 내놓는 순서 그대로.
    fn windows_caps() -> Vec<RtpCodecCapability> {
        vec![
            cap("video/VP8"),
            cap("video/rtx"),
            h264("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"),
            h264("level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42001f"),
            h264("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"),
            h264("level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f"),
            h264("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=4d001f"),
            cap("video/AV1"),
            cap("video/red"),
        ]
    }

    #[test]
    fn constrained_baseline_comes_first_so_videotoolbox_can_encode() {
        let sorted = sort_codecs(
            windows_caps(),
            &codec_order(ShareCodec::Auto, &info(&["H264"])),
        );
        assert_eq!(
            sorted[0].sdp_fmtp_line.as_deref(),
            Some("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f")
        );
        assert_eq!(
            sorted[1].sdp_fmtp_line.as_deref(),
            Some("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f")
        );
    }

    #[test]
    fn chosen_codec_is_the_only_one_in_the_answer() {
        let offered: Vec<String> = ["VP8", "H264", "AV1", "RTX"].map(String::from).to_vec();
        let names = |v: Vec<RtpCodecCapability>| -> Vec<String> {
            let mut n: Vec<String> = v.iter().map(cap_name).collect();
            n.dedup();
            n
        };
        let i = info(&["VP8", "H264"]);
        // 제안한 쪽이 VP8을 골랐으면 응답에는 VP8만
        assert_eq!(
            names(screen_codecs(
                windows_caps(),
                ShareCodec::Auto,
                &i,
                Some((Some("VP8"), &offered))
            )),
            ["VP8", "RTX", "RED"]
        );
        // 응답하는 내가 골랐으면 내 것
        assert_eq!(
            names(screen_codecs(
                windows_caps(),
                ShareCodec::Vp8,
                &i,
                Some((None, &offered))
            )),
            ["VP8", "RTX", "RED"]
        );
        // 둘 다 다르게 골랐으면 내 것
        assert_eq!(
            names(screen_codecs(
                windows_caps(),
                ShareCodec::Av1,
                &i,
                Some((Some("VP8"), &offered))
            )),
            ["AV1", "RTX", "RED"]
        );
        // 아무도 안 골랐으면 평소 순서 (H.264 먼저)
        assert_eq!(
            names(screen_codecs(
                windows_caps(),
                ShareCodec::Auto,
                &i,
                Some((None, &offered))
            ))[0],
            "H264"
        );
        // 제안에 없는 코덱을 골랐으면 평소 순서
        assert_eq!(
            names(screen_codecs(
                windows_caps(),
                ShareCodec::Vp9,
                &i,
                Some((None, &offered))
            ))[0],
            "H264"
        );
        // 상대가 고른 것이 내가 못 받는 코덱이거나 보조 항목이면 평소 순서
        let offered: Vec<String> = ["VP9", "H264", "RTX"].map(String::from).to_vec();
        for theirs in ["VP9", "rtx"] {
            assert_eq!(
                names(screen_codecs(
                    windows_caps(),
                    ShareCodec::Auto,
                    &i,
                    Some((Some(theirs), &offered))
                ))[0],
                "H264",
                "{theirs}"
            );
        }
    }

    #[test]
    fn sdp_video_codec_names() {
        let sdp = "v=0\r\nm=audio 9 UDP 111\r\na=rtpmap:111 opus/48000/2\r\nm=video 9 UDP 96 97 98\r\na=rtpmap:96 VP8/90000\r\na=rtpmap:97 rtx/90000\r\na=rtpmap:98 H264/90000\r\n";
        assert_eq!(sdp_video_codecs(sdp), ["VP8", "RTX", "H264"]);
    }

    #[test]
    fn chosen_codec_moves_to_front_of_video_line() {
        let sdp = "v=0\r\nm=audio 9 UDP 111 63\r\na=rtpmap:111 opus/48000/2\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 97 98 99\r\na=rtpmap:96 H264/90000\r\na=rtpmap:97 rtx/90000\r\na=rtpmap:98 VP8/90000\r\na=rtpmap:99 rtx/90000\r\n";
        let moved = move_video_codec_first(sdp, "VP8");
        assert!(
            moved.contains("m=video 9 UDP/TLS/RTP/SAVPF 98 96 97 99\r\n"),
            "{moved}"
        );
        assert!(moved.contains("m=audio 9 UDP 111 63\r\n"));
        assert_eq!(moved.len(), sdp.len());
        // 없는 코덱이면 그대로
        assert_eq!(move_video_codec_first(sdp, "AV1"), sdp);
        // 상대가 보낸 글이라 모양이 틀릴 수 있다. 그래도 멈추지 않는다.
        let short = "m=video\r\na=rtpmap:98 VP8/90000\r\n";
        assert_eq!(move_video_codec_first(short, "VP8"), short);
    }

    #[test]
    fn start_floor_is_lifted_once_after_the_warmup() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut f = StartFloor::default();
        assert!(!f.take_expired(t0), "시작 전에는 풀 것이 없음");
        f.begin(t0);
        assert!(!f.take_expired(t0 + START_FLOOR_FOR - Duration::from_millis(1)));
        assert!(f.take_expired(t0 + START_FLOOR_FOR), "때가 되면 한 번 푼다");
        assert!(
            !f.take_expired(t0 + START_FLOOR_FOR * 2),
            "두 번 풀지 않는다"
        );
        // 다시 시작하면 다시 센다.
        f.begin(t0 + START_FLOOR_FOR * 3);
        assert!(f.take_expired(t0 + START_FLOOR_FOR * 4));
    }

    #[test]
    fn share_start_bitrate_uses_measured_upload_per_viewer() {
        const M: u64 = 1_000_000;
        // 잰 업로드 6Mbps, 두 명이 보면 한 명에 3Mbps. 상한 6Mbps보다 작다.
        assert_eq!(share_start_bitrate(Some(6 * M), 2, 6 * M, None, M), 3 * M);
        // 상한을 넘지 않는다.
        assert_eq!(share_start_bitrate(Some(20 * M), 1, 3 * M, None, M), 3 * M);
        // TURN을 거치면 TURN 상한도 넘지 않는다.
        assert_eq!(
            share_start_bitrate(Some(20 * M), 1, 6 * M, Some(1_500_000), M),
            1_500_000
        );
        // 잰 값이 없으면 기본 시작값.
        assert_eq!(share_start_bitrate(None, 3, 6 * M, None, M), M);
        // 아무도 없거나 잰 값이 아주 낮아도 너무 낮게 시작하지 않는다.
        assert_eq!(share_start_bitrate(Some(6 * M), 0, 6 * M, None, M), 6 * M);
        assert_eq!(
            share_start_bitrate(Some(50_000), 1, 6 * M, None, M),
            MIN_START_BITRATE_BPS
        );
    }

    #[test]
    fn default_60fps_share_needs_6mbps_per_viewer_and_turn_stays_capped() {
        use crate::capture::DEFAULT_FPS;
        let need = ShareSettings::default().max_bitrate_for(Some((1920, 1080)), DEFAULT_FPS);
        assert_eq!(need, 6_000_000, "기본 fps의 1080p 상한");
        // TURN으로 이어지면 공유 시작값도 TURN 상한을 넘지 않는다.
        assert_eq!(
            share_start_bitrate(Some(20_000_000), 1, need, Some(1_500_000), 1_000_000),
            1_500_000
        );
    }

    #[test]
    fn max_bitrate_follows_size_and_fps() {
        let s = ShareSettings::default();
        let m = |size, fps| s.max_bitrate_for(size, fps);
        assert_eq!(m(Some((1920, 1080)), 30), 3_000_000);
        assert_eq!(m(Some((1920, 1080)), 60), 6_000_000);
        let hd = m(Some((1280, 720)), 30);
        assert!((1_330_000..=1_340_000).contains(&hd), "{hd}");
        // 동균 님이 정한 최대 6Mbps를 넘지 않는다
        assert_eq!(m(Some((3840, 2160)), 60), 6_000_000);
        assert_eq!(m(Some((2560, 1600)), 60), 6_000_000);
        assert_eq!(m(Some((640, 360)), 15), 1_000_000);
        // 아직 크기를 모르면 1080p로 본다
        assert_eq!(m(None, 30), 3_000_000);
    }

    #[test]
    fn a_few_viewers_share_what_four_would_use() {
        const M: u64 = 1_000_000;
        // 1080p 60fps
        let sixty: Vec<u64> = (0..9).map(|n| most_bitrate(6 * M, n)).collect();
        let want = [10, 10, 10, 8, 6, 6, 6, 6, 6].map(|m| m * M);
        assert_eq!(sixty, want);
        // 1080p 30fps
        assert_eq!(
            [1, 2, 3, 4].map(|n| most_bitrate(3 * M, n)),
            [5, 5, 4, 3].map(|m| m * M)
        );
        // 보는 사람을 모두 합쳐도 네 명이 볼 때보다 많이 쓰지 않는다
        for base in [M, 2_666_667, 3 * M, 6 * M] {
            for n in 1..=4 {
                assert!(most_bitrate(base, n) * n as u64 <= base * 4, "{base} {n}");
            }
        }
    }

    #[test]
    fn more_is_used_only_when_there_is_room() {
        const M: u64 = 1_000_000;
        let got = |room: f64| roomy_bitrate(6 * M, 10 * M, room * 1e6, 6 * M, 1);
        // 여유가 7.5Mbps는 넘어야 6Mbps보다 더 쓴다
        assert_eq!([0.0, 3.0, 6.0, 7.5].map(got), [6 * M; 4]);
        assert_eq!(got(10.0), 8 * M);
        assert_eq!([12.5, 13.0, 100.0].map(got), [10 * M; 3]);
        // 한 번 올린 뒤에는 그만큼 들어가는 동안 그대로 둬서, 여유가 흔들려도 압축기를 자꾸 건드리지 않는다
        let after = |was: u64, room: f64| roomy_bitrate(6 * M, 10 * M, room * 1e6, was, 1);
        assert_eq!(
            [12.0, 10.0, 8.0].map(|r| after(8 * M, r)),
            [9_500_000, 8 * M, 8 * M]
        );
        assert_eq!([7.9, 3.0].map(|r| after(8 * M, r)), [6 * M; 2]);
        assert_eq!(after(10 * M, 9.5), 7_500_000);
        // 보는 사람이 늘면 여유와 상관없이 나눈 몫까지 내려간다
        assert_eq!(roomy_bitrate(6 * M, 8 * M, 50e6, 10 * M, 3), 8 * M);
        for room in 0..200 {
            let room = room as f64 / 10.0;
            let used = got(room);
            assert!(used == 6 * M || used as f64 <= room * 0.8e6 + 1.0, "{room}");
        }
        assert_eq!(roomy_bitrate(6 * M, 6 * M, 100e6, 6 * M, 4), 6 * M);
    }

    #[test]
    fn viewers_do_not_use_the_same_room_twice() {
        const M: u64 = 1_000_000;
        // 여유 10Mbps가 두 연결에서 똑같이 보인다. 한 명이면 8Mbps지만 둘이면 7Mbps씩이다.
        let two = |room: f64, was| roomy_bitrate(6 * M, 10 * M, room * 1e6, was, 2);
        assert_eq!(
            [10.0, 12.5, 17.5].map(|r| two(r, 6 * M)),
            [7 * M, 8 * M, 10 * M]
        );
        // 둘이 2Mbps씩 더 쓰는 것이 여유에 들어가는 동안만 그대로 둔다
        assert_eq!([10.0, 9.9].map(|r| two(r, 8 * M)), [8 * M, 6_500_000]);
        for (n, room) in (1..4).flat_map(|n| (0..40).map(move |r| (n, r as f64))) {
            let cap = roomy_bitrate(6 * M, 10 * M, room * 1e6, 0, n);
            let extra = (cap - 6 * M) * n as u64;
            assert!(
                extra == 0 || (6 * M + extra) as f64 <= room * 0.8e6,
                "{n} {room}"
            );
        }
    }

    #[test]
    fn explicit_max_bitrate_is_used_as_is() {
        let s = ShareSettings {
            max_bitrate_bps: 2_000_000,
            max_bitrate_auto: false,
            ..ShareSettings::default()
        };
        assert_eq!(s.max_bitrate_for(Some((1920, 1080)), 60), 2_000_000);
        assert_eq!(s.max_bitrate_for(Some((640, 360)), 15), 2_000_000);
    }

    fn outbound(id: &str, ts_us: i64, bytes: u64, active: bool) -> RtcStats {
        let mut o = libwebrtc::stats::OutboundRtpStats::default();
        o.rtc.id = id.into();
        o.rtc.timestamp = ts_us;
        o.stream.kind = "video".into();
        o.sent.bytes_sent = bytes;
        o.outbound.active = active;
        o.outbound.frame_width = 1920;
        o.outbound.frame_height = 1080;
        RtcStats::OutboundRtp(o)
    }

    #[test]
    fn send_bitrate_uses_the_active_stream_and_survives_repeated_reads() {
        let mut h = StatsHistory::default();
        // 첫 측정: 비교할 값이 없으니 비트레이트를 모른다
        let first = summarize(
            &[
                outbound("a", 1_000_000, 0, true),
                outbound("b", 1_000_000, 900_000, false),
            ],
            None,
            &mut h,
        );
        assert!(!first.video_send.unwrap().bitrate_known);
        // 1초 뒤: 쓰는 스트림 a는 375,000바이트(3Mbps), 멈춘 스트림 b는 그대로
        let second = summarize(
            &[
                outbound("a", 2_000_000, 375_000, true),
                outbound("b", 2_000_000, 900_000, false),
            ],
            None,
            &mut h,
        )
        .video_send
        .unwrap();
        assert!(second.bitrate_known);
        assert_eq!(second.bitrate_bps, 3_000_000.0);
        // 같은 통계(libwebrtc가 잠깐 기억해 둔 값)를 한 번 더 읽어도 그대로
        let again = summarize(
            &[
                outbound("a", 2_000_000, 375_000, true),
                outbound("b", 2_000_000, 900_000, false),
            ],
            None,
            &mut h,
        )
        .video_send
        .unwrap();
        assert_eq!(again.bitrate_bps, 3_000_000.0);
        // 스트림 순서가 바뀌어도 그대로
        let swapped = summarize(
            &[
                outbound("b", 3_000_000, 900_000, false),
                outbound("a", 3_000_000, 750_000, true),
            ],
            None,
            &mut h,
        )
        .video_send
        .unwrap();
        assert_eq!(swapped.bitrate_bps, 3_000_000.0);
    }

    #[test]
    fn rate_is_bits_per_second() {
        let mut prev = None;
        assert_eq!(rate(&mut prev, 1_000_000, 0), 0.0);
        // 1초 동안 375,000바이트 = 3Mbps
        assert_eq!(rate(&mut prev, 2_000_000, 375_000), 3_000_000.0);
    }

    #[test]
    fn sharp_keeps_resolution() {
        assert_eq!(
            ShareQuality::Sharp.degradation(),
            DegradationPreference::MaintainResolution
        );
    }

    #[tokio::test]
    async fn this_machine_has_some_video_encoder() {
        let info = encoder_info();
        println!("영상 인코더: {info:?}");
        assert!(info.software.iter().any(|c| c == "VP8"));
    }

    #[test]
    fn choices_map_to_codec_names() {
        for (choice, name) in [
            (ShareCodec::Auto, None),
            (ShareCodec::H264, Some("H264")),
            (ShareCodec::Vp8, Some("VP8")),
            (ShareCodec::Vp9, Some("VP9")),
            (ShareCodec::Av1, Some("AV1")),
        ] {
            assert_eq!(choice.sdp_name(), name);
            if let Some(name) = name {
                assert_eq!(codec_order(choice, &info(&[]))[0], name);
            }
        }
        assert_eq!(
            ShareQuality::Balanced.degradation(),
            DegradationPreference::Balanced
        );
        assert_eq!(
            ShareQuality::Smooth.degradation(),
            DegradationPreference::MaintainFramerate
        );
        let s = ShareSettings::default();
        assert_eq!(
            (s.max_bitrate_bps, s.start_bitrate_bps),
            (3_000_000, 1_000_000)
        );
    }

    #[test]
    fn encoder_is_found_in_either_list() {
        let i = EncoderInfo {
            hardware: vec!["H264".into()],
            ..info(&["VP8"])
        };
        assert!(i.has("H264") && i.has("VP8") && !i.has("AV1"));
        for (codec, name) in [
            (VideoCodec::VP8, "VP8"),
            (VideoCodec::VP9, "VP9"),
            (VideoCodec::AV1, "AV1"),
            (VideoCodec::H264, "H264"),
            (VideoCodec::H265, "H265"),
        ] {
            assert_eq!(codec_name(codec), name);
        }
    }

    #[test]
    fn h264_profiles_are_ranked() {
        let rank = |fmtp: &str| h264_rank(&h264(fmtp));
        let one = |profile: &str| rank(&format!("packetization-mode=1;profile-level-id={profile}"));
        assert_eq!(
            ["42e01f", "640c1f", "42001f", "4d001f", "64001f", "f4001f"].map(one),
            [0, 1, 2, 3, 4, 5]
        );
        // 쪼개 보내기를 못 하는 형식(mode 0)은 모두 그 뒤
        assert_eq!(rank("profile-level-id=42e01f;packetization-mode=0"), 10);
        assert_eq!(rank("Profile-Level-Id=42E01F; Packetization-Mode=1"), 0);
        assert_eq!(rank("packetization-mode=1;profile-level-id=42"), 5);
        assert_eq!(h264_rank(&cap("video/H264")), 15);
    }

    #[test]
    fn unknown_codecs_go_between_real_ones_and_helpers() {
        let caps = ["video/flexfec-03", "video/ulpfec", "이상함", "video/H265"].map(cap);
        let sorted: Vec<_> = sort_codecs(caps.to_vec(), &["VP8"])
            .into_iter()
            .map(|c| c.mime_type)
            .collect();
        assert_eq!(
            sorted,
            ["이상함", "video/H265", "video/flexfec-03", "video/ulpfec"]
        );
    }

    #[test]
    fn offering_side_keeps_every_codec() {
        let all = screen_codecs(
            windows_caps(),
            ShareCodec::Vp8,
            &info(&["VP8", "H264"]),
            None,
        );
        assert_eq!(all.len(), windows_caps().len());
        assert_eq!(cap_name(&all[0]), "VP8");
    }

    #[test]
    fn only_video_lines_are_changed() {
        // 영상 줄 둘과 그 사이의 소리 줄, 줄바꿈이 \n뿐인 SDP
        let sdp = "m=video 9 X 96 97\na=rtpmap:96 VP8/90000\na=rtpmap:97 H264/90000\nm=audio 9 X 97 96\na=rtpmap:96 H264/90000\nm=video 9 X 96 98\na=rtpmap:98 h264/90000\na=mid:2\n";
        let moved = move_video_codec_first(sdp, "H264");
        let lines: Vec<_> = moved.lines().collect();
        assert_eq!(lines[0], "m=video 9 X 97 96");
        assert_eq!(lines[3], "m=audio 9 X 97 96");
        assert_eq!(lines[5], "m=video 9 X 98 96");
        assert_eq!(lines[7], "a=mid:2");
        assert_eq!(lines.len(), 8);
        // 번호가 없는 영상 줄은 건드리지 않는다
        let empty = "m=video 0 X\r\na=rtpmap:96 VP8/90000\r\n";
        assert_eq!(move_video_codec_first(empty, "VP8"), empty);
        assert_eq!(sdp_video_codecs(sdp), ["VP8", "H264"]);
        assert!(sdp_video_codecs("m=audio 9 X 0\na=rtpmap:0 PCMU/8000\n").is_empty());
    }

    #[test]
    fn rate_ignores_resets_and_repeated_times() {
        let mut prev = Some((2_000_000, 1000));
        assert_eq!(rate(&mut prev, 2_000_000, 2000), 0.0, "같은 시각");
        assert_eq!(rate(&mut prev, 3_000_000, 500), 0.0, "처음부터 다시 셈");
        assert_eq!(rate(&mut prev, 3_500_000, 500), 0.0);
        assert_eq!(rate(&mut prev, 4_000_000, 625), 2000.0);
    }

    fn stats(json: &str) -> Vec<RtcStats> {
        serde_json::from_str(json).unwrap()
    }

    /// 보내기, 받기, 연결이 모두 있는 통계. 소리와 고르지 않은 후보도 섞여 있다.
    fn call_stats(time_us: u64, bytes: u64, reason: &str) -> Vec<RtcStats> {
        stats(&format!(
            r#"[
            {{"type":"codec","id":"c1","mimeType":"video/H264"}},
            {{"type":"codec","id":"c2","mimeType":"video/VP8"}},
            {{"type":"outbound-rtp","id":"o0","kind":"audio","frameWidth":9}},
            {{"type":"outbound-rtp","id":"o1","timestamp":{time_us},"kind":"video","codecId":"c1",
              "bytesSent":{bytes},"frameWidth":1280,"frameHeight":720,"framesPerSecond":30.0,
              "targetBitrate":2500000.0,"encoderImplementation":"OpenH264",
              "powerEfficientEncoder":false,"qualityLimitationReason":"{reason}","active":true}},
            {{"type":"inbound-rtp","id":"i1","timestamp":{time_us},"kind":"video","codecId":"c2",
              "bytesReceived":{bytes},"frameWidth":640,"frameHeight":360,"framesPerSecond":15.0,
              "decoderImplementation":"libvpx","powerEfficientDecoder":true,
              "framesDropped":2,"freezeCount":1}},
            {{"type":"inbound-rtp","id":"i0","kind":"audio","frameWidth":9}},
            {{"type":"candidate-pair","id":"p0","nominated":false,"localCandidateId":"l0",
              "currentRoundTripTime":9.0,"availableOutgoingBitrate":9.0}},
            {{"type":"candidate-pair","id":"p1","timestamp":{time_us},"nominated":true,
              "localCandidateId":"l1","remoteCandidateId":"r1","currentRoundTripTime":0.025,
              "availableOutgoingBitrate":4200000.0,"bytesSent":{bytes}}},
            {{"type":"candidate-pair","id":"p2","nominated":false,"localCandidateId":"l0",
              "currentRoundTripTime":9.0,"availableOutgoingBitrate":9.0}},
            {{"type":"local-candidate","id":"l0","candidateType":"host"}},
            {{"type":"local-candidate","id":"l1","candidateType":"relay","networkType":"wifi",
              "address":"198.51.100.7","port":50000}},
            {{"type":"remote-candidate","id":"r1","candidateType":"host",
              "address":"203.0.113.9","port":60000}},
            {{"type":"remote-inbound-rtp","id":"ri0","kind":"audio","fractionLost":0.5}},
            {{"type":"remote-inbound-rtp","id":"ri1","kind":"video","fractionLost":0.015,
              "roundTripTime":0.03}},
            {{"type":"media-source","id":"m1","kind":"video","framesPerSecond":30.0}}
        ]"#
        ))
    }

    #[test]
    fn encode_time_is_counted_between_two_readings() {
        let mut history = StatsHistory::default();
        let mut read = |frames: u32, secs: f64, qp: u64| {
            let s = stats(&format!(
                r#"[{{"type":"outbound-rtp","id":"o1","timestamp":{frames},"kind":"video",
                "framesEncoded":{frames},"totalEncodeTime":{secs},"qpSum":{qp},"active":true}}]"#
            ));
            let v = summarize(&s, None, &mut history).video_send.unwrap();
            (v.encode_ms.map(f64::round), v.qp)
        };
        assert_eq!(read(100, 1.0, 3500), (Some(10.0), Some(35.0)));
        // 앞의 100장은 빼고 새로 압축한 50장만 본다
        assert_eq!(read(150, 3.0, 8500), (Some(40.0), Some(100.0)));
        assert_eq!(read(150, 3.0, 8500), (None, None));
    }

    #[test]
    fn call_numbers_are_picked_out() {
        let mut history = StatsHistory::default();
        summarize(&call_stats(1_000_000, 0, "none"), None, &mut history);
        let s = summarize(
            &call_stats(2_000_000, 250_000, "bandwidth"),
            None,
            &mut history,
        );
        assert_eq!(
            s.video_send,
            Some(VideoSendStats {
                width: 1280,
                height: 720,
                fps: 30.0,
                bitrate_bps: 2_000_000.0,
                target_bitrate_bps: 2_500_000.0,
                encoder: "OpenH264".into(),
                hardware: false,
                limited_by: "대역폭".into(),
                codec: "video/H264".into(),
                bitrate_known: true,
                encode_ms: None,
                qp: None,
            })
        );
        assert_eq!(
            s.video_recv,
            Some(VideoRecvStats {
                width: 640,
                height: 360,
                fps: 15.0,
                bitrate_bps: 2_000_000.0,
                decoder: "libvpx".into(),
                hardware: true,
                frames_dropped: 2,
                freezes: 1,
                codec: "video/VP8".into(),
            })
        );
        assert_eq!(s.available_outgoing_bps, Some(4_200_000.0));
        assert_eq!(s.rtt_ms, Some(25.0));
        assert_eq!(s.route.as_deref(), Some("relay"));
        assert_eq!(s.remote_route.as_deref(), Some("host"));
        assert_eq!(s.network.as_deref(), Some("wifi"));
        assert_eq!(s.loss_pct, Some(1.5), "화면 손실만 본다 (소리 손실은 빼고)");
        assert_eq!(
            s.send_line().unwrap(),
            "1280x720 30fps 2.00Mbps (목표 2.50Mbps) H264 OpenH264, 대역폭 때문에 낮춤, 업로드 여유 4.2Mbps, \
             왕복 25ms, 손실 1.5%, TURN 중계(와이파이)"
        );
        assert_eq!(
            s.recv_line().unwrap(),
            "640x360 15fps 2.00Mbps VP8 libvpx(하드웨어), 멈춤 1번, 버린 프레임 2, 왕복 25ms, TURN 중계(와이파이)"
        );
        // 로그에 IP 주소와 포트를 남기지 않는다
        for line in [s.send_line().unwrap(), s.recv_line().unwrap()] {
            for secret in ["198.51", "203.0", "50000", "60000"] {
                assert!(!line.contains(secret), "{line}");
            }
        }
    }

    #[test]
    fn the_route_is_in_plain_words() {
        let route = |local: &str, remote: &str, network: &str| {
            let some = |v: &str| (!v.is_empty()).then(|| v.to_owned());
            CallStats {
                route: some(local),
                remote_route: some(remote),
                network: some(network),
                ..CallStats::default()
            }
            .route_line()
        };
        let cases = [
            ("host", "host", "wifi", Some("같은 망 직접(와이파이)")),
            ("host", "host", "ethernet", Some("같은 망 직접(유선)")),
            (
                "srflx",
                "host",
                "cellular",
                Some("공유기 밖 직접(휴대폰 망)"),
            ),
            ("host", "srflx", "vpn", Some("공유기 밖 직접(VPN)")),
            ("prflx", "host", "", Some("직접")),
            ("host", "", "unknown", Some("직접")),
            ("host", "relay", "wifi", Some("TURN 중계(와이파이)")),
            ("relay", "", "", Some("TURN 중계")),
            ("", "host", "wifi", None),
        ];
        for (local, remote, network, want) in cases {
            assert_eq!(
                route(local, remote, network).as_deref(),
                want,
                "{local}/{remote}/{network}"
            );
        }
    }

    #[test]
    fn reasons_are_in_plain_words() {
        for (reason, shown) in [("none", ""), ("cpu", "CPU"), ("other", "기타")] {
            let s = summarize(
                &call_stats(1, 0, reason),
                None,
                &mut StatsHistory::default(),
            );
            assert_eq!(s.video_send.unwrap().limited_by, shown);
        }
    }

    #[test]
    fn lines_leave_out_what_is_unknown() {
        assert_eq!(
            summarize(&[], None, &mut StatsHistory::default()),
            CallStats::default()
        );
        let pair = stats(
            r#"[{"type":"candidate-pair","id":"p","nominated":true,"localCandidateId":"x"}]"#,
        );
        let s = summarize(&pair, None, &mut StatsHistory::default());
        assert_eq!(s, CallStats::default(), "0은 모르는 값이다");
        assert_eq!((s.send_line(), s.recv_line()), (None, None));
        let mut s = CallStats {
            video_send: Some(VideoSendStats {
                hardware: true,
                codec: "H264".into(),
                encoder: "VT".into(),
                bitrate_known: true,
                ..VideoSendStats::default()
            }),
            video_recv: Some(VideoRecvStats {
                codec: "video/VP8".into(),
                decoder: "D".into(),
                ..VideoRecvStats::default()
            }),
            ..CallStats::default()
        };
        // 크기가 0이면 아직 한 장도 보내거나 받지 않은 것
        assert_eq!((s.send_line(), s.recv_line()), (None, None));
        s.video_send.as_mut().unwrap().width = 2;
        s.video_recv.as_mut().unwrap().width = 2;
        assert_eq!(
            s.send_line().unwrap(),
            "2x0 0fps 0.00Mbps (목표 0.00Mbps) H264 VT(하드웨어)"
        );
        assert_eq!(s.recv_line().unwrap(), "2x0 0fps 0.00Mbps VP8 D");
        // 공유 소리가 들리는 크기도 로그로 볼 수 있다.
        s.share_level = Some(0.154);
        assert_eq!(s.recv_line().unwrap(), "2x0 0fps 0.00Mbps VP8 D, 소리 0.15");
        s.share_level = None;
        for (freezes, dropped) in [(1, 0), (0, 1)] {
            let r = s.video_recv.as_mut().unwrap();
            (r.freezes, r.frames_dropped) = (freezes, dropped);
            assert!(s.recv_line().unwrap().contains("멈춤"));
        }

        // 카메라의 숫자는 화면과 따로 로그에 남는다
        assert!(s.camera_lines().is_empty(), "화면의 숫자는 섞지 않는다");
        s.camera_send = s.video_send.take();
        s.camera_recv = s.video_recv.take();
        assert_eq!(
            s.camera_lines(),
            ["받음 2x0 0fps 0.00Mbps VP8 D, 멈춤 0번, 버린 프레임 1"],
            "보내기를 멈추면 fps가 0이다"
        );
        s.camera_send.as_mut().unwrap().fps = 30.0;
        assert_eq!(
            s.camera_lines()[0],
            "보냄 2x0 30fps 0.00Mbps (목표 0.00Mbps) H264 VT(하드웨어)"
        );
        s.camera_recv.as_mut().unwrap().width = 0;
        assert_eq!(s.camera_lines().len(), 1);
    }

    #[test]
    fn link_is_sampled_from_the_chosen_pair() {
        let mut history = PathHistory::default();
        assert!(link_sample(&[], None, &mut history, 3e6).is_none());
        link_sample(&call_stats(1_000_000, 0, "none"), None, &mut history, 3e6).unwrap();
        let s = link_sample(
            &call_stats(2_000_000, 125_000, "none"),
            None,
            &mut history,
            3e6,
        )
        .unwrap();
        assert_eq!((s.available_bps, s.sent_bps), (4_200_000.0, 1_000_000.0));
        assert!(s.relayed && !s.video_limited);
        let s = link_sample(
            &call_stats(3_000_000, 0, "bandwidth"),
            None,
            &mut history,
            3e6,
        )
        .unwrap();
        assert!(s.video_limited);
    }

    /// 길이 바뀌면 옛 길도 `nominated`로 남는다. 지금 쓰는 길은 `transport`가 알려 준다 (#245).
    #[test]
    fn the_path_in_use_is_read_even_if_an_old_one_stays() {
        let old = r#"{"type":"candidate-pair","id":"old","nominated":true,
            "localCandidateId":"lo","remoteCandidateId":"ro","timestamp":1000000,"bytesSent":900}"#;
        let used = r#"{"type":"candidate-pair","id":"used","nominated":true,
            "localCandidateId":"lu","remoteCandidateId":"ru","timestamp":1000000,"bytesSent":5000,
            "currentRoundTripTime":0.02,"availableOutgoingBitrate":3000000.0}"#;
        let transport = |id: &str| {
            format!(r#"{{"type":"transport","id":"t","selectedCandidatePairId":"{id}"}}"#)
        };
        let ends = r#"{"type":"local-candidate","id":"lo","candidateType":"host","networkType":"wifi"},
            {"type":"remote-candidate","id":"ro","candidateType":"host"},
            {"type":"local-candidate","id":"lu","candidateType":"relay","networkType":"ethernet"},
            {"type":"remote-candidate","id":"ru","candidateType":"host"}"#;
        let read = |list: [&str; 3]| {
            let s = stats(&format!("[{},{ends}]", list.join(",")));
            let sample = link_sample(&s, None, &mut PathHistory::default(), 1e6).unwrap();
            let seen = summarize(&s, None, &mut StatsHistory::default());
            (
                sample.available_bps,
                sample.relayed,
                seen.available_outgoing_bps,
                seen.rtt_ms,
                seen.network,
            )
        };
        let in_use = (3e6, true, Some(3e6), Some(20.0), Some("ethernet".into()));
        let t = transport("used");
        assert_eq!(read([old, used, &t]), in_use);
        assert_eq!(read([used, old, &t]), in_use);
        assert_eq!(read([&t, old, used]), in_use);
        // 많이 보낸 적 있는 길로 바뀌어도, 그동안 보낸 것을 방금 보낸 것으로 세지 않는다
        let mut history = PathHistory::default();
        let mut sent = |now: u64, id: &str, bytes: u64| {
            let s = stats(&format!(
                r#"[{{"type":"candidate-pair","id":"{id}","timestamp":{now},"bytesSent":{bytes}}},{}]"#,
                transport(id)
            ));
            let sample = link_sample(&s, None, &mut history, 1e6).unwrap();
            sample.sent_bps
        };
        assert_eq!(sent(1_000_000, "a", 0), 0.0);
        assert_eq!(sent(2_000_000, "a", 125_000), 1e6);
        assert_eq!(sent(3_000_000, "b", 90_000_000), 0.0);
        assert_eq!(sent(4_000_000, "b", 90_125_000), 1e6);
        // 고른 길을 모르면 nominated인 첫 길을 본다
        for unknown in ["", "gone"] {
            let t = transport(unknown);
            assert_eq!(read([used, old, &t]), in_use, "{unknown:?}");
        }
    }

    #[test]
    fn low_target_alone_is_not_a_shortage() {
        // (목표, 보낸 fps, 찍은 fps, 켜져 있는지) → 모자란지. 상한은 1Mbps
        for (target, sent_fps, source_fps, active, limited) in [
            (699_999.0, 20.9, 30.0, true, true),
            (700_000.0, 20.9, 30.0, true, false),
            (699_999.0, 21.1, 30.0, true, false),
            (699_999.0, 0.0, 0.0, true, false),
            (0.0, 0.0, 30.0, true, false),
            (699_999.0, 20.9, 30.0, false, false),
        ] {
            let s = stats(&format!(
                r#"[{{"type":"candidate-pair","id":"p","nominated":true,"localCandidateId":"l"}},
                {{"type":"local-candidate","id":"l","candidateType":"host"}},
                {{"type":"local-candidate","id":"r","candidateType":"relay"}},
                {{"type":"media-source","id":"m0","kind":"audio","framesPerSecond":99.0}},
                {{"type":"media-source","id":"m1","kind":"video","framesPerSecond":{source_fps:.1}}},
                {{"type":"outbound-rtp","id":"a","kind":"audio","active":true,
                  "qualityLimitationReason":"bandwidth"}},
                {{"type":"outbound-rtp","id":"o","kind":"video","active":{active},
                  "targetBitrate":{target:.1},"framesPerSecond":{sent_fps:.1}}}]"#
            ));
            let got = link_sample(&s, None, &mut PathHistory::default(), 1e6).unwrap();
            assert!(!got.relayed, "고르지 않은 후보가 TURN인 것은 상관없다");
            assert_eq!(
                got.video_limited, limited,
                "{target} {sent_fps}/{source_fps} {active}"
            );
        }
    }

    /// 화면과 카메라를 함께 주고받는 연결. 카메라가 화면보다 많이 오간다.
    fn screen_and_camera(time_us: u64, screen: &str, camera: &str) -> Vec<RtcStats> {
        let s = format!(
            r#"[
            {{"type":"candidate-pair","id":"p","nominated":true,"timestamp":{time_us}}},
            {{"type":"media-source","id":"ms","kind":"video","trackIdentifier":"jojal-screen",
              "framesPerSecond":60.0}},
            {{"type":"media-source","id":"mc","kind":"video","trackIdentifier":"jojal-camera",
              "framesPerSecond":30.0}},
            {{"type":"outbound-rtp","id":"oc","kind":"video","mid":"3","active":true,
              "timestamp":{time_us},"bytesSent":900000,"frameWidth":640,"frameHeight":360,
              "framesPerSecond":29.0,{camera}}},
            {{"type":"outbound-rtp","id":"os","kind":"video","mid":"1","active":true,
              "timestamp":{time_us},"bytesSent":1000,"frameWidth":1920,"frameHeight":1080,
              "framesPerSecond":60.0,{screen}}},
            {{"type":"inbound-rtp","id":"is","kind":"video","mid":"1",
              "timestamp":{time_us},"bytesReceived":{time_us},"frameWidth":1280,"frameHeight":720}},
            {{"type":"inbound-rtp","id":"ic","kind":"video","mid":"3",
              "timestamp":{time_us},"bytesReceived":{},"frameWidth":320,"frameHeight":180}},
            {{"type":"remote-inbound-rtp","id":"rs","kind":"video","localId":"os","fractionLost":0.01}},
            {{"type":"remote-inbound-rtp","id":"rc","kind":"video","localId":"oc","fractionLost":0.5}}]"#,
            time_us / 4
        );
        stats(&s)
    }

    /// 카메라 영상 자리
    const FACE: Option<&str> = Some("3");
    const FINE: &str = r#""qualityLimitationReason":"none""#;
    const SHORT: &str = r#""qualityLimitationReason":"bandwidth""#;

    #[test]
    fn screen_and_camera_are_counted_apart() {
        let mut h = StatsHistory::default();
        summarize(&screen_and_camera(1_000_000, FINE, FINE), FACE, &mut h);
        let s = summarize(&screen_and_camera(2_000_000, FINE, FINE), FACE, &mut h);
        let height = |v: Option<VideoSendStats>| v.unwrap().height;
        assert_eq!((height(s.video_send), height(s.camera_send)), (1080, 360));
        let (screen, face) = (s.video_recv.unwrap(), s.camera_recv.unwrap());
        assert_eq!((screen.height, face.height), (720, 180));
        assert_eq!((screen.bitrate_bps, face.bitrate_bps), (8e6, 2e6));
        assert_eq!(s.loss_pct, Some(1.0), "화면의 손실만 본다");
        // 순서가 바뀌어도 같다
        let mut turned = screen_and_camera(3_000_000, FINE, FINE);
        turned.reverse();
        let s = summarize(&turned, FACE, &mut h);
        assert_eq!((height(s.video_send), height(s.camera_send)), (1080, 360));
        assert_eq!(s.video_recv.unwrap().height, 720);
        assert_eq!(s.loss_pct, Some(1.0));
        // 화면만, 카메라만
        let only = |id: &str| -> Vec<RtcStats> {
            let keep = |s: &RtcStats| match s {
                RtcStats::OutboundRtp(o) => o.rtc.id == id,
                RtcStats::InboundRtp(_) => false,
                _ => true,
            };
            let mut all = screen_and_camera(1, FINE, FINE);
            all.retain(keep);
            all
        };
        let s = summarize(&only("os"), FACE, &mut StatsHistory::default());
        assert!(s.camera_send.is_none() && s.camera_recv.is_none() && s.video_send.is_some());
        let s = summarize(&only("oc"), FACE, &mut StatsHistory::default());
        assert!(s.video_send.is_none() && s.camera_send.is_some());
    }

    #[test]
    fn the_camera_uses_the_lightest_codec() {
        let codecs = negotiated(&[("VP9", 98, "0"), ("H264", 102, ""), ("VP8", 96, "")]);
        let soft = info(&["VP8", "VP9", "H264"]);
        let mac = EncoderInfo {
            hardware: vec!["H264".into()],
            ..soft.clone()
        };
        assert_eq!(camera_codec(&soft, &codecs), Some(96));
        assert_eq!(camera_codec(&mac, &codecs), Some(102));
        let no_h264 = negotiated(&[("VP9", 98, "0"), ("VP8", 96, "")]);
        assert_eq!(camera_codec(&mac, &no_h264), Some(96));
        assert_eq!(camera_codec(&soft, &negotiated(&[("VP9", 98, "0")])), None);
    }

    #[test]
    fn a_blurry_face_is_not_a_blurry_screen() {
        let limited = |screen, camera| {
            let s = screen_and_camera(1_000_000, screen, camera);
            link_sample(&s, FACE, &mut PathHistory::default(), 3e6)
                .unwrap()
                .video_limited
        };
        assert!(!limited(FINE, SHORT));
        assert!(limited(SHORT, FINE));
        // 카메라가 도는 fps를 화면이 못 낸다고 보지 않는다
        let slow = r#""qualityLimitationReason":"none","targetBitrate":1.0"#;
        assert!(!limited(slow, slow));
        let mut still = screen_and_camera(1_000_000, slow, slow);
        for s in &mut still {
            match s {
                RtcStats::MediaSource(m) if m.rtc.id == "ms" => m.video.frames_per_second = 2.0,
                RtcStats::OutboundRtp(o) if o.rtc.id == "os" => o.outbound.frames_per_second = 2.0,
                _ => {}
            }
        }
        let got = link_sample(&still, FACE, &mut PathHistory::default(), 3e6).unwrap();
        assert!(!got.video_limited, "멈춘 화면은 모자란 것이 아니다");
    }
}
