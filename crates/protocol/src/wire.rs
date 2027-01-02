//! 시그널링 서버와 클라이언트 사이의 웹소켓 메시지 (JSON 텍스트).
//!
//! 순서:
//! 1. 서버 → `Challenge` (임의 nonce)
//! 2. 클라이언트 → `Join` (방 이름, 공개키, nonce에 대한 서명)
//! 3. 서버 → `Welcome` (방에 이미 있는 피어 목록), 다른 피어들에게는 `PeerJoined`
//! 4. 이후 클라이언트 → `Relay { to, envelope }`, 서버 → `Relay { from, envelope }`
//! 5. 누가 나가면 남은 피어들에게 `PeerLeft`
//!
//! 로비: 앱은 켜져 있는 동안 `Join` 대신 `Online`으로 붙어 있는다. 서버는 `Online`으로 답하고,
//! `Find`(닉네임#태그로 찾기)와 로비에 있는 사람끼리의 `Relay`를 받는다. 받는 사람이 없어도
//! 알려 주지 않는다. 그 키가 지금 켜져 있는지를 아무나 알아내지 못하게 하려는 것이다.
//!
//! 키 폐기: `Challenge`를 받은 뒤 `Join` 대신 `Revoke`를 보내면, 서버가 증명서를 확인하고
//! 그 키를 앞으로 들어오지 못하게 한다 (방에 있으면 내보낸다). 서버는 `Revoked`로 답하고 끊는다.

use serde::{Deserialize, Serialize};

use crate::envelope::Envelope;
use crate::handle::Tag;
use crate::identity::PublicKey;
use crate::revoke::Revocation;

/// 입장 서명 앞에 붙이는 구분자.
const JOIN_DOMAIN: &[u8] = b"jojal-join-v1\0";
/// 로비 접속 서명 앞에 붙이는 구분자.
const ONLINE_DOMAIN: &[u8] = b"jojal-online-v1\0";

/// 클라이언트가 보내는 메시지.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// 방에 들어가기. `signature`는 [`join_signing_bytes`]에 대한 서명이다.
    Join {
        protocol: u32,
        room: String,
        peer: PublicKey,
        signature: String,
        /// 통화하다 끊긴 접속을 이어 가려는 것인지. 옛 서버는 이 값을 무시한다 (#236).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        resume: bool,
    },
    /// 같은 방의 피어 `to`에게 봉투를 전달해 달라고 요청
    Relay { to: PublicKey, envelope: Envelope },
    /// 로비에 들어가기 (방 대신). `signature`는 [`online_signing_bytes`]에 대한 서명이다.
    Online {
        protocol: u32,
        peer: PublicKey,
        nickname: String,
        signature: String,
    },
    /// 로비에서 닉네임#태그로 사람 찾기
    Find { nickname: String, tag: Tag },
    /// 잃어버린 기기의 키를 폐기해 달라고 요청 (입장 대신, 아무 키로나 보낼 수 있음)
    Revoke { revocation: Revocation },
}

/// 서버가 보내는 메시지.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// 접속 직후. 클라이언트는 이 nonce에 서명해 키를 가졌음을 보인다.
    Challenge { protocol: u32, nonce: String },
    /// 입장 성공. 방에 이미 있던 피어들 (먼저 들어온 사람부터).
    Welcome {
        room: String,
        peers: Vec<PublicKey>,
        /// 서로 다른 네트워크끼리 이을 때 쓸 STUN/TURN 서버. 없으면 보내지 않는다 (옛 앱은 무시한다).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ice: Vec<IceServer>,
    },
    /// 새 피어가 들어옴
    PeerJoined { peer: PublicKey },
    /// 피어가 나감
    PeerLeft {
        peer: PublicKey,
        /// 스스로 나간 것이 아니라 서버와의 접속만 말없이 끊겼는지. 통화는 이어져 있을 수 있다 (#236).
        /// 옛 앱은 이 값을 무시한다.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        lost: bool,
    },
    /// 다른 피어가 보낸 봉투
    Relay { from: PublicKey, envelope: Envelope },
    /// 로비에 들어옴. `server`는 서버가 켜질 때마다 정하는 임의 값이다.
    /// 서버 여러 곳에 붙던 옛 앱이 쓴다. 지금 앱은 쓰지 않지만, 빼면 옛 앱이 이 메시지를 읽지 못한다.
    Online { server: String },
    /// 찾은 결과. 받은 쪽은 키마다 태그를 직접 계산해 맞는지 확인해야 한다.
    Found {
        nickname: String,
        tag: Tag,
        keys: Vec<PublicKey>,
    },
    /// 키 폐기를 받아들임
    Revoked { key: PublicKey },
    /// 요청을 처리하지 못함
    Error { code: ErrorCode, message: String },
}

/// STUN/TURN 서버 하나 (WebRTC의 `RTCIceServer`와 같은 모양).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceServer {
    /// 예: `stun:stun.example.com:3478`, `turn:turn.example.com:3478`
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub credential: String,
}

/// 비밀번호는 로그에 남지 않게 가린다.
impl std::fmt::Debug for IceServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IceServer")
            .field("urls", &self.urls)
            .field("username", &self.username)
            .field("credential", &"(숨김)")
            .finish()
    }
}

/// 서버 오류 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 메시지 형식이 틀림
    BadRequest,
    /// 프로토콜 버전이 다름
    ProtocolMismatch,
    /// 입장 서명이 틀림
    BadSignature,
    /// 방 이름이 틀림
    BadRoom,
    /// 방이 가득 참
    RoomFull,
    /// 같은 키가 이미 방에 있음
    AlreadyJoined,
    /// 받는 사람이 방에 없음
    UnknownPeer,
    /// 메시지를 너무 많이 보냄
    RateLimited,
    /// 서버 접속자가 너무 많음
    ServerFull,
    /// 정해진 시간 안에 입장하지 않음
    Timeout,
    /// 폐기된 키
    Revoked,
}

/// 입장할 때 서명하는 바이트: `JOIN_DOMAIN || nonce || 0 || room || 0 || 공개키`.
pub fn join_signing_bytes(nonce: &str, room: &str, peer: &PublicKey) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(JOIN_DOMAIN);
    msg.extend_from_slice(nonce.as_bytes());
    msg.push(0);
    msg.extend_from_slice(room.as_bytes());
    msg.push(0);
    msg.extend_from_slice(peer.as_bytes());
    msg
}

/// 로비에 들어갈 때 서명하는 바이트: `ONLINE_DOMAIN || nonce || 0 || 닉네임 || 0 || 공개키`.
pub fn online_signing_bytes(nonce: &str, nickname: &str, peer: &PublicKey) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(ONLINE_DOMAIN);
    msg.extend_from_slice(nonce.as_bytes());
    msg.push(0);
    msg.extend_from_slice(nickname.as_bytes());
    msg.push(0);
    msg.extend_from_slice(peer.as_bytes());
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;

    #[test]
    fn json_shape() {
        let id = Identity::generate().unwrap();
        let msg = ClientMessage::Join {
            protocol: 1,
            room: "방".into(),
            peer: id.public_key(),
            signature: "sig".into(),
            resume: false,
        };
        let text = serde_json::to_string(&msg).unwrap();
        assert!(text.starts_with(r#"{"type":"join""#), "{text}");
        let back: ClientMessage = serde_json::from_str(&text).unwrap();
        assert_eq!(back, msg);

        let err = ServerMessage::Error {
            code: ErrorCode::RoomFull,
            message: "x".into(),
        };
        let text = serde_json::to_string(&err).unwrap();
        assert!(text.contains(r#""code":"room_full""#), "{text}");
    }

    #[test]
    fn old_and_new_apps_understand_each_others_welcome() {
        /// 이 기능이 없던 앱이 아는 모양
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Old {
            Welcome { room: String, peers: Vec<PublicKey> },
        }
        let ice = vec![IceServer {
            urls: vec!["stun:a:1".into()],
            username: String::new(),
            credential: String::new(),
        }];
        let welcome = |ice| ServerMessage::Welcome {
            room: "방".into(),
            peers: vec![],
            ice,
        };
        let text = serde_json::to_string(&welcome(ice)).unwrap();
        let old: Old = serde_json::from_str(&text).unwrap();
        let (room, peers) = ("방".to_owned(), vec![]);
        assert_eq!(old, Old::Welcome { room, peers });
        // 알려 줄 것이 없으면 옛 서버와 똑같은 메시지다.
        let text = r#"{"type":"welcome","room":"방","peers":[]}"#;
        assert_eq!(serde_json::to_string(&welcome(vec![])).unwrap(), text);
        let msg: ServerMessage = serde_json::from_str(text).unwrap();
        assert_eq!(msg, welcome(vec![]));
    }

    #[test]
    fn old_and_new_apps_understand_who_left_and_who_came_back() {
        let key = Identity::generate().unwrap().public_key();
        let join = |resume| ClientMessage::Join {
            protocol: 1,
            room: "방".into(),
            peer: key,
            signature: "s".into(),
            resume,
        };
        let left = |lost| ServerMessage::PeerLeft { peer: key, lost };
        // 새 표시가 없으면 옛 앱, 옛 서버와 똑같은 메시지다
        let old_join =
            format!(r#"{{"type":"join","protocol":1,"room":"방","peer":"{key}","signature":"s"}}"#);
        let old_left = format!(r#"{{"type":"peer_left","peer":"{key}"}}"#);
        assert_eq!(serde_json::to_string(&join(false)).unwrap(), old_join);
        assert_eq!(serde_json::to_string(&left(false)).unwrap(), old_left);
        assert_eq!(
            serde_json::from_str::<ClientMessage>(&old_join).unwrap(),
            join(false)
        );
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&old_left).unwrap(),
            left(false)
        );
        // 표시가 있으면 그대로 오간다
        let text = serde_json::to_string(&join(true)).unwrap();
        assert_eq!(
            serde_json::from_str::<ClientMessage>(&text).unwrap(),
            join(true)
        );
        let text = serde_json::to_string(&left(true)).unwrap();
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&text).unwrap(),
            left(true)
        );
    }

    #[test]
    fn a_turn_password_is_not_printed() {
        let server = IceServer {
            urls: vec!["turn:a:1".into()],
            username: "u".into(),
            credential: "비밀번호".into(),
        };
        let printed = format!("{server:?}");
        assert!(printed.contains("turn:a:1") && !printed.contains("비밀번호"));
    }

    #[test]
    fn join_signature_binds_room() {
        let id = Identity::generate().unwrap();
        let pk = id.public_key();
        let sig = id.sign(&join_signing_bytes("n1", "방", &pk));
        pk.verify(&join_signing_bytes("n1", "방", &pk), &sig)
            .unwrap();
        assert!(pk
            .verify(&join_signing_bytes("n1", "다른방", &pk), &sig)
            .is_err());
        assert!(pk
            .verify(&join_signing_bytes("n2", "방", &pk), &sig)
            .is_err());
    }

    #[test]
    fn online_signature_binds_nickname_and_nonce_and_is_not_a_join() {
        let id = Identity::generate().unwrap();
        let pk = id.public_key();
        let sig = id.sign(&online_signing_bytes("n1", "가", &pk));
        pk.verify(&online_signing_bytes("n1", "가", &pk), &sig)
            .unwrap();
        for other in [
            online_signing_bytes("n1", "나", &pk),
            online_signing_bytes("n2", "가", &pk),
            // 로비용 서명으로 이름이 같은 방에 들어갈 수 없다
            join_signing_bytes("n1", "가", &pk),
        ] {
            assert!(pk.verify(&other, &sig).is_err());
        }
    }

    #[test]
    fn signed_fields_cannot_slide_into_each_other() {
        let pk = Identity::generate().unwrap().public_key();
        assert_ne!(
            join_signing_bytes("ab", "c", &pk),
            join_signing_bytes("a", "bc", &pk)
        );
        assert_ne!(
            online_signing_bytes("ab", "c", &pk),
            online_signing_bytes("a", "bc", &pk)
        );
    }

    #[test]
    fn messages_keep_their_json_type_names() {
        let id = Identity::generate().unwrap();
        let key = id.public_key();
        let envelope = Envelope {
            payload: "p".into(),
            signature: "s".into(),
        };
        let tag: Tag = "7K3M9QXT4B".parse().unwrap();
        let kind = |v: serde_json::Value| v["type"].as_str().unwrap().to_owned();
        let client = [
            (
                ClientMessage::Relay {
                    to: key,
                    envelope: envelope.clone(),
                },
                "relay",
            ),
            (
                ClientMessage::Online {
                    protocol: 1,
                    peer: key,
                    nickname: "가".into(),
                    signature: "s".into(),
                },
                "online",
            ),
            (
                ClientMessage::Find {
                    nickname: "가".into(),
                    tag,
                },
                "find",
            ),
            (
                ClientMessage::Revoke {
                    revocation: Revocation::create(&id, 1),
                },
                "revoke",
            ),
        ];
        for (msg, name) in client {
            let v = serde_json::to_value(&msg).unwrap();
            assert_eq!(kind(v.clone()), name);
            assert_eq!(serde_json::from_value::<ClientMessage>(v).unwrap(), msg);
        }
        let server = [
            (
                ServerMessage::Challenge {
                    protocol: 1,
                    nonce: "n".into(),
                },
                "challenge",
            ),
            (
                ServerMessage::Welcome {
                    room: "방".into(),
                    peers: vec![key],
                    ice: vec![IceServer {
                        urls: vec!["turn:a:1".into()],
                        username: "u".into(),
                        credential: "p".into(),
                    }],
                },
                "welcome",
            ),
            (ServerMessage::PeerJoined { peer: key }, "peer_joined"),
            (
                ServerMessage::PeerLeft {
                    peer: key,
                    lost: true,
                },
                "peer_left",
            ),
            (
                ServerMessage::Relay {
                    from: key,
                    envelope,
                },
                "relay",
            ),
            (ServerMessage::Online { server: "s".into() }, "online"),
            (
                ServerMessage::Found {
                    nickname: "가".into(),
                    tag,
                    keys: vec![key],
                },
                "found",
            ),
            (ServerMessage::Revoked { key }, "revoked"),
        ];
        for (msg, name) in server {
            let v = serde_json::to_value(&msg).unwrap();
            assert_eq!(kind(v.clone()), name);
            assert_eq!(serde_json::from_value::<ServerMessage>(v).unwrap(), msg);
        }
    }
}
