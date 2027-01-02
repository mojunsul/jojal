//! 터미널 없이 앱을 쓰는 데 필요한 것들.
//!
//! - 로그: `<내 폴더>/logs/jojal.log`에 남긴다. 터미널에서 켰으면 터미널에도 그대로 나온다.
//! - 시험용으로 하나 더 열기: 같은 컴퓨터에서 다른 사람으로 앱을 하나 더 띄운다.
//!   시험용 사람의 폴더는 `<내 폴더>/test-2`, `test-3`, … 이다.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

/// 로그 파일 하나의 최대 크기와, 지난 실행의 로그를 몇 개까지 남길지.
const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
const LOG_KEEP: u32 = 4;
const LOG_FILTER: &str = "warn,jojal_app=info,jojal_core=info,libwebrtc=off";
/// 한 통화의 최대 인원(8명)만큼만 띄운다.
const MAX_PERSON: u32 = 8;

/// 이 실행 파일이 어떤 버전인지
pub struct Build {
    /// "0.1.0". 릴리스에 올리지 않은 앱은 "0.1.0-test"
    pub version: &'static str,
    /// 커밋과 커밋 시각(1970년부터 초). 직접 빌드한 앱에는 없다.
    made: Option<(&'static str, u64)>,
}

/// CI가 묶을 때 `packaging/build-name.sh`가 정한 것을 `JOJAL_BUILD`로 넣어 준다.
pub fn build() -> Build {
    // black_box: CI가 실행 파일에 적힌 이 글만 바꿔 다음 버전을 만들 수 있게, 글자 그대로 남긴다.
    Build::read(std::hint::black_box(option_env!("JOJAL_BUILD")).unwrap_or_default())
}

impl Build {
    /// "0.1.0 5acafbf 1798902358" (번호, 커밋, 커밋 시각)
    fn read(text: &'static str) -> Self {
        let mut parts = text.split(' ');
        match (parts.next(), parts.next(), parts.next().map(str::parse)) {
            (Some(version), Some(commit), Some(Ok(built))) => Self {
                version,
                made: Some((commit, built)),
            },
            _ => Self {
                version: env!("CARGO_PKG_VERSION"),
                made: None,
            },
        }
    }

    /// 사람이 보는 버전
    pub fn shown(&self) -> String {
        match self.made {
            Some(_) => self.version.into(),
            None => format!("{} (직접 빌드)", self.version),
        }
    }

    /// 로그에 적는 버전. 어느 커밋인지도 있다.
    pub fn full(&self) -> String {
        match self.made {
            Some((commit, _)) => format!("{} ({commit})", self.version),
            None => self.shown(),
        }
    }

    /// 커밋 시각. 이 숫자가 큰 쪽이 새 버전이다.
    pub fn built(&self) -> Option<u64> {
        self.made.map(|(_, built)| built)
    }
}

/// 이 앱이 쓰는 폴더 (신원 키, 친구 목록, 설정, 로그).
pub struct Home {
    /// 원래 사람의 폴더
    pub base: PathBuf,
    /// 1이면 원래 사람, 2부터는 시험용 사람
    pub person: u32,
    /// 같은 폴더를 쓰는 앱이 이미 켜져 있음
    pub in_use: bool,
    /// 켜져 있는 동안 잡고 있는 잠금. 앱이 끝나면 운영체제가 푼다.
    _lock: Option<File>,
}

impl Home {
    pub fn open(base: PathBuf, test_person: bool) -> Result<Self> {
        let people = if test_person { 2..=MAX_PERSON } else { 1..=1 };
        for person in people {
            let lock = lock(&person_dir(&base, person))?;
            if lock.is_some() || !test_person {
                return Ok(Self {
                    base,
                    person,
                    in_use: lock.is_none(),
                    _lock: lock,
                });
            }
        }
        bail!(
            "시험용은 {}명까지만 열 수 있어요. 열려 있는 시험용 창을 닫아 주세요",
            MAX_PERSON - 1
        )
    }

    pub fn dir(&self) -> PathBuf {
        person_dir(&self.base, self.person)
    }

    pub fn log_dir(&self) -> PathBuf {
        self.dir().join("logs")
    }
}

fn person_dir(base: &Path, person: u32) -> PathBuf {
    match person {
        1 => base.to_path_buf(),
        n => base.join(format!("test-{n}")),
    }
}

/// 폴더를 잠근다. 다른 앱이 쓰고 있으면 `None`.
fn lock(dir: &Path) -> Result<Option<File>> {
    let path = dir.join("app.lock");
    let file = fs::create_dir_all(dir)
        .and_then(|_| {
            OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        })
        .with_context(|| format!("{}를 만들지 못했어요", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        // 잠금을 지원하지 않는 폴더(일부 네트워크 드라이브)에서도 앱은 켜져야 한다.
        Err(TryLockError::Error(_)) => Ok(Some(file)),
    }
}

/// 시험용 사람으로 연 창이 있는지. 확인하려고 폴더를 새로 만들지는 않는다.
pub fn test_people_open(base: &Path) -> bool {
    (2..=MAX_PERSON).any(|n| {
        let dir = person_dir(base, n);
        dir.join("app.lock").exists() && matches!(lock(&dir), Ok(None))
    })
}

/// 로그를 터미널에만 낸다 (`--bench`).
pub fn log_to_terminal() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,libwebrtc=off"),
    )
    .init();
}

/// 로그를 파일과 터미널에 함께 낸다. 패닉도 로그에 남긴다.
pub fn log_to_file(home: &Home) {
    let file = LogFile::open(&home.log_dir(), !home.in_use);
    let failed = file.as_ref().err().map(|e| e.to_string());
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(LOG_FILTER));
    if let Ok(file) = file {
        builder.target(env_logger::Target::Pipe(Box::new(file)));
    }
    builder.init();
    if let Some(e) = failed {
        log::warn!("로그 파일을 만들지 못해 터미널에만 남김: {e}");
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("프로그램 오류: {info}");
        default_hook(info);
    }));
}

/// 크기 상한이 있는 로그 파일. 쓴 내용은 터미널(stderr)에도 낸다.
struct LogFile {
    file: File,
    left: u64,
}

impl LogFile {
    /// `rotate`면 지난 로그를 `jojal.1.log`, `jojal.2.log`, …로 밀고 새로 시작한다.
    fn open(dir: &Path, rotate: bool) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let name = |n: u32| match n {
            0 => dir.join("jojal.log"),
            n => dir.join(format!("jojal.{n}.log")),
        };
        if rotate {
            for n in (0..LOG_KEEP).rev() {
                let _ = fs::rename(name(n), name(n + 1));
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(name(0))?;
        Ok(Self {
            file,
            left: LOG_MAX_BYTES,
        })
    }
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        let len = buf.len() as u64;
        if len <= self.left {
            self.left -= len;
            self.file.write_all(buf)?;
        } else if self.left > 0 {
            self.left = 0;
            writeln!(self.file, "로그가 너무 커서 여기까지만 남겨요")?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// 파일이나 폴더를 운영체제의 기본 프로그램으로 연다.
pub fn open_path(path: &Path) -> io::Result<()> {
    spawn(&mut open_command(path))
}

/// 운영체제의 설정 화면처럼 주소로 여는 것을 연다. 앱에 적어 둔 주소에만 쓴다.
pub fn open_address(address: &str) -> io::Result<()> {
    spawn(&mut open_command(Path::new(address)))
}

fn open_command(path: &Path) -> Command {
    let opener = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut cmd = Command::new(opener);
    cmd.arg(path);
    cmd
}

/// 창을 띄우지 못했을 때. 터미널이 없으면 오류를 볼 곳이 없으므로 로그 파일을 열어 보여 준다.
pub fn show_startup_error(home: &Home) {
    if !io::stderr().is_terminal() {
        let _ = open_path(&home.log_dir().join("jojal.log"));
    }
}

/// 다른 폴더를 쓰라고 켠 앱이면 다시 열 때도 그 폴더를 쓰게 하는 옵션.
#[cfg(target_os = "macos")]
pub fn home_args() -> Vec<std::ffi::OsString> {
    let mut args = std::env::args_os().skip_while(|a| a != "--home");
    args.by_ref().take(2).collect()
}

/// 같은 컴퓨터에서 시험용 사람으로 앱을 하나 더 연다.
pub fn open_test_person(base: &Path) -> io::Result<()> {
    spawn(&mut test_person_command(&std::env::current_exe()?, base))
}

fn test_person_command(exe: &Path, base: &Path) -> Command {
    let mut cmd = match app_bundle(exe) {
        // Mac: 실행 파일을 바로 띄우면 이 앱에 딸린 프로그램이 된다. 앱으로 새로 연다(-n).
        Some(bundle) => {
            let mut c = Command::new("/usr/bin/open");
            c.arg("-n").arg(bundle).arg("--args");
            c
        }
        None => Command::new(exe),
    };
    cmd.arg("--home").arg(base).arg("--test-person");
    cmd
}

/// `Jojal.app/Contents/MacOS/Jojal`이면 `Jojal.app`.
fn app_bundle(exe: &Path) -> Option<&Path> {
    let app = exe.ancestors().nth(3)?;
    (app.extension()? == "app" && app.join("Contents/Info.plist").exists()).then_some(app)
}

fn spawn(cmd: &mut Command) -> io::Result<()> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // 끝난 프로그램이 좀비로 남지 않게 기다려 준다.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Windows에서 앱은 터미널 창 없이 뜨는 프로그램이다. 터미널에서 켰을 때(`--bench` 등)는
/// 그 터미널에 붙어서 결과를 그대로 출력한다. 출력을 파일이나 파이프로 돌렸으면 건드리지 않는다.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn attach_terminal() {
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_UNKNOWN};
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
    };
    // SAFETY: 모두 포인터를 받지 않는 Win32 함수이고, 핸들이 없거나 틀리면 값으로만 알려 준다.
    unsafe {
        if GetFileType(GetStdHandle(STD_OUTPUT_HANDLE)) == FILE_TYPE_UNKNOWN {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
pub fn attach_terminal() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jojal-desktop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn test_people_get_their_own_free_folder() {
        let base = temp("home");
        let me = Home::open(base.clone(), false).unwrap();
        assert_eq!((me.dir(), me.in_use), (base.clone(), false));
        assert!(Home::open(base.clone(), false).unwrap().in_use);

        let second = Home::open(base.clone(), true).unwrap();
        let third = Home::open(base.clone(), true).unwrap();
        assert_eq!((second.person, third.person), (2, 3));
        assert_eq!(second.dir(), base.join("test-2"));

        // 닫은 사람의 번호를 다시 쓴다
        drop(second);
        assert_eq!(Home::open(base.clone(), true).unwrap().person, 2);
        drop((me, third));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn knows_whether_test_people_are_open() {
        let base = temp("others");
        let me = Home::open(base.clone(), false).unwrap();
        assert!(!test_people_open(&base), "나는 세지 않는다");
        assert_eq!(
            fs::read_dir(&base).unwrap().count(),
            1,
            "폴더를 만들지 않는다"
        );
        let second = Home::open(base.clone(), true).unwrap();
        let third = Home::open(base.clone(), true).unwrap();
        drop(second);
        assert!(test_people_open(&base));
        drop(third);
        assert!(!test_people_open(&base), "닫은 창은 세지 않는다");
        drop(me);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn logs_rotate_and_stop_at_the_limit() {
        let dir = temp("logs");
        for run in 0..LOG_KEEP + 3 {
            let mut log = LogFile::open(&dir, true).unwrap();
            writeln!(log, "실행 {run}").unwrap();
        }
        let read = |n: &str| fs::read_to_string(dir.join(n)).unwrap();
        assert_eq!(read("jojal.log"), format!("실행 {}\n", LOG_KEEP + 2));
        assert_eq!(read("jojal.1.log"), format!("실행 {}\n", LOG_KEEP + 1));
        assert_eq!(fs::read_dir(&dir).unwrap().count() as u32, LOG_KEEP + 1);

        let mut log = LogFile::open(&dir, false).unwrap();
        log.left = 10;
        for _ in 0..3 {
            log.write_all(b"12345678").unwrap();
        }
        let text = read("jojal.log");
        assert_eq!(text.matches("12345678").count(), 1);
        assert_eq!(text.matches("너무 커서").count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_the_mac_bundle() {
        let app = temp("bundle").join("Jojal.app");
        let exe = app.join("Contents/MacOS/Jojal");
        assert_eq!(app_bundle(&exe), None, "Info.plist가 없으면 앱이 아님");
        fs::create_dir_all(app.join("Contents")).unwrap();
        fs::write(app.join("Contents/Info.plist"), "").unwrap();
        assert_eq!(app_bundle(&exe), Some(app.as_path()));
        assert_eq!(app_bundle(Path::new("/x/target/release/jojal-app")), None);
        let _ = fs::remove_dir_all(app.parent().unwrap());
    }

    #[test]
    fn eight_people_at_most_including_me() {
        let base = temp("people");
        let mut open: Vec<_> = (2..=MAX_PERSON)
            .map(|_| Home::open(base.clone(), true).unwrap())
            .collect();
        assert_eq!(open.last().unwrap().person, 8);
        let full = Home::open(base.clone(), true).err().unwrap().to_string();
        assert!(full.contains("7명까지만"), "{full}");
        open.remove(3);
        assert_eq!(Home::open(base.clone(), true).unwrap().person, 5);
        drop(open);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn log_folder_is_inside_the_persons_folder() {
        let base = temp("logdir");
        let home = Home::open(base.clone(), true).unwrap();
        assert_eq!(home.log_dir(), base.join("test-2").join("logs"));
        drop(home);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn folder_that_cannot_be_made_is_an_error() {
        let base = temp("blocked");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("file"), "").unwrap();
        assert!(Home::open(base.join("file"), false).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_second_app_keeps_writing_after_the_first() {
        let dir = temp("append");
        for text in ["하나", "둘"] {
            let mut log = LogFile::open(&dir, false).unwrap();
            write!(log, "{text} ").unwrap();
            log.flush().unwrap();
        }
        assert_eq!(
            fs::read_to_string(dir.join("jojal.log")).unwrap(),
            "하나 둘 "
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_line_that_just_fits_is_kept() {
        let dir = temp("fits");
        let mut log = LogFile::open(&dir, false).unwrap();
        assert_eq!(log.left, 10_485_760, "파일 하나에 10MB까지");
        log.left = 8;
        assert_eq!(log.write(b"12345678").unwrap(), 8);
        assert_eq!(log.write(b"9").unwrap(), 1, "넘쳐도 앱에는 쓴 것으로 알림");
        assert_eq!(
            fs::read_to_string(dir.join("jojal.log")).unwrap(),
            "12345678"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_packaged_app_knows_its_number_and_commit() {
        let build = Build::read("0.1.7 abc1234 1767340000");
        assert_eq!(build.shown(), "0.1.7", "사람이 보는 곳에는 번호만");
        assert_eq!(build.full(), "0.1.7 (abc1234)", "로그에는 커밋도");
        assert_eq!(build.built(), Some(1_767_340_000));
        let test = Build::read("0.1.8-test abc1234 1767340000");
        assert_eq!(test.shown(), "0.1.8-test", "올리지 않은 앱은 보면 안다");
    }

    #[test]
    fn a_hand_built_app_says_so() {
        let first = env!("CARGO_PKG_VERSION");
        for text in ["", "0.1.7", "0.1.7 abc1234", "0.1.7 abc1234 어제"] {
            let build = Build::read(text);
            assert_eq!(build.shown(), format!("{first} (직접 빌드)"), "{text:?}");
            assert_eq!(build.full(), build.shown(), "{text:?}");
            assert_eq!(build.built(), None, "업데이트하지 않는다: {text:?}");
        }
    }

    fn args(cmd: &Command) -> Vec<&Path> {
        cmd.get_args().map(Path::new).collect()
    }

    #[test]
    fn folder_is_opened_by_the_system() {
        let cmd = open_command(Path::new("/a b/logs"));
        assert_eq!(args(&cmd), [Path::new("/a b/logs")]);
        let program = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        assert_eq!(cmd.get_program(), program);
    }

    #[test]
    fn another_person_opens_as_a_new_app() {
        let (exe, base) = (Path::new("/x/jojal-app"), Path::new("/내 폴더"));
        let person = [Path::new("--home"), base, Path::new("--test-person")];
        let cmd = test_person_command(exe, base);
        assert_eq!(cmd.get_program(), exe);
        assert_eq!(args(&cmd), person);

        let app = temp("open").join("Jojal.app");
        fs::create_dir_all(app.join("Contents")).unwrap();
        fs::write(app.join("Contents/Info.plist"), "").unwrap();
        let cmd = test_person_command(&app.join("Contents/MacOS/Jojal"), base);
        assert_eq!(cmd.get_program(), "/usr/bin/open");
        let mut want = vec![Path::new("-n"), &app, Path::new("--args")];
        want.extend(person);
        assert_eq!(args(&cmd), want);
        let _ = fs::remove_dir_all(app.parent().unwrap());
    }

    #[test]
    fn missing_program_is_an_error() {
        assert!(spawn(&mut Command::new("/없는/프로그램")).is_err());
    }
}
