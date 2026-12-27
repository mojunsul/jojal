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
use libwebrtc::rtp_parameters::{DegradationPreference, RtpCodecCapability};
use libwebrtc::rtp_sender::VideoEncoderBackend;
use libwebrtc::stats::{QualityLimitationReason, RtcStats};
use libwebrtc::video_codec::VideoCodec;
use libwebrtc::MediaType;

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
    pub fn label(self) -> &'static str {
        match self {
            ShareCodec::Auto => "자동",
            ShareCodec::H264 => "H.264",
            ShareCodec::Vp8 => "VP8",
            ShareCodec::Vp9 => "VP9",
            ShareCodec::Av1 => "AV1",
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
    pub fn label(self) -> &'static str {
        match self {
            ShareQuality::Balanced => "균형",
            ShareQuality::Sharp => "선명하게",
            ShareQuality::Smooth => "부드럽게",
        }
    }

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
    /// 화면 공유 최대 비트레이트 (bps). M3 목표는 1080p 30fps를 3Mbps 이하로.
    pub max_bitrate_bps: u64,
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
            start_bitrate_bps: 1_000_000,
            upload_bps: None,
        }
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
/// 재전송(rtx)·오류 정정(red, ulpfec) 같은 보조 항목은 맨 뒤에 둔다. 같은 순위끼리는 원래 순서를 지킨다.
pub(crate) fn sort_codecs(
    mut caps: Vec<RtpCodecCapability>,
    order: &[&str],
) -> Vec<RtpCodecCapability> {
    let rank = |c: &RtpCodecCapability| {
        let name = c
            .mime_type
            .split_once('/')
            .map(|(_, n)| n.to_ascii_uppercase())
            .unwrap_or_default();
        match order.iter().position(|o| *o == name) {
            Some(i) => i,
            None if ["RTX", "RED", "ULPFEC", "FLEXFEC-03"].contains(&name.as_str()) => usize::MAX,
            None => order.len(),
        }
    };
    caps.sort_by_key(rank);
    caps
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
    /// 지난번에 읽은 뒤로 실제로 보낸 비트레이트 (bps)
    pub bitrate_bps: f64,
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

/// 통화 숫자 한 묶음.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallStats {
    /// 내가 보내는 화면 (공유한 적이 없으면 비어 있을 수 있다)
    pub video_send: Option<VideoSendStats>,
    /// 받는 화면
    pub video_recv: Option<VideoRecvStats>,
    /// 혼잡 제어가 잰 이 연결의 업로드 여유 (bps)
    pub available_outgoing_bps: Option<f64>,
    /// 왕복 시간 (밀리초)
    pub rtt_ms: Option<f64>,
    /// 지금 쓰는 길: 내 쪽 후보 종류 ("host" 같은 공유기 안 직접, "srflx" 공유기 밖 직접, "relay" TURN 중계)
    pub route: Option<String>,
}

impl CallStats {
    /// 보내는 화면 한 줄 요약 (예: "1920x1080 30fps 2.1Mbps H264 VideoToolbox(하드웨어)").
    pub fn send_line(&self) -> Option<String> {
        let s = self.video_send.as_ref().filter(|s| s.width > 0)?;
        let mut line = format!(
            "{}x{} {:.0}fps {:.2}Mbps (목표 {:.2}Mbps) {} {}{}",
            s.width,
            s.height,
            s.fps,
            s.bitrate_bps / 1e6,
            s.target_bitrate_bps / 1e6,
            short_codec(&s.codec),
            s.encoder,
            if s.hardware { "(하드웨어)" } else { "" }
        );
        if !s.limited_by.is_empty() {
            line.push_str(&format!(", {} 때문에 낮춤", s.limited_by));
        }
        if let Some(bps) = self.available_outgoing_bps {
            line.push_str(&format!(", 업로드 여유 {:.1}Mbps", bps / 1e6));
        }
        Some(line)
    }

    /// 받는 화면 한 줄 요약.
    pub fn recv_line(&self) -> Option<String> {
        let r = self.video_recv.as_ref().filter(|r| r.width > 0)?;
        let mut line = format!(
            "{}x{} {:.0}fps {:.2}Mbps {} {}{}",
            r.width,
            r.height,
            r.fps,
            r.bitrate_bps / 1e6,
            short_codec(&r.codec),
            r.decoder,
            if r.hardware { "(하드웨어)" } else { "" }
        );
        if r.freezes > 0 || r.frames_dropped > 0 {
            line.push_str(&format!(
                ", 멈춤 {}번, 버린 프레임 {}",
                r.freezes, r.frames_dropped
            ));
        }
        if let Some(rtt) = self.rtt_ms {
            line.push_str(&format!(", 왕복 {rtt:.0}ms"));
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
    sent: Option<(i64, u64)>,
    recv: Option<(i64, u64)>,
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

/// libwebrtc 통계에서 화면 공유에 필요한 숫자만 뽑는다.
pub(crate) fn summarize(stats: &[RtcStats], history: &mut StatsHistory) -> CallStats {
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
    let mut local_candidate_id = None;
    for s in stats {
        match s {
            RtcStats::OutboundRtp(o) if o.stream.kind == "video" => {
                let limited_by = match o.outbound.quality_limitation_reason {
                    QualityLimitationReason::None => "",
                    QualityLimitationReason::Bandwidth => "대역폭",
                    QualityLimitationReason::Cpu => "CPU",
                    QualityLimitationReason::Other => "기타",
                };
                out.video_send = Some(VideoSendStats {
                    width: o.outbound.frame_width,
                    height: o.outbound.frame_height,
                    fps: o.outbound.frames_per_second,
                    bitrate_bps: rate(&mut history.sent, o.rtc.timestamp, o.sent.bytes_sent),
                    target_bitrate_bps: o.outbound.target_bitrate,
                    encoder: o.outbound.encoder_implementation.clone(),
                    hardware: o.outbound.power_efficient_encoder,
                    limited_by: limited_by.into(),
                    codec: codec_of(&o.stream.codec_id),
                });
            }
            RtcStats::InboundRtp(i) if i.stream.kind == "video" => {
                out.video_recv = Some(VideoRecvStats {
                    width: i.inbound.frame_width,
                    height: i.inbound.frame_height,
                    fps: i.inbound.frames_per_second,
                    bitrate_bps: rate(&mut history.recv, i.rtc.timestamp, i.inbound.bytes_received),
                    decoder: i.inbound.decoder_implementation.clone(),
                    hardware: i.inbound.power_efficient_decoder,
                    frames_dropped: i.inbound.frames_dropped,
                    freezes: i.inbound.freeze_count,
                    codec: codec_of(&i.stream.codec_id),
                });
            }
            RtcStats::CandidatePair(c) if c.candidate_pair.nominated => {
                let p = &c.candidate_pair;
                if p.available_outgoing_bitrate > 0.0 {
                    out.available_outgoing_bps = Some(p.available_outgoing_bitrate);
                }
                if p.current_round_trip_time > 0.0 {
                    out.rtt_ms = Some(p.current_round_trip_time * 1000.0);
                }
                local_candidate_id = Some(p.local_candidate_id.clone());
            }
            _ => {}
        }
    }
    if let Some(id) = local_candidate_id {
        out.route = stats.iter().find_map(|s| match s {
            RtcStats::LocalCandidate(c) if c.rtc.id == id => c
                .local_candidate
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
/// 부르는 쪽이 몇 초 이어지는지 본다.
pub(crate) fn link_sample(
    stats: &[RtcStats],
    history: &mut Option<(i64, u64)>,
    cap_bps: f64,
) -> Option<crate::relay::LinkSample> {
    let pair = stats.iter().find_map(|s| match s {
        RtcStats::CandidatePair(c) if c.candidate_pair.nominated => Some(c),
        _ => None,
    })?;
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
            RtcStats::MediaSource(m) if m.source.kind == "video" => Some(m.video.frames_per_second),
            _ => None,
        })
        .fold(0.0_f64, f64::max);
    let video_limited = stats.iter().any(|s| match s {
        RtcStats::OutboundRtp(o) if o.stream.kind == "video" && o.outbound.active => {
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
        sent_bps: rate(history, pair.rtc.timestamp, p.bytes_sent),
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
}
