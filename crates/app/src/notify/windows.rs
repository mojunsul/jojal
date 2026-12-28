//! Windows: 토스트 알림. 설치 프로그램이 없어도 이름과 아이콘이 나오게 앱 ID를 등록한다.
//!
//! PC에 남기는 것은 둘이다 (지우는 법은 README).
//! - 레지스트리 `HKEY_CURRENT_USER\Software\Classes\AppUserModelId\io.github.mojunsul.jojal`의 이름과 아이콘 위치
//! - 아이콘 그림 `%LOCALAPPDATA%\jojal\icon.png`

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::{fs, io, ptr};

use tauri_winrt_notification::{LoopableSound, Sound, Toast};
use windows_sys::core::w;
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_NODEFAULT, SND_SYSTEM};
use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};

use super::{Style, APP_ID};

/// 앱 아이콘과 같은 그림. 앱 아이콘이 바뀌면 알림도 바뀐다.
const ICON: &[u8] = include_bytes!("../../assets/icon.png");

type OnClick = Arc<dyn Fn() + Send + Sync>;
static ON_CLICK: OnceLock<OnClick> = OnceLock::new();

pub fn prepare(on_click: impl Fn() + Send + Sync + 'static) {
    let _ = ON_CLICK.set(Arc::new(on_click));
    match icon_path().and_then(|icon| register(APP_ID, &icon)) {
        Ok(()) => log::info!("시스템 알림: 이름과 아이콘을 등록함"),
        Err(e) => log::warn!("시스템 알림: 이름과 아이콘을 등록하지 못함 ({e})"),
    }
}

fn icon_path() -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?;
    Ok(PathBuf::from(base).join("jojal").join("icon.png"))
}

/// 알림 센터에 보일 이름과 아이콘을 적는다. 켤 때마다 같은 자리에 다시 적는다.
fn register(app_id: &str, icon: &Path) -> io::Result<()> {
    if fs::read(icon).ok().as_deref() != Some(ICON) {
        fs::create_dir_all(icon.parent().unwrap_or(icon))?;
        fs::write(icon, ICON)?;
    }
    let key = format!("Software\\Classes\\AppUserModelId\\{app_id}");
    set_value(&key, "DisplayName", "Jojal")?;
    set_value(&key, "IconUri", &icon.to_string_lossy())
}

fn set_value(key: &str, name: &str, value: &str) -> io::Result<()> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name, value) = (wide(key), wide(name), wide(value));
    // SAFETY: 세 글 모두 0으로 끝나고 부르는 동안 살아 있다. 길이는 바이트로, 끝의 0까지 센다.
    let code = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            size_of_val(value.as_slice()) as u32,
        )
    };
    match code {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

pub fn send(title: &str, body: &str, style: Style) -> Result<(), String> {
    if style == Style::SoundOnly {
        return play_sound();
    }
    Toast::new(APP_ID)
        .title(title)
        .text1(body)
        .sound(Some(Sound::Single(LoopableSound::Call)))
        .on_activated(|_| {
            if let Some(on_click) = ON_CLICK.get() {
                on_click();
            }
            Ok(())
        })
        .show()
        .map_err(|e| e.to_string())
}

/// 토스트와 같은 소리(소리 설정의 "수신 전화")를 낸다. 알림용 스레드에서 부르므로 끝까지 기다린다.
fn play_sound() -> Result<(), String> {
    // SAFETY: 이름은 0으로 끝나는 상수이고, 모듈 핸들은 이 방식에서 쓰지 않는다.
    let played = unsafe {
        PlaySoundW(
            w!("Notification.Looping.Call"),
            ptr::null_mut(),
            SND_ALIAS | SND_NODEFAULT | SND_SYSTEM,
        )
    };
    if played == 0 {
        return Err("소리를 내지 못함".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::testing::TempDir;

    /// `reg.exe`로 읽은 값. 없으면 `None`.
    fn read(key: &str, name: &str) -> Option<String> {
        let out = Command::new("reg")
            .args(["query", key, "/v", name])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        Some(text.split_once("REG_SZ")?.1.trim().to_owned())
    }

    #[test]
    fn registers_the_name_and_the_app_icon() {
        let id = format!("{APP_ID}.test{}", std::process::id());
        let key = format!("HKCU\\Software\\Classes\\AppUserModelId\\{id}");
        let dir = TempDir::new();
        let icon = dir.0.join("jojal").join("icon.png");
        register(&id, &icon).unwrap();
        assert_eq!(read(&key, "DisplayName").as_deref(), Some("Jojal"));
        assert_eq!(read(&key, "IconUri").as_deref(), icon.to_str());
        assert_eq!(fs::read(&icon).unwrap(), ICON);

        // 새 판에서 아이콘이 바뀌면 고쳐 적는다
        fs::write(&icon, "예전 아이콘").unwrap();
        register(&id, &icon).unwrap();
        assert_eq!(fs::read(&icon).unwrap(), ICON);
        let _ = Command::new("reg").args(["delete", &key, "/f"]).output();
    }

    /// 실제 알림을 띄우고 소리를 내 본다. 화면이 있는 기기에서만: `JOJAL_NOTIFY_TEST=1 cargo test -p jojal-app notification`
    #[test]
    fn real_notification() {
        if std::env::var_os("JOJAL_NOTIFY_TEST").is_none() {
            return;
        }
        prepare(|| {});
        send(
            "동균 님의 전화 \"<b>시험</b>\"",
            "Jojal에서 받을 수 있어요",
            Style::Banner,
        )
        .unwrap();
        if let Err(e) = send("", "", Style::SoundOnly) {
            println!("소리 장치가 없는 컴퓨터일 수 있음: {e}");
        }
    }
}
