//! 방에 들어온 앱에 알려 줄 STUN/TURN 서버.
//!
//! 앱에 주소를 박아 두지 않으므로 서버 PC의 설정만 바꾸면 모든 앱이 따라온다. TURN은 고정 비밀번호
//! 대신 coturn의 `use-auth-secret` 방식으로, 정해진 시간만 쓸 수 있는 비밀번호를 만들어 준다.

use std::fmt;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use jojal_protocol::wire::IceServer;
use jojal_protocol::PublicKey;
use sha1::Sha1;

/// 임시 비밀번호를 쓸 수 있는 시간. 긴 통화 중에도 끊기지 않을 만큼 둔다.
const TURN_LIFETIME: Duration = Duration::from_secs(12 * 3600);

/// STUN/TURN 설정. 비어 있으면 아무것도 알려 주지 않는다.
#[derive(Clone, Default)]
pub struct IceConfig {
    /// 예: `stun:stun.cloudflare.com:3478`
    pub stun: Vec<String>,
    /// 예: `turn:turn.example.com:3478`
    pub turn: Vec<String>,
    /// coturn의 `static-auth-secret`과 같은 값. 비어 있으면 TURN을 알려 주지 않는다.
    pub turn_secret: String,
}

impl fmt::Debug for IceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IceConfig")
            .field("stun", &self.stun)
            .field("turn", &self.turn)
            .field("turn_secret", &"(숨김)")
            .finish()
    }
}

impl IceConfig {
    /// `peer`에게 알려 줄 목록. `now`는 유닉스 초.
    pub(crate) fn servers(&self, peer: &PublicKey, now: u64) -> Vec<IceServer> {
        let mut servers = vec![];
        if !self.stun.is_empty() {
            servers.push(IceServer {
                urls: self.stun.clone(),
                username: String::new(),
                credential: String::new(),
            });
        }
        if !self.turn.is_empty() && !self.turn_secret.is_empty() {
            // coturn은 `끝나는 시각:이름` 모양을 읽어, 시각이 지나면 거절하고 이름마다 사용량을 센다.
            let who: String = peer.to_string().chars().take(12).collect();
            let username = format!("{}:{who}", now + TURN_LIFETIME.as_secs());
            servers.push(IceServer {
                urls: self.turn.clone(),
                credential: password(&self.turn_secret, &username),
                username,
            });
        }
        servers
    }
}

/// coturn이 확인하는 비밀번호: `base64(HMAC-SHA1(비밀 값, 사용자 이름))`.
fn password(secret: &str, username: &str) -> String {
    let mut mac =
        Hmac::<Sha1>::new_from_slice(secret.as_bytes()).expect("HMAC 키는 길이를 가리지 않음");
    mac.update(username.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojal_protocol::Identity;

    fn key() -> PublicKey {
        Identity::generate().unwrap().public_key()
    }

    #[test]
    fn nothing_is_announced_unless_configured() {
        assert!(IceConfig::default().servers(&key(), 0).is_empty());
        // 비밀 값이 없는 TURN은 쓸 수 없으므로 알려 주지 않는다.
        let no_secret = IceConfig {
            turn: vec!["turn:a:1".into()],
            ..IceConfig::default()
        };
        assert!(no_secret.servers(&key(), 0).is_empty());
    }

    #[test]
    fn password_matches_the_turn_rest_scheme() {
        // Python으로 따로 계산한 값: base64(hmac_sha1("north", "1800043200:abc"))
        assert_eq!(
            password("north", "1800043200:abc"),
            "d9DIk9IPstNbfVMGE7WfDZCbtic="
        );
    }

    #[test]
    fn turn_password_expires_and_belongs_to_the_peer() {
        let config = IceConfig {
            stun: vec!["stun:a:1".into(), "stun:b:1".into()],
            turn: vec!["turn:a:1".into()],
            turn_secret: "north".into(),
        };
        let (a, b, now) = (key(), key(), 1_800_000_000);
        let got = config.servers(&a, now);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].urls, ["stun:a:1", "stun:b:1"]);
        assert_eq!((&got[0].username[..], &got[0].credential[..]), ("", ""));
        assert_eq!(got[1].urls, ["turn:a:1"]);
        let (expires, who) = got[1].username.split_once(':').unwrap();
        assert_eq!(expires, "1800043200", "12시간 뒤까지");
        assert!(!who.is_empty() && !who.contains(':'));
        assert_eq!(got[1].credential, password("north", &got[1].username));
        assert_ne!(got[1].username, config.servers(&b, now)[1].username);
    }

    #[test]
    fn the_secret_is_never_printed_or_sent() {
        let config = IceConfig {
            turn: vec!["turn:a:1".into()],
            turn_secret: "비밀 값".into(),
            ..IceConfig::default()
        };
        let sent = serde_json::to_string(&config.servers(&key(), 0)).unwrap();
        assert!(
            sent.contains("turn:a:1") && !sent.contains("비밀 값"),
            "{sent}"
        );
        let server = crate::ServerConfig {
            ice: config,
            ..crate::ServerConfig::default()
        };
        let printed = format!("{server:?}");
        assert!(!printed.contains("비밀 값") && printed.contains("turn:a:1"));
    }
}
