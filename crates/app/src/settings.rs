//! 앱이 기억하는 설정 (소리 장치). 신원 키 폴더의 `app.json`에 둔다.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "app.json";

/// 화면을 밝게 할지 어둡게 할지.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    Light,
    Dark,
    /// 운영체제를 따른다.
    /// 이 판이 모르는 테마도 이것으로 읽는다. 그래야 나머지 설정을 잃지 않는다.
    #[default]
    #[serde(other)]
    System,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// 고른 마이크 이름 (비어 있으면 기본 장치)
    pub microphone: String,
    /// 고른 스피커 이름 (비어 있으면 기본 장치)
    pub speaker: String,
    pub tone_mode: bool,
    pub theme: ThemeChoice,
    /// 고른 카메라 (비어 있으면 기본 카메라)
    pub camera: String,
    /// 얼굴에 크기와 fps를 보일지. 직접 고른 적이 없으면 비워 두고 파일에도 적지 않는다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera_stats: Option<bool>,
}

/// 고른 적이 없는 사람에게 얼굴의 크기와 fps를 보일지. 정식 버전부터는 끈다(#226).
const SHOW_CAMERA_STATS: bool = true;

impl AppSettings {
    pub fn shows_camera_stats(&self) -> bool {
        self.camera_stats.unwrap_or(SHOW_CAMERA_STATS)
    }

    /// 읽는다. 파일이 없거나 깨졌으면 기본값.
    pub fn load(dir: &Path) -> Self {
        fs::read_to_string(dir.join(FILE))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// 처음 여는 시험용 사람은 원래 사람의 장치를 그대로 쓴다.
    /// 마이크 하나를 둘이 쓰면 소리가 겹치므로 시험음을 켜 둔다.
    pub fn seed_test_person(base: &Path, dir: &Path) {
        if !dir.join(FILE).exists() {
            Self {
                tone_mode: true,
                ..Self::load(base)
            }
            .save(dir);
        }
    }

    /// 저장한다. 실패해도 통화에는 지장이 없으므로 로그만 남긴다.
    pub fn save(&self, dir: &Path) {
        let result = fs::create_dir_all(dir).and_then(|_| {
            let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
            fs::write(dir.join(FILE), json)
        });
        if let Err(e) = result {
            log::warn!("설정 저장 실패: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_missing_file() {
        let dir = std::env::temp_dir().join(format!("jojal-app-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(AppSettings::load(&dir), AppSettings::default());
        let s = AppSettings {
            microphone: "USB 마이크".into(),
            speaker: String::new(),
            tone_mode: true,
            theme: ThemeChoice::Dark,
            camera: "FaceTime".into(),
            camera_stats: Some(false),
        };
        s.save(&dir);
        assert_eq!(AppSettings::load(&dir), s);

        let test = dir.join("test-2");
        let base = AppSettings {
            tone_mode: false,
            ..s.clone()
        };
        base.save(&dir);
        AppSettings::seed_test_person(&dir, &test);
        assert_eq!(AppSettings::load(&test), s);
        // 두 번째부터는 시험용 사람이 고른 설정을 건드리지 않는다
        base.save(&test);
        AppSettings::seed_test_person(&dir, &test);
        assert_eq!(AppSettings::load(&test), base);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_or_old_files_do_not_stop_the_app() {
        let dir = crate::testing::TempDir::new();
        fs::write(dir.0.join(FILE), "{깨짐").unwrap();
        assert_eq!(AppSettings::load(&dir.0), AppSettings::default());
        // 예전 판이 쓴 파일에는 없는 칸이 있고, 이제 안 쓰는 서버 주소와 방 이름도 있다
        let old = r#"{"server_url":"ws://a","room":"우리방","microphone":"마이크"}"#;
        fs::write(dir.0.join(FILE), old).unwrap();
        let s = AppSettings::load(&dir.0);
        assert_eq!((s.microphone.as_str(), s.tone_mode), ("마이크", false));
        assert_eq!(s.theme, ThemeChoice::System, "테마를 고를 수 없던 판");
        assert_eq!(s.camera_stats, None);
        // 고른 적이 없으면 파일에도 적지 않는다. 그래야 나중에 기본을 바꿀 수 있다.
        s.save(&dir.0);
        let saved = fs::read_to_string(dir.0.join(FILE)).unwrap();
        assert!(!saved.contains("camera_stats"), "{saved}");
        // 다음 판이 새로 만든 테마를 모르더라도 나머지 설정은 읽는다
        let new = r#"{"theme":"sepia","microphone":"마이크","tone_mode":true}"#;
        fs::write(dir.0.join(FILE), new).unwrap();
        let s = AppSettings::load(&dir.0);
        assert_eq!((s.microphone.as_str(), s.tone_mode), ("마이크", true));
        assert_eq!(s.theme, ThemeChoice::System);
        // 폴더를 만들 수 없어도 멈추지 않는다
        s.save(&dir.0.join(FILE));
        assert_eq!(AppSettings::load(&dir.0), s);
    }
}
