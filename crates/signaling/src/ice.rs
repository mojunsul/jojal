//! 방에 들어온 앱에 알려 줄 STUN/TURN 서버.
//!
//! 앱에 주소를 박아 두지 않으므로 서버 PC의 설정만 바꾸면 모든 앱이 따라온다. TURN은 고정 비밀번호
//! 대신 coturn의 `use-auth-secret` 방식으로, 정해진 시간만 쓸 수 있는 비밀번호를 만들어 준다.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};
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
    /// 이 컴퓨터에서 도는 TURN의 포트. 바깥에서 본 주소는 `stun`에 물어 알아낸다 ([`crate::ask`]).
    pub turn_port: Option<u16>,
    /// coturn의 `static-auth-secret`과 같은 값. 비어 있으면 TURN을 알려 주지 않는다.
    pub turn_secret: String,
}

impl fmt::Debug for IceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IceConfig")
            .field("stun", &self.stun)
            .field("turn", &self.turn)
            .field("turn_port", &self.turn_port)
            .field("turn_secret", &"(숨김)")
            .finish()
    }
}

impl IceConfig {
    /// coturn에 알려 줄 이름. coturn은 이 이름마다 쓰는 자리를 센다.
    ///
    /// 키는 얼마든지 새로 만들 수 있으므로 인터넷 주소(`from`)로 정한다. 주소가 그대로 보이지 않게
    /// 비밀 값과 섞는다. 집 안에서 왔으면 주소로 가를 수 없어 키를 쓴다.
    pub(crate) fn name(&self, from: Option<IpAddr>, peer: &PublicKey) -> String {
        let name = match from {
            Some(ip) => password(&self.turn_secret, &format!("주소 {ip}")),
            None => peer.to_string(),
        };
        name.chars().take(12).collect()
    }

    /// `who`에게 알려 줄 목록. `here`는 이 컴퓨터가 바깥에서 보이는 주소, `now`는 유닉스 초.
    pub(crate) fn servers(&self, here: Option<Ipv4Addr>, who: &str, now: u64) -> Vec<IceServer> {
        let mut servers = vec![];
        if !self.stun.is_empty() {
            servers.push(IceServer {
                urls: self.stun.clone(),
                username: String::new(),
                credential: String::new(),
            });
        }
        let mut turn = self.turn.clone();
        if let (Some(ip), Some(port)) = (here, self.turn_port) {
            turn.push(format!("turn:{ip}:{port}"));
        }
        if !turn.is_empty() && !self.turn_secret.is_empty() {
            // coturn은 `끝나는 시각:이름` 모양을 읽어, 시각이 지나면 거절하고 이름마다 사용량을 센다.
            let username = format!("{}:{who}", now + TURN_LIFETIME.as_secs());
            servers.push(IceServer {
                urls: turn,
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
        assert!(IceConfig::default().servers(None, "a", 0).is_empty());
        // 비밀 값이 없는 TURN은 쓸 수 없으므로 알려 주지 않는다.
        let no_secret = IceConfig {
            turn: vec!["turn:a:1".into()],
            ..IceConfig::default()
        };
        assert!(no_secret.servers(None, "a", 0).is_empty());
        let no_secret = IceConfig {
            turn_port: Some(1),
            ..IceConfig::default()
        };
        let here = Some(Ipv4Addr::new(203, 0, 113, 1));
        assert!(no_secret.servers(here, "a", 0).is_empty());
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
            ..IceConfig::default()
        };
        let got = config.servers(None, "abc", 1_800_000_000);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].urls, ["stun:a:1", "stun:b:1"]);
        assert_eq!((&got[0].username[..], &got[0].credential[..]), ("", ""));
        assert_eq!(got[1].urls, ["turn:a:1"]);
        assert_eq!(got[1].username, "1800043200:abc", "12시간 뒤까지");
        assert_eq!(got[1].credential, password("north", &got[1].username));
    }

    #[test]
    fn turn_on_this_computer_is_announced_once_its_address_is_known() {
        let config = IceConfig {
            turn_port: Some(3478),
            turn_secret: "north".into(),
            ..IceConfig::default()
        };
        assert!(config.servers(None, "a", 0).is_empty(), "아직 모르는 주소");
        let here = Some(Ipv4Addr::new(203, 0, 113, 1));
        let got = config.servers(here, "a", 0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].urls, ["turn:203.0.113.1:3478"]);
        assert_eq!(got[0].credential, password("north", &got[0].username));
        // 따로 적어 둔 TURN이 있으면 함께 알려 준다.
        let both = IceConfig {
            turn: vec!["turn:a:1".into()],
            ..config
        };
        let urls = both.servers(here, "a", 0).remove(0).urls;
        assert_eq!(urls, ["turn:a:1", "turn:203.0.113.1:3478"]);
    }

    #[test]
    fn new_keys_do_not_make_a_new_turn_user() {
        let config = IceConfig {
            turn_secret: "north".into(),
            ..IceConfig::default()
        };
        let (a, b) = (key(), key());
        let home: IpAddr = "203.0.113.1".parse().unwrap();
        let name = config.name(Some(home), &a);
        assert_eq!(name, config.name(Some(home), &b), "같은 주소면 같은 이름");
        assert_ne!(name, config.name("203.0.113.2".parse().ok(), &a));
        assert!(name.len() >= 12 && !name.contains(':') && !name.contains("203"));
        let other = IceConfig {
            turn_secret: "south".into(),
            ..IceConfig::default()
        };
        assert_ne!(
            name,
            other.name(Some(home), &a),
            "주소를 되짚지 못하게 섞음"
        );
        // 집 안에서 왔으면 주소를 모르므로 키마다 다르다.
        assert_ne!(config.name(None, &a), config.name(None, &b));
    }

    #[test]
    fn the_secret_is_never_printed_or_sent() {
        let config = IceConfig {
            turn: vec!["turn:a:1".into()],
            turn_secret: "비밀 값".into(),
            ..IceConfig::default()
        };
        let sent = serde_json::to_string(&config.servers(None, "a", 0)).unwrap();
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
