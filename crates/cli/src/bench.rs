//! `jojal share-bench`: 컴퓨터 한 대에서 화면 공유 전체 길(캡처 → 압축 → 전송 → 풀기)을 재 본다.
//!
//! 이 프로세스 안에 시그널링 서버와 통화 두 개(보내는 쪽, 받는 쪽)를 띄우고, 보내는 쪽이 화면을
//! 공유한다. 네트워크는 이 컴퓨터 안(127.0.0.1)이라 대역폭 걱정 없이 인코더가 얼마나 쓰는지,
//! 비트레이트 상한을 지키는지, 하드웨어 인코더를 쓰는지 볼 수 있다.
//! CPU 사용률은 보내는 쪽과 받는 쪽을 합친 값이다 (실제 통화에서 공유자는 보내는 쪽 몫만 쓴다).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent, CallHandle};
use jojal_core::capture::{CaptureSnapshot, CaptureTarget};
use jojal_core::profile::Friends;
use jojal_core::quality::CallStats;
use jojal_core::Identity;
use serde::Serialize;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::probe::{average, ProcessProbe};
use crate::share::{QualityArgs, ShareArgs};

#[derive(clap::Args, Debug)]
pub struct ShareBenchArgs {
    #[command(flatten)]
    pub share: ShareArgs,

    #[command(flatten)]
    pub quality: QualityArgs,

    /// 몇 초 동안 잴지 (처음 몇 초는 대역폭 추정이 올라가는 시간이라 빼고 잰다)
    #[arg(long, default_value_t = 20)]
    pub seconds: u64,

    /// 결과를 JSON 파일로도 남긴다
    #[arg(long)]
    pub report: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
struct Report {
    source: String,
    seconds: f64,
    width: u32,
    height: u32,
    send_fps: f64,
    send_mbps: f64,
    max_mbps: f64,
    codec: String,
    encoder: String,
    hardware_encoder: bool,
    decoder: String,
    received_fps: f64,
    limited_by: Vec<String>,
    cpu_percent: f32,
    memory_mb: f32,
}

/// 처음 이 시간 동안은 재지 않는다 (대역폭 추정이 올라가는 시간).
const WARMUP: Duration = Duration::from_secs(4);

pub async fn share_bench(args: ShareBenchArgs) -> Result<()> {
    if args.seconds < 5 {
        bail!("5초 이상 재 주세요");
    }
    let capture = args.share.to_config();
    let settings = args.quality.to_settings();
    let cap = match args.quality.max_kbps {
        Some(k) => format!("최대 {k}kbps"),
        None => "화면 크기에 맞춘 최대 비트레이트".to_owned(),
    };
    println!(
        "컴퓨터 안에서 {}을(를) {}fps, {}로 공유해 {}초 재요",
        capture.target.label(),
        capture.fps,
        cap,
        args.seconds
    );
    if capture.target == CaptureTarget::Picker {
        println!("macOS 고르기 화면이 뜨면 공유할 창을 골라 주세요.");
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}", listener.local_addr()?);
    tokio::spawn(jojal_signaling::serve(
        listener,
        jojal_signaling::ServerConfig::default(),
    ));
    let a_id = Arc::new(Identity::generate()?);
    let b_id = Arc::new(Identity::generate()?);
    let config = |share| CallConfig {
        server_url: url.clone(),
        room: "share-bench".into(),
        ice_servers: vec![],
        audio: AudioMode::Synthetic,
        share,
        hide_ip: false,
    };
    let friends = |name: &str, id: &Identity| -> Result<Friends> {
        let mut f = Friends::default();
        f.add(name, id.public_key())?;
        Ok(f)
    };
    let (sender, sender_events) = start_call(
        a_id.clone(),
        friends("받는쪽", &b_id)?,
        config(settings.clone()),
    )
    .await?;
    let (receiver, receiver_events) = start_call(
        b_id.clone(),
        friends("보내는쪽", &a_id)?,
        config(settings.clone()),
    )
    .await?;
    println!("영상 인코더: {:?}", sender.video_encoders());
    jojal_core::lab::lab();

    let mut sender_events = sender_events;
    let (received_tx, mut received_rx) = tokio::sync::watch::channel(0u64);
    wait_connected(&mut sender_events).await?;
    let receiver_task = tokio::spawn(receive(receiver_events, received_tx));

    tokio::task::block_in_place(|| sender.start_share(capture.clone()))
        .context("화면 공유를 시작하지 못했어요")?;
    let sender_log = tokio::spawn(async move {
        while let Some(ev) = sender_events.recv().await {
            match ev {
                CallEvent::ShareStarted { width, height } => {
                    println!("공유 시작: {width}x{height}")
                }
                CallEvent::ShareResized { width, height } => {
                    println!("크기 바뀜: {width}x{height}")
                }
                CallEvent::ShareStopped { reason: Some(r) } => println!("공유 멈춤: {r}"),
                _ => {}
            }
        }
    });

    let mut probe = ProcessProbe::new();
    let started = Instant::now();
    let mut measuring_since: Option<(Instant, u64)> = None;
    let mut cpu = Vec::new();
    let mut mem = 0f32;
    let mut sends: Vec<CallStats> = Vec::new();
    let mut last_recv = CallStats::default();
    let mut last_capture = (Instant::now(), CaptureSnapshot::default());
    let total = Duration::from_secs(args.seconds);
    while started.elapsed() < total {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let first = |v: Vec<jojal_core::call::PeerStats>| {
            v.into_iter().next().map(|p| p.stats).unwrap_or_default()
        };
        let s = first(sender.stats().await.unwrap_or_default());
        let r = first(receiver.stats().await.unwrap_or_default());
        let sample = probe.sample();
        if started.elapsed() < WARMUP {
            continue;
        }
        if measuring_since.is_none() {
            measuring_since = Some((Instant::now(), *received_rx.borrow_and_update()));
            last_capture = (Instant::now(), sender.share_counters().unwrap_or_default());
            continue;
        }
        if let Some((c, m)) = sample {
            cpu.push(c);
            mem = mem.max(m);
        }
        if let Some(c) = sender.share_counters() {
            let secs = last_capture.0.elapsed().as_secs_f64();
            println!("[찍기]   {}", c.rate_line(&last_capture.1, secs));
            last_capture = (Instant::now(), c);
        }
        if let Some(line) = s.send_line() {
            println!("[보내기] {line}");
        }
        if let Some(line) = r.recv_line() {
            println!("[받기]   {line}");
        }
        sends.push(s);
        last_recv = r;
    }
    let (since, frames_at_start) = measuring_since.ok_or_else(|| anyhow!("잰 값이 없어요"))?;
    let measured = since.elapsed().as_secs_f64();
    let received_frames = *received_rx.borrow() - frames_at_start;
    if let Some(l) = jojal_core::lab::lab() { l.finish(); }
    sender.stop_share();

    let summary = summarize(&sends, &last_recv, received_frames, measured)?;
    let report = Report {
        source: capture.target.label(),
        max_mbps: settings.max_bitrate_for(Some((summary.width, summary.height)), capture.fps)
            as f64
            / 1e6,
        cpu_percent: average(&cpu),
        memory_mb: mem,
        ..summary
    };
    println!();
    println!("== 결과 ({:.0}초) ==", report.seconds);
    println!("크기: {}x{}", report.width, report.height);
    println!(
        "보낸 fps: {:.1}, 받아서 푼 fps: {:.1}",
        report.send_fps, report.received_fps
    );
    println!(
        "평균 비트레이트: {:.2}Mbps (상한 {:.1}Mbps)",
        report.send_mbps, report.max_mbps
    );
    println!(
        "코덱: {}, 인코더: {}{}, 디코더: {}",
        report.codec,
        report.encoder,
        if report.hardware_encoder {
            " (하드웨어)"
        } else {
            " (소프트웨어)"
        },
        report.decoder
    );
    if !report.limited_by.is_empty() {
        println!("화질을 낮춘 까닭: {}", report.limited_by.join(", "));
    }
    println!(
        "CPU: {:.0}% (보내기+받기 합, 코어 하나 = 100%), 메모리 최대 {:.0}MB",
        report.cpu_percent, report.memory_mb
    );
    if let Some(path) = &args.report {
        std::fs::write(path, serde_json::to_string_pretty(&report)?)
            .with_context(|| format!("{} 저장 실패", path.display()))?;
        println!("결과 파일: {}", path.display());
    }

    sender_log.abort();
    receiver_task.abort();
    close(sender).await;
    close(receiver).await;
    Ok(())
}

/// 2초마다 읽은 통계를 결과로 줄인다. 속도는 평균, 크기와 인코더는 마지막 값을 쓴다.
fn summarize(
    sends: &[CallStats],
    last_recv: &CallStats,
    received_frames: u64,
    seconds: f64,
) -> Result<Report> {
    let sends: Vec<_> = sends.iter().filter_map(|s| s.video_send.as_ref()).collect();
    let Some(last) = sends.last() else {
        bail!("보내는 통계가 없어요 (화면이 찍히지 않았을 수 있어요)");
    };
    let count = sends.len() as f64;
    let mut limited_by: Vec<String> = Vec::new();
    for s in &sends {
        if !s.limited_by.is_empty() && !limited_by.contains(&s.limited_by) {
            limited_by.push(s.limited_by.clone());
        }
    }
    Ok(Report {
        seconds,
        width: last.width,
        height: last.height,
        send_fps: sends.iter().map(|s| s.fps).sum::<f64>() / count,
        send_mbps: sends.iter().map(|s| s.bitrate_bps).sum::<f64>() / count / 1e6,
        codec: last.codec.clone(),
        encoder: last.encoder.clone(),
        hardware_encoder: last.hardware,
        decoder: last_recv
            .video_recv
            .as_ref()
            .map(|r| r.decoder.clone())
            .unwrap_or_default(),
        received_fps: received_frames as f64 / seconds,
        limited_by,
        ..Report::default()
    })
}

async fn close(handle: CallHandle) {
    let _ = tokio::time::timeout(Duration::from_secs(3), handle.hang_up()).await;
}

async fn wait_connected(events: &mut UnboundedReceiver<CallEvent>) -> Result<()> {
    let wait = async {
        while let Some(ev) = events.recv().await {
            match ev {
                CallEvent::Connected { elapsed, .. } => {
                    println!("연결됨 ({}ms)", elapsed.as_millis());
                    return Ok(());
                }
                CallEvent::Stopped { reason } => bail!("통화가 멈춤: {reason}"),
                _ => {}
            }
        }
        bail!("통화가 끝남")
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .map_err(|_| anyhow!("20초 안에 연결되지 않았어요"))?
}

/// 받는 쪽: 화면 프레임을 받아 세기만 한다.
async fn receive(mut events: UnboundedReceiver<CallEvent>, count: tokio::sync::watch::Sender<u64>) {
    while let Some(ev) = events.recv().await {
        if let CallEvent::RemoteVideo { mut video, .. } = ev {
            let count = count.clone();
            tokio::spawn(async move {
                while let Some(f) = video.next_frame().await {
                    if let Some(l) = jojal_core::lab::lab() { l.received(f.buffer.as_ref()); }
                    count.send_modify(|n| *n += 1);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojal_core::quality::{VideoRecvStats, VideoSendStats};
    use tokio::sync::mpsc::unbounded_channel;

    fn sent(fps: f64, mbps: f64, limited_by: &str, width: u32) -> CallStats {
        CallStats {
            video_send: Some(VideoSendStats {
                fps,
                bitrate_bps: mbps * 1e6,
                limited_by: limited_by.into(),
                width,
                height: 720,
                codec: "VP8".into(),
                encoder: format!("인코더{width}"),
                hardware: true,
                ..VideoSendStats::default()
            }),
            ..CallStats::default()
        }
    }

    #[test]
    fn summary_averages_rates_and_keeps_the_last_shape() {
        let sends = [
            CallStats::default(), // 아직 영상 통계가 없던 때는 세지 않는다
            sent(30.0, 3.0, "bandwidth", 1920),
            sent(10.0, 1.0, "bandwidth", 640),
            sent(20.0, 2.0, "", 1280),
            sent(20.0, 2.0, "cpu", 1280),
        ];
        let recv = CallStats {
            video_recv: Some(VideoRecvStats {
                decoder: "디코더".into(),
                ..VideoRecvStats::default()
            }),
            ..CallStats::default()
        };
        let r = summarize(&sends, &recv, 100, 4.0).unwrap();
        assert_eq!((r.send_fps, r.send_mbps, r.received_fps), (20.0, 2.0, 25.0));
        assert_eq!((r.width, r.height, r.seconds), (1280, 720, 4.0));
        assert_eq!(
            (r.codec.as_str(), r.encoder.as_str()),
            ("VP8", "인코더1280")
        );
        assert!(r.hardware_encoder);
        assert_eq!(r.decoder, "디코더");
        assert_eq!(r.limited_by, ["bandwidth", "cpu"], "까닭은 한 번씩만");
    }

    #[test]
    fn nothing_sent_is_an_error_not_a_zero_result() {
        assert!(summarize(&[CallStats::default()], &CallStats::default(), 0, 4.0).is_err());
    }

    #[tokio::test]
    async fn waits_until_connected_or_the_call_ends() {
        let (tx, mut rx) = unbounded_channel();
        tx.send(CallEvent::WaitingForFriend).unwrap();
        tx.send(CallEvent::Connected {
            name: "가".into(),
            elapsed: Duration::ZERO,
        })
        .unwrap();
        tx.send(CallEvent::Stopped {
            reason: "꺼짐".into(),
        })
        .unwrap();
        wait_connected(&mut rx).await.unwrap();
        let e = wait_connected(&mut rx).await.unwrap_err();
        assert!(e.to_string().contains("꺼짐"), "{e}");
        drop(tx);
        assert!(wait_connected(&mut rx).await.is_err());
    }
}
