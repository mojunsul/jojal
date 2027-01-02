//! 통화 밖에서 주고받는 서명된 메시지: 접속 알림, 친구 요청, 전화 걸기와 초대.
//!
//! 앱은 켜져 있는 동안 시그널링 서버의 로비([`crate::wire::ClientMessage::Online`])에 붙어 있고,
//! 이 메시지를 [`Envelope`]에 담아 서로에게 보낸다. 통화 시그널([`crate::envelope`])과 서명
//! 구분자가 달라서, 한쪽 메시지를 다른 쪽으로 속여 쓸 수 없다.
//!
//! 서버는 봉투를 전달만 한다. 내용은 서명되어 있어 바꾸면 들키지만 암호화되어 있지는 않으므로,
//! 서버를 돌리는 사람은 누가 누구에게 전화했는지 볼 수 있다. 통화 소리와 화면은 볼 수 없다.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::color::{self, Color};
use crate::envelope::{Envelope, EnvelopeError, MAX_CLOCK_SKEW_MS};
use crate::identity::{Identity, PublicKey};

const DOMAIN: &[u8] = b"jojal-lobby-v1\0";

/// 로비 메시지 본문의 최대 크기. 모르는 사람도 보낼 수 있으므로 작게 잡는다.
pub const MAX_LOBBY_BYTES: usize = 2 * 1024;

/// 전화를 받은 쪽의 답.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RingAnswer {
    /// 받음 (곧 방에 들어옴)
    Accepted,
    /// 거절함
    Declined,
    /// 다른 통화 중
    Busy,
}

/// 로비 메시지 내용. 친구 요청만 모르는 사람에게서도 받고, 나머지는 친구가 보낸 것만 따른다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LobbyBody {
    /// 나 켜져 있음(또는 꺼짐). `reply`면 상대도 바로 답해 달라는 뜻.
    Presence {
        nickname: String,
        online: bool,
        reply: bool,
        /// 통화 밖에서 보낸 말([`Self::Chat`])을 받을 수 있는지. 이 기능이 없는 옛 앱은 보내지 않고,
        /// 받아도 무시한다.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chat: bool,
        /// 내 새의 색. 고르지 않았으면 보내지 않는다. 이 기능이 없는 옛 앱도 보내지 않고, 받아도 무시한다.
        #[serde(
            default,
            deserialize_with = "color::or_none",
            skip_serializing_if = "Option::is_none"
        )]
        color: Option<Color>,
    },
    /// 친구가 되고 싶음
    FriendRequest {
        nickname: String,
        /// [`Self::Presence`]의 것과 같다
        #[serde(
            default,
            deserialize_with = "color::or_none",
            skip_serializing_if = "Option::is_none"
        )]
        color: Option<Color>,
    },
    /// 친구 요청을 받아들임
    FriendAccept { nickname: String },
    /// 이 방으로 와 달라는 전화. 받을 때까지 몇 초마다 다시 보낸다.
    Ring {
        /// 전화 하나를 가리키는 임의 값
        call: String,
        /// 들어올 방
        room: String,
        nickname: String,
        /// 거는 사람 말고 이미 통화 중인 사람 수
        others: u32,
    },
    /// 전화를 거둠 (건 사람이 끊었거나 시간이 지남)
    RingCancel { call: String },
    /// 전화에 대한 답
    RingReply { call: String, answer: RingAnswer },
    /// 같은 통화에 있는 내 친구를 소개함. 받은 쪽이 원할 때만 친구 요청으로 이어진다.
    Introduce {
        key: PublicKey,
        nickname: String,
        /// 소개하는 친구의 새의 색
        #[serde(
            default,
            deserialize_with = "color::or_none",
            skip_serializing_if = "Option::is_none"
        )]
        color: Option<Color>,
    },
    /// 보낼 말이 있으니 이 방에서 직접 이어 달라. 말의 내용은 여기 넣지 않는다.
    /// `Presence`에서 `chat`이라고 알린 친구에게만 보낸다 (옛 앱은 이 메시지를 읽지 못한다).
    Chat { room: String },
}

/// 서명되는 로비 메시지 전체.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LobbySignal {
    pub from: PublicKey,
    pub to: PublicKey,
    /// 프로그램을 켤 때마다 새로 정하는 임의 값
    pub session: String,
    /// 세션 안에서 늘어나는 번호
    pub seq: u64,
    /// 보낸 시각 (유닉스 밀리초)
    pub sent_at_ms: u64,
    pub body: LobbyBody,
}

fn signed_bytes(payload: &str) -> Vec<u8> {
    let mut msg = Vec::with_capacity(DOMAIN.len() + payload.len());
    msg.extend_from_slice(DOMAIN);
    msg.extend_from_slice(payload.as_bytes());
    msg
}

impl LobbySignal {
    /// 내 키로 서명해 봉투에 넣는다. `from`은 내 공개키여야 한다.
    pub fn seal(&self, identity: &Identity) -> Envelope {
        debug_assert_eq!(self.from, identity.public_key());
        let payload = serde_json::to_string(self).expect("로비 메시지 직렬화는 실패하지 않음");
        let signature = identity.sign(&signed_bytes(&payload));
        Envelope { payload, signature }
    }

    /// 봉투의 서명과 받는 사람, 시각을 확인하고 꺼낸다.
    ///
    /// `relayed_from`은 서버가 알려준 보낸 사람. 이미 받은 것인지는 [`LobbyGuard`]로 따로 본다.
    pub fn open(
        envelope: &Envelope,
        relayed_from: &PublicKey,
        me: &PublicKey,
        now_ms: u64,
    ) -> Result<Self, EnvelopeError> {
        if envelope.payload.len() > MAX_LOBBY_BYTES {
            return Err(EnvelopeError::BadPayload("너무 김".into()));
        }
        let signal: Self = serde_json::from_str(&envelope.payload)
            .map_err(|e| EnvelopeError::BadPayload(e.to_string()))?;
        if &signal.from != relayed_from {
            return Err(EnvelopeError::SenderMismatch);
        }
        signal
            .from
            .verify(&signed_bytes(&envelope.payload), &envelope.signature)?;
        if &signal.to != me {
            return Err(EnvelopeError::WrongRecipient);
        }
        if signal.sent_at_ms.abs_diff(now_ms) > MAX_CLOCK_SKEW_MS {
            return Err(EnvelopeError::ClockSkew);
        }
        Ok(signal)
    }
}

/// 같은 메시지를 두 번 처리하지 않게 한다 (재전송 공격, 여러 서버로 겹쳐 온 메시지).
///
/// 보낸 사람마다 마지막 세션과 번호만 기억하고, 그보다 먼저 보낸 것은 버린다. 그래서 상대가
/// 프로그램을 다시 켜도 이어지고, 옛 세션의 메시지를 나중에 다시 보내도 통하지 않는다.
#[derive(Debug, Default)]
pub struct LobbyGuard {
    last: HashMap<PublicKey, (String, u64, u64)>,
}

impl LobbyGuard {
    /// 기억하는 사람 수 상한. 모르는 키를 계속 바꿔 보내 메모리를 채우는 것을 막는다.
    const MAX_PEERS: usize = 1024;

    /// 처음 온 메시지면 true.
    pub fn is_new(&mut self, s: &LobbySignal) -> bool {
        if let Some((session, seq, at)) = self.last.get(&s.from) {
            let newer = if *session == s.session {
                s.seq > *seq
            } else {
                s.sent_at_ms > *at
            };
            if !newer {
                return false;
            }
        } else if self.last.len() >= Self::MAX_PEERS {
            // 가장 오래된 사람을 잊는다.
            if let Some(oldest) = self
                .last
                .iter()
                .min_by_key(|(_, (_, _, at))| *at)
                .map(|(k, _)| *k)
            {
                self.last.remove(&oldest);
            }
        }
        self.last
            .insert(s.from, (s.session.clone(), s.seq, s.sent_at_ms));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::ReplayGuard;

    fn signal(from: &Identity, to: &Identity, session: &str, seq: u64, at: u64) -> LobbySignal {
        LobbySignal {
            from: from.public_key(),
            to: to.public_key(),
            session: session.into(),
            seq,
            sent_at_ms: at,
            body: LobbyBody::FriendRequest {
                nickname: "가".into(),
                color: None,
            },
        }
    }

    #[test]
    fn seal_open_and_reject() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let c = Identity::generate().unwrap();
        let (ka, kb, kc) = (a.public_key(), b.public_key(), c.public_key());
        let s = signal(&a, &b, "s", 1, 1000);
        let env = s.seal(&a);
        assert_eq!(LobbySignal::open(&env, &ka, &kb, 1000).unwrap(), s);
        // 다른 사람이 보냈다고 하거나, 다른 사람에게 온 것이거나, 오래된 것
        assert!(matches!(
            LobbySignal::open(&env, &kc, &kb, 1000),
            Err(EnvelopeError::SenderMismatch)
        ));
        assert!(matches!(
            LobbySignal::open(&env, &ka, &kc, 1000),
            Err(EnvelopeError::WrongRecipient)
        ));
        assert!(matches!(
            LobbySignal::open(&env, &ka, &kb, 1001 + MAX_CLOCK_SKEW_MS),
            Err(EnvelopeError::ClockSkew)
        ));
        // 서버가 닉네임을 바꿔치기함
        let mut bad = env.clone();
        bad.payload = bad.payload.replace('가', "나");
        assert!(matches!(
            LobbySignal::open(&bad, &ka, &kb, 1000),
            Err(EnvelopeError::Signature(_))
        ));
        // 너무 긴 메시지
        let mut long = env.clone();
        long.payload.push_str(&" ".repeat(MAX_LOBBY_BYTES));
        assert!(LobbySignal::open(&long, &ka, &kb, 1000).is_err());
        // 통화 시그널로는 열리지 않는다
        assert!(ReplayGuard::new(kb, "방").open(&env, &ka, 1000).is_err());
    }

    #[test]
    fn guard_drops_duplicates_and_old_sessions() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mut g = LobbyGuard::default();
        assert!(g.is_new(&signal(&a, &b, "s1", 1, 100)));
        assert!(!g.is_new(&signal(&a, &b, "s1", 1, 100)));
        assert!(g.is_new(&signal(&a, &b, "s1", 2, 100)));
        // 프로그램을 다시 켬
        assert!(g.is_new(&signal(&a, &b, "s2", 1, 200)));
        // 옛 세션 재전송
        assert!(!g.is_new(&signal(&a, &b, "s1", 3, 150)));
    }

    #[test]
    fn guard_is_bounded() {
        let b = Identity::generate().unwrap();
        let mut g = LobbyGuard::default();
        for i in 0..LobbyGuard::MAX_PEERS as u64 + 10 {
            let a = Identity::generate().unwrap();
            assert!(g.is_new(&signal(&a, &b, "s", 1, i)));
        }
        assert_eq!(g.last.len(), LobbyGuard::MAX_PEERS);
    }

    #[test]
    fn size_and_clock_limits_are_inclusive() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let (ka, kb) = (a.public_key(), b.public_key());
        let sent = 10 * MAX_CLOCK_SKEW_MS;
        let env = signal(&a, &b, "s", 1, sent).seal(&a);
        LobbySignal::open(&env, &ka, &kb, sent + MAX_CLOCK_SKEW_MS).unwrap();
        LobbySignal::open(&env, &ka, &kb, sent - MAX_CLOCK_SKEW_MS).unwrap();

        // JSON 뒤의 빈칸까지 서명해서 딱 2048바이트로 만든다
        let sized = |len: usize| {
            let mut payload = env.payload.clone();
            payload.push_str(&" ".repeat(len - payload.len()));
            let signature = a.sign(&signed_bytes(&payload));
            Envelope { payload, signature }
        };
        LobbySignal::open(&sized(2048), &ka, &kb, sent).unwrap();
        assert!(matches!(
            LobbySignal::open(&sized(2049), &ka, &kb, sent),
            Err(EnvelopeError::BadPayload(_))
        ));
    }

    #[test]
    fn guard_drops_same_time_message_of_another_session() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mut g = LobbyGuard::default();
        assert!(g.is_new(&signal(&a, &b, "s1", 1, 100)));
        assert!(!g.is_new(&signal(&a, &b, "s2", 1, 100)));
        assert!(g.is_new(&signal(&a, &b, "s2", 1, 101)));
    }

    #[test]
    fn full_guard_forgets_the_oldest_person_first() {
        let b = Identity::generate().unwrap();
        let mut g = LobbyGuard::default();
        let people: Vec<_> = (0..LobbyGuard::MAX_PEERS)
            .map(|_| Identity::generate().unwrap())
            .collect();
        for (i, p) in people.iter().enumerate() {
            assert!(g.is_new(&signal(p, &b, "s", 1, i as u64)));
        }
        let newcomer = Identity::generate().unwrap();
        assert!(g.is_new(&signal(&newcomer, &b, "s", 1, 5000)));
        assert!(!g.last.contains_key(&people[0].public_key()));
        assert!(g.last.contains_key(&people[1].public_key()));
    }

    #[test]
    fn old_apps_still_understand_our_presence() {
        /// 통화 밖 대화가 없던 앱이 아는 모양
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum Old {
            Presence {
                nickname: String,
                online: bool,
                reply: bool,
            },
        }
        let ours = LobbyBody::Presence {
            nickname: "가".into(),
            online: true,
            reply: true,
            chat: true,
            color: Some(Color([0x6F, 0xA6, 0xCC])),
        };
        let read: Old = serde_json::from_str(&serde_json::to_string(&ours).unwrap()).unwrap();
        let (nickname, online, reply) = ("가".to_owned(), true, true);
        assert_eq!(
            read,
            Old::Presence {
                nickname,
                online,
                reply
            }
        );
    }

    #[test]
    fn a_strange_color_does_not_lose_the_message() {
        let text = r#"{"kind":"presence","nickname":"가","online":true,"reply":true,"chat":true,"color":"red; }"}"#;
        let want = LobbyBody::Presence {
            nickname: "가".into(),
            online: true,
            reply: true,
            chat: true,
            color: None,
        };
        assert_eq!(serde_json::from_str::<LobbyBody>(text).unwrap(), want);
    }

    #[test]
    fn lobby_messages_keep_their_json_names() {
        let key = Identity::generate().unwrap().public_key();
        let n = || "가".to_owned();
        let sky = Some(Color([0x6F, 0xA6, 0xCC]));
        for (body, want) in [
            (
                LobbyBody::Presence {
                    nickname: n(),
                    online: true,
                    reply: false,
                    chat: false,
                    color: None,
                },
                serde_json::json!({"kind": "presence", "nickname": "가", "online": true, "reply": false}),
            ),
            (
                LobbyBody::Presence {
                    nickname: n(),
                    online: true,
                    reply: false,
                    chat: true,
                    color: sky,
                },
                serde_json::json!({"kind": "presence", "nickname": "가", "online": true, "reply": false, "chat": true, "color": "#6FA6CC"}),
            ),
            (
                LobbyBody::Chat { room: "r".into() },
                serde_json::json!({"kind": "chat", "room": "r"}),
            ),
            (
                LobbyBody::FriendRequest {
                    nickname: n(),
                    color: None,
                },
                serde_json::json!({"kind": "friend_request", "nickname": "가"}),
            ),
            (
                LobbyBody::FriendRequest {
                    nickname: n(),
                    color: sky,
                },
                serde_json::json!({"kind": "friend_request", "nickname": "가", "color": "#6FA6CC"}),
            ),
            (
                LobbyBody::FriendAccept { nickname: n() },
                serde_json::json!({"kind": "friend_accept", "nickname": "가"}),
            ),
            (
                LobbyBody::Ring {
                    call: "c".into(),
                    room: "r".into(),
                    nickname: n(),
                    others: 2,
                },
                serde_json::json!({"kind": "ring", "call": "c", "room": "r", "nickname": "가", "others": 2}),
            ),
            (
                LobbyBody::RingCancel { call: "c".into() },
                serde_json::json!({"kind": "ring_cancel", "call": "c"}),
            ),
            (
                LobbyBody::RingReply {
                    call: "c".into(),
                    answer: RingAnswer::Busy,
                },
                serde_json::json!({"kind": "ring_reply", "call": "c", "answer": "busy"}),
            ),
            (
                LobbyBody::Introduce {
                    key,
                    nickname: n(),
                    color: None,
                },
                serde_json::json!({"kind": "introduce", "key": key.to_string(), "nickname": "가"}),
            ),
            (
                LobbyBody::Introduce {
                    key,
                    nickname: n(),
                    color: sky,
                },
                serde_json::json!({"kind": "introduce", "key": key.to_string(), "nickname": "가", "color": "#6FA6CC"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&body).unwrap(), want);
            assert_eq!(serde_json::from_value::<LobbyBody>(want).unwrap(), body);
        }
    }
}
