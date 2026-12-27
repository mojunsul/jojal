//! 미디어 종단 간 암호화 키 (그룹 키).
//!
//! WebRTC의 DTLS-SRTP는 두 기기 사이 구간만 암호화한다. M5에서 참가자가 화면 공유를 대신 넘겨 주면
//! 넘겨 주는 사람은 영상을 풀어 볼 수 있다. 그래서 소리와 영상 프레임 자체를 한 번 더 암호화한다
//! (libwebrtc의 FrameCryptor, AES-GCM).
//!
//! - 각자 자기 송신 키를 만든다 (32바이트 무작위). 받는 쪽은 보낸 사람마다 키를 따로 든다.
//! - 송신 키는 친구별 제어 채널(DTLS로 암호화, 상대 지문은 서명된 시그널로 받음)로 나눠 준다.
//! - 누가 들어오거나 나가면 새 키를 만들어 모두에게 나눠 주고, 잠깐 뒤에 새 키로 바꿔 보낸다.
//!   나간 사람은 그 뒤 프레임을 풀 수 없고, 들어온 사람은 그 전 프레임을 풀 수 없다.
//! - 키 고리(16칸)에 옛 키와 새 키가 같이 있어서, 바꾸는 순간 도착하는 프레임도 풀린다.
//!
//! 인원이 수백 명이 되면 MLS(RFC 9420)가 낫지만, 8명까지는 이 방식이 단순하고 충분하다.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use jojal_protocol::identity::random_bytes;
use libwebrtc::native::frame_cryptor::{
    EncryptionAlgorithm, EncryptionState, FrameCryptor, KeyDerivationAlgorithm, KeyProvider,
    KeyProviderOptions,
};
use libwebrtc::peer_connection_factory::PeerConnectionFactory;
use libwebrtc::rtp_receiver::RtpReceiver;
use libwebrtc::rtp_sender::RtpSender;

/// 키 고리 크기. 키 번호는 0..KEY_RING_SIZE를 돈다.
pub const KEY_RING_SIZE: i32 = 16;
/// 키 길이 (바이트).
pub const KEY_LEN: usize = 32;
/// 새 키를 나눠 준 뒤 실제로 바꿔 보내기까지 기다리는 시간 (모두가 새 키를 받을 시간).
pub const SWITCH_DELAY: Duration = Duration::from_millis(1000);
/// 키 유도에 쓰는 소금. 모든 Jojal 기기가 같아야 한다.
const SALT: &[u8] = b"jojal-media-key-v1";

/// 보낸 사람 한 명의 프레임을 푸는 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaEncryption {
    /// 아직 프레임이 오지 않았거나 상태를 모름
    #[default]
    Unknown,
    /// 키를 받아 잘 풀고 있음
    Ok,
    /// 키가 아직 없음
    MissingKey,
    /// 풀기 실패 (키가 틀림)
    Failed,
}

impl MediaEncryption {
    fn from_state(state: EncryptionState) -> Option<Self> {
        Some(match state {
            EncryptionState::Ok | EncryptionState::KeyRatcheted => Self::Ok,
            EncryptionState::MissingKey => Self::MissingKey,
            EncryptionState::DecryptionFailed | EncryptionState::InternalError => Self::Failed,
            // 보내는 쪽 상태와 처음 상태는 받기 상태로 치지 않는다.
            EncryptionState::New | EncryptionState::EncryptionFailed => return None,
        })
    }

    /// 사람이 읽는 짧은 말.
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "확인 전",
            Self::Ok => "종단 간 암호화됨",
            Self::MissingKey => "키 기다리는 중",
            Self::Failed => "풀기 실패",
        }
    }
}

/// 내 송신 키와 받은 키들.
pub(crate) struct MediaKeys {
    provider: KeyProvider,
    my_id: String,
    /// 지금 보내는 데 쓰는 키 번호
    current: i32,
    /// 키 번호별 내 키 (지금 것과 바꿀 예정인 것)
    mine: HashMap<i32, [u8; KEY_LEN]>,
    /// 바꿀 예정: (키 번호, 바꿀 시각)
    pending: Option<(i32, Instant)>,
    /// 보낸 사람별 받기 상태 (FrameCryptor 콜백이 쓴다)
    states: Arc<Mutex<HashMap<String, MediaEncryption>>>,
}

impl MediaKeys {
    /// `my_id`는 내 공개키 문자열. 첫 키(0번)를 만든다.
    pub(crate) fn new(my_id: String) -> Result<Self> {
        let provider = KeyProvider::new(KeyProviderOptions {
            shared_key: false,
            // 키는 무작위로 새로 만들어 나눠 주므로, 받는 쪽이 스스로 키를 굴리지(ratchet) 않는다.
            ratchet_window_size: 0,
            ratchet_salt: SALT.to_vec(),
            // 키가 늦게 와도 계속 시도한다.
            failure_tolerance: -1,
            key_ring_size: KEY_RING_SIZE,
            key_derivation_algorithm: KeyDerivationAlgorithm::HKDF,
        });
        let mut keys = Self {
            provider,
            my_id,
            current: 0,
            mine: HashMap::new(),
            pending: None,
            states: Arc::new(Mutex::new(HashMap::new())),
        };
        let key = new_key()?;
        keys.install_mine(0, key);
        Ok(keys)
    }

    fn install_mine(&mut self, index: i32, key: [u8; KEY_LEN]) {
        self.provider
            .set_key(self.my_id.clone(), index, key.to_vec());
        self.mine.insert(index, key);
    }

    /// 지금 보내는 키.
    pub(crate) fn current(&self) -> (i32, [u8; KEY_LEN]) {
        (self.current, self.mine[&self.current])
    }

    /// 바꿀 예정인 새 키 (없으면 None).
    pub(crate) fn upcoming(&self) -> Option<(i32, [u8; KEY_LEN])> {
        self.pending.map(|(i, _)| (i, self.mine[&i]))
    }

    /// 새 키를 만든다. 나눠 준 뒤 [`SWITCH_DELAY`] 지나서 [`Self::take_due`]가 바꾼다.
    /// 이미 바꿀 예정인 키가 있으면 그다음 번호를 쓴다.
    pub(crate) fn rotate(&mut self, now: Instant) -> Result<(i32, [u8; KEY_LEN])> {
        let base = self.pending.map(|(i, _)| i).unwrap_or(self.current);
        let index = (base + 1) % KEY_RING_SIZE;
        let key = new_key()?;
        self.install_mine(index, key);
        self.pending = Some((index, now + SWITCH_DELAY));
        // 고리에서 밀려난 옛 키는 들고 있을 필요가 없다.
        let keep = [self.current, index];
        self.mine.retain(|i, _| keep.contains(i));
        Ok((index, key))
    }

    /// 키를 바꿀 시각 (없으면 None).
    pub(crate) fn due(&self) -> Option<Instant> {
        self.pending.map(|(_, at)| at)
    }

    /// 바꿀 시각이 지났으면 새 번호로 바꾸고 그 번호를 돌려준다.
    pub(crate) fn take_due(&mut self, now: Instant) -> Option<i32> {
        let (index, at) = self.pending?;
        if now < at {
            return None;
        }
        self.pending = None;
        self.current = index;
        self.mine.retain(|i, _| *i == index);
        Some(index)
    }

    /// 친구가 보낸 그 사람의 송신 키를 넣는다.
    pub(crate) fn set_peer_key(&self, peer_id: &str, index: u8, key_hex: &str) -> Result<()> {
        let index = i32::from(index);
        if index >= KEY_RING_SIZE {
            return Err(anyhow!("키 번호가 범위를 벗어남 ({index})"));
        }
        let key = decode_hex(key_hex).ok_or_else(|| anyhow!("키 형식이 틀림"))?;
        if key.len() != KEY_LEN {
            return Err(anyhow!("키 길이가 틀림 ({})", key.len()));
        }
        if !self.provider.set_key(peer_id.to_owned(), index, key) {
            return Err(anyhow!("키 넣기 실패"));
        }
        Ok(())
    }

    /// 내 송신 트랙에 암호화를 붙인다.
    pub(crate) fn sender_cryptor(
        &self,
        factory: &PeerConnectionFactory,
        sender: RtpSender,
    ) -> FrameCryptor {
        let fc = FrameCryptor::new_for_rtp_sender(
            factory,
            self.my_id.clone(),
            EncryptionAlgorithm::AesGcm,
            self.provider.clone(),
            sender,
        );
        fc.set_key_index(self.current);
        fc.set_enabled(true);
        fc
    }

    /// 친구 `peer_id`가 보내는 트랙에 풀기를 붙인다.
    pub(crate) fn receiver_cryptor(
        &self,
        factory: &PeerConnectionFactory,
        peer_id: &str,
        receiver: RtpReceiver,
    ) -> FrameCryptor {
        let fc = FrameCryptor::new_for_rtp_receiver(
            factory,
            peer_id.to_owned(),
            EncryptionAlgorithm::AesGcm,
            self.provider.clone(),
            receiver,
        );
        let states = self.states.clone();
        fc.on_state_change(Some(Box::new(move |participant, state| {
            if let Some(s) = MediaEncryption::from_state(state) {
                log::debug!("{participant} 프레임 풀기 상태: {state:?}");
                states
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(participant, s);
            }
        })));
        fc.set_enabled(true);
        fc
    }

    /// 보낸 사람 `peer_id`의 프레임을 푸는 상태.
    pub(crate) fn state_of(&self, peer_id: &str) -> MediaEncryption {
        self.states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(peer_id)
            .copied()
            .unwrap_or_default()
    }

    /// 나간 친구의 상태를 지운다.
    pub(crate) fn forget(&self, peer_id: &str) {
        self.states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(peer_id);
    }
}

fn new_key() -> Result<[u8; KEY_LEN]> {
    random_bytes::<KEY_LEN>().map_err(|e| anyhow!("키 만들기 실패: {e}"))
}

/// 키를 16진수 문자열로 바꾼다 (제어 메시지에 실을 때).
pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || s.len() > KEY_LEN * 2 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip_and_rejects_junk() {
        let key = [7u8; KEY_LEN];
        assert_eq!(decode_hex(&encode_hex(&key)).unwrap(), key.to_vec());
        assert!(decode_hex("zz").is_none());
        assert!(decode_hex("abc").is_none());
        assert!(decode_hex(&"00".repeat(KEY_LEN + 1)).is_none());
    }

    #[test]
    fn rotate_then_switch_after_delay() {
        let mut k = MediaKeys::new("me".into()).unwrap();
        let (i0, key0) = k.current();
        assert_eq!(i0, 0);
        let t = Instant::now();
        let (i1, key1) = k.rotate(t).unwrap();
        assert_eq!(i1, 1);
        assert_ne!(key0, key1);
        // 바꾸기 전에는 옛 키로 보낸다.
        assert_eq!(k.take_due(t), None);
        assert_eq!(k.current().0, 0);
        assert_eq!(k.upcoming().unwrap().0, 1);
        // 잇달아 또 바꾸면 그다음 번호.
        let (i2, _) = k.rotate(t).unwrap();
        assert_eq!(i2, 2);
        assert_eq!(k.take_due(t + SWITCH_DELAY), Some(2));
        assert_eq!(k.current().0, 2);
        assert!(k.upcoming().is_none());
    }

    #[test]
    fn index_wraps_around_ring() {
        let mut k = MediaKeys::new("me".into()).unwrap();
        let t = Instant::now();
        for _ in 0..KEY_RING_SIZE {
            k.rotate(t).unwrap();
            k.take_due(t + SWITCH_DELAY).unwrap();
        }
        assert_eq!(k.current().0, 0);
    }

    #[test]
    fn peer_key_is_checked() {
        let k = MediaKeys::new("me".into()).unwrap();
        let good = encode_hex(&[1u8; KEY_LEN]);
        assert!(k.set_peer_key("friend", 3, &good).is_ok());
        assert!(k.set_peer_key("friend", 16, &good).is_err());
        assert!(k.set_peer_key("friend", 0, "abcd").is_err());
    }

    #[test]
    fn states_are_told_apart() {
        use EncryptionState as S;
        use MediaEncryption as M;
        for (state, shown) in [
            (S::Ok, Some(M::Ok)),
            (S::KeyRatcheted, Some(M::Ok)),
            (S::MissingKey, Some(M::MissingKey)),
            (S::DecryptionFailed, Some(M::Failed)),
            (S::InternalError, Some(M::Failed)),
            (S::New, None),
            (S::EncryptionFailed, None),
        ] {
            assert_eq!(M::from_state(state), shown, "{state:?}");
        }
        assert_eq!(M::Unknown.label(), "확인 전");
        assert_eq!(M::Ok.label(), "종단 간 암호화됨");
        assert_eq!(M::MissingKey.label(), "키 기다리는 중");
        assert_eq!(M::Failed.label(), "풀기 실패");
    }

    #[test]
    fn leaving_friend_is_forgotten() {
        let keys = MediaKeys::new("나".into()).unwrap();
        assert_eq!(keys.state_of("가"), MediaEncryption::Unknown);
        for who in ["가", "나"] {
            keys.states
                .lock()
                .unwrap()
                .insert(who.into(), MediaEncryption::Ok);
        }
        assert_eq!(keys.state_of("가"), MediaEncryption::Ok);
        keys.forget("가");
        assert_eq!(keys.state_of("가"), MediaEncryption::Unknown);
        assert_eq!(keys.state_of("나"), MediaEncryption::Ok);
    }

    #[test]
    fn old_keys_are_not_kept() {
        let mut keys = MediaKeys::new("나".into()).unwrap();
        let t0 = Instant::now();
        assert_eq!((keys.due(), keys.upcoming()), (None, None));
        let (_, first) = keys.current();
        let (i1, k1) = keys.rotate(t0).unwrap();
        // 바꾸기 전에 또 바뀌면 다음 번호를 쓰고, 건너뛴 키는 버린다
        let (i2, k2) = keys.rotate(t0).unwrap();
        assert_eq!((i1, i2), (1, 2));
        assert!(first != k1 && k1 != k2, "키는 매번 새로 만든다");
        assert_eq!(keys.upcoming(), Some((2, k2)));
        assert_eq!(keys.due(), Some(t0 + SWITCH_DELAY));
        let held = |k: &MediaKeys| {
            let mut v: Vec<_> = k.mine.keys().copied().collect();
            v.sort();
            v
        };
        assert_eq!(held(&keys), [0, 2]);
        assert_eq!(keys.take_due(t0 + SWITCH_DELAY), Some(2));
        assert_eq!(held(&keys), [2]);
        assert_eq!(keys.current(), (2, k2));
        assert_eq!(keys.take_due(t0 + SWITCH_DELAY * 2), None);
    }
}
