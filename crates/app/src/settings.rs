//! 앱이 기억하는 설정 (서버 주소, 방 이름, 장치). 신원 키 폴더의 `app.json`에 둔다.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "app.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub server_url: String,
    pub room: String,
    /// 고른 마이크 이름 (비어 있으면 기본 장치)
    pub microphone: String,
    /// 고른 스피커 이름 (비어 있으면 기본 장치)
    pub speaker: String,
    pub tone_mode: bool,
}

impl AppSettings {
    /// 읽는다. 파일이 없거나 깨졌으면 기본값.
    pub fn load(dir: &Path) -> Self {
        fs::read_to_string(dir.join(FILE))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// 처음 여는 시험용 사람은 원래 사람의 서버 주소와 방 이름을 그대로 쓴다.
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
            server_url: "ws://192.168.0.10:8787".into(),
            room: "우리방".into(),
            microphone: "USB 마이크".into(),
            speaker: String::new(),
            tone_mode: true,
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
        // 예전 판이 쓴 파일에는 없는 칸이 있다
        fs::write(dir.0.join(FILE), r#"{"room":"우리방","모르는칸":1}"#).unwrap();
        let s = AppSettings::load(&dir.0);
        assert_eq!((s.room.as_str(), s.tone_mode), ("우리방", false));
        // 폴더를 만들 수 없어도 멈추지 않는다
        s.save(&dir.0.join(FILE));
        assert_eq!(AppSettings::load(&dir.0), s);
    }
}
