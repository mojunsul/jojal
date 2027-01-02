//! 새 판이 나왔다는 신호를 받으면 서버 PC의 업데이트를 부르는 파일을 만드는지 본다 (#256).

use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt;
use jojal_signaling::{serve, ServerConfig, UpdateSignal};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

struct Setup {
    url: String,
    wanted: PathBuf,
    enabled: PathBuf,
    _dir: tempfile::TempDir,
}

/// `on`이면 서버 PC에서 자동 업데이트를 켠 것과 같다.
async fn start(on: bool, config: ServerConfig) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let (wanted, enabled) = (dir.path().join("wanted"), dir.path().join("auto"));
    if on {
        std::fs::write(&enabled, "").unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let config = ServerConfig {
        update_signal: Some(UpdateSignal {
            wanted: wanted.clone(),
            enabled: enabled.clone(),
        }),
        ..config
    };
    tokio::spawn(serve(listener, config));
    Setup {
        url,
        wanted,
        enabled,
        _dir: dir,
    }
}

/// 신호를 보내고 답의 헤더와, 그 뒤에 온 첫 메시지를 돌려준다.
async fn knock(url: &str, path: &str) -> (Option<String>, Option<Message>) {
    let mut request = format!("{url}{path}").into_client_request().unwrap();
    let from = "203.0.113.9".parse().unwrap();
    request.headers_mut().insert("CF-Connecting-IP", from);
    let (mut ws, reply) = tokio_tungstenite::connect_async(request).await.unwrap();
    let header = reply.headers().get("Jojal-New-Version");
    let header = header.map(|v| v.to_str().unwrap().to_owned());
    let next = timeout(Duration::from_secs(5), ws.next()).await;
    let next = next.expect("서버가 답도 없고 닫지도 않음");
    (header, next.and_then(Result::ok))
}

fn challenged(msg: &Option<Message>) -> bool {
    matches!(msg, Some(Message::Text(t)) if t.as_str().contains("challenge"))
}

#[tokio::test]
async fn a_signal_asks_for_a_check_and_nothing_more() {
    let s = start(true, ServerConfig::default()).await;
    // 평소 접속은 신호가 아니다
    let (header, first) = knock(&s.url, "/").await;
    assert!(header.is_none() && challenged(&first), "{first:?}");
    assert!(!s.wanted.exists());

    // 신호를 받으면 답하기 전에 파일이 있고, 통화용 접속으로 이어지지 않는다
    let (header, next) = knock(&s.url, "/new-version").await;
    assert_eq!(header.as_deref(), Some("ok"));
    assert!(!challenged(&next), "{next:?}");
    // 신호에 무엇을 적어 보내도 파일에는 아무것도 남지 않는다
    assert_eq!(std::fs::read(&s.wanted).unwrap(), b"");
    std::fs::remove_file(&s.wanted).unwrap();
    knock(&s.url, "/new-version?run=rm").await;
    assert_eq!(std::fs::read(&s.wanted).unwrap(), b"");
}

#[tokio::test]
async fn without_auto_update_the_signal_is_an_ordinary_visit() {
    let s = start(false, ServerConfig::default()).await;
    let (header, first) = knock(&s.url, "/new-version").await;
    assert!(header.is_none() && challenged(&first), "{first:?}");
    assert!(!s.wanted.exists());
    // 서버를 다시 켜지 않아도 켜고 끈 것이 바로 통한다
    std::fs::write(&s.enabled, "").unwrap();
    assert!(knock(&s.url, "/new-version").await.0.is_some());
    assert!(s.wanted.exists());
}

/// 파일을 못 만들었는데 받았다고 하면 Actions가 실패를 알 수 없다.
#[tokio::test]
async fn a_signal_that_cannot_be_kept_is_refused() {
    let s = start(true, ServerConfig::default()).await;
    std::fs::create_dir(&s.wanted).unwrap();
    let refused = tokio_tungstenite::connect_async(format!("{}/new-version", s.url)).await;
    assert!(
        matches!(&refused, Err(Error::Http(r)) if r.status() == 503),
        "{refused:?}"
    );
}

/// 신호를 쏟아부어도 한 주소의 접속 상한에 걸린다.
#[tokio::test]
async fn signals_count_against_the_visitor() {
    let config = ServerConfig {
        cloudflare_tunnel: true,
        per_address_connections: 0,
        ..ServerConfig::default()
    };
    let s = start(true, config).await;
    let mut request = format!("{}/new-version", s.url)
        .into_client_request()
        .unwrap();
    let from = "203.0.113.9".parse().unwrap();
    request.headers_mut().insert("CF-Connecting-IP", from);
    let refused = tokio_tungstenite::connect_async(request).await;
    assert!(
        matches!(&refused, Err(Error::Http(r)) if r.status() == 429),
        "{refused:?}"
    );
    assert!(!s.wanted.exists());
}
