//! Mac: 받은 디스크 이미지의 앱을 쓰던 앱 옆에 풀어 놓고, 둘의 자리를 한 번에 맞바꾼다.
//!
//! 맞바꾸기 전까지 쓰던 앱은 건드리지 않는다. 그래서 언제 꺼져도 쓰던 앱이나 새 앱 가운데 하나가 온전히 있다.
//! 앱이 직접 받은 파일에는 "인터넷에서 받음" 표시가 붙지 않아서, 새 앱을 열 때 "그래도 열기"를 다시 묻지 않는다.
//! 대신 안내의 서명으로 우리가 올린 파일인지 먼저 확인했다.

use std::ffi::{CString, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use crate::Problem;

/// 새 앱을 풀어 두는 이름. 같은 폴더라야 자리를 맞바꿀 수 있다. 점으로 시작해서 Finder에 보이지 않는다.
const STAGED: &str = ".Jojal-update.app";

/// 실행 파일이 든 앱 묶음. 바꿀 수 없는 자리에 있으면 [`Problem::Place`].
pub fn place(exe: &Path) -> Result<PathBuf, Problem> {
    let app = exe
        .ancestors()
        .nth(3)
        .filter(|app| app.join("Contents/Info.plist").exists())
        .ok_or_else(|| Problem::Place(format!("앱 묶음이 아님: {}", exe.display())))?;
    // 디스크 이미지나 받은 폴더에서 바로 켜면 macOS가 읽기만 되는 곳에서 돌린다.
    let text = app.to_string_lossy();
    if text.contains("/AppTranslocation/") || text.starts_with("/Volumes/") {
        return Err(Problem::Place(text.into_owned()));
    }
    Ok(app.to_path_buf())
}

/// 디스크 이미지에 든 앱을 `app` 옆에 풀고 서명이 온전한지 본다.
pub fn stage(dmg: &Path, app: &Path) -> Result<PathBuf, Problem> {
    let staged = app.with_file_name(STAGED);
    remove(&staged)?;
    let disk = dmg.with_extension("disk");
    fs::create_dir_all(&disk).map_err(install)?;
    run(Command::new("/usr/bin/hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-noautoopen",
            "-readonly",
            "-mountpoint",
        ])
        .arg(&disk)
        .arg(dmg))?;
    let copied = run(Command::new("/usr/bin/ditto")
        .arg(disk.join("Jojal.app"))
        .arg(&staged));
    detach(&disk);
    let checked = copied.and_then(|_| check(&staged, app));
    if checked.is_err() {
        let _ = remove(&staged);
    }
    checked.map(|_| staged)
}

fn check(staged: &Path, app: &Path) -> Result<(), Problem> {
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(staged))?;
    // 같아야 macOS가 허용한 마이크, 카메라, 화면 기록을 이어 준다. 달라도 우리가 올린 앱이므로 바꾸기는 한다.
    if requirement(staged) != requirement(app) {
        log::warn!("새 앱의 서명 요구사항이 달라서 권한을 다시 물을 수 있음");
    }
    Ok(())
}

fn requirement(app: &Path) -> Option<Vec<u8>> {
    run(Command::new("/usr/bin/codesign")
        .args(["--display", "--requirements", "-"])
        .arg(app))
    .ok()
    .map(|out| out.stdout)
}

fn detach(disk: &Path) {
    for _ in 0..5 {
        let done = run(Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force"])
            .arg(disk));
        match done {
            Ok(_) => return,
            Err(e) => log::warn!("디스크 이미지를 닫지 못함: {e}"),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// 새 앱과 쓰던 앱의 자리를 한 번에 맞바꾼다. 쓰던 앱은 숨은 이름으로 남고, 다음에 켤 때 [`clean`]이 지운다.
pub fn swap(staged: &Path, app: &Path) -> Result<(), Problem> {
    // 새 앱의 내용이 디스크에 다 적힌 다음에 바꾼다. 그래야 바로 전원이 꺼져도 온전하다.
    run(&mut Command::new("/bin/sync"))?;
    exchange(staged, app).map_err(denied)
}

#[allow(unsafe_code)]
fn exchange(a: &Path, b: &Path) -> io::Result<()> {
    let (a, b) = (
        CString::new(a.as_os_str().as_bytes())?,
        CString::new(b.as_os_str().as_bytes())?,
    );
    // SAFETY: 둘 다 부르는 동안 살아 있는, 0으로 끝나는 글자다. 함수는 읽기만 하고 간직하지 않는다.
    match unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// 이 앱이 꺼지면 새 앱을 연다. 기다리는 일은 작은 셸이 맡아서 이 앱은 바로 닫을 수 있다.
pub fn reopen_when_closed(app: &Path, args: &[OsString]) -> Result<(), Problem> {
    reopen_after(std::process::id(), Path::new("/usr/bin/open"), app, args)
}

fn reopen_after(pid: u32, open: &Path, app: &Path, args: &[OsString]) -> Result<(), Problem> {
    const SCRIPT: &str = r#"pid=$1 open=$2 app=$3; shift 3
while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done
exec "$open" -n "$app" --args "$@""#;
    Command::new("/bin/sh")
        .args(["-c", SCRIPT, "jojal-update"])
        .arg(pid.to_string())
        .arg(open)
        .arg(app)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(install)
}

/// 지난 업데이트가 남긴 것을 지운다.
pub fn clean(app: &Path) {
    if let Err(e) = remove(&app.with_file_name(STAGED)) {
        log::warn!("예전 앱을 지우지 못함: {e}");
    }
}

fn remove(dir: &Path) -> Result<(), Problem> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(denied(e)),
        _ => Ok(()),
    }
}

fn run(command: &mut Command) -> Result<Output, Problem> {
    let out = command.stdin(Stdio::null()).output().map_err(install)?;
    if out.status.success() {
        return Ok(out);
    }
    let why = String::from_utf8_lossy(&out.stderr);
    let why = format!(
        "{}: {}",
        command.get_program().to_string_lossy(),
        why.trim()
    );
    Err(if why.contains(NOT_PERMITTED) {
        Problem::Blocked(why)
    } else {
        Problem::Install(why)
    })
}

/// 권한이 아니라 macOS의 보호 기능(앱 관리)이 막았을 때의 오류 글 (EPERM)
const NOT_PERMITTED: &str = "Operation not permitted";

fn denied(e: io::Error) -> Problem {
    match e.raw_os_error() {
        Some(libc::EPERM) => Problem::Blocked(e.to_string()),
        _ => install(e),
    }
}

fn install(e: impl std::fmt::Display) -> Problem {
    Problem::Install(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 임시 서명한 아주 작은 앱
    fn app(at: &Path, text: &str) {
        let contents = at.join("Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::create_dir_all(contents.join("Resources")).unwrap();
        fs::copy("/usr/bin/true", contents.join("MacOS/Jojal")).unwrap();
        fs::write(contents.join("Resources/which"), text).unwrap();
        let plist = r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>Jojal</string><key>CFBundleIdentifier</key><string>test.jojal</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>"#;
        fs::write(contents.join("Info.plist"), plist).unwrap();
        run(Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(at))
        .unwrap();
    }

    fn which(app: &Path) -> String {
        fs::read_to_string(app.join("Contents/Resources/which")).unwrap()
    }

    fn image(folder: &Path, dmg: &Path) {
        for _ in 0..5 {
            let made = run(Command::new("/usr/bin/hdiutil")
                .args(["create", "-quiet", "-ov", "-fs", "HFS+", "-srcfolder"])
                .arg(folder)
                .arg(dmg));
            if made.is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        panic!("디스크 이미지를 만들지 못함");
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_new_app_takes_the_place_of_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let (apps, disk) = (dir.path().join("앱 폴더"), dir.path().join("disk"));
        let mine = apps.join("Jojal.app");
        app(&mine, "쓰던 앱");
        app(&disk.join("Jojal.app"), "새 앱");
        let dmg = dir.path().join("Jojal-mac.dmg");
        image(&disk, &dmg);

        // 지난번에 하다 만 것이 남아 있어도 된다
        fs::create_dir_all(apps.join(STAGED).join("old")).unwrap();
        let staged = stage(&dmg, &mine).unwrap();
        assert_eq!(which(&mine), "쓰던 앱", "아직 바꾸지 않는다");
        assert!(
            !dir.path().join("Jojal-mac.disk/Jojal.app").exists(),
            "닫음"
        );
        swap(&staged, &mine).unwrap();
        assert_eq!(which(&mine), "새 앱");
        assert_eq!(names(&apps), [STAGED, "Jojal.app"]);
        clean(&mine);
        assert_eq!(names(&apps), ["Jojal.app"]);
        run(Command::new("/usr/bin/codesign").arg("--verify").arg(&mine)).unwrap();
    }

    #[test]
    fn a_broken_app_or_image_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (apps, disk) = (dir.path().join("apps"), dir.path().join("disk"));
        let mine = apps.join("Jojal.app");
        app(&mine, "쓰던 앱");
        let dmg = dir.path().join("Jojal-mac.dmg");
        fs::write(&dmg, "디스크 이미지가 아님").unwrap();
        assert!(matches!(stage(&dmg, &mine), Err(Problem::Install(_))));
        // 서명한 뒤에 바뀐 앱
        app(&disk.join("Jojal.app"), "새 앱");
        fs::write(disk.join("Jojal.app/Contents/Resources/which"), "바뀜").unwrap();
        image(&disk, &dmg);
        assert!(matches!(stage(&dmg, &mine), Err(Problem::Install(_))));
        assert_eq!(which(&mine), "쓰던 앱");
        assert_eq!(names(&apps), ["Jojal.app"]);
        // 맞바꿀 것이 없으면 그대로다
        assert!(swap(&apps.join(STAGED), &mine).is_err());
        assert_eq!(which(&mine), "쓰던 앱");
    }

    #[test]
    fn only_an_app_in_a_folder_can_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        for (folder, ok) in [("앱", true), ("d/AppTranslocation/1", false)] {
            let mine = dir.path().join(folder).join("Jojal.app");
            app(&mine, "");
            let got = place(&mine.join("Contents/MacOS/Jojal"));
            assert_eq!(got.ok(), ok.then_some(mine), "{folder}");
        }
        assert!(matches!(
            place(Path::new("/x/target/release/jojal-app")),
            Err(Problem::Place(_))
        ));
    }

    #[test]
    fn being_blocked_by_macos_is_told_apart() {
        let blocked = denied(io::Error::from_raw_os_error(libc::EPERM));
        assert!(matches!(blocked, Problem::Blocked(_)), "{blocked:?}");
        let other = denied(io::Error::from_raw_os_error(libc::EACCES));
        assert!(matches!(other, Problem::Install(_)), "{other:?}");
        let script = |text: &str| {
            run(Command::new("/bin/sh").args(["-c", &format!("echo '{text}' >&2; exit 1")]))
                .unwrap_err()
        };
        let blocked = script("ditto: /Applications/x: Operation not permitted");
        assert!(matches!(blocked, Problem::Blocked(_)), "{blocked:?}");
        let other = script("ditto: No space left on device");
        assert!(matches!(other, Problem::Install(_)), "{other:?}");
    }

    #[test]
    fn it_opens_only_after_the_old_one_is_gone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (open, said) = (dir.path().join("open"), dir.path().join("said"));
        let script = format!("#!/bin/sh\nprintf '%s|' \"$@\" > '{}'\n", said.display());
        fs::write(&open, script).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
        let mut old = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let args = ["--home".into(), "/내 폴더/a b".into()];
        reopen_after(old.id(), &open, Path::new("/앱/Jojal.app"), &args).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        assert!(!said.exists(), "켜져 있는 동안에는 열지 않는다");
        old.kill().unwrap();
        old.wait().unwrap();
        for _ in 0..100 {
            if fs::read_to_string(&said).is_ok_and(|s| s.ends_with('|')) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            fs::read_to_string(&said).unwrap(),
            "-n|/앱/Jojal.app|--args|--home|/내 폴더/a b|"
        );
    }
}
