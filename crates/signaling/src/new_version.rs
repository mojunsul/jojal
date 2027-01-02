//! 새 판이 나왔다는 신호를 서버 PC의 업데이트에 넘긴다 (#256).
//!
//! GitHub Actions가 릴리스를 올린 뒤 공개 주소의 [`PATH`]로 접속한다. 누구나 보낼 수 있는 신호라서 담긴 것은
//! 읽지 않고, 빈 파일 하나만 만든다. 그러면 systemd가 `jojal-server auto run`을 불러 정해진 릴리스의
//! 서명된 안내를 확인한다. 이 서버에는 무엇을 설치할 권한이 없고, 확인 횟수는 부른 쪽이 1분에 한 번으로 묶는다.

use std::path::PathBuf;

use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;

const PATH: &str = "/new-version";
/// 신호를 받았다는 답. 옛 서버나 자동 업데이트를 끈 서버는 보통 접속처럼 답하므로 이것으로 가려낸다.
const HEADER: &str = "Jojal-New-Version";

/// 신호를 받았을 때 쓸 파일들.
#[derive(Debug, Clone)]
pub struct UpdateSignal {
    /// 신호를 받으면 만들 빈 파일. 업데이트가 시작할 때 지운다.
    pub wanted: PathBuf,
    /// 자동 업데이트를 켜 두었으면 있는 파일. 없으면 신호를 보통 접속으로 본다.
    pub enabled: PathBuf,
}

pub(crate) enum Knock {
    /// 신호가 아닌 보통 접속
    No,
    /// 신호를 받아 적었다
    Kept,
    /// 신호인데 적지 못했다
    Lost,
}

impl UpdateSignal {
    /// 이 접속이 신호면 적고, 받았다는 답을 `response`에 붙인다.
    pub(crate) fn listen(&self, request: &Request, response: &mut Response) -> Knock {
        if request.uri().path() != PATH || !self.enabled.exists() {
            return Knock::No;
        }
        if let Err(e) = std::fs::write(&self.wanted, "") {
            log::error!("새 판 신호를 적지 못함 ({}): {e}", self.wanted.display());
            return Knock::Lost;
        }
        let ok = HeaderValue::from_static("ok");
        response.headers_mut().insert(HEADER, ok);
        Knock::Kept
    }
}
