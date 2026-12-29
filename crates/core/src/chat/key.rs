//! 저장한 대화를 여는 열쇠.
//!
//! - **Windows:** 자격 증명 관리자에 둔다. 앱 폴더만 복사해 가서는 대화를 열 수 없다.
//! - **Mac, Linux:** 신원 키 옆의 파일에 둔다 (나만 읽을 수 있음). Mac 키체인은 Apple 개발자 인증서로
//!   서명하지 않은 앱이면 새 판마다 암호를 물을 수 있어서 쓰지 않는다. 그래서 앱 폴더를 통째로
//!   복사해 간 사람은 대화를 읽을 수 있다. 정식 서명을 하게 되면 키체인으로 옮긴다.

use anyhow::{Context, Result};
use jojal_protocol::identity::random_bytes;
use jojal_protocol::PublicKey;

use crate::profile::Profile;

/// 대화를 암호화하는 열쇠.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatKey(pub(crate) [u8; 32]);

/// 로그에 남지 않게 가린다.
impl std::fmt::Debug for ChatKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChatKey(숨김)")
    }
}

impl ChatKey {
    /// 저장해 둔 열쇠를 읽고, 없으면 새로 만들어 저장한다.
    ///
    /// 읽을 수 없는 까닭이 잠깐의 문제일 수 있으면 새로 만들지 않고 오류를 돌려준다. 새 열쇠로는
    /// 지난 대화를 열 수 없기 때문이다.
    pub fn load_or_create(profile: &Profile, me: &PublicKey) -> Result<Self> {
        if let Some(key) = place::load(profile, me)? {
            return Ok(Self(key));
        }
        let key = random_bytes()?;
        place::save(profile, me, &key)?;
        Ok(Self(key))
    }
}

#[cfg(windows)]
mod place {
    use super::*;

    const SERVICE: &str = "io.github.mojunsul.jojal";

    /// 한 컴퓨터에서 여러 사람으로 시험할 수 있으므로 공개키로 나눈다.
    pub(super) fn entry(me: &PublicKey) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, &format!("chat-{me}")).context("자격 증명 관리자를 쓸 수 없음")
    }

    pub(super) fn load(_: &Profile, me: &PublicKey) -> Result<Option<[u8; 32]>> {
        match entry(me)?.get_secret() {
            Ok(secret) => Ok(secret.try_into().ok()),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e).context("자격 증명 관리자에서 대화 열쇠를 읽지 못함"),
        }
    }

    pub(super) fn save(_: &Profile, me: &PublicKey, key: &[u8; 32]) -> Result<()> {
        entry(me)?
            .set_secret(key)
            .context("자격 증명 관리자에 대화 열쇠를 넣지 못함")
    }
}

#[cfg(not(windows))]
mod place {
    use std::fs;
    use std::io::ErrorKind;

    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;

    use super::*;
    use crate::profile::write_private;

    pub(super) const FILE: &str = "chat.key";

    pub(super) fn load(profile: &Profile, _: &PublicKey) -> Result<Option<[u8; 32]>> {
        let path = profile.dir().join(FILE);
        let text = match fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("{} 읽기 실패", path.display())),
        };
        let key = URL_SAFE_NO_PAD
            .decode(text.trim_ascii())
            .ok()
            .and_then(|raw| raw.try_into().ok());
        if key.is_none() {
            // 되살릴 길이 있을지 모르니 지우지 않고 옆으로 옮긴다.
            let aside = (1..)
                .map(|n| path.with_extension(format!("key-broken-{n}")))
                .find(|p| !p.exists())
                .expect("빈 이름은 언젠가 나온다");
            fs::rename(&path, &aside).with_context(|| format!("{} 옮기기 실패", path.display()))?;
            log::warn!("대화 열쇠가 깨져 새로 만듦");
        }
        Ok(key)
    }

    pub(super) fn save(profile: &Profile, _: &PublicKey, key: &[u8; 32]) -> Result<()> {
        fs::create_dir_all(profile.dir())
            .with_context(|| format!("{} 폴더 만들기 실패", profile.dir().display()))?;
        let path = profile.dir().join(FILE);
        write_private(&path, &(URL_SAFE_NO_PAD.encode(key) + "\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojal_protocol::Identity;

    fn me() -> PublicKey {
        Identity::generate().unwrap().public_key()
    }

    /// 시험이 만든 열쇠를 운영체제 보관함에서 치운다.
    struct Clean(PublicKey);

    impl Drop for Clean {
        fn drop(&mut self) {
            #[cfg(windows)]
            let _ = place::entry(&self.0).and_then(|e| Ok(e.delete_credential()?));
            #[cfg(not(windows))]
            let _ = self.0;
        }
    }

    #[test]
    fn the_key_is_made_once_and_differs_between_people() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path().join("없던 폴더"));
        let me = me();
        let _clean = Clean(me);
        let a = ChatKey::load_or_create(&profile, &me).unwrap();
        assert_eq!(ChatKey::load_or_create(&profile, &me).unwrap(), a);
        assert_ne!(a.0, [0; 32]);

        let other = tempfile::tempdir().unwrap();
        let you = Identity::generate().unwrap().public_key();
        let _clean = Clean(you);
        let b = ChatKey::load_or_create(&Profile::at(other.path()), &you).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn the_key_is_not_printed() {
        assert_eq!(format!("{:?}", ChatKey([7; 32])), "ChatKey(숨김)");
    }

    #[cfg(not(windows))]
    mod file {
        use super::*;
        use place::FILE;
        use std::fs;

        #[test]
        fn only_i_can_read_the_key_file() {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            ChatKey::load_or_create(&Profile::at(dir.path()), &me()).unwrap();
            let mode = fs::metadata(dir.path().join(FILE)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }

        #[test]
        fn a_damaged_key_file_is_kept_aside_and_replaced() {
            let dir = tempfile::tempdir().unwrap();
            let (profile, me) = (Profile::at(dir.path()), me());
            fs::write(dir.path().join(FILE), "깨짐").unwrap();
            let key = ChatKey::load_or_create(&profile, &me).unwrap();
            assert_eq!(ChatKey::load_or_create(&profile, &me).unwrap(), key);
            // 또 깨져도 먼저 옮겨 둔 것을 덮어쓰지 않는다
            fs::write(dir.path().join(FILE), "깨짐").unwrap();
            assert_ne!(ChatKey::load_or_create(&profile, &me).unwrap(), key);
            let kept = fs::read_dir(dir.path())
                .unwrap()
                .filter(|e| fs::read(e.as_ref().unwrap().path()).unwrap() == "깨짐".as_bytes());
            assert_eq!(kept.count(), 2, "깨진 파일은 지우지 않는다");
        }

        #[test]
        fn an_unreadable_key_file_is_an_error_not_a_new_key() {
            let dir = tempfile::tempdir().unwrap();
            // 폴더라서 읽을 수 없다
            fs::create_dir(dir.path().join(FILE)).unwrap();
            let err = ChatKey::load_or_create(&Profile::at(dir.path()), &me()).unwrap_err();
            assert!(format!("{err:#}").contains("읽기 실패"), "{err:#}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_the_key_out_of_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let me = me();
        let _clean = Clean(me);
        ChatKey::load_or_create(&Profile::at(dir.path()), &me).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
