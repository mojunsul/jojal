//! Windows: WASAPI 프로세스 루프백으로 "이 프로세스 묶음을 뺀 모든 소리"를 녹음한다.
//!
//! 루프백 대상으로 우리 프로세스를 주고 "빼기"(`include_tree = false`, 곧
//! `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`)를 고르면, 스피커로 나가는 소리 가운데
//! 우리 앱이 내는 소리(상대 목소리, 상대가 공유한 소리)만 빠진다.
//! Windows 10 2004(빌드 19041) 이후에 있는 기능이고, 그보다 옛 판에서는 시작하지 못한다.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};

use crate::{downmix_interleaved, OnSamples, OnStopped, SAMPLE_RATE};

/// 녹음 형식: 48kHz 스테레오 f32 (WASAPI가 장치 형식에서 바꿔 준다).
const CHANNELS: usize = 2;
const BYTES_PER_SAMPLE: usize = 4;
/// WASAPI 버퍼 길이 (100ns 단위, 20ms)
const BUFFER_HNS: i64 = 200_000;
/// 소리가 없으면 이벤트가 오지 않으므로, 이만큼마다 깨어나 멈추라는 말이 있는지 본다.
const WAIT_MS: u32 = 100;
/// 시작 결과를 기다리는 시간
const START_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Capture {
    pub(crate) fn start(on_samples: OnSamples, on_stopped: OnStopped) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let thread_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("jojal-system-audio".into())
            .spawn(move || run(thread_stop, ready_tx, on_samples, on_stopped))
            .map_err(|e| format!("소리 녹음 스레드를 만들지 못했어요 ({e})"))?;
        let mut capture = Self {
            stop,
            thread: Some(thread),
        };
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(capture),
            Ok(Err(reason)) => {
                capture.shut_down();
                Err(reason)
            }
            Err(_) => {
                capture.shut_down();
                Err("소리 녹음이 시작되지 않았어요".into())
            }
        }
    }

    fn shut_down(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// WASAPI 오류를 사람이 읽을 까닭으로.
fn why(step: &str, e: impl std::fmt::Display) -> String {
    format!("{step} ({e}). Windows 10 2004 이후 판이 필요해요")
}

/// 녹음 장치를 연다: 루프백 클라이언트, 알림, 읽기 손잡이. 시작까지 한다.
fn open() -> Result<(AudioClient, wasapi::Handle, wasapi::AudioCaptureClient), String> {
    let mut client = AudioClient::new_application_loopback_client(std::process::id(), false)
        .map_err(|e| why("컴퓨터 소리 녹음을 열지 못했어요", e))?;
    let format = WaveFormat::new(
        BYTES_PER_SAMPLE * 8,
        BYTES_PER_SAMPLE * 8,
        SampleType::Float,
        SAMPLE_RATE as usize,
        CHANNELS,
        None,
    );
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: BUFFER_HNS,
    };
    client
        .initialize_client(&format, Direction::Capture, mode, None)
        .map_err(|e| why("컴퓨터 소리 녹음을 준비하지 못했어요", e))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| why("컴퓨터 소리 알림을 받지 못했어요", e))?;
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| why("컴퓨터 소리를 읽지 못했어요", e))?;
    client
        .start_stream()
        .map_err(|e| why("컴퓨터 소리 녹음을 시작하지 못했어요", e))?;
    Ok((client, event, capture))
}

fn run(
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<(), String>>,
    mut on_samples: OnSamples,
    on_stopped: OnStopped,
) {
    // COM은 스레드마다 연다. 이미 열려 있으면 실패해도 괜찮다.
    let _ = wasapi::initialize_mta();
    let (client, event, capture) = match open() {
        Ok(parts) => {
            let _ = ready.send(Ok(()));
            parts
        }
        Err(reason) => {
            let _ = ready.send(Err(reason));
            return;
        }
    };

    let frame_bytes = BYTES_PER_SAMPLE * CHANNELS;
    let mut bytes: VecDeque<u8> = VecDeque::new();
    let mut whole: Vec<u8> = Vec::new();
    let mut floats: Vec<f32> = Vec::new();
    let mut mono: Vec<f32> = Vec::new();
    let mut failure = None;
    while !stop.load(Ordering::SeqCst) {
        // 소리가 없으면 이벤트가 오지 않는다 (시간 초과는 오류가 아니다).
        let _ = event.wait_for_event(WAIT_MS);
        loop {
            match capture.get_next_packet_size() {
                Ok(Some(n)) if n > 0 => {}
                Ok(_) => break,
                Err(e) => {
                    failure = Some(format!("컴퓨터 소리 녹음이 멈췄어요 ({e})"));
                    break;
                }
            }
            if let Err(e) = capture.read_from_device_to_deque(&mut bytes) {
                failure = Some(format!("컴퓨터 소리 녹음이 멈췄어요 ({e})"));
                break;
            }
        }
        if failure.is_some() {
            break;
        }
        let ready_bytes = bytes.len() / frame_bytes * frame_bytes;
        if ready_bytes == 0 {
            continue;
        }
        whole.clear();
        whole.extend(bytes.drain(..ready_bytes));
        floats.clear();
        floats.extend(
            whole
                .chunks_exact(BYTES_PER_SAMPLE)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        );
        mono.clear();
        downmix_interleaved(&floats, CHANNELS, &mut mono);
        on_samples(&mono);
    }
    let _ = client.stop_stream();
    if let Some(reason) = failure {
        log::warn!("{reason}");
        on_stopped(reason);
    }
}
