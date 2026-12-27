//! 기기를 잃어버렸을 때 그 기기의 신원 키를 폐기하는 증명서.
//!
//! Jojal에는 계정 서버가 없어서, 친구 목록과 키를 각 기기가 들고 있다. 기기를 잃어버리면
//! 그 기기의 키로 누군가 나인 척 친구에게 연결할 수 있다. 그래서 키를 만들 때(또는 기기가 아직
//! 내 손에 있을 때) **그 키 스스로 서명한 폐기 증명서**를 미리 만들어 따로 보관해 둔다.
//!
//! 기기를 잃어버리면 이 증명서를
//! - 서버 PC의 시그널링 서버에 올려서, 그 키로는 방에 들어오지 못하게 하고
//! - 친구에게 보내서, 친구 기기가 그 키를 차단하게 한다.
//!
//! 증명서는 그 키의 주인만 만들 수 있으므로(서명 확인), 남이 내 키를 폐기할 수는 없다.
//! 증명서가 새면 누구나 내 키를 폐기할 수 있지만, 키를 훔칠 수는 없다.

use serde::{Deserialize, Serialize};

use crate::identity::{Identity, IdentityError, PublicKey};

/// 폐기 서명 앞에 붙이는 구분자 (다른 서명과 섞이지 않게).
const REVOKE_DOMAIN: &[u8] = b"jojal-revoke-v1\0";

/// 키 폐기 증명서.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revocation {
    /// 폐기할 키
    pub key: PublicKey,
    /// 만든 시각 (유닉스 밀리초, 참고용)
    pub created_at_ms: u64,
    /// `key`로 한 서명 (base64url)
    pub signature: String,
}

impl Revocation {
    /// 내 키를 폐기하는 증명서를 만든다.
    pub fn create(identity: &Identity, created_at_ms: u64) -> Self {
        let key = identity.public_key();
        let signature = identity.sign(&signing_bytes(&key, created_at_ms));
        Self {
            key,
            created_at_ms,
            signature,
        }
    }

    /// 서명이 그 키로 만든 것인지 확인한다.
    pub fn verify(&self) -> Result<(), IdentityError> {
        self.key.verify(
            &signing_bytes(&self.key, self.created_at_ms),
            &self.signature,
        )
    }

    /// 보관하거나 붙여 넣기 좋은 한 줄 글자.
    pub fn to_text(&self) -> String {
        format!(
            "{PREFIX}{}",
            serde_json::to_string(self).expect("폐기 증명서는 항상 JSON으로 바뀜")
        )
    }

    /// [`Self::to_text`]로 만든 글자를 읽고 서명까지 확인한다. 앞뒤 공백과 줄바꿈은 무시한다.
    pub fn from_text(text: &str) -> Result<Self, RevocationError> {
        let text = text.trim();
        let json = text.strip_prefix(PREFIX).unwrap_or(text);
        let r: Self = serde_json::from_str(json).map_err(|_| RevocationError::BadFormat)?;
        r.verify().map_err(|_| RevocationError::BadSignature)?;
        Ok(r)
    }
}

/// 증명서 글자 앞에 붙이는 표시.
const PREFIX: &str = "jojal-revoke:";

fn signing_bytes(key: &PublicKey, created_at_ms: u64) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(REVOKE_DOMAIN);
    msg.extend_from_slice(key.as_bytes());
    msg.extend_from_slice(&created_at_ms.to_be_bytes());
    msg
}

/// 증명서를 읽지 못한 이유.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RevocationError {
    #[error("폐기 증명서 형식이 틀림")]
    BadFormat,
    #[error("폐기 증명서 서명이 그 키의 것이 아님")]
    BadSignature,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_verify() {
        let id = Identity::generate().unwrap();
        let r = Revocation::create(&id, 1_700_000_000_000);
        let text = r.to_text();
        assert!(text.starts_with("jojal-revoke:"));
        let back = Revocation::from_text(&format!("  {text}\n")).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.key, id.public_key());
    }

    #[test]
    fn someone_else_cannot_revoke_my_key() {
        let me = Identity::generate().unwrap();
        let attacker = Identity::generate().unwrap();
        // 공격자가 자기 키로 서명하고 키 칸만 내 키로 바꿈
        let mut forged = Revocation::create(&attacker, 1);
        forged.key = me.public_key();
        assert_eq!(
            Revocation::from_text(&forged.to_text()),
            Err(RevocationError::BadSignature)
        );
        // 시각을 바꿔도 서명이 깨진다
        let mut changed = Revocation::create(&me, 1);
        changed.created_at_ms = 2;
        assert!(changed.verify().is_err());
        assert_eq!(
            Revocation::from_text("jojal-revoke:{not json"),
            Err(RevocationError::BadFormat)
        );
    }

    #[test]
    fn certificate_without_its_prefix_is_also_read() {
        let id = Identity::generate().unwrap();
        let r = Revocation::create(&id, 5);
        let text = r.to_text();
        let json = text.strip_prefix("jojal-revoke:").unwrap();
        assert_eq!(Revocation::from_text(json).unwrap(), r);
    }
}
