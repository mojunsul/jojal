//! `jojal group-bench`: 컴퓨터 한 대에서 그룹 통화(여러 명 음성과 카메라 + 한 명 화면 공유)를 오래 돌려 본다.
//!
//! 이 프로세스 안에 시그널링 서버와 통화 N개를 띄운다. 모두가 서로 다른 높이의 시험음을 보내고,
//! 첫 번째 사람이 화면을 공유한다. `--cameras`만큼은 카메라(시험 얼굴)도 켠다. 일정 간격마다
//! - 공유자의 친구별 업로드(보내는 비트레이트, 혼잡 제어가 잰 여유)와 합계
//! - 친구마다 받은 화면 fps, 멈춤 횟수
//! - 친구마다 받은 소리 프레임 수(1초에 100개가 정상)와 가장 길게 끊긴 시간
//! - 카메라를 켠 사람마다 카메라로 쓴 업로드, 받은 얼굴 fps
//! - 이 프로세스의 CPU와 메모리
//!
//! 를 보여 주고, 끝나면 요약을 낸다. M4의 "공유자 업로드가 모자라는지"(#54)와
//! "5명 음성 + 1명 공유 1시간 안정"(#55)을 확인하는 데 쓴다.
//!
//! 모두 한 컴퓨터 안(127.0.0.1)이라 실제 회선의 업로드 한계는 재지 못한다. 대신 공유자가
//! 친구 수만큼 따로 인코딩하는 CPU 부담과 오래 돌릴 때 메모리가 느는지는 그대로 보인다.
//! CPU는 N명 몫을 모두 더한 값이다.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use jojal_core::audio::ToneGenerator;
use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle, PeerStats};
use jojal_core::camera::{Camera, CameraTarget};
use jojal_core::profile::Friends;
use jojal_core::Identity;
use serde::Serialize;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::probe::{average, ProcessProbe};
use crate::share::{QualityArgs, ShareArgs};

const NAMES: [&str; 8] = ["가", "나", "다", "라", "마", "바", "사", "아"];

#[derive(clap::Args, Debug)]
pub struct GroupBenchArgs {
    /// 사람 수 (2~8). 첫 번째 사람이 화면을 공유한다
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(2..=8))]
    pub peers: u32,

    /// 화면 공유 없이 음성만
    #[arg(long)]
    pub no_share: bool,

    /// 카메라를 켤 사람 수
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u32).range(0..=8))]
    pub cameras: u32,

    /// 얼굴을 화면에 그리는 높이 (픽셀). 보내는 크기가 여기에 맞춰진다
    #[arg(long, default_value_t = 360, value_parser = clap::value_parser!(u32).range(1..=720))]
    pub face_height: u32,

    #[command(flatten)]
    pub share: ShareArgs,

    #[command(flatten)]
    pub quality: QualityArgs,

    /// 몇 초 동안 돌릴지 (1시간 = 3600)
    #[arg(long, default_value_t = 60)]
    pub seconds: u64,

    /// 몇 초마다 숫자를 보여 줄지
    #[arg(long, default_value_t = 10)]
    pub every: u64,

    /// 결과를 JSON 파일로도 남긴다
    #[arg(long)]
    pub report: Option<PathBuf>,
}

/// 한 사람이 받는 소리 하나의 기록.
#[derive(Default)]
struct AudioTrack {
    frames: AtomicU64,
    /// 가장 길게 끊긴 시간 (밀리초)
    max_gap_ms: AtomicU64,
}

/// 한 사람의 기록 (이벤트 태스크가 채운다).
#[derive(Default)]
struct MemberLog {
    audio: Mutex<HashMap<String, Arc<AudioTrack>>>,
    video_frames: AtomicU64,
    /// 친구마다 받은 얼굴 장 수
    faces: Mutex<HashMap<String, Arc<AtomicU64>>>,
    connection_lost: AtomicU64,
    connected: Mutex<std::collections::HashSet<String>>,
}

#[derive(Debug, Default, Serialize)]
struct Report {
    peers: u32,
    sharing: bool,
    seconds: f64,
    /// 공유자가 보낸 업로드 합계 평균·최대 (Mbps)
    sharer_upload_avg_mbps: f64,
    sharer_upload_max_mbps: f64,
    /// 공유자가 친구 한 명에게 보낸 비트레이트 평균 (Mbps)
    per_viewer_avg_mbps: f64,
    /// 친구별 받은 화면 fps 중 가장 낮은 평균
    min_viewer_fps: f64,
    /// 받는 쪽에서 센 화면 멈춤 합계
    video_freezes: u64,
    /// 카메라를 켠 사람 수
    cameras: u32,
    /// 카메라를 켠 사람이 카메라로 보낸 업로드 평균 (Mbps)
    camera_upload_avg_mbps: f64,
    /// 받은 얼굴 fps 중 가장 낮은 평균
    min_face_fps: f64,
    /// 소리 프레임/초 중 가장 낮은 값 (정상 100)
    min_audio_fps: f64,
    /// 소리가 가장 길게 끊긴 시간 (밀리초)
    max_audio_gap_ms: u64,
    /// 연결이 끊겼던 횟수 합계
    connection_lost: u64,
    cpu_avg_percent: f32,
    memory_start_mb: f32,
    memory_end_mb: f32,
}

pub async fn group_bench(args: GroupBenchArgs) -> Result<()> {
    let n = args.peers as usize;
    if args.seconds < 10 {
        bail!("10초 이상 돌려 주세요");
    }
    if args.cameras > args.peers {
        bail!("카메라는 사람 수({n}명)까지 켤 수 있어요");
    }
    let cameras = args.cameras as usize;
    let capture = args.share.to_config();
    let settings = args.quality.to_settings();
    println!(
        "컴퓨터 안에서 {n}명 통화를 {}초 돌려요 ({})",
        args.seconds,
        if args.no_share {
            "음성만".to_owned()
        } else {
            format!("{}이(가) {} 공유", NAMES[0], capture.target.label())
        }
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}", listener.local_addr()?);
    tokio::spawn(jojal_signaling::serve(
        listener,
        jojal_signaling::ServerConfig::default(),
    ));

    let ids: Vec<Arc<Identity>> = (0..n)
        .map(|_| Identity::generate().map(Arc::new))
        .collect::<Result<_, _>>()?;
    let mut handles = Vec::new();
    let mut logs = Vec::new();
    let mut tasks = Vec::new();
    for i in 0..n {
        let mut friends = Friends::default();
        for j in 0..n {
            if i != j {
                friends.add(NAMES[j], ids[j].public_key())?;
            }
        }
        let config = CallConfig {
            server_url: url.clone(),
            room: "group-bench".into(),
            ice_servers: vec![],
            audio: AudioMode::Synthetic,
            share: settings.clone(),
            hide_ip: false,
        };
        let (handle, events) = start_call(ids[i].clone(), friends, config).await?;
        let log = Arc::new(MemberLog::default());
        tasks.push(tokio::spawn(follow(events, log.clone())));
        tasks.push(pump_tone(&handle, 300.0 + 75.0 * i as f32));
        handles.push(handle);
        logs.push(log);
    }

    // 모두가 서로 연결될 때까지
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let done = logs
            .iter()
            .all(|l| l.connected.lock().map(|c| c.len()).unwrap_or(0) >= n - 1);
        if done {
            break;
        }
        if Instant::now() > deadline {
            bail!("60초 안에 모두 연결되지 않았어요");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!("{n}명 모두 서로 연결됨 (연결 {}개)", n * (n - 1) / 2);

    let sharing = !args.no_share;
    if sharing {
        tokio::task::block_in_place(|| handles[0].start_share(capture.clone()))
            .context("화면 공유를 시작하지 못했어요")?;
    }

    for (i, handle) in handles.iter().enumerate() {
        for id in &ids[..cameras] {
            handle.set_camera_view(id.public_key(), args.face_height);
        }
        if i < cameras {
            let target = CameraTarget::Pattern {
                width: 1280,
                height: 720,
                person: i as u8,
            };
            let camera = Camera::open(target, |_| {}, |_| {}).context("카메라 켜기 실패")?;
            handle.start_camera(camera)?;
        }
    }

    let mut probe = ProcessProbe::new();
    tokio::time::sleep(Duration::from_secs(4)).await; // 대역폭 추정이 올라가는 시간
    let mem_start = probe.sample().map(|(_, m)| m).unwrap_or(0.0);
    let started = Instant::now();
    let total = Duration::from_secs(args.seconds);
    let every = Duration::from_secs(args.every.max(2));

    let mut uploads = Vec::new();
    let mut per_viewer = Vec::new();
    let mut cpu = Vec::new();
    let mut mem_end = mem_start;
    let mut last_video: Vec<u64> = logs
        .iter()
        .map(|l| l.video_frames.load(Ordering::Relaxed))
        .collect();
    let mut last_audio = audio_counts(&logs);
    let mut faces = FaceMeter::default();
    faces.add(face_counts(&logs), 1.0);
    let mut camera_uploads = Vec::new();
    let mut fps_sum = vec![0f64; n];
    let mut fps_samples = 0u32;
    let mut min_audio_fps = f64::MAX;
    let mut last_tick = Instant::now();
    let mut freezes_by_viewer: HashMap<String, u64> = HashMap::new();

    while started.elapsed() < total {
        tokio::time::sleep(every).await;
        let dt = last_tick.elapsed().as_secs_f64();
        last_tick = Instant::now();
        let mins = started.elapsed().as_secs() / 60;
        let secs = started.elapsed().as_secs() % 60;
        println!("--- {mins}분 {secs:02}초 ---");

        if sharing {
            let stats: Vec<PeerStats> = handles[0].stats().await.unwrap_or_default();
            let mut total_bps = 0.0;
            for p in &stats {
                if let Some(v) = &p.stats.video_send {
                    total_bps += v.bitrate_bps;
                    per_viewer.push(v.bitrate_bps);
                    let room = p
                        .stats
                        .available_outgoing_bps
                        .map(|b| format!(", 여유 {:.1}Mbps", b / 1e6))
                        .unwrap_or_default();
                    let limited = if v.limited_by.is_empty() {
                        String::new()
                    } else {
                        format!(", 낮춘 까닭 {}", v.limited_by)
                    };
                    println!(
                        "[공유 → {}] {}x{} {:.0}fps {:.2}Mbps{room}{limited}",
                        p.name,
                        v.width,
                        v.height,
                        v.fps,
                        v.bitrate_bps / 1e6
                    );
                }
            }
            uploads.push(total_bps);
            println!("[공유자 업로드 합계] {:.2}Mbps", total_bps / 1e6);
        }

        let now_video: Vec<u64> = logs
            .iter()
            .map(|l| l.video_frames.load(Ordering::Relaxed))
            .collect();
        if sharing {
            let mut line = Vec::new();
            for i in 1..n {
                let fps = (now_video[i] - last_video[i]) as f64 / dt;
                fps_sum[i] += fps;
                line.push(format!("{} {:.0}", NAMES[i], fps));
            }
            fps_samples += 1;
            println!("[받은 화면 fps] {}", line.join(", "));
            // 멈춤 수는 받는 쪽 통계에서 (누적값)
            for (i, h) in handles.iter().enumerate().skip(1) {
                let stats = h.stats().await.unwrap_or_default();
                if let Some(v) = stats
                    .iter()
                    .find(|p| p.name == NAMES[0])
                    .and_then(|p| p.stats.video_recv.as_ref())
                {
                    freezes_by_viewer.insert(NAMES[i].to_owned(), u64::from(v.freezes));
                }
            }
        }
        last_video = now_video;

        if cameras > 0 {
            for (i, h) in handles.iter().enumerate().take(cameras) {
                let stats = h.stats().await.unwrap_or_default();
                let sent: Vec<_> = stats
                    .iter()
                    .filter_map(|p| p.stats.camera_send.as_ref())
                    .collect();
                let bps: f64 = sent.iter().map(|v| v.bitrate_bps).sum();
                camera_uploads.push(bps);
                let heights: Vec<_> = sent.iter().map(|v| format!("{}p", v.height)).collect();
                println!(
                    "[{} 카메라] {:.2}Mbps, {}",
                    NAMES[i],
                    bps / 1e6,
                    heights.join(" ")
                );
            }
            let slowest = faces.add(face_counts(&logs), dt);
            println!("[받은 얼굴] 가장 느린 줄 {slowest:.0}fps");
        }

        let now_audio = audio_counts(&logs);
        let mut worst = f64::MAX;
        for (key, count) in &now_audio {
            let before = last_audio.get(key).copied().unwrap_or(0);
            worst = worst.min((count - before) as f64 / dt);
        }
        if worst < f64::MAX {
            min_audio_fps = min_audio_fps.min(worst);
            println!(
                "[소리] 가장 적게 받은 줄 {:.0}프레임/초 (정상 100), 줄 {}개",
                worst,
                now_audio.len()
            );
        }
        last_audio = now_audio;

        if let Some((c, m)) = probe.sample() {
            cpu.push(c);
            mem_end = m;
            println!("[이 프로세스] CPU {c:.0}% (코어 하나 = 100%, {n}명 합), 메모리 {m:.0}MB");
        }
    }

    let measured = started.elapsed().as_secs_f64();
    let report = Report {
        peers: args.peers,
        sharing,
        seconds: measured,
        sharer_upload_avg_mbps: avg(&uploads) / 1e6,
        sharer_upload_max_mbps: uploads.iter().cloned().fold(0.0, f64::max) / 1e6,
        per_viewer_avg_mbps: avg(&per_viewer) / 1e6,
        // 0번은 공유하는 사람이라 뺀다
        min_viewer_fps: lowest_average(&fps_sum[1..], fps_samples),
        video_freezes: freezes_by_viewer.values().sum(),
        cameras: args.cameras,
        camera_upload_avg_mbps: avg(&camera_uploads) / 1e6,
        min_face_fps: faces.lowest_average(),
        min_audio_fps: if min_audio_fps == f64::MAX {
            0.0
        } else {
            min_audio_fps
        },
        max_audio_gap_ms: longest_gap(&logs),
        connection_lost: logs
            .iter()
            .map(|l| l.connection_lost.load(Ordering::Relaxed))
            .sum(),
        cpu_avg_percent: average(&cpu),
        memory_start_mb: mem_start,
        memory_end_mb: mem_end,
    };

    println!();
    println!("== 결과 ({n}명, {:.0}초) ==", report.seconds);
    if sharing {
        println!(
            "공유자 업로드: 평균 {:.2}Mbps, 최대 {:.2}Mbps (친구 한 명당 평균 {:.2}Mbps)",
            report.sharer_upload_avg_mbps,
            report.sharer_upload_max_mbps,
            report.per_viewer_avg_mbps
        );
        println!(
            "받은 화면: 가장 낮은 친구 평균 {:.1}fps, 멈춤 {}번",
            report.min_viewer_fps, report.video_freezes
        );
    }
    if cameras > 0 {
        println!(
            "카메라 {cameras}대: 켠 사람마다 업로드 평균 {:.2}Mbps, 가장 느린 얼굴 평균 {:.1}fps",
            report.camera_upload_avg_mbps, report.min_face_fps
        );
    }
    println!(
        "소리: 가장 적게 받은 순간 {:.0}프레임/초 (정상 100), 가장 길게 끊긴 시간 {}ms",
        report.min_audio_fps, report.max_audio_gap_ms
    );
    println!("연결 끊김: {}번", report.connection_lost);
    println!(
        "CPU 평균 {:.0}% ({n}명 합), 메모리 {:.0}MB → {:.0}MB",
        report.cpu_avg_percent, report.memory_start_mb, report.memory_end_mb
    );
    if let Some(path) = &args.report {
        std::fs::write(path, serde_json::to_string_pretty(&report)?)
            .with_context(|| format!("{} 저장 실패", path.display()))?;
        println!("결과 파일: {}", path.display());
    }

    if sharing {
        handles[0].stop_share();
    }
    for t in tasks {
        t.abort();
    }
    for h in handles {
        close(h).await;
    }
    Ok(())
}

async fn close(handle: CallHandle) {
    let _ = tokio::time::timeout(Duration::from_secs(3), handle.hang_up()).await;
}

fn avg(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

/// 사람마다 더한 값을 잰 횟수로 나눠 가장 낮은 평균. 한 번도 재지 않았으면 0.
fn lowest_average(sums: &[f64], samples: u32) -> f64 {
    if samples == 0 {
        return 0.0;
    }
    sums.iter()
        .map(|s| s / samples as f64)
        .reduce(f64::min)
        .unwrap_or(0.0)
}

/// 누구에게든 소리가 가장 길게 끊긴 시간 (밀리초).
fn longest_gap(logs: &[Arc<MemberLog>]) -> u64 {
    let mut longest = 0;
    for l in logs {
        if let Ok(audio) = l.audio.lock() {
            for t in audio.values() {
                longest = longest.max(t.max_gap_ms.load(Ordering::Relaxed));
            }
        }
    }
    longest
}

/// 모든 사람이 받는 소리 줄마다 지금까지 받은 프레임 수.
fn audio_counts(logs: &[Arc<MemberLog>]) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for (i, l) in logs.iter().enumerate() {
        if let Ok(audio) = l.audio.lock() {
            for (from, t) in audio.iter() {
                out.insert(
                    format!("{}←{from}", NAMES[i]),
                    t.frames.load(Ordering::Relaxed),
                );
            }
        }
    }
    out
}

/// 모든 사람이 받는 얼굴마다 지금까지 받은 장 수. 켜지 않은 얼굴은 0이다.
fn face_counts(logs: &[Arc<MemberLog>]) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for (i, l) in logs.iter().enumerate() {
        if let Ok(faces) = l.faces.lock() {
            for (from, n) in faces.iter() {
                out.insert(format!("{}←{from}", NAMES[i]), n.load(Ordering::Relaxed));
            }
        }
    }
    out
}

/// 얼굴마다 받은 fps를 모은다.
#[derive(Default)]
struct FaceMeter {
    last: HashMap<String, u64>,
    /// 얼굴마다 fps 합과 잰 횟수
    sums: HashMap<String, (f64, u32)>,
}

impl FaceMeter {
    /// 이번에 센 장 수를 넣고, `secs`초 동안 가장 느렸던 얼굴의 fps를 돌려준다. 온 적이 없는 얼굴은
    /// 켜지 않은 것으로 보고 뺀다.
    fn add(&mut self, now: HashMap<String, u64>, secs: f64) -> f64 {
        let mut slowest = f64::MAX;
        for (key, count) in &now {
            let Some(before) = self.last.get(key).filter(|_| *count > 0) else {
                continue;
            };
            let fps = (count - before) as f64 / secs;
            slowest = slowest.min(fps);
            let sum = self.sums.entry(key.clone()).or_default();
            *sum = (sum.0 + fps, sum.1 + 1);
        }
        self.last = now;
        if slowest == f64::MAX {
            0.0
        } else {
            slowest
        }
    }

    fn lowest_average(&self) -> f64 {
        self.sums
            .values()
            .map(|(sum, n)| sum / *n as f64)
            .reduce(f64::min)
            .unwrap_or(0.0)
    }
}

/// 시험음을 계속 넣는다 (10ms마다 한 프레임).
fn pump_tone(handle: &CallHandle, hz: f32) -> tokio::task::JoinHandle<()> {
    let input = handle.local_audio();
    tokio::spawn(async move {
        let Some(input) = input else { return };
        let mut tone = ToneGenerator::new(hz, 0.3);
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        loop {
            tick.tick().await;
            if input.push(&tone.next_frame()).await.is_err() {
                break;
            }
        }
    })
}

/// 한 사람의 이벤트를 따라가며 받은 소리와 화면을 센다.
async fn follow(mut events: UnboundedReceiver<CallEvent>, log: Arc<MemberLog>) {
    while let Some(ev) = events.recv().await {
        match ev {
            CallEvent::Connected { name, .. } => {
                if let Ok(mut c) = log.connected.lock() {
                    c.insert(name);
                }
            }
            CallEvent::ConnectionLost { name, reason } => {
                log.connection_lost.fetch_add(1, Ordering::Relaxed);
                println!("⚠️  {name} 연결 끊김: {reason}");
                if let Ok(mut c) = log.connected.lock() {
                    c.remove(&name);
                }
            }
            CallEvent::RemoteAudio { name, mut audio } => {
                let track = Arc::new(AudioTrack::default());
                if let Ok(mut a) = log.audio.lock() {
                    a.insert(name, track.clone());
                }
                tokio::spawn(async move {
                    let mut last: Option<Instant> = None;
                    while audio.next_frame().await.is_some() {
                        if let Some(l) = last {
                            let gap = l.elapsed().as_millis() as u64;
                            track.max_gap_ms.fetch_max(gap, Ordering::Relaxed);
                        }
                        last = Some(Instant::now());
                        track.frames.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            CallEvent::RemoteVideo { mut video, .. } => {
                let log = log.clone();
                tokio::spawn(async move {
                    while video.next_frame().await.is_some() {
                        log.video_frames.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            CallEvent::RemoteCameraVideo { name, mut video } => {
                let count = Arc::new(AtomicU64::new(0));
                if let Ok(mut f) = log.faces.lock() {
                    f.insert(name, count.clone());
                }
                tokio::spawn(async move {
                    while video.next_frame().await.is_some() {
                        count.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(from: &str, frames: u64, gap: u64) -> Arc<MemberLog> {
        let log = MemberLog::default();
        log.audio.lock().unwrap().insert(
            from.into(),
            Arc::new(AudioTrack {
                frames: AtomicU64::new(frames),
                max_gap_ms: AtomicU64::new(gap),
            }),
        );
        Arc::new(log)
    }

    #[test]
    fn averages() {
        assert_eq!(avg(&[]), 0.0);
        assert_eq!(avg(&[1.0, 2.0, 6.0]), 3.0);
        assert_eq!(lowest_average(&[90.0, 60.0, 75.0], 3), 20.0);
        assert_eq!(lowest_average(&[90.0], 0), 0.0);
        assert_eq!(lowest_average(&[], 3), 0.0);
    }

    #[test]
    fn audio_is_counted_per_listener_and_speaker() {
        let logs = [member("나", 7, 20), member("가", 9, 35)];
        assert_eq!(
            audio_counts(&logs),
            HashMap::from([("가←나".into(), 7), ("나←가".into(), 9)])
        );
        assert_eq!(longest_gap(&logs), 35);
        assert_eq!(longest_gap(&[]), 0);
    }

    #[test]
    fn faces_are_averaged_and_missing_ones_are_left_out() {
        let counts = |list: &[(&str, u64)]| list.iter().map(|(k, n)| (k.to_string(), *n)).collect();
        let mut m = FaceMeter::default();
        assert_eq!(
            m.add(counts(&[("가", 10), ("나", 10), ("다", 0)]), 1.0),
            0.0
        );
        assert_eq!(
            m.add(counts(&[("가", 70), ("나", 50), ("다", 0)]), 2.0),
            20.0
        );
        assert_eq!(
            m.add(counts(&[("가", 90), ("나", 110), ("다", 0)]), 2.0),
            10.0
        );
        assert_eq!(m.lowest_average(), 20.0, "가: (30 + 10) / 2");
        assert_eq!(FaceMeter::default().lowest_average(), 0.0);
        let log = MemberLog::default();
        let seen = Arc::new(AtomicU64::new(4));
        log.faces.lock().unwrap().insert("나".into(), seen);
        assert_eq!(face_counts(&[Arc::new(log)]), counts(&[("가←나", 4)]));
    }

    #[tokio::test]
    async fn connections_are_followed() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let connected = |name: &str| CallEvent::Connected {
            name: name.into(),
            elapsed: Duration::ZERO,
        };
        tx.send(connected("가")).unwrap();
        tx.send(connected("나")).unwrap();
        tx.send(CallEvent::ConnectionLost {
            name: "가".into(),
            reason: "끊김".into(),
        })
        .unwrap();
        drop(tx);
        let log = Arc::new(MemberLog::default());
        follow(rx, log.clone()).await;
        assert_eq!(
            log.connected.lock().unwrap().iter().collect::<Vec<_>>(),
            ["나"]
        );
        assert_eq!(log.connection_lost.load(Ordering::Relaxed), 1);
    }
}
