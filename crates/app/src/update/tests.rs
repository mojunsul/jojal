//! 업데이트 화면 시험 (이슈 #227의 완료 조건 1, 2, 5, 6, 7, 10). 인터넷과 설치는 가짜다.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, VecModel};

use super::*;
use crate::testing::{find, find_all, on_ui, pump, shows, skip, wait_until, window};
use crate::{NoticeItem, UpdateState};

fn offer() -> Offer {
    Offer {
        built: 2,
        label: "2027-01-02 abcdef0".into(),
        size: 100,
        sha256: String::new(),
        file: "",
    }
}

fn offline() -> Problem {
    Problem::Network("시험".into())
}

type Check = fn() -> Result<Option<Offer>, Problem>;

/// 시키는 대로 답하는 가짜. 받는 일은 `go`가 켜질 때까지 반쯤에서 기다린다.
struct Fake {
    check: Mutex<Check>,
    prepared: Mutex<Option<Problem>>,
    finished: Mutex<Option<Problem>>,
    go: AtomicBool,
    others: AtomicBool,
    checks: AtomicU32,
    prepares: AtomicU32,
    finishes: AtomicU32,
    stopped: AtomicBool,
}

impl Fake {
    fn new(check: Check) -> Arc<Self> {
        Arc::new(Self {
            check: Mutex::new(check),
            prepared: Mutex::default(),
            finished: Mutex::default(),
            go: AtomicBool::new(true),
            others: AtomicBool::default(),
            checks: AtomicU32::default(),
            prepares: AtomicU32::default(),
            finishes: AtomicU32::default(),
            stopped: AtomicBool::default(),
        })
    }

    fn count(n: &AtomicU32) -> u32 {
        n.load(Ordering::SeqCst)
    }
}

impl Updater for Fake {
    fn check(&self) -> Result<Option<Offer>, Problem> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        let answer = *self.check.lock().unwrap();
        answer()
    }

    fn prepare(&self, progress: &mut dyn FnMut(f32), stop: &AtomicBool) -> Result<(), Problem> {
        self.prepares.fetch_add(1, Ordering::SeqCst);
        progress(0.5);
        while !self.go.load(Ordering::SeqCst) {
            if stop.load(Ordering::SeqCst) {
                self.stopped.store(true, Ordering::SeqCst);
                return Err(Problem::Stopped);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        match self.prepared.lock().unwrap().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn finish(&self) -> Result<(), Problem> {
        self.finishes.fetch_add(1, Ordering::SeqCst);
        match self.finished.lock().unwrap().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn others_open(&self) -> bool {
        self.others.load(Ordering::SeqCst)
    }
}

/// 앱을 켜고 처음 확인하는 때까지 기다린다.
fn open(fake: &Arc<Fake>) -> AppWindow {
    let w = window();
    w.set_nickname_chosen(true);
    w.set_server_connected(true);
    wire(&w, Some(fake.clone()), None);
    w.show().unwrap();
    let before = Fake::count(&fake.checks);
    skip(Duration::from_secs(10));
    wait_until("켜면 확인함", || Fake::count(&fake.checks) > before);
    w
}

fn press(w: &AppWindow, label: &str) {
    find(w, label).invoke_accessible_default_action();
}

fn becomes(w: &AppWindow, state: UpdateState) {
    wait_until(&format!("{state:?}"), || w.get_update_state() == state);
}

/// 늦게 오는 답까지 다 받는다.
fn settle() {
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(5));
        pump();
    }
}

fn set_ringing(w: &AppWindow, on: bool) {
    let call = NoticeItem {
        kind: "call".into(),
        id: "1".into(),
        name: "지우".into(),
        bird: 1,
        detail: "전화 왔어요".into(),
    };
    let calls = if on { vec![call] } else { vec![] };
    w.set_call_notices(calls.len() as i32);
    w.set_notices(ModelRc::new(VecModel::from(calls)));
}

#[test]
fn a_new_version_is_told_under_the_friends() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(Some(offer())));
        let w = open(&fake);
        becomes(&w, UpdateState::Available);
        assert!(shows(&w, "새 버전이 있어요") && shows(&w, "1월 2일 버전"));
        let button = find(&w, "업데이트");
        let (at, size) = (button.absolute_position(), button.size());
        assert!(at.x + size.width < 292.0, "왼쪽 목록 안");
        assert!(at.y > 550.0 && at.y < 656.0 - 33.0, "마이크 줄 바로 위");
        assert_eq!(Fake::count(&fake.prepares), 0, "누르기 전에는 받지 않는다");
    });
}

#[test]
fn nothing_is_said_when_there_is_nothing_new() {
    on_ui(|| {
        for check in [(|| Ok(None)) as Check, || Err(offline())] {
            let w = open(&Fake::new(check));
            settle();
            assert!(find_all(&w, "업데이트").is_empty());
            assert!(!shows(&w, "새 버전이 있어요") && !shows(&w, "업데이트하지 못했어요"));
        }
    });
}

#[test]
fn it_looks_again_every_three_hours() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(None));
        let w = open(&fake);
        becomes(&w, UpdateState::Latest);
        let n = Fake::count(&fake.checks);
        skip(Duration::from_secs(2 * 60 * 60));
        settle();
        assert_eq!(Fake::count(&fake.checks), n, "두 시간 만에는 안 본다");
        *fake.check.lock().unwrap() = || Ok(Some(offer()));
        skip(Duration::from_secs(61 * 60));
        becomes(&w, UpdateState::Available);
        // 이미 알렸으면 인터넷이 끊겨도 그대로 둔다
        *fake.check.lock().unwrap() = || Err(offline());
        let n = Fake::count(&fake.checks);
        skip(Duration::from_secs(3 * 60 * 60 + 60));
        wait_until("다시 확인함", || Fake::count(&fake.checks) > n);
        settle();
        assert!(w.get_update_state() == UpdateState::Available);
    });
}

#[test]
fn pressing_downloads_and_then_closes_the_app() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(Some(offer())));
        fake.go.store(false, Ordering::SeqCst);
        let w = open(&fake);
        becomes(&w, UpdateState::Available);
        press(&w, "업데이트");
        becomes(&w, UpdateState::Downloading);
        wait_until("받은 만큼", || w.get_update_progress() == 0.5);
        assert!(shows(&w, "새 버전을 받고 있어요"));
        let bar = find(&w, "받은 만큼");
        assert_eq!(bar.accessible_value().unwrap(), "50%");
        assert_eq!(bar.size().height, 3.0);
        let row = find(&w, "업데이트 취소").absolute_position().y;
        assert!(
            bar.absolute_position().y - row < 40.0,
            "줄이 늘어나지 않는다"
        );
        assert!(w.window().is_visible());
        fake.go.store(true, Ordering::SeqCst);
        wait_until("앱이 닫힘", || {
            skip(Duration::from_millis(50));
            !w.window().is_visible()
        });
        assert_eq!(Fake::count(&fake.finishes), 1);
        assert_eq!(Fake::count(&fake.prepares), 1);
    });
}

#[test]
fn it_can_be_cancelled() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(Some(offer())));
        fake.go.store(false, Ordering::SeqCst);
        let w = open(&fake);
        becomes(&w, UpdateState::Available);
        press(&w, "업데이트");
        wait_until("받기 시작", || Fake::count(&fake.prepares) == 1);
        press(&w, "업데이트 취소");
        assert!(w.get_update_state() == UpdateState::Available);
        wait_until("그만둠", || fake.stopped.load(Ordering::SeqCst));
        settle();
        assert!(w.get_update_state() == UpdateState::Available);
        assert_eq!(Fake::count(&fake.finishes), 0);
        // 다시 누르면 처음부터 받는다
        fake.go.store(true, Ordering::SeqCst);
        press(&w, "업데이트");
        assert_eq!(w.get_update_progress(), 0.0);
        wait_until("앱이 닫힘", || {
            skip(Duration::from_millis(50));
            !w.window().is_visible()
        });
    });
}

#[test]
fn a_problem_is_explained_and_can_be_tried_again() {
    on_ui(|| {
        let problems = [
            (offline(), "인터넷 연결을 확인해 주세요"),
            (
                Problem::Different(String::new()),
                "새 버전을 올리는 중일 수 있어요. 잠시 뒤 다시 해 주세요",
            ),
            (
                Problem::NotOurs(""),
                "Jojal이 올린 파일인지 확인할 수 없어서 멈췄어요",
            ),
            (
                Problem::Disk(String::new()),
                "컴퓨터에 남은 자리가 있는지 확인해 주세요",
            ),
            (
                Problem::Place(String::new()),
                "Jojal을 응용 프로그램 폴더로 옮긴 다음 다시 해 주세요",
            ),
            (
                Problem::Blocked(String::new()),
                "시스템 설정의 앱 관리에서 Jojal을 켠 다음 다시 해 주세요",
            ),
            (Problem::Install(String::new()), "쓰던 버전은 그대로예요"),
        ];
        for (problem, why) in problems {
            let fake = Fake::new(|| Ok(Some(offer())));
            *fake.prepared.lock().unwrap() = Some(problem);
            let w = open(&fake);
            becomes(&w, UpdateState::Available);
            press(&w, "업데이트");
            becomes(&w, UpdateState::Failed);
            assert!(
                shows(&w, "업데이트하지 못했어요") && shows(&w, why),
                "{why}"
            );
            assert!(w.window().is_visible(), "앱은 켜져 있다");
            assert_eq!(Fake::count(&fake.finishes), 0);
            press(&w, "다시 하기");
            wait_until("앱이 닫힘", || {
                skip(Duration::from_millis(50));
                !w.window().is_visible()
            });
        }
    });
}

#[test]
fn the_app_stays_open_when_it_cannot_be_replaced() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(Some(offer())));
        *fake.finished.lock().unwrap() = Some(Problem::Install("시험".into()));
        let w = open(&fake);
        becomes(&w, UpdateState::Available);
        press(&w, "업데이트");
        wait_until("안 됐다고 알림", || {
            skip(Duration::from_millis(50));
            w.get_update_state() == UpdateState::Failed
        });
        assert!(w.window().is_visible());
    });
}

#[test]
fn a_call_hides_it_and_stops_the_download() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(Some(offer())));
        fake.go.store(false, Ordering::SeqCst);
        let w = open(&fake);
        becomes(&w, UpdateState::Available);
        press(&w, "업데이트");
        wait_until("받기 시작", || Fake::count(&fake.prepares) == 1);
        w.set_call_phase("starting".into());
        pump();
        wait_until("그만둠", || fake.stopped.load(Ordering::SeqCst));
        fake.go.store(true, Ordering::SeqCst);
        for phase in ["starting", "in-call"] {
            w.set_call_phase(phase.into());
            settle();
            assert!(!shows(&w, "새 버전이 있어요") && find_all(&w, "업데이트").is_empty());
            // 정보에서도 시작할 수 없다
            w.set_show_about(true);
            assert!(shows(&w, "통화가 끝나면 할 수 있어요."));
            assert!(
                find_all(&w, "업데이트").is_empty() && find_all(&w, "업데이트 확인").is_empty()
            );
            w.set_show_about(false);
            w.invoke_start_update();
            settle();
            assert_eq!(Fake::count(&fake.prepares), 1, "통화 중에는 받지 않는다");
        }
        assert!(w.window().is_visible());
        w.set_call_phase("idle".into());
        pump();
        assert!(shows(&w, "새 버전이 있어요"), "통화가 끝나면 다시 알린다");
        assert_eq!(Fake::count(&fake.finishes), 0);
    });
}

#[test]
fn it_does_not_close_while_the_phone_rings_or_something_is_being_written() {
    on_ui(|| {
        type Hold = fn(&AppWindow, bool);
        let holds: [(&str, Hold); 3] = [
            ("전화", set_ringing),
            ("쓰던 글", |w, on| {
                w.set_talk_draft(if on { "쓰는 중" } else { "" }.into())
            }),
            ("통화", |w, on| {
                w.set_call_phase(if on { "in-call" } else { "idle" }.into())
            }),
        ];
        for (what, hold) in holds {
            let fake = Fake::new(|| Ok(Some(offer())));
            let w = open(&fake);
            becomes(&w, UpdateState::Available);
            press(&w, "업데이트");
            // 다 받은 답이 오기 전에
            hold(&w, true);
            std::thread::sleep(Duration::from_millis(30));
            if what == "통화" {
                // 통화가 시작되면 받은 것도 버린다
                settle();
                assert!(w.get_update_state() == UpdateState::Available, "{what}");
            } else {
                becomes(&w, UpdateState::Ready);
                skip(Duration::from_secs(1));
                assert_eq!(Fake::count(&fake.finishes), 0, "{what}");
                press(&w, "다시 열기");
                let waiting = w.get_update_state() == UpdateState::Ready;
                assert!(waiting, "{what}: 바꾸는 척하지 않는다");
                skip(Duration::from_secs(1));
                assert_eq!(
                    Fake::count(&fake.finishes),
                    0,
                    "{what}: 아직이면 눌러도 기다린다"
                );
            }
            assert!(w.window().is_visible());
            hold(&w, false);
            skip(Duration::from_secs(1));
            assert!(w.window().is_visible(), "{what}: 저절로 닫지 않는다");
            press(
                &w,
                if what == "통화" {
                    "업데이트"
                } else {
                    "다시 열기"
                },
            );
            wait_until("앱이 닫힘", || {
                skip(Duration::from_millis(50));
                !w.window().is_visible()
            });
            let times = if what == "통화" { 2 } else { 1 };
            assert_eq!(Fake::count(&fake.prepares), times, "받아 둔 것을 쓴다");
        }
    });
}

#[test]
fn a_call_at_the_last_moment_is_not_cut() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(Some(offer())));
        let w = open(&fake);
        becomes(&w, UpdateState::Available);
        press(&w, "업데이트");
        becomes(&w, UpdateState::Installing);
        assert!(shows(&w, "새 버전으로 바꾸고 있어요"));
        set_ringing(&w, true);
        skip(Duration::from_secs(1));
        assert!(w.get_update_state() == UpdateState::Ready);
        assert_eq!(Fake::count(&fake.finishes), 0);
    });
}

#[test]
fn other_windows_must_be_closed_first() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(Some(offer())));
        fake.others.store(true, Ordering::SeqCst);
        let w = open(&fake);
        becomes(&w, UpdateState::Available);
        press(&w, "업데이트");
        settle();
        assert!(shows(&w, "혼자 시험하기로 연 창을 먼저 닫아 주세요"));
        assert_eq!(Fake::count(&fake.prepares), 0);
        fake.others.store(false, Ordering::SeqCst);
        press(&w, "업데이트");
        wait_until("앱이 닫힘", || {
            skip(Duration::from_millis(50));
            !w.window().is_visible()
        });
    });
}

#[test]
fn it_can_be_checked_by_hand() {
    on_ui(|| {
        let fake = Fake::new(|| Ok(None));
        let w = open(&fake);
        becomes(&w, UpdateState::Latest);
        w.set_show_about(true);
        assert!(shows(&w, "최신 버전이에요"));
        *fake.check.lock().unwrap() = || Err(offline());
        press(&w, "업데이트 확인");
        assert!(shows(&w, "확인하고 있어요"));
        let again = find(&w, "업데이트 확인").accessible_enabled();
        assert_eq!(again, Some(false), "확인하는 동안 또 누를 수 없다");
        becomes(&w, UpdateState::Unknown);
        assert!(shows(&w, "인터넷 연결을 확인해 주세요"));
        *fake.check.lock().unwrap() = || Ok(Some(offer()));
        press(&w, "업데이트 확인");
        becomes(&w, UpdateState::Available);
        assert_eq!(find_all(&w, "업데이트").len(), 2, "목록 아래와 정보");
        w.set_show_about(false);
    });
}

#[test]
fn a_hand_built_app_says_nothing_about_updates() {
    on_ui(|| {
        let w = window();
        wire(&w, None, None);
        w.show().unwrap();
        skip(Duration::from_secs(10));
        w.set_show_about(true);
        assert!(find_all(&w, "업데이트 확인").is_empty());
        assert!(!shows(&w, "업데이트"));
    });
}

#[test]
fn the_next_start_tells_how_it_went() {
    on_ui(|| {
        for (went_well, text) in [
            (true, "새 버전으로 바꿨어요"),
            (false, "업데이트하지 못했어요"),
        ] {
            let w = window();
            w.set_server_connected(true);
            wire(&w, Some(Fake::new(|| Err(offline()))), Some(went_well));
            w.show().unwrap();
            skip(Duration::from_secs(3));
            assert!(shows(&w, text));
            let other = if went_well {
                "업데이트하지 못했어요"
            } else {
                "새 버전으로 바꿨어요"
            };
            assert!(!shows(&w, other));
            settle();
            skip(Duration::from_secs(10));
            settle();
            assert_eq!(shows(&w, text), !went_well, "잘됐으면 잠깐만 알린다");
        }
    });
}
