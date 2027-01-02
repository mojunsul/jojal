//! 창을 띄우지 않고 화면 속성과 단추를 시험하는 도구 (시험에서만 쓴다).
//!
//! Slint는 프로세스마다 이벤트 루프가 하나다. 그래서 화면 시험은 모두 전용 스레드 하나에서
//! 차례로 돌고, 다른 스레드가 `upgrade_in_event_loop`로 보낸 일은 [`pump`]를 부를 때 실행한다.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use jojal_core::lobby::{start_lobby, LobbyEvent, LobbyHandle, LobbyOptions, LobbyState};
use jojal_core::profile::{Profile, Social};
use jojal_core::{Handle, Identity, PublicKey};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
use slint::{ComponentHandle, ModelRc, VecModel};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{AppWindow, ChatLine};

/// 느린 CI 기기에서도 넉넉한 시간. 조건이 맞으면 바로 넘어가므로 시험이 느려지지는 않는다.
/// 코드를 일부러 깨 볼 때처럼 실패를 빨리 보고 싶으면 `JOJAL_TEST_PATIENCE`에 초를 넣는다.
fn patience() -> Duration {
    let secs = std::env::var("JOJAL_TEST_PATIENCE").ok();
    Duration::from_secs(secs.and_then(|s| s.parse().ok()).unwrap_or(60))
}

type Job = Box<dyn FnOnce() + Send>;

static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());

/// 마지막으로 복사한 글.
static CLIPBOARD: Mutex<String> = Mutex::new(String::new());

pub fn clipboard() -> String {
    CLIPBOARD.lock().unwrap().clone()
}

/// 시험이 앞으로 돌린 시간 (밀리초).
static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// 이만큼 기다린 것처럼 시계를 돌린다. 그동안 할 일(타이머, 움직임)도 한다.
pub fn skip(time: Duration) {
    let step = Duration::from_millis(50);
    let mut left = time;
    while !left.is_zero() {
        let now = left.min(step);
        SKIPPED.fetch_add(now.as_millis() as u64, Ordering::Relaxed);
        left -= now;
        pump();
    }
}

/// 진짜 시계가 멈춘 때. 0이면 가고 있다.
static HELD: AtomicU64 = AtomicU64::new(0);

/// 이것이 있는 동안에는 [`skip`]한 만큼만 시간이 간다.
pub struct StillClock(());

/// 진짜 시계를 멈춘다. 검사 컴퓨터가 잠깐 멈춰도 움직임이 튀지 않게 할 때 쓴다.
pub fn stop_clock() -> StillClock {
    HELD.store(real_ms().max(1), Ordering::Relaxed);
    StillClock(())
}

impl Drop for StillClock {
    fn drop(&mut self) {
        HELD.store(0, Ordering::Relaxed);
    }
}

fn real_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

struct Headless;

impl Platform for Headless {
    fn duration_since_start(&self) -> Duration {
        let held = HELD.load(Ordering::Relaxed);
        let real = if held == 0 { real_ms() } else { held };
        Duration::from_millis(real + SKIPPED.load(Ordering::Relaxed))
    }

    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        WINDOWS.with_borrow_mut(|all| {
            all.retain(|w| w.strong_count() > 0);
            all.push(Rc::downgrade(&window));
        });
        Ok(window)
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy))
    }

    fn set_clipboard_text(&self, text: &str, _: slint::platform::Clipboard) {
        *CLIPBOARD.lock().unwrap() = text.to_owned();
    }
}

thread_local! {
    static WINDOWS: RefCell<Vec<Weak<MinimalSoftwareWindow>>> = const { RefCell::new(vec![]) };
}

/// 바뀐 것이 있어 다시 그려야 하는지. 그렇다면 그린다.
pub fn needs_drawing(w: &impl ComponentHandle) -> bool {
    draw(w).is_some()
}

/// 이 자리에 실제로 그려진 색 (무엇에 가려졌는지까지 본다).
pub fn color_at(w: &impl ComponentHandle, x: f32, y: f32) -> (u8, u8, u8) {
    w.window().request_redraw();
    let pixels = draw(w).expect("다시 그리지 않음");
    let p = pixels[y as usize * w.window().size().width as usize + x as usize];
    (p.red, p.green, p.blue)
}

fn draw(w: &impl ComponentHandle) -> Option<Vec<PremultipliedRgbaColor>> {
    let window = WINDOWS.with_borrow(|all| {
        let mut open = all.iter().filter_map(Weak::upgrade);
        open.find(|a| std::ptr::eq(a.window(), w.window())).unwrap()
    });
    let size = window.window().size();
    let empty = PremultipliedRgbaColor::default();
    let mut pixels = vec![empty; (size.width * size.height) as usize];
    let drawn = window.draw_if_needed(|r| {
        r.render(&mut pixels, size.width as usize);
    });
    drawn.then_some(pixels)
}

struct Proxy;

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, job: Job) -> Result<(), slint::EventLoopError> {
        QUEUE.lock().unwrap().push_back(job);
        Ok(())
    }
}

/// 화면 스레드에서 시험을 돌린다. 시험이 실패하면 부른 쪽도 실패한다.
pub fn on_ui(test: impl FnOnce() + Send + 'static) {
    type Outcome = Result<(), Box<dyn Any + Send>>;
    type Task = (Job, mpsc::Sender<Outcome>);
    static UI: OnceLock<Mutex<mpsc::Sender<Task>>> = OnceLock::new();
    let ui = UI.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Task>();
        std::thread::spawn(move || {
            slint::platform::set_platform(Box::new(Headless)).expect("시험용 화면");
            for (test, done) in rx {
                QUEUE.lock().unwrap().clear();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
                let _ = done.send(result);
            }
        });
        Mutex::new(tx)
    });
    let (tx, rx) = mpsc::channel();
    ui.lock().unwrap().send((Box::new(test), tx)).unwrap();
    if let Err(panic) = rx.recv().unwrap() {
        // 까닭은 화면 스레드에서 출력돼 시험 결과에 안 보이므로 여기서 다시 알린다.
        let why = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied());
        panic!("{}", why.unwrap_or("알 수 없는 까닭"));
    }
}

/// 이벤트 루프에 밀린 일을 모두 한다.
pub fn pump() {
    loop {
        // 타이머를 돌리고, 속성이 바뀌면 할 일(changed)을 한다.
        slint::platform::update_timers_and_animations();
        let Some(job) = QUEUE.lock().unwrap().pop_front() else {
            return;
        };
        job();
    }
}

/// 조건이 맞을 때까지 이벤트 루프를 돌린다.
pub fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
    let until = Instant::now() + patience();
    loop {
        pump();
        if ok() {
            return;
        }
        assert!(Instant::now() < until, "기다려도 안 됨: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 앱이 켜질 때와 같은 빈 창.
pub fn window() -> AppWindow {
    let w = AppWindow::new().unwrap();
    crate::birds::wire(&w);
    // 시험용 창은 처음 크기를 스스로 정하지 않는다.
    w.window().set_size(slint::LogicalSize::new(974.0, 656.0));
    w.set_chat(ModelRc::new(VecModel::<ChatLine>::default()));
    w
}

/// 이 이름의 단추나 칸들 (안에 든 글자는 뺀다).
pub fn find_all(w: &impl ComponentHandle, label: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(w, label)
        .filter(|e| e.accessible_role() != Some(AccessibleRole::Text))
        .collect()
}

/// 이 이름의 단추나 칸. 하나만 있어야 한다.
pub fn find(w: &impl ComponentHandle, label: &str) -> ElementHandle {
    let mut found = find_all(w, label);
    assert_eq!(found.len(), 1, "'{label}'이(가) {}개", found.len());
    found.remove(0)
}

/// 화면에 이 글이 보이는지.
pub fn shows(w: &impl ComponentHandle, text: &str) -> bool {
    ElementHandle::find_by_accessible_label(w, text).any(|e| e.computed_opacity() > 0.0)
}

/// 불린 값을 차례로 적어 두는 곳과, 적는 함수.
pub fn log<T: 'static>() -> (Rc<RefCell<Vec<T>>>, impl Fn(T)) {
    let seen = Rc::new(RefCell::new(vec![]));
    let into = seen.clone();
    (seen, move |v| into.borrow_mut().push(v))
}

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// 시험마다 다른 빈 폴더. 버리면 지운다.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("jojal-app-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn key() -> PublicKey {
    Identity::generate().unwrap().public_key()
}

/// 닉네임을 정했고 아무도 없는 로비 상태.
pub fn state(me: &PublicKey) -> LobbyState {
    LobbyState {
        me: Handle::of(me, "나").unwrap(),
        nickname_chosen: true,
        color: None,
        friends: vec![],
        requests: vec![],
        introductions: vec![],
        sent: vec![],
        blocked: vec![],
        connected: true,
    }
}

/// 서버에 닿지 않는 로비: 아무도 듣지 않는 주소를 쓴다.
pub fn quiet_lobby(
    rt: &tokio::runtime::Runtime,
    identity: &std::sync::Arc<Identity>,
    profile: &Profile,
) -> (LobbyHandle, UnboundedReceiver<LobbyEvent>) {
    profile
        .save_social(&Social {
            nickname: "나".into(),
            ..Social::default()
        })
        .unwrap();
    let _in_runtime = rt.enter();
    start_lobby(
        identity.clone(),
        profile.clone(),
        LobbyOptions {
            default_nickname: String::new(),
            server: "ws://127.0.0.1:1".into(),
        },
    )
    .unwrap()
}

/// 로비가 이 모양의 상태를 알릴 때까지 기다린다.
pub fn wait_state(
    events: &mut UnboundedReceiver<LobbyEvent>,
    what: &str,
    ok: impl Fn(&LobbyState) -> bool,
) {
    wait_until(what, || {
        while let Ok(ev) = events.try_recv() {
            if matches!(ev, LobbyEvent::State(s) if ok(&s)) {
                return true;
            }
        }
        false
    });
}
