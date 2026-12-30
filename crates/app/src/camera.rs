//! 앱의 카메라: 켜기 전에 내 모습 보기, 친구들의 얼굴을 화면에 넣기 (이슈 #198).
//!
//! - 얼굴마다 자리 번호가 있다. 0번은 나, 1~7번은 친구다. 화면은 번호로 그림을 찾는다.
//! - 카메라를 켜고 끄는 일은 오래 걸릴 수 있어 전용 스레드 하나에서 차례로 한다. 그래서 다른 카메라로
//!   바꿀 때 앞의 것을 놓은 다음에 새것을 연다.
//! - 친구에게는 켜기를 눌러야 보인다. 그때 켜져 있는 카메라를 그대로 통화에 넘긴다.
//! - 보이지 않는 얼굴은 받지도 그리지도 않는다 (창을 내렸거나, 화면을 보며 얼굴을 숨겼을 때).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};

use jojal_core::call::{PeerStats, RemoteVideo};
use jojal_core::camera::{list_cameras, mirrored, Camera, CameraInfo, CameraProblem, CameraTarget};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::call::{find_peer, with_peers, UiCommand};
use crate::gpu_video::{self, Picture, Place, FACES};
use crate::settings::AppSettings;
use crate::{desktop, AppWindow, PeerItem};

/// 켜기 전에 크게 보는 내 모습의 높이 (픽셀)
const PREVIEW_HEIGHT: u32 = 540;
/// 통화 중에 작게 보는 내 모습의 높이 (픽셀)
const TILE_HEIGHT: u32 = 360;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ── 얼굴 그림 ──

/// 화면 스레드에서 이 그림을 그려도 되는지 묻는다.
type Allowed = Box<dyn FnOnce(&AppWindow) -> bool + Send>;

/// 얼굴 하나를 그릴 자리. 화면이 바쁘면 오래된 장은 버린다.
#[derive(Default)]
struct Slot {
    pending: Mutex<Option<(Picture, Allowed)>>,
    scheduled: AtomicBool,
    /// 다음 장을 색을 바꾸지 않고 넘겨도 되는지 (화면 스레드가 알려 준다)
    gpu: AtomicBool,
}

#[derive(Default)]
struct Seats {
    places: HashMap<String, u8>,
    /// 카메라를 켠 친구들
    on: HashSet<String>,
}

/// 받은 얼굴들을 화면으로 나른다.
pub struct Faces {
    window: Weak<AppWindow>,
    seats: Mutex<Seats>,
    slots: [Slot; FACES],
}

impl Faces {
    pub fn new(window: Weak<AppWindow>) -> Arc<Self> {
        Arc::new(Self {
            window,
            seats: Mutex::default(),
            slots: Default::default(),
        })
    }

    /// 친구가 카메라를 켜거나 껐다.
    pub fn turned(&self, name: &str, on: bool) {
        let mut seats = lock(&self.seats);
        if on {
            seats.on.insert(name.to_owned());
        } else {
            seats.on.remove(name);
        }
    }

    /// 친구가 나갔다. 자리는 다음 사람이 쓴다.
    pub fn leave(&self, name: &str) {
        let mut seats = lock(&self.seats);
        seats.on.remove(name);
        seats.places.remove(name);
    }

    pub fn clear(&self) {
        *lock(&self.seats) = Seats::default();
    }

    /// 카메라를 켠 친구의 자리. 처음이면 비어 있는 가장 앞자리를 준다.
    fn place_of(&self, name: &str) -> Option<u8> {
        let mut seats = lock(&self.seats);
        if !seats.on.contains(name) {
            return None;
        }
        if let Some(place) = seats.places.get(name) {
            return Some(*place);
        }
        let taken: Vec<u8> = seats.places.values().copied().collect();
        let free = (1..FACES as u8).find(|p| !taken.contains(p))?;
        seats.places.insert(name.to_owned(), free);
        Some(free)
    }

    /// 친구의 얼굴 한 장. 쓰지 않을 장이면 그림을 만들지도 않는다.
    fn friend(self: &Arc<Self>, name: &str, picture: impl FnOnce(bool) -> Picture) {
        let Some(place) = self.place_of(name) else {
            return;
        };
        let name = name.to_owned();
        self.submit(place, picture, move |w| show_as_face(w, &name, place));
    }

    fn submit(
        self: &Arc<Self>,
        place: u8,
        picture: impl FnOnce(bool) -> Picture,
        allowed: impl FnOnce(&AppWindow) -> bool + Send + 'static,
    ) {
        let slot = &self.slots[place as usize];
        let picture = picture(slot.gpu.load(Ordering::Acquire));
        *lock(&slot.pending) = Some((picture, Box::new(allowed)));
        if slot.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let faces = self.clone();
        let _ = self.window.upgrade_in_event_loop(move |w| {
            let slot = &faces.slots[place as usize];
            slot.scheduled.store(false, Ordering::Release);
            let taken = lock(&slot.pending).take();
            if let Some((picture, allowed)) = taken {
                if allowed(&w) {
                    let gpu = gpu_video::show(&w, Place::Face(place), picture);
                    slot.gpu.store(gpu, Ordering::Release);
                }
            }
        });
    }
}

/// 친구의 카메라를 받아 화면에 넣는다. 연결이 끝나면 끝난다.
pub async fn show_face(name: String, mut video: RemoteVideo, faces: Arc<Faces>) {
    while let Some(frame) = video.next_frame().await {
        if frame.buffer.width() > 0 && frame.buffer.height() > 0 {
            faces.friend(&name, |gpu| Picture::new(frame.buffer, gpu));
        }
    }
}

/// 첫 장이 온 친구를 줄에서 얼굴 칸으로 옮긴다. 그 사이 껐거나 나갔으면 그리지 않는다.
pub fn show_as_face(w: &AppWindow, name: &str, place: u8) -> bool {
    let place = place as i32;
    match w.get_peers().iter().find(|p| p.name == name) {
        Some(p) if !p.camera => false,
        Some(p) if p.face == place => true,
        Some(_) => {
            with_peers(w, |model| {
                if let Some(i) = find_peer(model, name) {
                    if let Some(old) = model.row_data(i) {
                        model.set_row_data(i, PeerItem { face: place, ..old });
                    }
                }
            });
            true
        }
        None => false,
    }
}

/// 얼굴 자리의 그림을 바꾼다 ([`gpu_video`]가 부른다).
pub fn set_picture(w: &AppWindow, place: u8, image: Image) {
    let pictures = w.get_face_pictures();
    if let Some(model) = pictures.as_any().downcast_ref::<VecModel<Image>>() {
        model.set_row_data(place as usize, image);
        return;
    }
    let mut all = vec![Image::default(); FACES];
    all[place as usize] = image;
    w.set_face_pictures(ModelRc::new(VecModel::from(all)));
}

/// 얼굴에 보여 줄 크기와 fps. 자세한 것은 로그에만 남긴다.
#[derive(Debug, Default, PartialEq)]
pub struct Numbers {
    mine: String,
    friends: Vec<(String, String)>,
}

impl Numbers {
    pub fn of(peers: &[PeerStats]) -> Self {
        let text = |w: u32, h: u32, fps: f64| format!("{w}×{h} {fps:.0}fps");
        // 보내기를 멈춘 연결에는 앞의 크기가 남아 있고 fps만 0이다.
        let mine = peers
            .iter()
            .filter_map(|p| p.stats.camera_send.as_ref())
            .filter(|s| s.width > 0 && s.fps > 0.0)
            .max_by_key(|s| s.height);
        let friends = peers.iter().filter_map(|p| {
            let r = p.stats.camera_recv.as_ref().filter(|r| r.width > 0)?;
            Some((p.name.clone(), text(r.width, r.height, r.fps)))
        });
        Self {
            mine: mine.map_or_else(String::new, |s| text(s.width, s.height, s.fps)),
            friends: friends.collect(),
        }
    }
}

/// 얼굴마다의 숫자를 바꾼다. 카메라를 끈 사람의 것은 지운다.
pub fn set_numbers(w: &AppWindow, numbers: &Numbers) {
    keep_numbers(w, |name, _| match name {
        None => numbers.mine.as_str().into(),
        Some(name) => {
            let found = numbers.friends.iter().find(|(n, _)| n == name);
            found.map_or_else(SharedString::new, |(_, text)| text.into())
        }
    });
}

/// 얼굴이 있는 자리마다(나는 이름이 없다) 새 숫자를 묻고, 빈자리는 지운다. 달라진 것만 바꾼다.
fn keep_numbers(w: &AppWindow, new: impl Fn(Option<&str>, SharedString) -> SharedString) {
    let numbers = w.get_face_numbers();
    let mut all = vec![SharedString::new(); FACES];
    let old = |place: usize| numbers.row_data(place).unwrap_or_default();
    if w.get_camera_on() {
        all[0] = new(None, old(0));
    }
    for p in w.get_peers().iter().filter(|p| p.camera && p.face > 0) {
        all[p.face as usize] = new(Some(&p.name), old(p.face as usize));
    }
    if all.iter().enumerate().any(|(i, text)| *text != old(i)) {
        w.set_face_numbers(ModelRc::new(VecModel::from(all)));
    }
}

/// 내 카메라가 친구들에게 보이기 시작했거나 꺼졌다.
pub fn set_mine(w: &AppWindow, on: bool) {
    w.set_camera_on(on);
    if !on && !w.get_camera_sheet_open() {
        gpu_video::clear(w, Place::Face(0));
    }
    seat(w);
}

/// 친구가 카메라를 켰거나 껐다. 켜도 첫 장이 올 때까지는 새로 보인다.
pub fn set_peer_camera(w: &AppWindow, name: &str, on: bool) {
    let mut left = 0;
    with_peers(w, |model| {
        let Some(i) = find_peer(model, name) else {
            return;
        };
        let Some(old) = model.row_data(i) else { return };
        if !on {
            left = old.face;
        }
        let face = if on { old.face } else { 0 };
        model.set_row_data(
            i,
            PeerItem {
                camera: on,
                face,
                ..old
            },
        );
    });
    if left > 0 {
        gpu_video::clear(w, Place::Face(left as u8));
    }
}

/// 통화하는 사람을 얼굴이 보이는 사람과 줄에 앉은 사람으로 나눈다. 사람 목록이 바뀔 때마다 부른다.
pub fn seat(w: &AppWindow) {
    let peers = w.get_peers();
    w.set_any_camera(w.get_camera_on() || peers.iter().any(|p| p.camera));
    let (faces, sitting) = peers.iter().partition(|p| p.camera && p.face > 0);
    update(w.get_faces(), faces, |m| w.set_faces(m));
    update(w.get_sitting(), sitting, |m| w.set_sitting(m));
    keep_numbers(w, |_, old| old);
}

/// 같은 사람들이면 줄마다 바꾼다. 목록을 통째로 바꾸면 열어 둔 메뉴가 닫힌다.
fn update(old: ModelRc<PeerItem>, people: Vec<PeerItem>, replace: impl FnOnce(ModelRc<PeerItem>)) {
    let Some(model) = old.as_any().downcast_ref::<VecModel<PeerItem>>() else {
        replace(ModelRc::new(VecModel::from(people)));
        return;
    };
    let same = model.row_count() == people.len()
        && model.iter().zip(&people).all(|(a, b)| a.name == b.name);
    if !same {
        model.set_vec(people);
        return;
    }
    for (i, person) in people.into_iter().enumerate() {
        model.set_row_data(i, person);
    }
}

// ── 말 ──

/// 켜지 못한 까닭과, 어떻게 하면 되는지.
fn problem_text(problem: &CameraProblem) -> (&'static str, &'static str) {
    match problem {
        CameraProblem::NoPermission => (
            "카메라를 쓸 수 없어요",
            "시스템 설정에서 Jojal에 카메라를 허용해 주세요.",
        ),
        CameraProblem::NoCamera => ("연결된 카메라가 없어요", ""),
        CameraProblem::Busy => ("다른 앱이 카메라를 쓰고 있어요", ""),
        CameraProblem::Unplugged => ("카메라 연결이 끊겼어요", ""),
        CameraProblem::Other(_) => ("카메라를 켜지 못했어요", ""),
    }
}

/// 켜 둔 카메라가 스스로 멈췄을 때.
pub fn stopped_text(problem: &CameraProblem) -> &'static str {
    match problem {
        CameraProblem::Other(_) => "카메라가 멈췄어요",
        known => problem_text(known).0,
    }
}

/// 카메라 권한을 켜는 설정 화면.
fn settings_address() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Camera")
    } else if cfg!(windows) {
        Some("ms-settings:privacy-webcam")
    } else {
        None
    }
}

// ── 보이는 만큼만 ──

/// 친구에게 부탁할 얼굴의 높이 (픽셀). 0이면 보내지 않는다.
fn view_pixels(drawn: f32, scale: f32, minimized: bool) -> u32 {
    if minimized {
        return 0;
    }
    (drawn * scale).round() as u32
}

/// 내 모습을 만들 높이. 아무 데도 보이지 않으면 0이고, 만들지 않는다.
fn my_height(sheet: bool, drawn: f32, minimized: bool) -> u32 {
    if minimized {
        0
    } else if sheet {
        PREVIEW_HEIGHT
    } else if drawn > 0.0 {
        TILE_HEIGHT
    } else {
        0
    }
}

/// 얼굴을 얼마나 크게 그리는지 다시 본다. 창을 내린 것은 알림이 오지 않아 가끔 불러 준다.
pub fn report_view(w: &AppWindow) {
    w.invoke_face_drawn_changed();
}

/// 창이 앞으로 왔거나 뒤로 갔다.
pub fn focus_changed(w: &AppWindow, focused: bool) {
    report_view(w);
    if focused {
        returned(w);
    }
}

/// 다른 앱에서 돌아왔다. 설정에서 카메라를 허용하고 왔을 수 있으니 다시 켜 본다.
fn returned(w: &AppWindow) {
    if w.get_camera_sheet_open() && w.get_camera_denied() {
        w.invoke_pick_camera(w.get_camera_index());
    }
}

// ── 켜기 전에 내 모습 보기 ──

/// 카메라가 나오는 곳. 시험에서는 시험 영상을 쓴다.
#[derive(Clone, Copy)]
struct Source {
    list: fn() -> Vec<CameraInfo>,
    target: fn(Option<String>) -> Result<CameraTarget, CameraProblem>,
}

const REAL: Source = Source {
    list: || {
        list_cameras().unwrap_or_else(|e| {
            log::warn!("카메라 목록을 읽지 못함: {e}");
            vec![]
        })
    },
    target: |id| Ok(CameraTarget::Device(id)),
};

/// 카메라 스레드가 할 일.
enum Job {
    /// 이 카메라를 켠다. 번호가 그새 바뀌었으면 필요 없어진 것이다.
    Open(u64, Option<String>),
    Close(Camera),
}

#[derive(Default)]
struct Look {
    /// 카메라를 새로 열 때마다 하나씩 커진다. 앞서 열던 것의 장면과 소식은 버린다.
    number: u64,
    /// 켜졌지만 아직 친구에게는 보이지 않는 카메라
    camera: Option<Camera>,
    cameras: Vec<CameraInfo>,
}

struct Desk {
    look: Mutex<Look>,
    /// 내 모습을 만들 높이 ([`my_height`])
    height: AtomicU32,
    faces: Arc<Faces>,
    source: Source,
}

impl Desk {
    fn is_now(&self, number: u64) -> bool {
        lock(&self.look).number == number
    }

    fn ui(self: &Arc<Self>, number: u64, f: impl FnOnce(&AppWindow, &Desk) + Send + 'static) {
        let desk = self.clone();
        let _ = self.faces.window.upgrade_in_event_loop(move |w| {
            if desk.is_now(number) {
                f(&w, &desk);
            }
        });
    }

    fn work(self: &Arc<Self>, jobs: mpsc::Receiver<Job>) {
        for job in jobs {
            match job {
                Job::Open(number, id) if self.is_now(number) => self.open(number, id),
                Job::Open(..) => {}
                Job::Close(camera) => drop(camera),
            }
        }
    }

    fn open(self: &Arc<Self>, number: u64, id: Option<String>) {
        let cameras = (self.source.list)();
        // 지난번에 고른 카메라가 없어졌으면 기본 카메라를 켠다.
        let index = cameras.iter().position(|c| Some(&c.id) == id.as_ref());
        let id = id.filter(|_| index.is_some());
        let names: Vec<SharedString> = cameras.iter().map(|c| c.name.as_str().into()).collect();
        lock(&self.look).cameras = cameras;
        self.ui(number, move |w, _| {
            w.set_cameras(ModelRc::new(VecModel::from(names)));
            w.set_camera_index(index.unwrap_or(0) as i32);
        });
        let (mine, stopped) = (self.clone(), self.clone());
        let opened = (self.source.target)(id).and_then(|target| {
            Camera::open(
                target,
                move |mut picture| {
                    let most = mine.height.load(Ordering::Relaxed);
                    if most == 0 {
                        return;
                    }
                    // 그리지 못하고 남은 장이 카메라 자리를 붙잡지 않게 한다.
                    let desk = Arc::downgrade(&mine);
                    mine.faces.submit(
                        0,
                        |gpu| Picture::new(Box::new(mirrored(&mut picture, most)), gpu),
                        move |w| desk.upgrade().is_some_and(|d| d.shows_me(w, number)),
                    );
                },
                move |problem| stopped.failed(number, problem),
            )
        });
        match opened {
            Ok(camera) => {
                let mut look = lock(&self.look);
                if look.number == number {
                    look.camera = Some(camera);
                } else {
                    // 여는 사이에 취소했다.
                    drop(look);
                    drop(camera);
                }
            }
            Err(problem) => self.failed(number, problem),
        }
    }

    /// 내 모습 한 장을 그려도 되는지. 켜는 창에서는 첫 장이 오면 켜기 단추가 살아난다.
    fn shows_me(&self, w: &AppWindow, number: u64) -> bool {
        let look = lock(&self.look);
        if look.number != number {
            return false;
        }
        let opened = look.camera.is_some();
        drop(look);
        if !w.get_camera_sheet_open() {
            return w.get_camera_on();
        }
        if opened {
            w.set_camera_ready(true);
        }
        opened
    }

    /// 켜지 못했거나, 친구에게 보이기 전에 멈췄다.
    fn failed(self: &Arc<Self>, number: u64, problem: CameraProblem) {
        log::warn!("카메라를 켜지 못함: {problem}");
        self.ui(number, move |w, _| {
            if !w.get_camera_sheet_open() {
                return;
            }
            let (text, hint) = problem_text(&problem);
            let denied = problem == CameraProblem::NoPermission;
            w.set_camera_ready(false);
            w.set_camera_problem(text.into());
            w.set_camera_hint(hint.into());
            w.set_camera_denied(denied);
            w.set_camera_can_allow(denied && settings_address().is_some());
        });
    }
}

/// 카메라 단추들을 잇는다.
pub fn wire(
    window: &AppWindow,
    commands: &UnboundedSender<UiCommand>,
    faces: Arc<Faces>,
    dir: &Path,
) {
    wire_source(window, commands, faces, dir, REAL);
    remember_numbers(window, dir);
}

/// 얼굴의 숫자를 지난번에 고른 대로 보이고, 새로 고르면 바로 저장한다.
fn remember_numbers(window: &AppWindow, dir: &Path) {
    window.set_show_camera_stats(AppSettings::load(dir).shows_camera_stats());
    let dir = dir.to_path_buf();
    window.on_camera_stats_picked(move |on| {
        AppSettings {
            camera_stats: Some(on),
            ..AppSettings::load(&dir)
        }
        .save(&dir);
    });
}

/// 화면 스레드에서 카메라 스레드에 일을 시킨다. 스레드는 카메라를 처음 쓸 때 만든다.
struct Hand {
    desk: Arc<Desk>,
    jobs: RefCell<Option<mpsc::Sender<Job>>>,
}

/// 창이 닫히면 보던 카메라도 놓는다. 여는 중이던 것은 번호가 달라져 열리자마자 놓인다.
impl Drop for Hand {
    fn drop(&mut self) {
        let mut look = lock(&self.desk.look);
        look.number += 1;
        let camera = look.camera.take();
        drop(look);
        if let Some(camera) = camera {
            self.send(Job::Close(camera));
        }
    }
}

impl Hand {
    fn send(&self, job: Job) {
        let mut jobs = self.jobs.borrow_mut();
        let tx = jobs.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let desk = self.desk.clone();
            let thread = std::thread::Builder::new().name("jojal-app-camera".into());
            if let Err(e) = thread.spawn(move || desk.work(rx)) {
                log::warn!("카메라 스레드를 만들지 못함: {e}");
            }
            tx
        });
        let _ = tx.send(job);
    }

    /// 보던 카메라를 놓고, 다음에 열 카메라의 번호를 준다.
    fn let_go(&self, w: &AppWindow) -> u64 {
        let mut look = lock(&self.desk.look);
        look.number += 1;
        let (number, camera) = (look.number, look.camera.take());
        drop(look);
        if let Some(camera) = camera {
            self.send(Job::Close(camera));
        }
        w.set_camera_ready(false);
        w.set_camera_problem("".into());
        w.set_camera_hint("".into());
        w.set_camera_denied(false);
        w.set_camera_can_allow(false);
        gpu_video::clear(w, Place::Face(0));
        number
    }

    fn open(&self, w: &AppWindow, id: String) {
        let number = self.let_go(w);
        w.set_camera_sheet_open(true);
        report_view(w);
        self.send(Job::Open(number, Some(id).filter(|id| !id.is_empty())));
    }
}

fn wire_source(
    window: &AppWindow,
    commands: &UnboundedSender<UiCommand>,
    faces: Arc<Faces>,
    dir: &Path,
    source: Source,
) {
    let hand = Rc::new(Hand {
        desk: Arc::new(Desk {
            look: Mutex::default(),
            height: AtomicU32::new(0),
            faces,
            source,
        }),
        jobs: RefCell::default(),
    });
    let dir: Rc<Path> = dir.into();

    let (weak, tx) = (window.as_weak(), commands.clone());
    let (h, folder) = (hand.clone(), dir.clone());
    window.on_toggle_camera(move || {
        let Some(w) = weak.upgrade() else { return };
        if w.get_camera_on() {
            let _ = tx.send(UiCommand::StopCamera);
        } else {
            h.open(&w, AppSettings::load(&folder).camera);
        }
    });

    let (weak, h) = (window.as_weak(), hand.clone());
    window.on_pick_camera(move |index| {
        let Some(w) = weak.upgrade() else { return };
        let look = lock(&h.desk.look);
        let picked = look.cameras.get(index.max(0) as usize);
        let id = picked.map(|c| c.id.clone()).unwrap_or_default();
        drop(look);
        w.set_camera_index(index);
        AppSettings {
            camera: id.clone(),
            ..AppSettings::load(&dir)
        }
        .save(&dir);
        h.open(&w, id);
    });

    let weak = window.as_weak();
    window.on_allow_camera(move || {
        let Some(address) = settings_address() else {
            return;
        };
        if let Err(e) = desktop::open_address(address) {
            log::warn!("설정을 열지 못함: {e}");
            if let Some(w) = weak.upgrade() {
                w.set_status_text("설정을 열지 못했어요".into());
            }
        }
    });

    let (weak, h) = (window.as_weak(), hand.clone());
    window.on_cancel_camera(move || {
        let Some(w) = weak.upgrade() else { return };
        // 통화가 끝날 때도 불린다. 창이 닫혀 있으면 할 일이 없다.
        if w.get_camera_sheet_open() {
            w.set_camera_sheet_open(false);
            h.let_go(&w);
        }
    });

    let (weak, tx) = (window.as_weak(), commands.clone());
    let h = hand.clone();
    window.on_start_camera(move || {
        let Some(w) = weak.upgrade() else { return };
        let camera = lock(&h.desk.look).camera.take();
        if let Some(camera) = camera {
            w.set_camera_sheet_open(false);
            report_view(&w);
            let _ = tx.send(UiCommand::StartCamera(camera));
        }
    });

    let (weak, tx) = (window.as_weak(), commands.clone());
    let told = Cell::new(None);
    window.on_face_drawn_changed(move || {
        let Some(w) = weak.upgrade() else { return };
        let (drawn, win) = (w.get_face_drawn(), w.window());
        let mine = my_height(w.get_camera_sheet_open(), drawn, win.is_minimized());
        hand.desk.height.store(mine, Ordering::Relaxed);
        let pixels = view_pixels(drawn, win.scale_factor(), win.is_minimized());
        if told.replace(Some(pixels)) != Some(pixels) {
            let _ = tx.send(UiCommand::SetFaceView(pixels));
        }
    });
}

#[cfg(test)]
mod tests;
