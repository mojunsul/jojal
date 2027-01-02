//! 화면 공유 관련 명령: 찍을 수 있는 화면·창 목록, 캡처 시험.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use jojal_core::call::RemoteVideo;
use jojal_core::capture::{
    can_capture_screen_without_list, has_system_picker, list_sources, CaptureConfig, CaptureEvent,
    CaptureTarget, ScreenCapture, SourceKind, DEFAULT_FPS,
};
use jojal_core::quality::{encoder_info, ShareCodec, ShareQuality, ShareSettings};
use jojal_core::video::{rgba_len, write_rgba, I420Buffer, VideoBuffer};

use crate::probe::{average, ProcessProbe};

/// 무엇을 공유할지 고르는 옵션 (`capture-test`와 `call --share`가 같이 쓴다).
#[derive(clap::Args, Debug, Clone)]
pub struct ShareArgs {
    /// 공유할 대상: window(창 하나), screen(화면 전체), picker(Mac의 고르기 화면), test(시험 영상), motion(창을 계속 옮기는 시험 영상), still(멈춘 시험 영상)
    #[arg(long = "share-source", value_enum, default_value_t = ShareSource::default_for_os())]
    pub source: ShareSource,

    /// 화면이나 창 번호 (`jojal sources`로 확인). 없으면 첫 번째
    #[arg(long = "share-id")]
    pub id: Option<u64>,

    /// 1초에 찍을 장 수 (1~60). 기본 60, 글자·문서 공유는 30이면 충분하고 업로드가 절반쯤 든다
    #[arg(long = "share-fps", default_value_t = DEFAULT_FPS,
          value_parser = clap::value_parser!(u32).range(1..=60))]
    pub fps: u32,

    /// 최대 크기 (예: 1920x1080). 이보다 큰 화면은 비율을 지키며 줄인다
    #[arg(long = "share-max", default_value = "1920x1080", value_parser = parse_size)]
    pub max_size: (u32, u32),

    /// 마우스 커서를 찍지 않는다
    #[arg(long = "share-no-cursor")]
    pub no_cursor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ShareSource {
    Window,
    Screen,
    Picker,
    Test,
    Motion,
    Still,
}

impl ShareSource {
    /// 기본은 "창 하나". Mac은 운영체제 고르기 화면으로 창을 고른다.
    pub fn default_for_os() -> Self {
        if has_system_picker() {
            ShareSource::Picker
        } else {
            ShareSource::Window
        }
    }
}

impl ShareArgs {
    pub fn to_config(&self) -> CaptureConfig {
        let (w, h) = self.max_size;
        let target = match self.source {
            ShareSource::Window => CaptureTarget::Window(self.id),
            ShareSource::Screen => CaptureTarget::Screen(self.id),
            ShareSource::Picker => CaptureTarget::Picker,
            ShareSource::Test => CaptureTarget::TestPattern {
                width: w & !1,
                height: h & !1,
            },
            ShareSource::Motion => CaptureTarget::MovingWindow {
                width: w & !1,
                height: h & !1,
            },
            ShareSource::Still => CaptureTarget::StillWindow {
                width: w & !1,
                height: h & !1,
            },
        };
        CaptureConfig {
            target,
            fps: self.fps,
            max_size: self.max_size,
            include_cursor: !self.no_cursor,
            audio: false,
        }
    }
}

/// 화면 공유 화질 옵션 (`call`에서 쓴다).
#[derive(clap::Args, Debug, Clone)]
pub struct QualityArgs {
    /// 먼저 쓸 코덱. auto는 H.264 우선 (Mac은 하드웨어 인코더). 실제 코덱은 두 기기가 협상해서 정한다
    #[arg(long = "share-codec", value_enum, default_value_t = CodecArg::Auto)]
    pub codec: CodecArg,

    /// 업로드가 모자랄 때: balanced(골고루), sharp(해상도 유지, 글자 선명), smooth(프레임 유지)
    #[arg(long = "share-quality", value_enum, default_value_t = QualityArg::Balanced)]
    pub quality: QualityArg,

    /// 화면 공유 최대 비트레이트 (kbps). 비워 두면 화면 크기와 fps에 맞춰 정해요
    /// (1080p 30fps 3000kbps 기준, 1000~6000kbps, 보는 사람이 적고 업로드에 여유가 있으면 10000kbps까지)
    #[arg(long = "share-max-kbps",
          value_parser = clap::value_parser!(u64).range(100..=50_000))]
    pub max_kbps: Option<u64>,
    /// 내 업로드 속도 (Mbps). 모르면 비워 두세요 (통화 중에 잰 값을 써요).
    /// 화면 공유를 누가 대신 보낼지(포워딩) 정할 때 써요.
    #[arg(long = "upload-mbps", value_parser = clap::value_parser!(u64).range(1..=10_000))]
    pub upload_mbps: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum CodecArg {
    Auto,
    H264,
    Vp8,
    Vp9,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum QualityArg {
    Balanced,
    Sharp,
    Smooth,
}

impl QualityArgs {
    pub fn to_settings(&self) -> ShareSettings {
        ShareSettings {
            codec: match self.codec {
                CodecArg::Auto => ShareCodec::Auto,
                CodecArg::H264 => ShareCodec::H264,
                CodecArg::Vp8 => ShareCodec::Vp8,
                CodecArg::Vp9 => ShareCodec::Vp9,
                CodecArg::Av1 => ShareCodec::Av1,
            },
            quality: match self.quality {
                QualityArg::Balanced => ShareQuality::Balanced,
                QualityArg::Sharp => ShareQuality::Sharp,
                QualityArg::Smooth => ShareQuality::Smooth,
            },
            max_bitrate_bps: self
                .max_kbps
                .map(|k| k * 1000)
                .unwrap_or(jojal_core::quality::DEFAULT_MAX_BITRATE_BPS),
            max_bitrate_auto: self.max_kbps.is_none(),
            upload_bps: self.upload_mbps.map(|m| m * 1_000_000),
            ..ShareSettings::default()
        }
    }
}

/// `jojal codecs`: 이 컴퓨터의 영상 인코더.
pub fn codecs() -> Result<()> {
    let info = encoder_info();
    let list = |v: &[String]| {
        if v.is_empty() {
            "(없음)".to_owned()
        } else {
            v.join(", ")
        }
    };
    println!("하드웨어 인코더: {}", list(&info.hardware));
    println!("소프트웨어 인코더: {}", list(&info.software));
    println!("libwebrtc 인코더 종류: {}", info.backends.join(", "));
    let first = if info.has("H264") { "H.264" } else { "VP8" };
    println!("화면 공유 기본 코덱(auto): {first} 먼저");
    Ok(())
}

pub fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s
        .split_once(['x', 'X', '×'])
        .ok_or_else(|| format!("'{s}': 너비x높이 형식이어야 함 (예: 1920x1080)"))?;
    let w: u32 = w
        .trim()
        .parse()
        .map_err(|_| format!("'{w}': 숫자가 아님"))?;
    let h: u32 = h
        .trim()
        .parse()
        .map_err(|_| format!("'{h}': 숫자가 아님"))?;
    if !(64..=7680).contains(&w) || !(64..=4320).contains(&h) {
        return Err(format!("{w}x{h}: 64x64 ~ 7680x4320 사이여야 함"));
    }
    Ok((w, h))
}

/// `jojal sources`: 찍을 수 있는 화면과 창 목록.
pub fn sources() -> Result<()> {
    for kind in [SourceKind::Screen, SourceKind::Window] {
        println!("{}:", kind.label());
        match list_sources(kind) {
            Ok(list) if list.is_empty() => {
                if kind == SourceKind::Screen && can_capture_screen_without_list() {
                    println!("  (목록은 비어 있지만 번호 없이 공유하면 첫 번째 화면을 찍어요)");
                } else {
                    println!("  (없음)");
                }
            }
            Ok(list) => {
                for s in list {
                    if s.title.is_empty() {
                        println!("  {}", s.id);
                    } else {
                        println!("  {}: {}", s.id, s.title);
                    }
                }
            }
            Err(e) => println!("  읽을 수 없음: {e:#}"),
        }
    }
    if has_system_picker() {
        println!();
        println!("Mac은 --share-source picker(기본)로 macOS가 띄우는 고르기 화면에서 창을 고를 수 있어요.");
        println!("목록이 비어 있으면 시스템 설정 > 개인정보 보호 및 보안 > 화면 및 시스템 오디오 기록에서");
        println!("터미널(또는 jojal)을 켠 뒤 터미널을 다시 열어 주세요.");
    }
    Ok(())
}

#[derive(clap::Args, Debug)]
pub struct CaptureTestArgs {
    #[command(flatten)]
    pub share: ShareArgs,

    /// 몇 초 동안 잴지
    #[arg(long, default_value_t = 5)]
    pub seconds: u64,

    /// 마지막으로 찍은 화면을 BMP 그림 파일로 저장한다 (찍힌 모습 확인용)
    #[arg(long)]
    pub snapshot: Option<PathBuf>,
}

/// `jojal capture-test`: 캡처만 돌려서 실제로 찍히는 장 수와 CPU 사용률을 잰다.
pub fn capture_test(args: CaptureTestArgs) -> Result<()> {
    let config = args.share.to_config();
    println!(
        "{}을(를) {}fps로 {}초 동안 찍어요 (최대 {}x{})",
        config.target.label(),
        config.fps,
        args.seconds,
        config.max_size.0,
        config.max_size.1
    );
    if config.target == CaptureTarget::Picker {
        println!("macOS 고르기 화면이 뜨면 공유할 창을 골라 주세요.");
    }
    let last: Arc<Mutex<Option<I420Buffer>>> = Arc::new(Mutex::new(None));
    let keep = args.snapshot.is_some();
    let slot = last.clone();
    let mut probe = ProcessProbe::new();
    let capture = ScreenCapture::start(
        config,
        move |frame| {
            if keep {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame.buffer);
            }
        },
        |ev| match ev {
            CaptureEvent::Started { width, height } => println!("첫 화면: {width}x{height}"),
            CaptureEvent::Resized { width, height } => println!("크기 바뀜: {width}x{height}"),
            CaptureEvent::Failed(msg) => eprintln!("캡처 멈춤: {msg}"),
        },
    )?;
    let started = Instant::now();
    let mut cpu = Vec::new();
    while started.elapsed() < Duration::from_secs(args.seconds) {
        std::thread::sleep(Duration::from_secs(1));
        if let Some((c, _)) = probe.sample() {
            cpu.push(c);
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    let c = capture.counters();
    capture.stop();

    let avg_cpu = average(&cpu);
    println!(
        "찍은 장 수: {} ({:.1}fps)",
        c.frames,
        c.frames as f64 / elapsed
    );
    println!("건너뜀(바뀐 것 없음 등): {}", c.skipped);
    println!(
        "한 장당 캡처 {:.2}ms, I420 변환·줄이기 {:.2}ms",
        c.capture_ms, c.convert_ms
    );
    println!("이 프로그램 CPU 사용률: {avg_cpu:.0}% (코어 하나 = 100%)");

    if let Some(path) = args.snapshot {
        let frame = last.lock().unwrap_or_else(|e| e.into_inner()).take();
        match frame {
            Some(f) => {
                save_bmp(&f, &path)?;
                println!("마지막 화면을 저장했어요: {}", path.display());
            }
            None => bail!("찍힌 화면이 없어 저장하지 못했어요"),
        }
    }
    if c.frames == 0 {
        bail!("한 장도 찍지 못했어요 (Mac이면 화면 기록 권한을 확인해 주세요)");
    }
    Ok(())
}

/// I420 프레임을 24비트 BMP로 저장한다 (Mac, Windows 기본 그림 보기로 열린다).
pub(crate) fn save_bmp(frame: &I420Buffer, path: &Path) -> Result<()> {
    let (w, h) = (frame.width(), frame.height());
    let mut rgba = vec![0u8; rgba_len(w, h)];
    write_rgba(frame, &mut rgba);
    let row = (w as usize * 3).div_ceil(4) * 4;
    let image_size = row * h as usize;
    let mut out = Vec::with_capacity(54 + image_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + image_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    // 높이를 음수로 쓰면 위쪽 줄부터 저장한다.
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in 0..h as usize {
        let start = out.len();
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i]]);
        }
        out.resize(start + row, 0);
    }
    std::fs::write(path, out).with_context(|| format!("{} 저장 실패", path.display()))
}

/// 받은 화면 프레임 수와 크기 (터미널에 몇 초마다 보여준다).
#[derive(Default)]
pub struct ReceiveCounter {
    frames: AtomicU64,
    /// 너비 << 32 | 높이
    size: AtomicU64,
    last_report: Mutex<Option<(Instant, u64)>>,
}

impl ReceiveCounter {
    fn on_frame(&self, width: u32, height: u32) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.size
            .store(((width as u64) << 32) | height as u64, Ordering::Relaxed);
    }

    pub fn has_frames(&self) -> bool {
        self.frames.load(Ordering::Relaxed) > 0
    }

    /// 지난번 보고 뒤로 받은 fps와 크기. 아직 한 장도 안 왔으면 `None`.
    pub fn report(&self) -> Option<String> {
        let frames = self.frames.load(Ordering::Relaxed);
        if frames == 0 {
            return None;
        }
        let now = Instant::now();
        let mut last = self.last_report.lock().unwrap_or_else(|e| e.into_inner());
        let fps = match *last {
            Some((t, n)) => (frames - n) as f64 / now.duration_since(t).as_secs_f64(),
            None => f64::NAN,
        };
        *last = Some((now, frames));
        let size = self.size.load(Ordering::Relaxed);
        Some(format!(
            "{}x{} {:.1}fps (모두 {frames}장)",
            size >> 32,
            size & 0xffff_ffff,
            fps
        ))
    }
}

/// 상대 화면 프레임을 받아 세기만 한다 (터미널이라 그리지는 않음).
pub async fn count_frames(mut video: RemoteVideo, counter: Arc<ReceiveCounter>) {
    while let Some(frame) = video.next_frame().await {
        counter.on_frame(frame.buffer.width(), frame.buffer.height());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_fps_defaults_to_60() {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            share: ShareArgs,
        }
        let cli = <Cli as clap::Parser>::try_parse_from(["jojal"]).unwrap();
        assert_eq!(cli.share.fps, 60);
        let cli = <Cli as clap::Parser>::try_parse_from(["jojal", "--share-fps", "30"]).unwrap();
        assert_eq!(cli.share.fps, 30);
    }

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_size("1920x1080"), Ok((1920, 1080)));
        assert_eq!(parse_size("1280×720"), Ok((1280, 720)));
        assert_eq!(parse_size(" 64 X 64 "), Ok((64, 64)));
        assert_eq!(parse_size("7680x4320"), Ok((7680, 4320)));
        for bad in [
            "63x64",
            "64x63",
            "7681x4320",
            "7680x4321",
            "abc",
            "ax64",
            "64xa",
        ] {
            assert!(parse_size(bad).is_err(), "{bad}");
        }
    }

    #[derive(clap::Parser)]
    struct Opts {
        #[command(flatten)]
        share: ShareArgs,
        #[command(flatten)]
        quality: QualityArgs,
    }

    fn opts(args: &str) -> Result<Opts, clap::Error> {
        clap::Parser::try_parse_from(std::iter::once("x").chain(args.split_whitespace()))
    }

    fn capture(args: &str) -> CaptureConfig {
        opts(args).unwrap().share.to_config()
    }

    fn settings(args: &str) -> ShareSettings {
        opts(args).unwrap().quality.to_settings()
    }

    #[test]
    fn share_options_become_a_capture_config() {
        let c = capture("--share-source screen --share-id 3 --share-fps 60 --share-no-cursor");
        assert_eq!(c.target, CaptureTarget::Screen(Some(3)));
        assert_eq!(
            (c.fps, c.max_size, c.include_cursor),
            (60, (1920, 1080), false)
        );
        assert!(capture("").include_cursor);
        assert_eq!(
            capture("--share-source window").target,
            CaptureTarget::Window(None)
        );
        assert_eq!(
            capture("--share-source picker").target,
            CaptureTarget::Picker
        );
        // 영상 크기는 짝수여야 한다
        assert_eq!(
            capture("--share-source test --share-max 641x361").target,
            CaptureTarget::TestPattern {
                width: 640,
                height: 360
            }
        );
        assert_eq!(
            capture("--share-source motion").target,
            CaptureTarget::MovingWindow {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            capture("--share-source still --share-max 1281x721").target,
            CaptureTarget::StillWindow {
                width: 1280,
                height: 720
            }
        );
        let by_default = if cfg!(target_os = "macos") && has_system_picker() {
            CaptureTarget::Picker
        } else {
            CaptureTarget::Window(None)
        };
        assert_eq!(capture("").target, by_default);
        for bad in ["--share-fps 0", "--share-fps 61", "--share-max 10x10"] {
            assert!(opts(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn quality_options_become_share_settings() {
        assert_eq!(settings(""), ShareSettings::default());
        let s = settings("--share-max-kbps 1500 --upload-mbps 20");
        assert_eq!(
            (s.max_bitrate_bps, s.upload_bps),
            (1_500_000, Some(20_000_000))
        );
        for (name, codec) in [
            ("auto", ShareCodec::Auto),
            ("h264", ShareCodec::H264),
            ("vp8", ShareCodec::Vp8),
            ("vp9", ShareCodec::Vp9),
            ("av1", ShareCodec::Av1),
        ] {
            assert_eq!(settings(&format!("--share-codec {name}")).codec, codec);
        }
        for (name, quality) in [
            ("balanced", ShareQuality::Balanced),
            ("sharp", ShareQuality::Sharp),
            ("smooth", ShareQuality::Smooth),
        ] {
            assert_eq!(
                settings(&format!("--share-quality {name}")).quality,
                quality
            );
        }
        assert!(opts("--share-max-kbps 99").is_err());
        assert!(opts("--upload-mbps 0").is_err());
    }

    #[test]
    fn received_frames_are_reported() {
        let c = ReceiveCounter::default();
        assert!(!c.has_frames());
        assert_eq!(c.report(), None);
        c.on_frame(640, 360);
        assert!(c.has_frames());
        let first = c.report().unwrap();
        assert!(
            first.starts_with("640x360 ") && first.ends_with("(모두 1장)"),
            "{first}"
        );
        // 10초 전에 1장이었던 것으로 하면 그 뒤 104장은 10.4fps (시험이 느리면 조금 적게)
        *c.last_report.lock().unwrap() = Some((Instant::now() - Duration::from_secs(10), 1));
        for _ in 0..104 {
            c.on_frame(1280, 720);
        }
        let line = c.report().unwrap();
        let fps: f64 = line
            .strip_prefix("1280x720 ")
            .and_then(|l| l.split_once("fps"))
            .and_then(|(n, _)| n.parse().ok())
            .unwrap();
        assert!((5.0..=10.4).contains(&fps), "{line}");
        assert!(line.ends_with("(모두 105장)"), "{line}");
        assert_eq!(c.last_report.lock().unwrap().unwrap().1, 105);
    }

    #[test]
    fn bmp_header_and_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bmp");
        // 위 절반은 검정, 아래 절반은 빨강인 6x4 그림
        let mut frame = I420Buffer::new_black(6, 4);
        {
            let (sy, su, sv) = frame.strides();
            let (y, u, v) = frame.data_mut();
            y[2 * sy as usize..].fill(63);
            u[su as usize..].fill(102);
            v[sv as usize..].fill(240);
        }
        save_bmp(&frame, &path).unwrap();
        let data = std::fs::read(&path).unwrap();
        let int = |at: usize| i32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let row = 20; // 6*3=18을 4의 배수로
        assert_eq!(int(2) as usize, 54 + row * 4, "파일 크기");
        assert_eq!((int(10), int(14)), (54, 40), "그림 시작, 머리 크기");
        assert_eq!((int(18), int(22)), (6, -4), "음수 높이 = 위 줄부터");
        assert_eq!(int(34) as usize, row * 4);
        let pixel = |x: usize, y: usize| {
            let at = 54 + y * row + x * 3;
            [data[at], data[at + 1], data[at + 2]] // 파랑, 초록, 빨강
        };
        assert!(pixel(0, 0).iter().all(|c| *c < 8), "{:?}", pixel(0, 0));
        for x in [0, 5] {
            let [b, g, r] = pixel(x, 3);
            assert!(r > 200 && g < 60 && b < 60, "{:?}", [b, g, r]);
        }
    }

    #[test]
    fn bmp_to_a_bad_path_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(save_bmp(&I420Buffer::new_black(2, 2), dir.path()).is_err());
    }

    #[test]
    fn bmp_has_right_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bmp");
        let frame = I420Buffer::new_black(66, 40);
        save_bmp(&frame, &path).unwrap();
        let data = std::fs::read(&path).unwrap();
        // 한 줄 66*3=198 → 4의 배수로 200
        assert_eq!(data.len(), 54 + 200 * 40);
        assert_eq!(&data[..2], b"BM");
    }
}
