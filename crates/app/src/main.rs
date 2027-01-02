//! `jojal-app`: Jojal 데스크톱 앱 (2단계 프로토타입).
//!
//! - 통화 화면: 닉네임#태그로 친구 추가, 전화 걸고 받기, 통화 중 초대, 음소거, 채팅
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
//! jojal-app --bench --frames cpu             영상 색을 CPU에서 바꿔 재기 (비교용)
//! jojal-app --test-person                    시험용 사람으로 하나 더 열기
//! ```

// Windows에서 더블클릭했을 때 검은 터미널 창이 함께 뜨지 않게 한다.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod birds;
mod call;
mod camera;
mod desktop;
mod frame;
mod friends;
mod full_view;
mod gpu_video;
#[cfg(test)]
mod look;
mod notify;
mod sample;
mod settings;
mod share;
mod stats;
mod talk;
#[cfg(test)]
mod testing;
mod theme;
mod toast;
mod update;
mod video;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Parser;
use jojal_core::call::{list_audio_devices, AudioDevices, AudioMode};
use jojal_core::lobby::SERVER;
use jojal_core::profile::Profile;
use slint::{ComponentHandle, Model, ModelRc, RenderingState, SharedString, VecModel};

use crate::call::UiCommand;
use crate::desktop::Home;
use crate::settings::AppSettings;
#[cfg(test)]
use crate::settings::ThemeChoice;
use crate::stats::{ProcessProbe, VideoStats};
use crate::video::{FrameSlot, Source, VideoConfig, VideoRunner};

slint::include_modules!();

/// Jojal 데스크톱 앱
#[derive(Parser, Debug)]
#[command(version = desktop::build().version, about)]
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

    /// 영상의 색을 바꾸는 곳: auto(그래픽 카드가 있으면 GPU, 기본), gpu(CPU로 흉내 내는 OpenGL도 씀, 시험용),
    /// cpu(예전 방식, 비교와 문제 확인용)
    #[arg(long, value_enum, default_value_t = Frames::Auto)]
    frames: Frames,

    /// 1080p 영상 표시 성능을 재고 결과를 출력한 뒤 끝낸다
    #[arg(long)]
    bench: bool,

    /// 영상 시험에 쓸 영상
    #[arg(long, value_enum, default_value_t = Source::Synthetic)]
    source: Source,

    /// 디자인을 볼 때 쓰는 견본 화면을 띄운다. 서버에 접속하지 않고 아무것도 저장하지 않는다
    #[arg(long, value_enum, conflicts_with_all = ["bench", "test_person"])]
    sample: Option<sample::Sample>,

    /// 견본을 어두운 화면으로 띄운다
    #[arg(long, requires = "sample")]
    dark: bool,

    /// 견본 화면을 BMP 그림으로 저장하고 끝낸다
    #[arg(long, requires = "sample")]
    snapshot: Option<PathBuf>,

    /// 재는 시간 (초, 예열 2초 제외)
    #[arg(long, default_value_t = 15)]
    seconds: u64,

    /// 영상 크기 (예: 1920x1080, 1280x720)
    #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
    size: (u32, u32),

    /// 목표 fps
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=240))]
    fps: u32,

    /// 영상을 어디에 그리며 잴지. 고르지 않으면 정보 창의 "재기"와 같은 자리다
    #[arg(long, value_enum, requires = "bench")]
    view: Option<View>,

    /// CI가 업데이트를 시험할 때 릴리스 대신 볼 이 컴퓨터의 주소
    #[arg(long, hide = true, value_parser = jojal_update::loopback)]
    update_from: Option<String>,

    /// 측정 결과를 JSON 파일로도 저장한다
    #[arg(long)]
    report: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum View {
    /// 친구 화면을 창에서 볼 때
    Window,
    /// 친구 화면을 전체 화면으로 볼 때
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Frames {
    Auto,
    Gpu,
    Cpu,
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
    if let Some(sample) = args.sample {
        desktop::log_to_terminal();
        let shown = select_renderer(args.renderer)
            .and_then(|_| sample::run(sample, args.dark, args.snapshot.as_deref(), args.seconds));
        std::process::exit(match shown {
            Ok(code) => code,
            Err(e) => {
                eprintln!("오류: {e:#}");
                1
            }
        });
    }
    let result = open_home(&args).and_then(|home| {
        if args.bench {
            desktop::log_to_terminal();
            return run(args, &home);
        }
        desktop::log_to_file(&home);
        log::info!(
            "Jojal {} 시작 ({} {}), 폴더 {}",
            desktop::build().full(),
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
    prepare(&window);
    window.set_chat(ModelRc::new(VecModel::<ChatLine>::default()));

    if home.person > 1 {
        AppSettings::seed_test_person(&home.base, profile.dir());
        name_test_person(home, &profile)?;
    }
    let saved = AppSettings::load(profile.dir());
    window.set_tone_mode(saved.tone_mode);
    theme::wire(&window, saved.theme, profile.dir());

    // 영상 표시 성능 기록
    let stats = Arc::new(VideoStats::new());
    let gpu_ok = {
        let stats_for_hook = stats.clone();
        let stats = stats.clone();
        let weak = window.as_weak();
        let frames = args.frames;
        let hooked = window
            .window()
            .set_rendering_notifier(move |state, api| {
                if let RenderingState::BeforeRendering = state {
                    stats.on_render_started();
                }
                if frames != Frames::Cpu {
                    gpu_video::on_render(&weak, &state, api, frames == Frames::Gpu);
                }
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
            let _ = weak.upgrade_in_event_loop(move |w| show_devices(&w, devices, &saved));
        });
    }

    // 통화 조종과 로비 (친구, 전화). 성능을 잴 때는 네트워크를 쓰지 않는다.
    let controller = if args.bench {
        None
    } else {
        let faces = camera::Faces::new(window.as_weak());
        let (commands, lobby, task) = call::spawn_controller(
            rt.handle(),
            window.as_weak(),
            identity.clone(),
            profile.clone(),
            SERVER,
            faces.clone(),
        )?;
        wire_call(&window, &commands, &profile);
        share::wire(&window, &commands, rt.handle());
        camera::wire(&window, &commands, faces, profile.dir());
        friends::wire(&window, &lobby, &commands);
        talk::wire(&window, lobby.clone());
        notify::prepare(&window);
        Some((commands, task))
    };
    wire_desktop(&window, home);

    // 영상 시험
    let place = match args.view {
        Some(_) => gpu_video::Place::Friend,
        None => gpu_video::Place::Test,
    };
    let slot = FrameSlot::new(window.as_weak(), place, stats.clone());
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
                            w.set_status_text(format!("속도를 재지 못했어요: {err}").into());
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

    update::prepare(&window, home, args.update_from.clone());

    if args.bench {
        return run_bench(&window, &args, renderer_label, stats, runner);
    }

    // 창이 실제로 뜬 뒤에 한 줄 남긴다 (CI가 이 줄로 앱이 열렸는지 본다).
    slint::Timer::single_shot(Duration::ZERO, move || {
        log::info!("창을 띄움, 화면 그리기: {renderer_label}")
    });
    window.run().context("화면 실행 실패")?;
    runner.borrow_mut().take();
    if let Some((commands, task)) = controller {
        // 통화를 끊고 친구들에게 꺼진다고 알릴 시간을 준다.
        let _ = commands.send(UiCommand::Quit);
        let _ = rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), task).await });
    }
    rt.shutdown_timeout(Duration::from_secs(2));
    Ok(0)
}

thread_local! {
    /// 장치 목록 (UI 스레드 전용). 콤보 박스 번호를 장치 번호로 바꿀 때 쓴다.
    static DEVICES: RefCell<AudioDevices> = RefCell::default();
}

/// 창을 만들면 바로 잇는 것들: 새 그림, 창 단추, 창 폭.
fn prepare(window: &AppWindow) {
    window
        .global::<Chrome>()
        .set_native_buttons(cfg!(target_os = "macos"));
    birds::wire(window);
    frame::wire(window);
    full_view::wire(window);
}

/// 그리기 방식을 고른다. GPU가 안 되면 CPU 그리기로 바꾼다.
fn select_renderer(wanted: Renderer) -> Result<Renderer> {
    let try_select = |r: Renderer| {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name(r.slint_name().into())
            .with_winit_window_attributes_hook(|attributes| {
                toast::without_focus(window_frame(attributes))
            })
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

/// Mac: 운영체제의 창 막대를 투명하게 해서 친구 목록이 창 맨 위까지 올라오게 한다.
#[cfg(target_os = "macos")]
fn window_frame(
    attributes: slint::winit_030::winit::window::WindowAttributes,
) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
    attributes
        .with_titlebar_transparent(true)
        .with_title_hidden(true)
        .with_fullsize_content_view(true)
}

/// Windows: 창 막대는 앱이 그리고, 그림자와 둥근 모서리는 운영체제의 것을 쓴다.
#[cfg(target_os = "windows")]
fn window_frame(
    attributes: slint::winit_030::winit::window::WindowAttributes,
) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::platform::windows::{
        CornerPreference, WindowAttributesExtWindows,
    };
    attributes
        .with_undecorated_shadow(true)
        .with_corner_preference(CornerPreference::Round)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn window_frame(
    attributes: slint::winit_030::winit::window::WindowAttributes,
) -> slint::winit_030::winit::window::WindowAttributes {
    attributes
}

/// 장치 목록을 보여 주고, 지난번에 고른 장치를 다시 고른다. 없어졌으면 기본 장치.
fn show_devices(w: &AppWindow, devices: AudioDevices, saved: &AppSettings) {
    let with_default = |first: &str, names: &[String]| {
        let mut v: Vec<SharedString> = vec![first.into()];
        v.extend(names.iter().map(|n| SharedString::from(n.as_str())));
        ModelRc::new(VecModel::from(v))
    };
    let pick = |names: &[String], wanted: &str| {
        names
            .iter()
            .position(|n| n == wanted)
            .map(|i| i as i32 + 1)
            .unwrap_or(0)
    };
    w.set_microphones(with_default("기본 마이크", &devices.microphones));
    w.set_speakers(with_default("기본 스피커", &devices.speakers));
    w.set_mic_index(pick(&devices.microphones, &saved.microphone));
    w.set_speaker_index(pick(&devices.speakers, &saved.speaker));
    DEVICES.with(|d| *d.borrow_mut() = devices);
}

/// 고른 장치로 소리 설정을 만들고, 다음에 켤 때를 위해 저장한다.
fn read_audio(w: &AppWindow, dir: &std::path::Path) -> AudioMode {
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
        microphone: mic_name,
        speaker: spk_name,
        tone_mode: tone,
        ..AppSettings::load(dir)
    }
    .save(dir);
    if let Some(model) = w.get_chat().as_any().downcast_ref::<VecModel<ChatLine>>() {
        if w.get_call_phase() == "idle" {
            model.set_vec(Vec::new());
        }
    }
    if tone {
        AudioMode::Tone {
            hz: 440,
            speaker: device(spk_i),
        }
    } else {
        AudioMode::Device {
            mic: device(mic_i),
            speaker: device(spk_i),
        }
    }
}

/// 처음 여는 시험용 사람에게 닉네임을 붙인다.
fn name_test_person(home: &Home, profile: &Profile) -> Result<()> {
    let mut social = profile.load_social();
    if social.nickname.is_empty() {
        social.nickname = format!("시험용 {}", home.person);
        profile.save_social(&social)?;
    }
    Ok(())
}

/// 정보 창의 로그 폴더, 시험용으로 하나 더 열기 단추.
fn wire_desktop(window: &AppWindow, home: &Home) {
    window.set_version(desktop::build().shown().into());
    if home.person > 1 {
        window.set_person_label(format!("시험용 {}", home.person).into());
    }
    if home.in_use {
        let msg = "Jojal이 이미 켜져 있어요. 다른 사람으로 시험하려면 설정 > 정보 > 혼자 시험하기";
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
    window.on_call_friend(move |name| {
        let Some(w) = weak.upgrade() else { return };
        let _ = tx.send(UiCommand::CallFriend {
            name: name.to_string(),
            audio: read_audio(&w, &dir),
            muted: w.get_muted(),
        });
    });

    let weak = window.as_weak();
    let tx = commands.clone();
    let dir = profile.dir().to_path_buf();
    window.on_answer_call(move |call, accept| {
        let Some(w) = weak.upgrade() else { return };
        let _ = tx.send(UiCommand::AnswerCall {
            call: call.to_string(),
            accept,
            audio: read_audio(&w, &dir),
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
    window.on_set_share_volume(move |percent| {
        let _ = tx.send(UiCommand::SetShareVolume(percent));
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
    window.invoke_set_video(true);
    // 잴 때마다, 화면을 바꾼 뒤에도 같은 크기로 잰다.
    window
        .window()
        .set_size(slint::LogicalSize::new(1280.0, 780.0));
    window.show().context("창을 띄우지 못했어요")?;
    let visit = args
        .view
        .map(|v| full_view::Visit::start(window, v == View::Full));
    let warmup = match args.view {
        // 조작 버튼이 사라진 뒤부터 잰다.
        Some(_) => Duration::from_secs(7),
        None => WARMUP,
    };

    /// 잰 숫자, GPU에서 색을 바꿨는지, 색 차이
    type Measured = (stats::Summary, bool, Option<u8>);
    let result: Rc<RefCell<Option<Measured>>> = Rc::default();
    // 창이 느리게 뜨면 기다린 시간이 한꺼번에 지나간다. 재는 시간은 준비가 끝난 때부터 센다.
    {
        let (stats, result, runner) = (stats.clone(), result.clone(), runner.clone());
        let weak = window.as_weak();
        let (fps, measure) = (args.fps, Duration::from_secs(args.seconds));
        slint::Timer::single_shot(warmup, move || {
            stats.reset();
            slint::Timer::single_shot(measure, move || {
                let summary = stats.summary(fps);
                // 다 잰 뒤에 영상을 멈추고, GPU가 바꾼 색이 CPU와 같은지 이 기기에서 본다.
                runner.borrow_mut().take();
                let gpu_frames = gpu_video::is_on();
                let color_diff = weak.upgrade().filter(|_| gpu_frames).and_then(|w| {
                    gpu_video::drawing_difference(&w)
                        .inspect_err(|e| eprintln!("그림을 견주지 못했어요: {e}"))
                        .ok()
                });
                *result.borrow_mut() = Some((summary, gpu_frames, color_diff));
                let _ = slint::quit_event_loop();
            });
        });
    }
    slint::run_event_loop_until_quit().context("화면 실행 실패")?;
    runner.borrow_mut().take();
    let size = window.window().size();
    let visited = visit
        .map(|v| v.finish(window))
        .transpose()
        .context("화면 실행 실패")?;
    let _ = window.hide();

    let Some((summary, gpu_frames, color_diff)) = result.borrow_mut().take() else {
        bail!("측정이 끝나기 전에 창이 닫혔어요");
    };
    let report = BenchReport {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        renderer,
        frames: if gpu_frames { "gpu" } else { "cpu" },
        color_diff,
        source: args.source.label(),
        window_px: (size.width, size.height),
        cpu_cores: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        smooth: summary.smooth(),
        full_view: visited,
        summary,
    };
    print_report(&report);
    if let Some(path) = &args.report {
        let json = serde_json::to_string_pretty(&report)?;
        std::fs::write(path, json)
            .with_context(|| format!("결과를 저장하지 못했어요: {}", path.display()))?;
        println!("결과를 {}에 저장했어요", path.display());
    }
    Ok(0)
}

#[derive(serde::Serialize)]
struct BenchReport {
    os: &'static str,
    arch: &'static str,
    renderer: &'static str,
    /// 영상 색을 바꾼 곳 (gpu, cpu)
    frames: &'static str,
    /// GPU가 그린 것이 CPU로 만든 것과 가장 크게 다른 값 (0~255). GPU에서 바꿨을 때만 있다
    color_diff: Option<u8>,
    source: &'static str,
    window_px: (u32, u32),
    cpu_cores: usize,
    smooth: bool,
    /// 전체 화면에 들어갔다 나온 기록 (`--view`를 골랐을 때만 있다)
    full_view: Option<full_view::Visited>,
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
    match r.color_diff {
        Some(diff) => println!("색과 크기   GPU (CPU로 만든 것과 가장 큰 차이 255 중 {diff})"),
        None => println!("색 바꾸기   {}", r.frames.to_uppercase()),
    }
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
    if s.measured_at_render {
        println!(
            "화면 그리기  평균 {:.2}ms, p95 {:.2}ms (텍스처 올리기 포함)",
            s.draw_ms.avg, s.draw_ms.p95
        );
    }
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

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::testing::{on_ui, shows, window, TempDir};

    #[test]
    fn sizes_are_even_and_in_range() {
        assert_eq!(parse_size("1920x1080"), Ok((1920, 1080)));
        assert_eq!(parse_size(" 64 X 64 "), Ok((64, 64)));
        assert_eq!(parse_size("7680x4320"), Ok((7680, 4320)));
        for bad in [
            "1920",
            "ax2",
            "2xb",
            "62x64",
            "64x62",
            "7682x4320",
            "7680x4322",
            "1921x1080",
            "1920x1081",
        ] {
            assert!(parse_size(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn command_line() {
        use clap::CommandFactory;
        Args::command().debug_assert();
        let a = Args::parse_from(["jojal-app"]);
        assert_eq!((a.renderer, a.source), (Renderer::Gpu, Source::Synthetic));
        assert_eq!(a.frames, Frames::Auto);
        assert_eq!((a.size, a.fps, a.seconds), ((1920, 1080), 30, 15));
        let fails = |args: &[&str]| Args::try_parse_from([&["jojal-app"], args].concat()).is_err();
        assert!(fails(&["--bench", "--test-person"]));
        assert!(fails(&["--fps", "0"]) && fails(&["--fps", "241"]));
        assert!(!fails(&["--renderer", "software", "--source", "loopback"]));
        assert!(fails(&["--dark"]) && fails(&["--snapshot", "a.bmp"]));
        assert!(!fails(&[
            "--sample",
            "home",
            "--dark",
            "--snapshot",
            "a.bmp"
        ]));
    }

    #[test]
    fn renderers() {
        assert_eq!(Renderer::Gpu.slint_name(), "femtovg");
        assert_eq!(Renderer::Software.slint_name(), "software");
        assert!(Renderer::Gpu.is_gpu() && !Renderer::Software.is_gpu());
        assert!(Renderer::Gpu.label().starts_with("GPU"));
        assert!(Renderer::Software.label().starts_with("CPU"));
    }

    #[test]
    fn home_is_a_full_path_and_a_test_person_gets_a_name() {
        let dir = TempDir::new();
        let path = dir.0.to_str().unwrap();
        let home = open_home(&Args::parse_from(["jojal-app", "--home", path])).unwrap();
        assert_eq!((home.dir(), home.person), (dir.0.clone(), 1));
        assert!(std::path::absolute("x").unwrap().is_absolute());

        let me = Profile::at(&dir.0);
        let mut social = me.load_social();
        social.nickname = "동동".into();
        me.save_social(&social).unwrap();

        let test = open_home(&Args::parse_from([
            "jojal-app",
            "--home",
            path,
            "--test-person",
        ]));
        let test = test.unwrap();
        assert_eq!(test.person, 2);
        let profile = Profile::at(test.dir());
        name_test_person(&test, &profile).unwrap();
        let mut named = profile.load_social();
        assert_eq!(named.nickname, "시험용 2");

        // 스스로 바꾼 닉네임은 다음에 열어도 그대로다
        named.nickname = "바꿈".into();
        profile.save_social(&named).unwrap();
        name_test_person(&test, &profile).unwrap();
        assert_eq!(profile.load_social().nickname, "바꿈");
    }

    fn devices() -> AudioDevices {
        AudioDevices {
            microphones: vec!["마이크 가".into(), "마이크 나".into()],
            speakers: vec!["스피커 가".into(), "스피커 나".into()],
        }
    }

    #[test]
    fn last_devices_are_chosen_again() {
        on_ui(|| {
            let w = window();
            let mut saved = AppSettings {
                microphone: "마이크 나".into(),
                speaker: "빠진 스피커".into(),
                ..AppSettings::default()
            };
            show_devices(&w, devices(), &saved);
            let names: Vec<_> = w.get_microphones().iter().collect();
            assert_eq!(names, ["기본 마이크", "마이크 가", "마이크 나"]);
            assert_eq!(w.get_speakers().row_count(), 3);
            assert_eq!((w.get_mic_index(), w.get_speaker_index()), (2, 0));
            saved.microphone.clear();
            saved.speaker = "스피커 가".into();
            show_devices(&w, devices(), &saved);
            assert_eq!((w.get_mic_index(), w.get_speaker_index()), (0, 1));
        });
    }

    #[test]
    fn audio_choice_is_used_and_remembered() {
        on_ui(|| {
            let (w, dir) = (window(), TempDir::new());
            show_devices(&w, devices(), &AppSettings::default());
            let device = |mic, speaker| AudioMode::Device { mic, speaker };
            assert_eq!(read_audio(&w, &dir.0), device(None, None));
            assert_eq!(AppSettings::load(&dir.0).microphone, "");
            // 통화를 시작하며 소리 장치를 저장해도 고른 테마와 얼굴 숫자는 그대로다
            AppSettings {
                theme: ThemeChoice::Dark,
                camera_stats: Some(false),
                ..AppSettings::default()
            }
            .save(&dir.0);

            w.set_mic_index(2);
            w.set_speaker_index(1);
            assert_eq!(read_audio(&w, &dir.0), device(Some(1), Some(0)));
            let mut want = AppSettings {
                microphone: "마이크 나".into(),
                speaker: "스피커 가".into(),
                tone_mode: false,
                theme: ThemeChoice::Dark,
                camera: String::new(),
                camera_stats: Some(false),
            };
            assert_eq!(AppSettings::load(&dir.0), want);

            w.set_tone_mode(true);
            let tone = AudioMode::Tone {
                hz: 440,
                speaker: Some(0),
            };
            assert_eq!(read_audio(&w, &dir.0), tone);
            want.tone_mode = true;
            assert_eq!(AppSettings::load(&dir.0), want);
        });
    }

    #[test]
    fn a_new_call_starts_with_an_empty_chat() {
        on_ui(|| {
            let (w, dir) = (window(), TempDir::new());
            let chat = w.get_chat();
            let model = chat.as_any().downcast_ref::<VecModel<ChatLine>>().unwrap();
            model.push(ChatLine::default());
            w.set_call_phase("in-call".into());
            read_audio(&w, &dir.0);
            assert_eq!(model.row_count(), 1, "통화 중 친구를 더 부를 때는 남음");
            w.set_call_phase("idle".into());
            read_audio(&w, &dir.0);
            assert_eq!(model.row_count(), 0);
        });
    }

    #[test]
    fn call_buttons_send_commands() {
        on_ui(|| {
            let (w, dir) = (window(), TempDir::new());
            let (tx, mut commands) = unbounded_channel();
            wire_call(&w, &tx, &Profile::at(&dir.0));
            let tone = AudioMode::Tone {
                hz: 440,
                speaker: None,
            };
            w.set_tone_mode(true);
            w.set_muted(true);

            w.invoke_call_friend("나래".into());
            assert!(matches!(commands.try_recv(),
                Ok(UiCommand::CallFriend { name, audio, muted: true })
                if name == "나래" && audio == tone));
            w.set_muted(false);
            w.invoke_answer_call("c1".into(), true);
            assert!(matches!(commands.try_recv(),
                Ok(UiCommand::AnswerCall { call, accept: true, audio, muted: false })
                if call == "c1" && audio == tone));

            w.invoke_hang_up();
            assert!(matches!(commands.try_recv(), Ok(UiCommand::HangUp)));
            w.invoke_set_muted(true);
            assert!(matches!(commands.try_recv(), Ok(UiCommand::SetMuted(true))));
            w.invoke_set_share_volume(35);
            assert!(matches!(
                commands.try_recv(),
                Ok(UiCommand::SetShareVolume(35))
            ));
            w.invoke_send_chat("  ".into());
            assert!(commands.try_recv().is_err(), "빈 채팅은 보내지 않음");
            w.invoke_send_chat(" 안녕 ".into());
            assert!(matches!(commands.try_recv(), Ok(UiCommand::SendChat(t)) if t == "안녕"));
        });
    }

    #[test]
    fn window_says_who_it_is() {
        on_ui(|| {
            let dir = TempDir::new();
            let w = window();
            let before = w.get_status_text();
            let me = Home::open(dir.0.clone(), false).unwrap();
            wire_desktop(&w, &me);
            assert_eq!(w.get_version(), desktop::build().shown().as_str());
            w.set_version("0.1.7".into());
            w.set_show_about(true);
            assert!(shows(&w, "버전 0.1.7"), "정보에 번호만 나온다");
            w.set_show_about(false);
            assert_eq!(
                (w.get_person_label(), w.get_status_text()),
                ("".into(), before)
            );

            // 같은 폴더로 한 번 더 켬
            wire_desktop(&w, &Home::open(dir.0.clone(), false).unwrap());
            assert!(w.get_status_text().contains("이미 켜져 있어요"));

            let w = window();
            wire_desktop(&w, &Home::open(dir.0.clone(), true).unwrap());
            assert_eq!(w.get_person_label(), "시험용 2");
            show_status(&w.as_weak(), "한마디".into());
            assert_eq!(w.get_status_text(), "한마디");
        });
    }
}
