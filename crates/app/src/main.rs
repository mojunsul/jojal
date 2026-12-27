//! `jojal-app`: Jojal 데스크톱 앱 (2단계 프로토타입).
//!
//! - 통화 화면: 친구 추가, 서버·방 입력, 통화 시작/끊기, 음소거, 채팅
//! - 화면 공유: 창이나 화면을 골라 공유하고, 상대가 공유한 화면을 본다 (M3)
//! - 1080p 영상 표시 시험: 시험 영상(또는 압축 후 되돌려 받은 영상)을 화면에 띄우고
//!   표시 fps, 끊김, 지연, CPU, 메모리를 잰다. 3단계 화면 공유 전에 Slint가 영상을
//!   끊김 없이 그릴 수 있는지 확인하는 것이 목적이다.
//!
//! ```text
//! jojal-app                                  통화 화면
//! jojal-app --bench                          1080p 30fps 표시를 15초 재고 결과를 출력한 뒤 종료
//! jojal-app --bench --source loopback        압축 → 복호화까지 거친 영상으로 재기
//! jojal-app --renderer software              GPU 대신 CPU로 그리기
//! jojal-app --test-person                    시험용 사람으로 하나 더 열기
//! ```

// Windows에서 더블클릭했을 때 검은 터미널 창이 함께 뜨지 않게 한다.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod call;
mod desktop;
mod settings;
mod share;
mod stats;
mod video;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Parser;
use jojal_core::call::{list_audio_devices, AudioMode};
use jojal_core::profile::{Friends, Profile};
use jojal_core::PublicKey;
use slint::{ComponentHandle, Model, ModelRc, RenderingState, SharedString, VecModel};

use crate::call::UiCommand;
use crate::desktop::Home;
use crate::settings::AppSettings;
use crate::stats::{ProcessProbe, VideoStats};
use crate::video::{FrameSlot, Source, VideoConfig, VideoRunner};

slint::include_modules!();

/// Jojal 데스크톱 앱
#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// 신원 키와 친구 목록을 둘 폴더 (CLI `jojal`과 같은 폴더를 쓴다)
    #[arg(long, env = "JOJAL_HOME")]
    home: Option<PathBuf>,

    /// 같은 컴퓨터에서 통화를 시험할 다른 사람으로 연다 (폴더 안의 test-2, test-3, …를 쓴다)
    #[arg(long, conflicts_with = "bench")]
    test_person: bool,

    /// 화면을 그리는 방식: gpu(OpenGL, 기본) 또는 software(CPU)
    #[arg(long, value_enum, default_value_t = Renderer::Gpu)]
    renderer: Renderer,

    /// 1080p 영상 표시 성능을 재고 결과를 출력한 뒤 끝낸다
    #[arg(long)]
    bench: bool,

    /// 영상 시험에 쓸 영상
    #[arg(long, value_enum, default_value_t = Source::Synthetic)]
    source: Source,

    /// 재는 시간 (초, 예열 2초 제외)
    #[arg(long, default_value_t = 15)]
    seconds: u64,

    /// 영상 크기 (예: 1920x1080, 1280x720)
    #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
    size: (u32, u32),

    /// 목표 fps
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=240))]
    fps: u32,

    /// 측정 결과를 JSON 파일로도 저장한다
    #[arg(long)]
    report: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Renderer {
    Gpu,
    Software,
}

impl Renderer {
    fn slint_name(self) -> &'static str {
        match self {
            Renderer::Gpu => "femtovg",
            Renderer::Software => "software",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Renderer::Gpu => "GPU (OpenGL)",
            Renderer::Software => "CPU (software)",
        }
    }

    /// GPU로 그리는 방식인지. GPU 방식은 "다 그렸다" 알림을 주므로, 알림이 안 되면
    /// GPU를 못 열어 Slint가 CPU 그리기로 바꾼 것으로 본다.
    fn is_gpu(self) -> bool {
        !matches!(self, Renderer::Software)
    }
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s
        .split_once(['x', 'X'])
        .ok_or("가로x세로 형식이어야 해요 (예: 1920x1080)")?;
    let w: u32 = w.trim().parse().map_err(|_| "가로가 숫자가 아니에요")?;
    let h: u32 = h.trim().parse().map_err(|_| "세로가 숫자가 아니에요")?;
    if !(64..=7680).contains(&w)
        || !(64..=4320).contains(&h)
        || !w.is_multiple_of(2)
        || !h.is_multiple_of(2)
    {
        return Err("64~7680 x 64~4320 사이의 짝수여야 해요".into());
    }
    Ok((w, h))
}

/// 예열 시간: 창이 뜨고 첫 프레임들이 자리잡을 때까지는 재지 않는다.
const WARMUP: Duration = Duration::from_secs(2);

fn main() {
    desktop::attach_terminal();
    let args = Args::parse();
    let result = open_home(&args).and_then(|home| {
        if args.bench {
            desktop::log_to_terminal();
            return run(args, &home);
        }
        desktop::log_to_file(&home);
        log::info!(
            "Jojal {} 시작 ({} {}), 폴더 {}",
            desktop::build_label(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            home.dir().display()
        );
        let result = run(args, &home);
        match &result {
            Ok(_) => log::info!("Jojal을 닫음"),
            Err(e) => {
                log::error!("{e:#}");
                desktop::show_startup_error(&home);
            }
        }
        result
    });
    match result {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("오류: {e:#}");
            std::process::exit(1);
        }
    }
}

fn open_home(args: &Args) -> Result<Home> {
    let base = match &args.home {
        Some(dir) => dir.clone(),
        None => Profile::default_location()?.dir().to_path_buf(),
    };
    // 시험용 앱을 띄울 때 이 경로를 넘기므로, 지금 폴더가 달라져도 맞게 전체 경로로 바꾼다.
    let base = std::path::absolute(base).context("폴더 경로가 올바르지 않아요")?;
    Home::open(base, args.test_person)
}

fn run(args: Args, home: &Home) -> Result<i32> {
    let renderer = select_renderer(args.renderer)?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("jojal-core")
        .build()
        .context("tokio 런타임 시작 실패")?;

    let profile = Profile::at(home.dir());
    let (identity, _) = profile.load_or_create_identity()?;
    let identity = Arc::new(identity);

    let window = AppWindow::new().context("창을 만들지 못했어요")?;
    window.set_my_key(identity.public_key().to_string().into());
    window.set_chat(ModelRc::new(VecModel::<ChatLine>::default()));
    show_friends(&window, &profile.load_friends().unwrap_or_default());

    if home.person > 1 {
        AppSettings::seed_test_person(&home.base, profile.dir());
    }
    let saved = AppSettings::load(profile.dir());
    window.set_server_url(saved.server_url.clone().into());
    window.set_room(saved.room.clone().into());
    window.set_tone_mode(saved.tone_mode);

    // 영상 표시 성능 기록
    let stats = Arc::new(VideoStats::new());
    let gpu_ok = {
        let stats_for_hook = stats.clone();
        let stats = stats.clone();
        let hooked = window
            .window()
            .set_rendering_notifier(move |state, _| {
                if let RenderingState::AfterRendering = state {
                    stats.on_rendered();
                }
            })
            .is_ok();
        stats_for_hook.set_render_hook(hooked);
        // CPU로 그리기는 "다 그렸다" 알림이 없어서 UI에 넣은 시각으로 잰다.
        if !hooked {
            log::info!("이 그리기 방식은 그리기 끝 알림을 주지 않아 UI 반영 시각으로 잼");
        }
        hooked
    };
    // GPU를 골랐는데 알림이 안 되면 실제로는 CPU로 그리고 있다.
    let renderer_label: &'static str = if renderer.is_gpu() && !gpu_ok {
        eprintln!(
            "{}를 열지 못해 CPU 그리기로 그리고 있어요",
            renderer.label()
        );
        "CPU (software, OpenGL을 열지 못함)"
    } else {
        renderer.label()
    };
    window.set_renderer_name(renderer_label.into());

    // 오디오 장치 목록은 백그라운드에서 읽는다 (장치를 여는 데 시간이 걸릴 수 있음).
    if !args.bench {
        let weak = window.as_weak();
        let saved = saved.clone();
        rt.spawn_blocking(move || {
            let devices = list_audio_devices().unwrap_or_default();
            let _ = weak.upgrade_in_event_loop(move |w| {
                let with_default = |names: &[String]| {
                    let mut v: Vec<SharedString> = vec!["기본 장치".into()];
                    v.extend(names.iter().map(|n| SharedString::from(n.as_str())));
                    v
                };
                let pick = |names: &[String], wanted: &str| {
                    names
                        .iter()
                        .position(|n| n == wanted)
                        .map(|i| i as i32 + 1)
                        .unwrap_or(0)
                };
                w.set_microphones(ModelRc::new(VecModel::from(with_default(
                    &devices.microphones,
                ))));
                w.set_speakers(ModelRc::new(VecModel::from(with_default(
                    &devices.speakers,
                ))));
                w.set_mic_index(pick(&devices.microphones, &saved.microphone));
                w.set_speaker_index(pick(&devices.speakers, &saved.speaker));
                DEVICES.with(|d| *d.borrow_mut() = devices);
            });
        });
    }

    // 통화 조종
    let commands = call::spawn_controller(
        rt.handle(),
        window.as_weak(),
        identity.clone(),
        profile.clone(),
    );
    wire_call(&window, &commands, &profile);
    share::wire(&window, &commands, rt.handle());
    wire_friends(&window, &profile, identity.public_key());
    wire_desktop(&window, home);

    // 영상 시험
    let slot = FrameSlot::new(window.as_weak(), stats.clone());
    let runner: Rc<RefCell<Option<VideoRunner>>> = Rc::new(RefCell::new(None));
    let (width, height) = args.size;
    let fps = args.fps;
    let video_source = Rc::new(RefCell::new(args.source));
    {
        let weak = window.as_weak();
        let runner = runner.clone();
        let slot = slot.clone();
        let stats = stats.clone();
        let handle = rt.handle().clone();
        let video_source = video_source.clone();
        window.on_set_video(move |on| {
            let Some(w) = weak.upgrade() else { return };
            runner.borrow_mut().take();
            if on {
                let source = Source::from_index(w.get_video_source_index());
                *video_source.borrow_mut() = source;
                stats.reset();
                let weak = w.as_weak();
                *runner.borrow_mut() = Some(video::start(
                    VideoConfig {
                        source,
                        width,
                        height,
                        fps,
                    },
                    slot.clone(),
                    &handle,
                    move |err| {
                        let _ = weak.upgrade_in_event_loop(move |w| {
                            w.set_video_on(false);
                            w.set_status_text(format!("영상 시험 실패: {err}").into());
                        });
                    },
                ));
            }
            w.set_video_on(on);
        });
    }

    // 1초마다 CPU·메모리를 기록하고 겹쳐 보이는 숫자를 고친다. 5초마다 로그에도 남긴다.
    let probe = Rc::new(RefCell::new(ProcessProbe::new()));
    let ticker = slint::Timer::default();
    {
        let weak = window.as_weak();
        let stats = stats.clone();
        let probe = probe.clone();
        let video_source = video_source.clone();
        let mut seconds = 0u32;
        ticker.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(1),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let video_on = w.get_video_on();
                if !video_on && w.get_call_phase() != "in-call" {
                    return;
                }
                seconds = seconds.wrapping_add(1);
                let write_log = seconds.is_multiple_of(5);
                if let Some((cpu, rss)) = probe.borrow_mut().sample() {
                    if video_on {
                        stats.add_process_sample(cpu, rss);
                    }
                    if write_log {
                        log::info!(
                            "[이 프로그램] CPU {cpu:.0}% (100% = 코어 하나), 메모리 {rss:.0}MB"
                        );
                    }
                }
                if !video_on {
                    return;
                }
                let text = stats
                    .summary(fps)
                    .overlay(renderer_label, video_source.borrow().label());
                if write_log {
                    log::info!("영상 표시 시험: {}", text.replace('\n', " | "));
                }
                w.set_video_stats(text.into());
            },
        );
    }

    if args.bench {
        return run_bench(&window, &args, renderer_label, stats, runner);
    }

    // 창이 실제로 뜬 뒤에 한 줄 남긴다 (CI가 이 줄로 앱이 열렸는지 본다).
    slint::Timer::single_shot(Duration::ZERO, move || {
        log::info!("창을 띄움, 화면 그리기: {renderer_label}")
    });
    window.run().context("화면 실행 실패")?;
    runner.borrow_mut().take();
    drop(commands);
    rt.shutdown_timeout(Duration::from_secs(2));
    Ok(0)
}

thread_local! {
    /// 장치 목록 (UI 스레드 전용). 콤보 박스 번호를 장치 번호로 바꿀 때 쓴다.
    static DEVICES: RefCell<jojal_core::call::AudioDevices> = RefCell::default();
}

/// 그리기 방식을 고른다. GPU가 안 되면 CPU 그리기로 바꾼다.
fn select_renderer(wanted: Renderer) -> Result<Renderer> {
    let try_select = |r: Renderer| {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name(r.slint_name().into())
            .select()
    };
    match try_select(wanted) {
        Ok(()) => Ok(wanted),
        Err(e) if wanted.is_gpu() => {
            eprintln!("{}를 쓸 수 없어 CPU 그리기로 바꿔요: {e}", wanted.label());
            try_select(Renderer::Software)
                .map(|_| Renderer::Software)
                .map_err(|e| anyhow::anyhow!("화면을 열 수 없어요: {e}"))
        }
        Err(e) => bail!("화면을 열 수 없어요: {e}"),
    }
}

fn show_friends(window: &AppWindow, friends: &Friends) {
    let items: Vec<FriendItem> = friends
        .friends
        .iter()
        .map(|f| FriendItem {
            name: f.name.as_str().into(),
            short_key: format!("{}…", f.key.short()).into(),
        })
        .collect();
    window.set_friends(ModelRc::new(VecModel::from(items)));
}

fn wire_friends(window: &AppWindow, profile: &Profile, me: PublicKey) {
    let weak = window.as_weak();
    let p = profile.clone();
    window.on_add_friend(move |name, key| {
        let Some(w) = weak.upgrade() else { return };
        let result = (|| -> Result<Friends> {
            let key: PublicKey = key.trim().parse().map_err(|_| {
                anyhow::anyhow!("공개키 형식이 틀렸어요. 친구가 보낸 43자를 그대로 넣어 주세요")
            })?;
            if key == me {
                bail!("내 공개키는 친구로 추가할 수 없어요");
            }
            let mut friends = p.load_friends()?;
            friends.add(&name, key)?;
            p.save_friends(&friends)?;
            Ok(friends)
        })();
        match result {
            Ok(friends) => {
                w.set_friend_error("".into());
                show_friends(&w, &friends);
            }
            Err(e) => w.set_friend_error(format!("{e:#}").into()),
        }
    });

    let weak = window.as_weak();
    let p = profile.clone();
    window.on_remove_friend(move |name| {
        let Some(w) = weak.upgrade() else { return };
        if let Ok(mut friends) = p.load_friends() {
            if friends.remove(&name) && p.save_friends(&friends).is_ok() {
                show_friends(&w, &friends);
            }
        }
    });

    window.on_copy_key(|| log::debug!("공개키를 복사함"));
}

/// 정보 창의 로그 폴더, 시험용으로 하나 더 열기 단추.
fn wire_desktop(window: &AppWindow, home: &Home) {
    window.set_build_label(desktop::build_label().into());
    if home.person > 1 {
        window.set_person_label(format!("시험용 {}", home.person).into());
    }
    if home.in_use {
        let msg =
            "Jojal이 이미 켜져 있어요. 다른 사람으로 시험하려면 정보 > 시험용으로 하나 더 열기";
        log::warn!("같은 폴더를 쓰는 앱이 이미 켜져 있음");
        window.set_status_text(msg.into());
    }

    let weak = window.as_weak();
    let dir = home.log_dir();
    window.on_open_logs(move || {
        if let Err(e) = desktop::open_path(&dir) {
            show_status(
                &weak,
                format!("로그 폴더를 열지 못했어요: {e} ({})", dir.display()),
            );
        }
    });

    let weak = window.as_weak();
    let base = home.base.clone();
    window.on_open_test_person(move || {
        if let Err(e) = desktop::open_test_person(&base) {
            show_status(&weak, format!("시험용 앱을 열지 못했어요: {e}"));
        }
    });
}

fn show_status(window: &slint::Weak<AppWindow>, text: String) {
    log::warn!("{text}");
    if let Some(w) = window.upgrade() {
        w.set_status_text(text.into());
    }
}

fn wire_call(
    window: &AppWindow,
    commands: &tokio::sync::mpsc::UnboundedSender<UiCommand>,
    profile: &Profile,
) {
    let weak = window.as_weak();
    let tx = commands.clone();
    let dir = profile.dir().to_path_buf();
    window.on_start_call(move || {
        let Some(w) = weak.upgrade() else { return };
        let server_url = w.get_server_url().trim().to_owned();
        let room = w.get_room().trim().to_owned();
        if server_url.is_empty() || room.is_empty() {
            w.set_status_text("서버 주소와 방 이름을 넣어 주세요".into());
            return;
        }
        let (mic_i, spk_i, tone) = (w.get_mic_index(), w.get_speaker_index(), w.get_tone_mode());
        let device = |i: i32| u16::try_from(i - 1).ok();
        let (mic_name, spk_name) = DEVICES.with(|d| {
            let d = d.borrow();
            let name = |v: &[String], i: i32| {
                usize::try_from(i - 1)
                    .ok()
                    .and_then(|i| v.get(i).cloned())
                    .unwrap_or_default()
            };
            (name(&d.microphones, mic_i), name(&d.speakers, spk_i))
        });
        AppSettings {
            server_url: server_url.clone(),
            room: room.clone(),
            microphone: mic_name,
            speaker: spk_name,
            tone_mode: tone,
        }
        .save(&dir);
        let audio = if tone {
            AudioMode::Tone {
                hz: 440,
                speaker: device(spk_i),
            }
        } else {
            AudioMode::Device {
                mic: device(mic_i),
                speaker: device(spk_i),
            }
        };
        if let Some(model) = w.get_chat().as_any().downcast_ref::<VecModel<ChatLine>>() {
            model.set_vec(Vec::new());
        }
        let _ = tx.send(UiCommand::Start {
            server_url,
            room,
            audio,
            muted: w.get_muted(),
        });
    });

    let tx = commands.clone();
    window.on_hang_up(move || {
        let _ = tx.send(UiCommand::HangUp);
    });
    let tx = commands.clone();
    window.on_set_muted(move |m| {
        let _ = tx.send(UiCommand::SetMuted(m));
    });
    let tx = commands.clone();
    window.on_send_chat(move |text| {
        let text = text.trim().to_owned();
        if !text.is_empty() {
            let _ = tx.send(UiCommand::SendChat(text));
        }
    });
}

/// 성능 측정 모드: 영상 시험을 켜고, 예열 뒤 정해진 시간 동안 잰 다음 결과를 출력하고 끝낸다.
fn run_bench(
    window: &AppWindow,
    args: &Args,
    renderer: &'static str,
    stats: Arc<VideoStats>,
    runner: Rc<RefCell<Option<VideoRunner>>>,
) -> Result<i32> {
    window.set_video_source_index(match args.source {
        Source::Synthetic => 0,
        Source::Loopback => 1,
    });
    window.show().context("창을 띄우지 못했어요")?;
    window.invoke_set_video(true);

    let result: Rc<RefCell<Option<stats::Summary>>> = Rc::new(RefCell::new(None));
    let warmup_timer = slint::Timer::default();
    {
        let stats = stats.clone();
        warmup_timer.start(slint::TimerMode::SingleShot, WARMUP, move || stats.reset());
    }
    let done_timer = slint::Timer::default();
    {
        let stats = stats.clone();
        let result = result.clone();
        let fps = args.fps;
        done_timer.start(
            slint::TimerMode::SingleShot,
            WARMUP + Duration::from_secs(args.seconds),
            move || {
                *result.borrow_mut() = Some(stats.summary(fps));
                let _ = slint::quit_event_loop();
            },
        );
    }
    slint::run_event_loop_until_quit().context("화면 실행 실패")?;
    runner.borrow_mut().take();
    let _ = window.hide();

    let Some(summary) = result.borrow_mut().take() else {
        bail!("측정이 끝나기 전에 창이 닫혔어요");
    };
    let size = window.window().size();
    let report = BenchReport {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        renderer,
        source: args.source.label(),
        window_px: (size.width, size.height),
        cpu_cores: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        smooth: summary.smooth(),
        summary,
    };
    print_report(&report);
    if let Some(path) = &args.report {
        let json = serde_json::to_string_pretty(&report)?;
        std::fs::write(path, json)
            .with_context(|| format!("결과 저장 실패: {}", path.display()))?;
        println!("결과를 {}에 저장했어요", path.display());
    }
    Ok(0)
}

#[derive(serde::Serialize)]
struct BenchReport {
    os: &'static str,
    arch: &'static str,
    renderer: &'static str,
    source: &'static str,
    window_px: (u32, u32),
    cpu_cores: usize,
    smooth: bool,
    summary: stats::Summary,
}

fn print_report(r: &BenchReport) {
    let s = &r.summary;
    println!();
    println!("== Jojal 영상 표시 측정 ==");
    println!(
        "환경        {} {}, CPU 코어 {}개, 창 {}x{}px",
        r.os, r.arch, r.cpu_cores, r.window_px.0, r.window_px.1
    );
    println!("그리기      {}", r.renderer);
    println!(
        "영상        {} {}x{}, 목표 {}fps, {:.1}초 측정",
        r.source, s.width, s.height, s.target_fps, s.seconds
    );
    println!(
        "표시        {:.1}fps (만든 {:.1}fps, 표시 {}장, 버린 {}장)",
        s.presented_fps, s.produced_fps, s.presented, s.dropped
    );
    println!(
        "프레임 간격  평균 {:.1}ms, p95 {:.1}ms, p99 {:.1}ms, 최대 {:.1}ms, 끊김 {}번",
        s.interval_ms.avg, s.interval_ms.p95, s.interval_ms.p99, s.interval_ms.max, s.stutters
    );
    println!(
        "지연        평균 {:.1}ms, p95 {:.1}ms, 최대 {:.1}ms ({})",
        s.latency_ms.avg,
        s.latency_ms.p95,
        s.latency_ms.max,
        if s.measured_at_render {
            "그리기 끝까지"
        } else {
            "UI 반영까지, 그리기 시간 제외"
        }
    );
    println!(
        "RGBA 변환   평균 {:.2}ms, p95 {:.2}ms",
        s.convert_ms.avg, s.convert_ms.p95
    );
    println!(
        "CPU         평균 {:.0}%, 최대 {:.0}% (100% = 코어 하나)",
        s.cpu_percent.avg, s.cpu_percent.max
    );
    println!(
        "메모리      평균 {:.0}MB, 최대 {:.0}MB",
        s.rss_mb.avg, s.rss_mb.max
    );
    println!(
        "판정        {}",
        if r.smooth {
            "끊김 없음 (목표 fps의 95% 이상, 끊김 1% 미만)"
        } else {
            "끊김 있음"
        }
    );
}
