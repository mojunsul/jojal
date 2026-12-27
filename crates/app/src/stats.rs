//! 영상 표시 성능 기록.
//!
//! 프레임 하나가 지나는 길:
//! 1. 만들어짐(시험 영상) 또는 받아서 풀림(되돌려 받기) → `captured_at`
//! 2. RGBA로 바뀜 → `convert` (GPU에서 색을 바꾸면 하는 일이 거의 없음)
//! 3. UI 스레드가 이미지로 받아 화면 속성에 넣음 → [`VideoStats::on_shown`]
//! 4. 화면에 그려짐 → [`VideoStats::on_rendered`] (GPU 그리기에서만 알 수 있음)
//!
//! "표시된 프레임"은 4번(그릴 수 없으면 3번)까지 간 서로 다른 프레임이다.
//! 만들어졌지만 UI가 가져가기 전에 다음 프레임이 와서 버려진 것은 "버린 프레임"으로 센다.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// 프레임 하나에 붙어 다니는 정보.
#[derive(Debug, Clone, Copy)]
pub struct FrameMeta {
    /// 이 실행에서 몇 번째 프레임인지
    pub id: u64,
    /// 만들어진(또는 보낸) 시각
    pub captured_at: Instant,
    /// 작업 스레드에서 RGBA로 바꾸는 데 걸린 시간
    pub convert: Duration,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
struct Inner {
    produced: u64,
    dropped: u64,
    /// UI에 들어가 있는(다음에 그려질) 프레임
    shown: Option<FrameMeta>,
    last_presented_id: Option<u64>,
    last_present_at: Option<Instant>,
    presented: u64,
    intervals_ms: Vec<f32>,
    latencies_ms: Vec<f32>,
    converts_ms: Vec<f32>,
    /// 지금 그리는 장을 그리기 시작한 때
    draw_started: Option<Instant>,
    draws_ms: Vec<f32>,
    cpu_samples: Vec<f32>,
    rss_samples_mb: Vec<f32>,
    last_size: (u32, u32),
    since: Option<Instant>,
}

/// 영상 표시 성능을 모으는 곳. 여러 스레드에서 함께 쓴다.
pub struct VideoStats {
    inner: Mutex<Inner>,
    /// 화면에 그려진 시각을 알 수 있는지 (GPU 그리기에서만 가능)
    render_hook: Mutex<bool>,
}

impl VideoStats {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            render_hook: Mutex::new(false),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 화면에 그려진 시각을 알 수 있게 되었음을 기록한다.
    pub fn set_render_hook(&self, available: bool) {
        *self.render_hook.lock().unwrap_or_else(|e| e.into_inner()) = available;
    }

    pub fn has_render_hook(&self) -> bool {
        *self.render_hook.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 지금까지 모은 것을 비우고 새로 잰다 (예열이 끝났을 때).
    pub fn reset(&self) {
        let mut s = self.lock();
        let shown = s.shown;
        *s = Inner {
            shown,
            since: Some(Instant::now()),
            ..Inner::default()
        };
    }

    /// 새 프레임이 만들어졌다.
    pub fn on_produced(&self, meta: &FrameMeta) {
        let mut s = self.lock();
        s.since.get_or_insert_with(Instant::now);
        s.produced += 1;
        s.converts_ms.push(meta.convert.as_secs_f32() * 1000.0);
        s.last_size = (meta.width, meta.height);
    }

    /// UI가 가져가기 전에 다음 프레임이 와서 이전 프레임을 버렸다.
    pub fn on_dropped(&self) {
        self.lock().dropped += 1;
    }

    /// UI 스레드가 프레임을 화면 속성에 넣었다.
    pub fn on_shown(&self, meta: FrameMeta) {
        let hook = self.has_render_hook();
        let mut s = self.lock();
        s.shown = Some(meta);
        if !hook {
            Self::present(&mut s, Instant::now());
        }
    }

    /// 화면 한 장을 그리기 시작한다 (GPU 그리기일 때 Slint가 부름).
    pub fn on_render_started(&self) {
        self.lock().draw_started = Some(Instant::now());
    }

    /// 화면 한 장을 다 그렸다 (GPU 그리기일 때 Slint가 부름).
    pub fn on_rendered(&self) {
        let now = Instant::now();
        let mut s = self.lock();
        if let Some(started) = s.draw_started.take() {
            s.draws_ms
                .push(now.duration_since(started).as_secs_f32() * 1000.0);
        }
        Self::present(&mut s, now);
    }

    fn present(s: &mut Inner, now: Instant) {
        let Some(meta) = s.shown else { return };
        if s.last_presented_id == Some(meta.id) {
            return; // 같은 프레임을 다시 그린 것 (창 크기 변경 등)
        }
        s.last_presented_id = Some(meta.id);
        s.presented += 1;
        if let Some(prev) = s.last_present_at {
            s.intervals_ms
                .push(now.duration_since(prev).as_secs_f32() * 1000.0);
        }
        s.last_present_at = Some(now);
        s.latencies_ms
            .push(now.duration_since(meta.captured_at).as_secs_f32() * 1000.0);
    }

    /// 1초마다 이 프로세스의 CPU와 메모리를 기록한다.
    pub fn add_process_sample(&self, cpu_percent: f32, rss_mb: f32) {
        let mut s = self.lock();
        s.cpu_samples.push(cpu_percent);
        s.rss_samples_mb.push(rss_mb);
    }

    /// 지금까지 모은 것으로 요약을 만든다.
    pub fn summary(&self, target_fps: u32) -> Summary {
        let s = self.lock();
        let secs = s
            .since
            .map(|t| t.elapsed().as_secs_f32())
            .unwrap_or(0.0)
            .max(0.001);
        let target_interval = 1000.0 / target_fps.max(1) as f32;
        let stutters = s
            .intervals_ms
            .iter()
            .filter(|&&i| i > target_interval * 1.5)
            .count() as u64;
        Summary {
            seconds: secs,
            width: s.last_size.0,
            height: s.last_size.1,
            target_fps,
            produced_fps: s.produced as f32 / secs,
            presented_fps: s.presented as f32 / secs,
            produced: s.produced,
            presented: s.presented,
            dropped: s.dropped,
            stutters,
            interval_ms: Percentiles::of(&s.intervals_ms),
            latency_ms: Percentiles::of(&s.latencies_ms),
            convert_ms: Percentiles::of(&s.converts_ms),
            draw_ms: Percentiles::of(&s.draws_ms),
            cpu_percent: Percentiles::of(&s.cpu_samples),
            rss_mb: Percentiles::of(&s.rss_samples_mb),
            measured_at_render: self.has_render_hook(),
        }
    }
}

/// 몇 가지 백분위수 (밀리초, 퍼센트, MB 등).
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Percentiles {
    pub avg: f32,
    pub p50: f32,
    pub p95: f32,
    pub p99: f32,
    pub max: f32,
}

impl Percentiles {
    fn of(values: &[f32]) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        let mut v = values.to_vec();
        v.sort_by(|a, b| a.total_cmp(b));
        let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
        Self {
            avg: v.iter().sum::<f32>() / v.len() as f32,
            p50: at(0.50),
            p95: at(0.95),
            p99: at(0.99),
            max: *v.last().unwrap(),
        }
    }
}

/// 측정 요약.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub seconds: f32,
    pub width: u32,
    pub height: u32,
    pub target_fps: u32,
    pub produced_fps: f32,
    pub presented_fps: f32,
    pub produced: u64,
    pub presented: u64,
    pub dropped: u64,
    /// 다음 프레임이 목표 간격의 1.5배보다 늦게 그려진 횟수
    pub stutters: u64,
    /// 새 프레임이 그려진 간격
    pub interval_ms: Percentiles,
    /// 만들어진(보낸) 때부터 그려질 때까지
    pub latency_ms: Percentiles,
    /// 작업 스레드의 RGBA 변환 시간 (프레임당)
    pub convert_ms: Percentiles,
    /// 화면 스레드가 화면 한 장을 그리는 시간. 텍스처 올리기가 들어간다 (GPU 그리기에서만 잼)
    pub draw_ms: Percentiles,
    /// 이 프로세스의 CPU 사용률 (100% = 코어 하나)
    pub cpu_percent: Percentiles,
    /// 이 프로세스가 쓰는 실제 메모리
    pub rss_mb: Percentiles,
    /// 지연을 "그리기 끝"에서 쟀는지 (아니면 UI에 넣은 시각)
    pub measured_at_render: bool,
}

impl Summary {
    /// 1080p 30fps "끊김 없음" 기준: 목표의 95% 이상 표시, 끊김 1% 미만, 95% 간격이 목표의 1.5배 안.
    pub fn smooth(&self) -> bool {
        let target_interval = 1000.0 / self.target_fps.max(1) as f32;
        self.presented_fps >= self.target_fps as f32 * 0.95
            && (self.stutters as f32) < (self.presented.max(1) as f32 * 0.01)
            && self.interval_ms.p95 <= target_interval * 1.5
    }

    /// 화면 왼쪽 위에 겹쳐 보여줄 짧은 글.
    pub fn overlay(&self, renderer: &str, source: &str) -> String {
        format!(
            "{source} · {renderer}\n\
             {}x{} 목표 {}fps\n\
             표시 {:.1}fps  (만듦 {:.1}, 버림 {})\n\
             간격 p95 {:.1}ms  최대 {:.1}ms  끊김 {}\n\
             지연 평균 {:.1}ms  p95 {:.1}ms\n\
             변환 {:.2}ms  그리기 {:.2}ms  CPU {:.0}%  메모리 {:.0}MB",
            self.width,
            self.height,
            self.target_fps,
            self.presented_fps,
            self.produced_fps,
            self.dropped,
            self.interval_ms.p95,
            self.interval_ms.max,
            self.stutters,
            self.latency_ms.avg,
            self.latency_ms.p95,
            self.convert_ms.avg,
            self.draw_ms.avg,
            self.cpu_percent.avg,
            self.rss_mb.max,
        )
    }
}

/// 이 프로세스의 CPU와 메모리를 읽는 도구.
pub struct ProcessProbe {
    system: Option<System>,
    pid: Option<Pid>,
}

impl ProcessProbe {
    pub fn new() -> Self {
        let mut probe = Self {
            system: System::new().ok(),
            pid: sysinfo::get_current_pid().ok(),
        };
        // CPU 사용률은 두 번 읽은 차이로 계산하므로 한 번 미리 읽어 둔다.
        probe.sample();
        probe
    }

    /// (CPU %, 실제 메모리 MB). 읽을 수 없으면 `None`.
    pub fn sample(&mut self) -> Option<(f32, f32)> {
        let pid = self.pid?;
        let system = self.system.as_mut()?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let p = system.process(pid)?;
        Some((p.cpu_usage(), p.memory() as f32 / (1024.0 * 1024.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: u64) -> FrameMeta {
        FrameMeta {
            id,
            captured_at: Instant::now(),
            convert: Duration::from_micros(500),
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn same_frame_rendered_twice_counts_once() {
        let stats = VideoStats::new();
        stats.set_render_hook(true);
        stats.reset();
        stats.on_produced(&meta(1));
        stats.on_shown(meta(1));
        stats.on_rendered();
        stats.on_rendered();
        let s = stats.summary(30);
        assert_eq!(s.presented, 1);
        assert_eq!(s.produced, 1);
    }

    #[test]
    fn drawing_time_is_from_start_to_end() {
        let stats = VideoStats::new();
        stats.set_render_hook(true);
        stats.on_rendered();
        assert_eq!(
            stats.summary(30).draw_ms.max,
            0.0,
            "시작을 모르면 세지 않는다"
        );
        for ms in [20, 5] {
            stats.on_render_started();
            std::thread::sleep(Duration::from_millis(ms));
            stats.on_rendered();
            std::thread::sleep(Duration::from_millis(30));
            stats.on_rendered();
        }
        let d = stats.summary(30).draw_ms;
        assert!(d.max >= 20.0 && d.avg >= 12.0 && d.avg < d.max, "{d:?}");
        stats.reset();
        assert_eq!(stats.summary(30).draw_ms.max, 0.0);
    }

    #[test]
    fn percentiles_of_simple_list() {
        let p = Percentiles::of(&[1.0, 2.0, 3.0, 4.0, 100.0]);
        assert_eq!(p.p50, 3.0);
        assert_eq!(p.max, 100.0);
        assert!((p.avg - 22.0).abs() < 1e-3);
    }

    #[test]
    fn without_a_render_hook_shown_means_presented() {
        let stats = VideoStats::new();
        assert!(!stats.has_render_hook());
        stats.on_shown(meta(1));
        assert_eq!(stats.summary(30).presented, 1);
        assert!(!stats.summary(30).measured_at_render);

        let stats = VideoStats::new();
        stats.set_render_hook(true);
        stats.on_rendered();
        stats.on_shown(meta(1));
        assert_eq!(stats.summary(30).presented, 0, "아직 그려지지 않음");
        stats.on_rendered();
        assert_eq!(stats.summary(30).presented, 1);
        assert!(stats.summary(30).measured_at_render);
    }

    #[test]
    fn summary_reports_what_was_collected() {
        let stats = VideoStats::new();
        let captured_at = Instant::now() - Duration::from_millis(500);
        for id in 1..=3 {
            stats.on_produced(&FrameMeta {
                captured_at,
                ..meta(id)
            });
        }
        stats.on_dropped();
        stats.on_dropped();
        stats.on_shown(FrameMeta {
            captured_at,
            ..meta(3)
        });
        stats.add_process_sample(40.0, 100.0);
        stats.add_process_sample(60.0, 300.0);
        std::thread::sleep(Duration::from_millis(20));
        let s = stats.summary(60);
        assert_eq!((s.produced, s.presented, s.dropped), (3, 1, 2));
        assert_eq!((s.width, s.height, s.target_fps), (1920, 1080, 60));
        assert!(s.seconds >= 0.02);
        assert!((s.produced_fps * s.seconds - 3.0).abs() < 0.01);
        assert!((s.presented_fps * s.seconds - 1.0).abs() < 0.01);
        assert!((s.convert_ms.avg - 0.5).abs() < 0.001);
        assert!(s.latency_ms.avg >= 500.0 && s.latency_ms.avg < 60_000.0);
        assert_eq!((s.cpu_percent.avg, s.cpu_percent.max), (50.0, 60.0));
        assert_eq!((s.rss_mb.avg, s.rss_mb.max), (200.0, 300.0));
    }

    #[test]
    fn gaps_and_delays_are_in_milliseconds() {
        let stats = VideoStats::new();
        let start = Instant::now();
        // 100fps를 바라볼 때는 15ms보다 길면 끊김이다
        for (id, at) in [(0, 0), (1, 10), (2, 24), (3, 40), (4, 80)] {
            let captured_at = start + Duration::from_millis(at);
            let mut s = stats.lock();
            s.shown = Some(FrameMeta {
                captured_at,
                ..meta(id)
            });
            VideoStats::present(&mut s, captured_at + Duration::from_millis(7));
        }
        let s = stats.summary(100);
        assert_eq!((s.presented, s.stutters), (5, 2));
        assert!((s.interval_ms.avg - 20.0).abs() < 0.01);
        assert!((s.interval_ms.max - 40.0).abs() < 0.01);
        assert!((s.latency_ms.max - 7.0).abs() < 0.01);
        // 목표가 0으로 와도 나누다 멈추지 않는다
        assert_eq!(stats.summary(0).stutters, 0);
    }

    #[test]
    fn reset_forgets_the_warm_up_but_not_the_frame_on_screen() {
        let stats = VideoStats::new();
        stats.set_render_hook(true);
        stats.on_produced(&meta(1));
        stats.on_dropped();
        stats.on_shown(meta(1));
        stats.on_rendered();
        stats.reset();
        let s = stats.summary(30);
        assert_eq!((s.produced, s.presented, s.dropped), (0, 0, 0));
        assert!(stats.has_render_hook());
        stats.on_rendered();
        assert_eq!(stats.summary(30).presented, 1);
        std::thread::sleep(Duration::from_millis(20));
        assert!(stats.summary(30).seconds >= 0.02, "비운 때부터 잰다");
    }

    fn summary(presented: u64, fps: f32, stutters: u64, p95: f32) -> Summary {
        Summary {
            seconds: 10.0,
            width: 1920,
            height: 1080,
            target_fps: 30,
            produced_fps: 30.04,
            presented_fps: fps,
            produced: presented + 7,
            presented,
            dropped: 7,
            stutters,
            interval_ms: Percentiles {
                p95,
                max: 91.0,
                ..Percentiles::default()
            },
            latency_ms: Percentiles {
                avg: 12.0,
                p95: 13.0,
                ..Percentiles::default()
            },
            convert_ms: Percentiles {
                avg: 1.25,
                ..Percentiles::default()
            },
            draw_ms: Percentiles {
                avg: 2.5,
                ..Percentiles::default()
            },
            cpu_percent: Percentiles {
                avg: 42.0,
                ..Percentiles::default()
            },
            rss_mb: Percentiles {
                max: 87.0,
                ..Percentiles::default()
            },
            measured_at_render: true,
        }
    }

    #[test]
    fn smooth_needs_all_three_conditions() {
        assert!(summary(300, 28.5, 2, 50.0).smooth());
        assert!(!summary(300, 28.4, 0, 33.0).smooth(), "95%보다 적게 표시");
        assert!(!summary(300, 30.0, 3, 33.0).smooth(), "끊김이 1%");
        assert!(!summary(300, 30.0, 0, 50.1).smooth(), "간격이 1.5배보다 김");
        assert!(!summary(0, 30.0, 1, 33.0).smooth());
    }

    #[test]
    fn overlay_shows_the_numbers() {
        assert_eq!(
            summary(300, 29.96, 4, 40.0).overlay("GPU", "시험 영상"),
            "시험 영상 · GPU\n\
             1920x1080 목표 30fps\n\
             표시 30.0fps  (만듦 30.0, 버림 7)\n\
             간격 p95 40.0ms  최대 91.0ms  끊김 4\n\
             지연 평균 12.0ms  p95 13.0ms\n\
             변환 1.25ms  그리기 2.50ms  CPU 42%  메모리 87MB"
        );
    }

    #[test]
    fn percentiles_pick_the_right_place() {
        let values: Vec<f32> = (0..=100).rev().map(|v| v as f32).collect();
        let p = Percentiles::of(&values);
        assert_eq!((p.p50, p.p95, p.p99, p.max), (50.0, 95.0, 99.0, 100.0));
        let none = Percentiles::of(&[]);
        assert_eq!((none.avg, none.max), (0.0, 0.0));
    }

    #[test]
    fn reads_memory_of_this_process_in_megabytes() {
        let (cpu, rss) = ProcessProbe::new().sample().unwrap();
        assert!(cpu >= 0.0);
        assert!((5.0..10_000.0).contains(&rss), "{rss}MB");
    }
}
