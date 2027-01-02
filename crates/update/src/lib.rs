//! 새 버전으로 바꾸기 (이슈 #227).
//!
//! GitHub 릴리스의 안내 파일([`NOTICE`])을 읽어 새 버전이 있는지 보고, 설치 파일을 받아 쓰던 앱과 바꾼다.
//! 안내 파일은 Mac 앱을 서명하는 열쇠로 서명돼 있고, 설치 파일의 크기와 SHA-256이 그 안에 적혀 있다.
//! 그래서 릴리스에 있는 파일이 바뀌어도 서명이 맞지 않으면 아무것도 깔지 않는다.
//! 안내 파일은 `packaging/update-notice.py`가 만든다.

#[cfg(target_os = "macos")]
pub mod mac;
mod source;

pub mod windows;

use std::fmt;

pub use source::{loopback, Offer, Os, Source, NOTICE, RELEASE};

/// 업데이트하지 못한 까닭. 자세한 것은 로그에 남기고, 앱은 종류만 보고 말한다.
#[derive(Debug)]
pub enum Problem {
    /// 접속하지 못했거나 받다가 끊겼다
    Network(String),
    /// 안내가 우리 것이 아니거나 알아볼 수 없다
    NotOurs(&'static str),
    /// 받은 파일이 안내와 다르다. 새 버전을 올리는 중일 수도 있다
    Different(String),
    /// 파일을 쓰지 못했다
    Disk(String),
    /// 앱이 바꿀 수 없는 자리에 있다 (디스크 이미지에서 바로 켠 때)
    Place(String),
    /// macOS가 다른 앱을 바꾸는 일로 보고 막았다 (시스템 설정의 앱 관리)
    Blocked(String),
    /// 바꾸지 못했다
    Install(String),
    /// 그만두라고 했다
    Stopped,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Network(e) => write!(f, "받지 못함: {e}"),
            Problem::NotOurs(e) => write!(f, "믿을 수 없는 안내: {e}"),
            Problem::Different(e) => write!(f, "안내와 다른 파일: {e}"),
            Problem::Disk(e) => write!(f, "저장하지 못함: {e}"),
            Problem::Place(e) => write!(f, "바꿀 수 없는 자리: {e}"),
            Problem::Blocked(e) => write!(f, "운영체제가 막음: {e}"),
            Problem::Install(e) => write!(f, "바꾸지 못함: {e}"),
            Problem::Stopped => f.write_str("그만둠"),
        }
    }
}

impl std::error::Error for Problem {}
