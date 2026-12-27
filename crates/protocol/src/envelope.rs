//! 피어끼리 주고받는 서명된 시그널.
//!
//! SDP와 ICE 후보는 시그널링 서버를 거쳐 가지만, 보내는 사람이 자기 신원 키로 서명한다.
//! SDP 안에는 DTLS 인증서 지문(`a=fingerprint`)이 들어 있으므로, 서명을 확인하면
//! 서버나 중간의 누군가가 지문을 바꿔치기해 통화를 가로채는 공격(중간자 공격)을 막을 수 있다.
//!
//! 서명은 JSON 문자열(`payload`)의 바이트 그대로에 대해 만든다. 받는 쪽은 서명을 먼저 확인하고
//! 그다음에 JSON을 해석하므로, JSON을 다시 직렬화할 때의 차이를 신경 쓸 필요가 없다.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::identity::{Identity, IdentityError, PublicKey};

/// 서명 대상 앞에 붙이는 구분자. 다른 용도의 서명을 시그널로 재사용하지 못하게 한다.
const DOMAIN: &[u8] = b"jojal-signal-v1\0";

/// 보낸 시각과 받은 시각의 차이 허용 범위. 두 컴퓨터의 시계가 조금 달라도 되게 넉넉히 잡는다.
pub const MAX_CLOCK_SKEW_MS: u64 = 10 * 60 * 1000;

/// 시그널 내용.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SignalBody {
    /// 연결 제안 (SDP offer)
    Offer {
        sdp: String,
        /// 제안하는 사람이 직접 고른 화면 공유 코덱 (SDP 이름, 예: "VP8"). 자동이면 없음.
        /// 응답하는 쪽이 이 코덱만 남겨 응답해서, 공유하는 사람이 고른 코덱으로 오가게 한다.
        /// 옛 버전은 이 칸을 보내지 않고, 받아도 무시한다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefer: Option<String>,
    },
    /// 제안에 대한 응답 (SDP answer)
    Answer { sdp: String },
    /// ICE 후보 하나
    Candidate {
        mid: String,
        mline_index: i32,
        candidate: String,
    },
    /// 통화 종료
    Bye,
}

/// 서명되는 시그널 전체.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedSignal {
    /// 보내는 사람
    pub from: PublicKey,
    /// 받는 사람
    pub to: PublicKey,
    /// 방 이름
    pub room: String,
    /// 보내는 프로그램이 실행될 때마다 새로 정하는 임의 값
    pub session: String,
    /// 세션 안에서 1씩 늘어나는 번호 (재전송 공격 방지)
    pub seq: u64,
    /// 보낸 시각 (유닉스 밀리초)
    pub sent_at_ms: u64,
    /// 내용
    pub body: SignalBody,
}

/// 서버가 전달하는 봉투. 서버는 안을 열어 보지 않고 그대로 넘긴다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// [`SignedSignal`]의 JSON 문자열
    pub payload: String,
    /// `DOMAIN || payload`에 대한 보낸 사람의 ed25519 서명 (base64url)
    pub signature: String,
}

/// 봉투를 열 때의 오류.
#[derive(Debug, thiserror::Error)]
pub enum EnvelopeError {
    #[error("내용을 해석할 수 없음: {0}")]
    BadPayload(String),
    #[error("서명 확인 실패: {0}")]
    Signature(#[from] IdentityError),
    #[error("나에게 온 시그널이 아님")]
    WrongRecipient,
    #[error("다른 방의 시그널")]
    WrongRoom,
    #[error("서버가 알려준 보낸 사람과 서명한 사람이 다름")]
    SenderMismatch,
    #[error("보낸 시각이 너무 멀리 떨어져 있음 (시계 확인 필요)")]
    ClockSkew,
    #[error("이미 받은 시그널 (재전송)")]
    Replay,
}

fn signed_bytes(payload: &str) -> Vec<u8> {
    let mut msg = Vec::with_capacity(DOMAIN.len() + payload.len());
    msg.extend_from_slice(DOMAIN);
    msg.extend_from_slice(payload.as_bytes());
    msg
}

impl Envelope {
    /// 시그널을 내 키로 서명해 봉투에 넣는다. `signal.from`은 내 공개키여야 한다.
    pub fn seal(identity: &Identity, signal: &SignedSignal) -> Self {
        debug_assert_eq!(signal.from, identity.public_key());
        let payload = serde_json::to_string(signal).expect("시그널 직렬화는 실패하지 않음");
        let signature = identity.sign(&signed_bytes(&payload));
        Self { payload, signature }
    }

    /// 서명을 확인하고 시그널을 꺼낸다. 누가 보냈는지(`from`)는 서명으로 확인된다.
    ///
    /// 받는 사람, 방, 시각, 재전송 여부는 [`ReplayGuard::check`]로 따로 확인한다.
    pub fn open(&self) -> Result<SignedSignal, EnvelopeError> {
        let signal: SignedSignal = serde_json::from_str(&self.payload)
            .map_err(|e| EnvelopeError::BadPayload(e.to_string()))?;
        signal
            .from
            .verify(&signed_bytes(&self.payload), &self.signature)?;
        Ok(signal)
    }
}

/// 받은 시그널이 나에게, 이 방에서, 처음 온 것인지 확인한다.
#[derive(Debug)]
pub struct ReplayGuard {
    me: PublicKey,
    room: String,
    /// (보낸 사람, 세션) → 마지막으로 받은 번호
    last_seq: HashMap<(PublicKey, String), u64>,
}

impl ReplayGuard {
    pub fn new(me: PublicKey, room: impl Into<String>) -> Self {
        Self {
            me,
            room: room.into(),
            last_seq: HashMap::new(),
        }
    }

    /// 봉투를 열고 모든 확인을 한 번에 한다.
    ///
    /// `relayed_from`은 서버가 알려준 보낸 사람이고, 서명한 사람과 같아야 한다.
    pub fn open(
        &mut self,
        envelope: &Envelope,
        relayed_from: &PublicKey,
        now_ms: u64,
    ) -> Result<SignedSignal, EnvelopeError> {
        let signal = envelope.open()?;
        if &signal.from != relayed_from {
            return Err(EnvelopeError::SenderMismatch);
        }
        self.check(&signal, now_ms)?;
        Ok(signal)
    }

    /// 서명이 확인된 시그널의 받는 사람, 방, 시각, 번호를 확인한다.
    pub fn check(&mut self, signal: &SignedSignal, now_ms: u64) -> Result<(), EnvelopeError> {
        if signal.to != self.me {
            return Err(EnvelopeError::WrongRecipient);
        }
        if signal.room != self.room {
            return Err(EnvelopeError::WrongRoom);
        }
        if signal.sent_at_ms.abs_diff(now_ms) > MAX_CLOCK_SKEW_MS {
            return Err(EnvelopeError::ClockSkew);
        }
        let key = (signal.from, signal.session.clone());
        match self.last_seq.get(&key) {
            Some(&last) if signal.seq <= last => Err(EnvelopeError::Replay),
            _ => {
                self.last_seq.insert(key, signal.seq);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(from: &Identity, to: &Identity, seq: u64, now: u64) -> SignedSignal {
        SignedSignal {
            from: from.public_key(),
            to: to.public_key(),
            room: "방".into(),
            session: "s1".into(),
            seq,
            sent_at_ms: now,
            body: SignalBody::Offer {
                sdp: "v=0\r\na=fingerprint:sha-256 AA:BB\r\n".into(),
                prefer: None,
            },
        }
    }

    #[test]
    fn seal_and_open() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let s = signal(&a, &b, 1, 1_000_000);
        let env = Envelope::seal(&a, &s);
        let mut guard = ReplayGuard::new(b.public_key(), "방");
        let got = guard.open(&env, &a.public_key(), 1_000_000).unwrap();
        assert_eq!(got, s);
    }

    #[test]
    fn tampered_sdp_is_rejected() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mut env = Envelope::seal(&a, &signal(&a, &b, 1, 0));
        // 서버가 인증서 지문을 바꿔치기하는 경우
        env.payload = env.payload.replace("AA:BB", "CC:DD");
        assert!(matches!(env.open(), Err(EnvelopeError::Signature(_))));
    }

    #[test]
    fn forged_sender_is_rejected() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mallory = Identity::generate().unwrap();
        // mallory가 a인 척 서명
        let s = signal(&a, &b, 1, 0);
        let payload = serde_json::to_string(&s).unwrap();
        let env = Envelope {
            signature: mallory.sign(&signed_bytes(&payload)),
            payload,
        };
        assert!(env.open().is_err());
    }

    #[test]
    fn sender_must_match_relay() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let c = Identity::generate().unwrap();
        let env = Envelope::seal(&a, &signal(&a, &b, 1, 0));
        let mut guard = ReplayGuard::new(b.public_key(), "방");
        assert!(matches!(
            guard.open(&env, &c.public_key(), 0),
            Err(EnvelopeError::SenderMismatch)
        ));
    }

    #[test]
    fn wrong_recipient_room_and_clock() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let c = Identity::generate().unwrap();
        let s = signal(&a, &b, 1, 0);

        let mut guard_c = ReplayGuard::new(c.public_key(), "방");
        assert!(matches!(
            guard_c.check(&s, 0),
            Err(EnvelopeError::WrongRecipient)
        ));

        let mut other_room = ReplayGuard::new(b.public_key(), "다른방");
        assert!(matches!(
            other_room.check(&s, 0),
            Err(EnvelopeError::WrongRoom)
        ));

        let mut guard_b = ReplayGuard::new(b.public_key(), "방");
        assert!(matches!(
            guard_b.check(&s, MAX_CLOCK_SKEW_MS + 1),
            Err(EnvelopeError::ClockSkew)
        ));
    }

    #[test]
    fn replay_is_rejected() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mut guard = ReplayGuard::new(b.public_key(), "방");
        guard.check(&signal(&a, &b, 1, 0), 0).unwrap();
        guard.check(&signal(&a, &b, 2, 0), 0).unwrap();
        assert!(matches!(
            guard.check(&signal(&a, &b, 2, 0), 0),
            Err(EnvelopeError::Replay)
        ));
        assert!(matches!(
            guard.check(&signal(&a, &b, 1, 0), 0),
            Err(EnvelopeError::Replay)
        ));
        // 새 세션(프로그램을 다시 켬)은 번호를 처음부터 센다.
        let mut fresh = signal(&a, &b, 1, 0);
        fresh.session = "s2".into();
        guard.check(&fresh, 0).unwrap();
    }

    #[test]
    fn clocks_may_differ_by_ten_minutes_either_way() {
        const TEN_MINUTES: u64 = 600_000;
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let sent = 10 * TEN_MINUTES;
        let check =
            |now| ReplayGuard::new(b.public_key(), "방").check(&signal(&a, &b, 1, sent), now);
        check(sent + TEN_MINUTES).unwrap();
        check(sent - TEN_MINUTES).unwrap();
        for now in [sent + TEN_MINUTES + 1, sent - TEN_MINUTES - 1] {
            assert!(matches!(check(now), Err(EnvelopeError::ClockSkew)));
        }
    }

    #[test]
    fn payload_that_is_not_a_signal_is_rejected() {
        let id = Identity::generate().unwrap();
        let env = Envelope {
            payload: "{}".into(),
            signature: id.sign(&signed_bytes("{}")),
        };
        assert!(matches!(env.open(), Err(EnvelopeError::BadPayload(_))));
    }

    #[test]
    fn signals_keep_their_json_names() {
        // 다른 판의 앱과도 말이 통해야 하므로 이름을 고정해 둔다.
        let json = |b: SignalBody| serde_json::to_value(b).unwrap();
        assert_eq!(
            json(SignalBody::Offer {
                sdp: "s".into(),
                prefer: Some("VP8".into())
            }),
            serde_json::json!({"kind": "offer", "sdp": "s", "prefer": "VP8"})
        );
        assert_eq!(
            json(SignalBody::Answer { sdp: "s".into() }),
            serde_json::json!({"kind": "answer", "sdp": "s"})
        );
        assert_eq!(
            json(SignalBody::Candidate {
                mid: "0".into(),
                mline_index: 1,
                candidate: "c".into()
            }),
            serde_json::json!({"kind": "candidate", "mid": "0", "mline_index": 1, "candidate": "c"})
        );
        assert_eq!(json(SignalBody::Bye), serde_json::json!({"kind": "bye"}));
        // 코덱을 고르지 않는 옛 판의 제안도 읽는다
        assert_eq!(
            serde_json::from_str::<SignalBody>(r#"{"kind":"offer","sdp":"s"}"#).unwrap(),
            SignalBody::Offer {
                sdp: "s".into(),
                prefer: None
            }
        );
    }
}
