//! 운영체제 알림 (전화, 친구 요청). 앱 창이 뒤에 있어도 알 수 있게 띄운다.
//!
//! 앱 안의 알림 줄이 기본이고, 이것은 거드는 것이다. 그래서 띄우지 못해도 기록만 남긴다.
//! 받은 글(닉네임)은 명령이 아니라 인자로만 넘긴다.

/// 알림을 띄운다. 오래 걸릴 수 있어 따로 도는 스레드에서 한다. 바로 돌아온다.
pub fn show(title: impl Into<String>, body: impl Into<String>) {
    let (title, body) = (title.into(), body.into());
    std::thread::spawn(move || {
        if let Err(e) = send(&title, &body) {
            log::warn!("알림을 띄우지 못함: {e}");
        }
    });
}

/// macOS: 앱 묶음(Jojal.app) 없이 실행해도 되는 `osascript`를 쓴다.
/// 알림 설정에는 "스크립트 편집기"로 나온다.
#[cfg(target_os = "macos")]
fn send(title: &str, body: &str) -> Result<(), String> {
    const SCRIPT: &str = "on run argv\n\
        display notification (item 3 of argv) with title (item 2 of argv) sound name \"Ping\"\n\
        end run";
    // 옵션이 아닌 첫 인자 뒤부터는 옵션으로 읽지 않는다. 그래서 `-`로 시작하는 이름도 글로만 쓰인다.
    run(std::process::Command::new("/usr/bin/osascript").args(["-e", SCRIPT, "jojal", title, body]))
}

/// Windows: 설치 프로그램으로 등록한 앱이 아니어서 알림 센터에는 PowerShell 이름으로 나온다.
#[cfg(target_os = "windows")]
fn send(title: &str, body: &str) -> Result<(), String> {
    use tauri_winrt_notification::{LoopableSound, Sound, Toast};
    Toast::new(Toast::POWERSHELL_APP_ID)
        .title(title)
        .text1(body)
        .sound(Some(Sound::Single(LoopableSound::Call)))
        .show()
        .map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn send(title: &str, body: &str) -> Result<(), String> {
    run(std::process::Command::new("notify-send").args(["--app-name=Jojal", "--", title, body]))
}

#[cfg(not(target_os = "windows"))]
fn run(cmd: &mut std::process::Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    /// 실제 알림을 띄워 본다. 화면이 있는 기기에서만: `JOJAL_NOTIFY_TEST=1 cargo test -p jojal-app notification`
    #[test]
    fn real_notification() {
        if std::env::var_os("JOJAL_NOTIFY_TEST").is_none() {
            return;
        }
        super::send("동균 님의 전화 \"시험\"", "Jojal에서 받을 수 있어요").unwrap();
        super::send("-l 님의 전화", "-e").unwrap();
    }
}
