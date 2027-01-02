//! 새 버전이 있다고 알리고, 누르면 바꾼다 (이슈 #227).
//!
//! 켠 뒤 잠시 있다가 한 번, 그 뒤로 3시간마다 확인한다. 통화 중에는 알리지도 받지도 않고,
//! 전화가 울리거나 쓰던 글이 있으면 앱을 닫지 않고 기다린다.
//! 확인하고 받고 서명을 보는 일은 `jojal-update`가 하고, 여기서는 화면과 순서를 맡는다.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jojal_update::{Offer, Os, Problem, Source};
use slint::{ComponentHandle, Model, Timer, TimerMode};

use crate::desktop::{self, Home};
use crate::{talk, toast, AppWindow, UpdateState};

#[cfg(test)]
mod tests;

/// 켤 때 할 일이 끝난 다음에 확인한다.
const FIRST: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_secs(3 * 60 * 60);
/// "바꾸고 있어요"를 그릴 시간
const DRAW: Duration = Duration::from_millis(200);

/// 확인하고, 받고, 바꾸는 일. 화면 시험에서는 가짜를 쓴다.
/// `check`와 `prepare`는 오래 걸려서 다른 스레드에서 부른다.
pub trait Updater: Send + Sync + 'static {
    /// 지금보다 새로운 버전이 있는지
    fn check(&self) -> Result<Option<Offer>, Problem>;
    /// 받아서 바꾸기 직전까지 해 둔다. 쓰던 앱은 아직 그대로다.
    fn prepare(&self, progress: &mut dyn FnMut(f32), stop: &AtomicBool) -> Result<(), Problem>;
    /// 바꾼다. 앱이 닫히면 새 버전이 열린다.
    fn finish(&self) -> Result<(), Problem>;
    /// 시험용으로 연 다른 창이 있는지
    fn others_open(&self) -> bool;
}

struct Flow {
    updater: Arc<dyn Updater>,
    /// 지금 받는 일을 그만두게 하는 스위치. 새로 받을 때마다 새로 만든다.
    stop: Arc<AtomicBool>,
    /// 찾은 버전 ("1월 2일 버전")
    found: Option<String>,
    timers: [Timer; 2],
}

thread_local! {
    static FLOW: RefCell<Option<Flow>> = const { RefCell::new(None) };
}

fn flow<T>(f: impl FnOnce(&mut Flow) -> T) -> Option<T> {
    FLOW.with_borrow_mut(|flow| flow.as_mut().map(f))
}

/// 창과 잇는다. `updater`가 없으면(직접 빌드한 앱) 업데이트에 대해 아무 말도 하지 않는다.
/// `last`는 지난번에 누른 업데이트가 잘됐는지다.
pub fn wire(w: &AppWindow, updater: Option<Arc<dyn Updater>>, last: Option<bool>) {
    w.set_update_works(updater.is_some());
    let timers = [Timer::default(), Timer::default()];
    FLOW.set(updater.map(|updater| Flow {
        updater,
        stop: Arc::default(),
        found: None,
        timers,
    }));
    let weak = w.as_weak();
    let on = move |f: fn(&AppWindow)| {
        let weak = weak.clone();
        move || {
            if let Some(w) = weak.upgrade() {
                f(&w);
            }
        }
    };
    w.on_check_update(on(|w| check(w, true)));
    w.on_start_update(on(start));
    w.on_stop_update(on(stop));
    w.on_call_phase_changed(on(|w| {
        if w.get_call_phase() != "idle" {
            stop(w);
        }
    }));
    let (first, again) = (on(|w| check(w, false)), on(|w| check(w, false)));
    flow(|f| {
        f.timers[0].start(TimerMode::SingleShot, FIRST, first);
        f.timers[1].start(TimerMode::Repeated, AGAIN, again);
    });
    match last {
        // 켜자마자 말하면 창이 뜨기 전에 사라진다.
        Some(true) => Timer::single_shot(
            Duration::from_secs(1),
            on(|w| w.set_status_text("새 버전으로 바꿨어요".into())),
        ),
        Some(false) => fail(w, &Problem::Install("지난번에 바꾸지 못함".into())),
        None => {}
    }
}

/// `loud`면 직접 누른 것이라, 안 됐을 때도 까닭을 말한다.
fn check(w: &AppWindow, loud: bool) {
    if !can_check(w) {
        return;
    }
    if loud {
        show(w, UpdateState::Checking, "");
    }
    let Some(updater) = flow(|f| f.updater.clone()) else {
        return;
    };
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let got = updater.check();
        let _ = weak.upgrade_in_event_loop(move |w| checked(&w, loud, got));
    });
}

/// 받거나 바꾸는 중이면 확인하지 않고, 늦게 온 답도 버린다.
fn can_check(w: &AppWindow) -> bool {
    !matches!(
        w.get_update_state(),
        UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready
    )
}

fn checked(w: &AppWindow, loud: bool, got: Result<Option<Offer>, Problem>) {
    if !can_check(w) {
        return;
    }
    match got {
        Ok(Some(offer)) => {
            log::info!("새 버전이 있음: {}", offer.label);
            let day = day(&offer.label);
            show(w, UpdateState::Available, &day);
            flow(|f| f.found = Some(day));
        }
        Ok(None) => {
            log::info!("최신 버전임");
            flow(|f| f.found = None);
            show(w, UpdateState::Latest, "");
        }
        Err(e) => {
            log::info!("새 버전을 확인하지 못함: {e}");
            if loud {
                show(w, UpdateState::Unknown, explain(&e));
            }
        }
    }
}

fn start(w: &AppWindow) {
    if w.get_call_phase() != "idle" {
        return;
    }
    match w.get_update_state() {
        UpdateState::Ready => return install(w),
        UpdateState::Available | UpdateState::Failed => {}
        _ => return,
    }
    if flow(|f| f.updater.others_open()).unwrap_or_default() {
        let why = "혼자 시험하기로 연 창을 먼저 닫아 주세요";
        return show(w, UpdateState::Available, why);
    }
    let Some((updater, stop)) = flow(|f| {
        f.stop = Arc::default();
        (f.updater.clone(), f.stop.clone())
    }) else {
        return;
    };
    w.set_update_progress(0.0);
    show(w, UpdateState::Downloading, &found());
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let (bar, switch) = (weak.clone(), stop.clone());
        let mut shown = 0;
        let mut progress = move |part: f32| {
            // 1%마다 한 번만 다시 그린다.
            let percent = (part * 100.0) as u32;
            if percent > shown {
                shown = percent;
                let switch = switch.clone();
                let _ = bar.upgrade_in_event_loop(move |w| {
                    if !switch.load(Ordering::Relaxed) {
                        w.set_update_progress(part);
                    }
                });
            }
        };
        let got = updater.prepare(&mut progress, &stop);
        let _ = weak.upgrade_in_event_loop(move |w| {
            // 그만둔 다음에 온 답은 버린다.
            if !stop.load(Ordering::Relaxed) {
                prepared(&w, got);
            }
        });
    });
}

fn prepared(w: &AppWindow, got: Result<(), Problem>) {
    match got {
        Ok(()) => install(w),
        Err(e) => fail(w, &e),
    }
}

fn stop(w: &AppWindow) {
    if w.get_update_state() == UpdateState::Downloading {
        flow(|f| f.stop.store(true, Ordering::Relaxed));
        show(w, UpdateState::Available, &found());
    }
}

/// 바꾸고 앱을 닫는다. 닫으면 안 되는 때면 받아 둔 채 기다린다.
fn install(w: &AppWindow) {
    if !can_close(w) {
        return wait(w);
    }
    show(w, UpdateState::Installing, &found());
    let weak = w.as_weak();
    Timer::single_shot(DRAW, move || {
        let Some(w) = weak.upgrade() else { return };
        // 그사이에 전화가 왔을 수 있다.
        if !can_close(&w) {
            return wait(&w);
        }
        match flow(|f| f.updater.finish()) {
            Some(Ok(())) => {
                log::info!("새 버전으로 다시 열려고 앱을 닫음");
                toast::close();
                let _ = w.hide();
            }
            Some(Err(e)) => fail(&w, &e),
            None => {}
        }
    });
}

fn wait(w: &AppWindow) {
    show(w, UpdateState::Ready, "앱을 다시 열면 바뀌어요");
}

fn can_close(w: &AppWindow) -> bool {
    w.get_call_phase() == "idle"
        && !w.get_notices().iter().any(|n| n.kind == "call")
        && !talk::is_writing(w)
}

fn fail(w: &AppWindow, e: &Problem) {
    log::warn!("업데이트하지 못함: {e}");
    show(w, UpdateState::Failed, explain(e));
}

fn show(w: &AppWindow, state: UpdateState, detail: &str) {
    w.set_update_detail(detail.into());
    w.set_update_state(state);
}

fn found() -> String {
    flow(|f| f.found.clone()).flatten().unwrap_or_default()
}

fn explain(e: &Problem) -> &'static str {
    match e {
        Problem::Network(_) => "인터넷 연결을 확인해 주세요",
        Problem::Different(_) => "새 버전을 올리는 중일 수 있어요. 잠시 뒤 다시 해 주세요",
        Problem::NotOurs(_) => "Jojal이 올린 파일인지 확인할 수 없어서 멈췄어요",
        Problem::Disk(_) => "컴퓨터에 남은 자리가 있는지 확인해 주세요",
        Problem::Place(_) => "Jojal을 응용 프로그램 폴더로 옮긴 다음 다시 해 주세요",
        Problem::Blocked(_) => "시스템 설정의 앱 관리에서 Jojal을 켠 다음 다시 해 주세요",
        Problem::Install(_) | Problem::Stopped => "쓰던 버전은 그대로예요",
    }
}

/// "2027-01-02 523de0b" → "1월 2일 버전"
fn day(label: &str) -> String {
    let date = label.split(' ').next().unwrap_or_default();
    let mut parts = date.split('-').skip(1).map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(month)), Some(Ok(day))) => format!("{month}월 {day}일 버전"),
        _ => label.to_owned(),
    }
}

// ── 진짜로 바꾸는 일 ──

/// 이 앱의 커밋 시각. CI가 묶을 때 `JOJAL_BUILT`로 넣어 준다. 직접 빌드한 앱에는 없다.
fn built() -> Option<u64> {
    // black_box: CI가 실행 파일에 적힌 이 숫자만 바꿔 다음 버전을 만들 수 있게, 글자 그대로 남긴다.
    std::hint::black_box(option_env!("JOJAL_BUILT"))?
        .parse()
        .ok()
}

/// 받은 파일을 잠깐 두는 곳. 앱을 켤 때마다 비운다.
fn folder(base: &Path) -> PathBuf {
    base.join("update")
}

/// 어느 버전으로 바꾸려 했는지 적어 두는 파일. 다시 켰을 때 잘됐는지 본다.
fn note(base: &Path) -> PathBuf {
    base.join("update-to")
}

struct Real {
    base: PathBuf,
    #[cfg(not(target_os = "macos"))]
    logs: PathBuf,
    os: Os,
    mine: u64,
    /// 시험할 때만: 릴리스 대신 볼 이 컴퓨터의 주소
    from: Option<String>,
    /// 바꿀 준비가 된 것과 그 버전
    ready: Mutex<Option<(PathBuf, u64)>>,
}

impl Real {
    /// TLS 설정이 메모리를 차지하지 않게 쓸 때만 만든다.
    fn source(&self) -> Source {
        match &self.from {
            Some(from) => Source::local(from),
            None => Source::release(),
        }
    }
}

impl Updater for Real {
    fn check(&self) -> Result<Option<Offer>, Problem> {
        self.source().check(self.os, self.mine)
    }

    fn prepare(&self, progress: &mut dyn FnMut(f32), stop: &AtomicBool) -> Result<(), Problem> {
        #[cfg(target_os = "macos")]
        let app = jojal_update::mac::place(&std::env::current_exe().map_err(disk)?)?;
        let source = self.source();
        // 알린 뒤에 더 새로운 버전이 올라왔을 수 있어서 안내를 다시 읽는다.
        let offer = source
            .check(self.os, self.mine)?
            .ok_or_else(|| Problem::Different("새 버전이 없어짐".into()))?;
        log::info!("{} 받기 시작 ({}바이트)", offer.label, offer.size);
        let size = offer.size.max(1) as f32;
        let file = source.download(
            &offer,
            &folder(&self.base),
            &mut |n| progress(n as f32 / size),
            stop,
        )?;
        log::info!("받은 파일이 안내와 같음");
        #[cfg(target_os = "macos")]
        let file = jojal_update::mac::stage(&file, &app)?;
        *self.ready.lock().unwrap() = Some((file, offer.built));
        Ok(())
    }

    fn finish(&self) -> Result<(), Problem> {
        let ready = self.ready.lock().unwrap();
        let (file, built) = ready
            .as_ref()
            .ok_or_else(|| Problem::Install("받아 둔 것이 없음".into()))?;
        fs::write(note(&self.base), built.to_string()).map_err(disk)?;
        let done = self.replace(file);
        if done.is_err() {
            let _ = fs::remove_file(note(&self.base));
        }
        done
    }

    fn others_open(&self) -> bool {
        desktop::test_people_open(&self.base)
    }
}

impl Real {
    #[cfg(target_os = "macos")]
    fn replace(&self, staged: &Path) -> Result<(), Problem> {
        use jojal_update::mac;
        let app = mac::place(&std::env::current_exe().map_err(disk)?)?;
        mac::swap(staged, &app)?;
        // 이미 바뀌었다. 다시 열지 못하더라도 앱을 닫고, 직접 열면 새 버전이다.
        if let Err(e) = mac::reopen_when_closed(&app, &desktop::home_args()) {
            log::warn!("새 버전을 열 채비를 하지 못함: {e}");
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn replace(&self, setup: &Path) -> Result<(), Problem> {
        jojal_update::windows::run(setup, &self.logs.join("update.log"))
    }
}

fn disk(e: std::io::Error) -> Problem {
    Problem::Disk(e.to_string())
}

/// 앱을 켤 때 한 번 부른다. `from`은 CI가 이 컴퓨터의 서버로 시험할 때만 쓰고,
/// 그때는 누르지 않아도 바로 업데이트한다. 서명은 그때도 똑같이 확인한다.
pub fn prepare(w: &AppWindow, home: &Home, from: Option<String>) {
    let first_window = home.person == 1 && !home.in_use;
    let (Some(os), Some(mine), true) = (Os::here(), built(), first_window) else {
        return wire(w, None, None);
    };
    let last = how_it_went(&home.base, mine);
    clean(folder(&home.base));
    let automatic = from.is_some();
    let real = Real {
        base: home.base.clone(),
        #[cfg(not(target_os = "macos"))]
        logs: home.log_dir(),
        os,
        mine,
        from,
        ready: Mutex::default(),
    };
    wire(w, Some(Arc::new(real)), last);
    if automatic {
        let weak = w.as_weak();
        flow(|f| {
            f.timers[1].start(TimerMode::Repeated, Duration::from_millis(500), move || {
                if let Some(w) = weak.upgrade() {
                    if w.get_update_state() == UpdateState::Available {
                        start(&w);
                    }
                }
            })
        });
    }
}

/// 지난번에 바꾸려 한 적이 있으면 잘됐는지. 한 번만 알려 준다.
fn how_it_went(base: &Path, mine: u64) -> Option<bool> {
    let wanted = fs::read_to_string(note(base)).ok()?;
    let _ = fs::remove_file(note(base));
    let well = mine >= wanted.trim().parse().ok()?;
    log::info!("지난번 업데이트: {}", if well { "됨" } else { "안 됨" });
    Some(well)
}

/// 받아 둔 파일을 지운다. Windows에서는 설치 프로그램이 끝날 때까지 지워지지 않아 몇 번 더 해 본다.
fn clean(folder: PathBuf) {
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        if let Some(app) = std::env::current_exe()
            .ok()
            .and_then(|exe| jojal_update::mac::place(&exe).ok())
        {
            jojal_update::mac::clean(&app);
        }
        for _ in 0..30 {
            if !folder.exists() || fs::remove_dir_all(&folder).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        log::warn!("받아 둔 업데이트 파일을 지우지 못함");
    });
}
