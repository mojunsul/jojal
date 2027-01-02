//! 내 신원 키와 친구 목록을 디스크에 저장하고 읽는다.
//!
//! 기본 위치는 운영체제의 앱 설정 폴더다.
//! - macOS: `~/Library/Application Support/jojal`
//! - Windows: `%APPDATA%\jojal\config`
//! - Linux: `~/.config/jojal`
//!
//! 한 컴퓨터에서 여러 신원을 시험할 때는 `JOJAL_HOME` 환경 변수나 CLI의 `--home`으로 바꾼다.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use jojal_protocol::{color, Color, Handle, Identity, PublicKey, Revocation};
use serde::{Deserialize, Serialize};

const IDENTITY_FILE: &str = "identity.key";
const FRIENDS_FILE: &str = "friends.json";
const SOCIAL_FILE: &str = "social.json";

/// 친구 한 명.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Friend {
    /// 내가 붙인 이름
    pub name: String,
    /// 친구 기기의 공개키
    pub key: PublicKey,
    /// 친구가 마지막으로 알려 준 새의 색. 꺼져 있을 때도 그 색으로 보이게 적어 둔다.
    #[serde(
        default,
        deserialize_with = "color::or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub color: Option<Color>,
}

/// 친구 목록. 여기 있는 공개키하고만 통화를 연결한다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Friends {
    pub friends: Vec<Friend>,
    /// 차단한 키. 친구였더라도 연결하지 않고, 방에 있어도 알리지 않는다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<Friend>,
}

impl Friends {
    /// 공개키로 친구를 찾는다.
    pub fn get(&self, key: &PublicKey) -> Option<&Friend> {
        self.friends.iter().find(|f| &f.key == key)
    }

    /// 친구인지 본다 (차단한 키는 친구가 아니다).
    pub fn contains(&self, key: &PublicKey) -> bool {
        self.get(key).is_some() && !self.is_blocked(key)
    }

    /// 차단한 키인지 본다.
    pub fn is_blocked(&self, key: &PublicKey) -> bool {
        self.blocked.iter().any(|b| &b.key == key)
    }

    /// 친구를 이름으로 차단한다. 친구 목록에서 빼서 차단 목록으로 옮긴다.
    pub fn block(&mut self, name: &str) -> Result<PublicKey> {
        let Some(pos) = self.friends.iter().position(|f| f.name == name) else {
            bail!("'{name}' 이름의 친구가 없음");
        };
        let friend = self.friends.remove(pos);
        let key = friend.key;
        self.block_key(&friend.name, key);
        Ok(key)
    }

    /// 키를 차단한다 (친구가 아닌 키도 된다). 친구 목록에 있으면 뺀다.
    pub fn block_key(&mut self, name: &str, key: PublicKey) {
        self.friends.retain(|f| f.key != key);
        if !self.is_blocked(&key) {
            self.blocked.push(Friend {
                name: name.to_owned(),
                key,
                color: None,
            });
        }
    }

    /// 친구가 보낸 키 폐기 증명서를 받아들인다 (서명은 이미 확인한 것이어야 함).
    /// 그 키를 친구 목록에서 빼고 차단한다. 친구였으면 그 이름을 돌려준다.
    pub fn apply_revocation(&mut self, revocation: &Revocation) -> Option<String> {
        let name = self.get(&revocation.key).map(|f| f.name.clone());
        let label = match &name {
            Some(n) => format!("{n} (폐기된 기기)"),
            None => format!("폐기된 키 {}", revocation.key.short()),
        };
        self.block_key(&label, revocation.key);
        name
    }

    /// 차단을 푼다. 친구로 되돌리지는 않는다 (다시 추가해야 함). 풀었으면 true.
    pub fn unblock(&mut self, name: &str) -> bool {
        let before = self.blocked.len();
        self.blocked.retain(|b| b.name != name);
        before != self.blocked.len()
    }

    /// 화면에 보여줄 이름. 친구가 아니면 공개키 앞부분.
    pub fn display_name(&self, key: &PublicKey) -> String {
        self.get(key)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| format!("모르는 키 {}", key.short()))
    }

    /// 친구를 추가한다. 같은 이름이나 같은 키가 있으면 실패한다.
    pub fn add(&mut self, name: &str, key: PublicKey) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("이름이 비어 있음");
        }
        if let Some(f) = self.get(&key) {
            bail!("이 키는 이미 '{}'(으)로 등록되어 있음", f.name);
        }
        if let Some(b) = self.blocked.iter().find(|b| b.key == key) {
            bail!(
                "이 키는 '{}'(으)로 차단되어 있음. 먼저 차단을 풀어야 함",
                b.name
            );
        }
        if self.friends.iter().any(|f| f.name == name) {
            bail!("'{name}' 이름의 친구가 이미 있음");
        }
        self.friends.push(Friend {
            name: name.to_owned(),
            key,
            color: None,
        });
        Ok(())
    }

    /// 닉네임으로 친구를 추가한다. 같은 이름의 친구가 이미 있으면 `닉네임#태그`로 구분한다.
    /// 붙인 이름을 돌려준다.
    pub fn add_handle(&mut self, handle: &Handle, key: PublicKey) -> Result<String> {
        let taken = |f: &Self, n: &str| f.friends.iter().any(|x| x.name == n);
        let name = if taken(self, &handle.nickname) {
            handle.to_string()
        } else {
            handle.nickname.clone()
        };
        self.add(&name, key)?;
        Ok(name)
    }

    /// 친구가 알려 준 새의 색을 적는다.
    pub fn set_color(&mut self, key: &PublicKey, color: Option<Color>) {
        if let Some(f) = self.friends.iter_mut().find(|f| f.key == *key) {
            f.color = color;
        }
    }

    /// 이름으로 친구를 지운다. 지웠으면 true.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.friends.len();
        self.friends.retain(|f| f.name != name);
        before != self.friends.len()
    }
}

/// 닉네임과 보낸 친구 요청처럼 통화 밖의 일에 쓰는 설정.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Social {
    /// 내 닉네임 (비어 있으면 아직 정하지 않음)
    pub nickname: String,
    /// 내가 고른 내 새의 색 (고르지 않았으면 비워 두고 파일에도 적지 않는다)
    #[serde(
        default,
        deserialize_with = "color::or_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub color: Option<Color>,
    /// 보냈지만 아직 받아들여지지 않은 친구 요청
    pub sent: Vec<SentRequest>,
    /// 내가 거절한 친구 요청 (다시 와도 묻지 않는다)
    pub declined: Vec<PublicKey>,
}

/// 보낸 친구 요청.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentRequest {
    pub handle: Handle,
    /// 찾은 키. 한 번 찾으면 바꾸지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<PublicKey>,
}

/// 신원 키와 친구 목록이 들어 있는 폴더.
#[derive(Debug, Clone)]
pub struct Profile {
    dir: PathBuf,
}

impl Profile {
    /// 기본 폴더(`JOJAL_HOME` 또는 운영체제 설정 폴더)를 쓴다.
    pub fn default_location() -> Result<Self> {
        if let Some(home) = std::env::var_os("JOJAL_HOME") {
            return Ok(Self::at(PathBuf::from(home)));
        }
        let dirs = directories::ProjectDirs::from("", "", "jojal")
            .context("설정 폴더 위치를 찾을 수 없음")?;
        Ok(Self::at(dirs.config_dir().to_path_buf()))
    }

    /// 지정한 폴더를 쓴다.
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// 폴더 경로.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 저장된 신원을 읽고, 없으면 새로 만들어 저장한다. 새로 만들었으면 두 번째 값이 true.
    pub fn load_or_create_identity(&self) -> Result<(Identity, bool)> {
        let path = self.dir.join(IDENTITY_FILE);
        if path.exists() {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("{} 읽기 실패", path.display()))?;
            let id = Identity::from_secret_string(&text)
                .with_context(|| format!("{} 의 키 형식이 올바르지 않음", path.display()))?;
            return Ok((id, false));
        }
        let id = Identity::generate()?;
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("{} 폴더 만들기 실패", self.dir.display()))?;
        write_private(&path, &(id.to_secret_string() + "\n"))?;
        Ok((id, true))
    }

    /// 친구 목록을 읽는다. 파일이 없으면 빈 목록.
    pub fn load_friends(&self) -> Result<Friends> {
        let path = self.dir.join(FRIENDS_FILE);
        if !path.exists() {
            return Ok(Friends::default());
        }
        let text =
            fs::read_to_string(&path).with_context(|| format!("{} 읽기 실패", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("{} 형식 오류", path.display()))
    }

    /// 통화 밖의 설정을 읽는다. 파일이 없거나 깨졌으면 기본값.
    ///
    /// 보낸 요청 하나를 읽지 못해도 나머지 설정은 살린다. 태그가 짧던 때(#115)에 보낸 요청은
    /// 상대를 이미 찾았으면 키에서 새 태그를 계산해 이어 가고, 못 찾았으면 버린다.
    pub fn load_social(&self) -> Social {
        self.load_social_and_outdated().0
    }

    /// [`Self::load_social`]에 더해, 옛 태그라서 버린 요청의 닉네임도 돌려준다 (사용자에게 알려 줄 때 씀).
    pub fn load_social_and_outdated(&self) -> (Social, Vec<String>) {
        let read = || {
            let text = fs::read_to_string(self.dir.join(SOCIAL_FILE)).ok()?;
            let mut file: serde_json::Value = serde_json::from_str(&text).ok()?;
            let sent = file.as_object_mut()?.remove("sent");
            let mut social: Social = serde_json::from_value(file).ok()?;
            let mut outdated = vec![];
            for entry in sent
                .as_ref()
                .and_then(|s| s.as_array())
                .into_iter()
                .flatten()
            {
                match read_sent(entry) {
                    Ok(request) => social.sent.push(request),
                    Err(Some(nickname)) => outdated.push(nickname),
                    Err(None) => log::warn!("읽을 수 없는 친구 요청을 건너뜀"),
                }
            }
            Some((social, outdated))
        };
        read().unwrap_or_default()
    }

    /// 통화 밖의 설정을 저장한다.
    pub fn save_social(&self, social: &Social) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("{} 폴더 만들기 실패", self.dir.display()))?;
        let path = self.dir.join(SOCIAL_FILE);
        let text = serde_json::to_string_pretty(social)? + "\n";
        fs::write(&path, text).with_context(|| format!("{} 쓰기 실패", path.display()))
    }

    /// 친구 목록을 저장한다.
    pub fn save_friends(&self, friends: &Friends) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("{} 폴더 만들기 실패", self.dir.display()))?;
        let path = self.dir.join(FRIENDS_FILE);
        let text = serde_json::to_string_pretty(friends)? + "\n";
        fs::write(&path, text).with_context(|| format!("{} 쓰기 실패", path.display()))
    }
}

/// 저장된 요청 하나를 읽는다. 옛 태그라서 못 쓰면 닉네임을 돌려준다.
fn read_sent(entry: &serde_json::Value) -> std::result::Result<SentRequest, Option<String>> {
    if let Ok(request) = SentRequest::deserialize(entry) {
        return Ok(request);
    }
    let handle = entry.get("handle").ok_or(None)?;
    let nickname = handle
        .get("nickname")
        .and_then(|n| n.as_str())
        .ok_or(None)?;
    let key = entry
        .get("key")
        .and_then(|k| PublicKey::deserialize(k).ok());
    match key.map(|k| (k, Handle::of(&k, nickname))) {
        Some((key, Ok(handle))) => Ok(SentRequest {
            handle,
            key: Some(key),
        }),
        _ => Err(Some(nickname.to_owned())),
    }
}

/// 나만 읽을 수 있게 파일을 쓴다 (유닉스 계열은 권한 600).
pub(crate) fn write_private(path: &Path, contents: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("{} 만들기 실패", path.display()))?;
        f.write_all(contents.as_bytes())?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        // Windows는 사용자 폴더(%APPDATA%)의 기본 권한이 이미 본인 전용이다.
        fs::write(path, contents).with_context(|| format!("{} 만들기 실패", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_moves_friend_out_and_blocks_re_adding() {
        let a = Identity::generate().unwrap().public_key();
        let mut f = Friends::default();
        f.add("가", a).unwrap();
        assert!(f.contains(&a));
        assert_eq!(f.block("가").unwrap(), a);
        assert!(!f.contains(&a));
        assert!(f.is_blocked(&a));
        assert!(
            f.add("가", a).is_err(),
            "차단한 키는 바로 다시 추가할 수 없음"
        );
        assert!(f.unblock("가"));
        assert!(!f.is_blocked(&a));
        f.add("가", a).unwrap();
        assert!(f.contains(&a));
        assert!(f.block("없는 사람").is_err());
    }

    #[test]
    fn revocation_blocks_the_lost_device() {
        let lost = Identity::generate().unwrap();
        let mut f = Friends::default();
        f.add("민수 노트북", lost.public_key()).unwrap();
        let r = Revocation::create(&lost, 1);
        assert_eq!(f.apply_revocation(&r).as_deref(), Some("민수 노트북"));
        assert!(!f.contains(&lost.public_key()));
        assert!(f.is_blocked(&lost.public_key()));
        assert_eq!(f.blocked[0].name, "민수 노트북 (폐기된 기기)");
        // 같은 증명서를 두 번 받아도 한 번만 막는다
        f.apply_revocation(&r);
        assert_eq!(f.blocked.len(), 1);
    }

    #[test]
    fn old_friends_file_without_blocked_still_loads() {
        let f: Friends = serde_json::from_str(r#"{"friends":[]}"#).unwrap();
        assert!(f.blocked.is_empty());
        assert_eq!(serde_json::to_string(&f).unwrap(), r#"{"friends":[]}"#);
    }

    #[test]
    fn identity_is_created_once() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path());
        let (a, created) = profile.load_or_create_identity().unwrap();
        assert!(created);
        let (b, created) = profile.load_or_create_identity().unwrap();
        assert!(!created);
        assert_eq!(a.public_key(), b.public_key());
    }

    #[cfg(unix)]
    #[test]
    fn identity_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path());
        profile.load_or_create_identity().unwrap();
        let mode = fs::metadata(dir.path().join(IDENTITY_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn settings_from_before_the_longer_tag_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path());
        let found = Identity::generate().unwrap().public_key();
        let declined = Identity::generate().unwrap().public_key();
        let old = format!(
            r#"{{"nickname":"동균","servers":["ws://192.168.0.10:8787"],"lan":false,
                "sent":[
                  {{"handle":{{"nickname":"찾은 사람","tag":"7K3M9Q"}},"key":"{found}"}},
                  {{"handle":{{"nickname":"못 찾은 사람","tag":"7K3M9Q"}}}},
                  {{"handle":{{"nickname":"새 태그","tag":"7K3M9QXT4B"}}}},
                  {{"엉뚱한":1}}
                ],
                "declined":["{declined}"]}}"#
        );
        fs::write(dir.path().join(SOCIAL_FILE), old).unwrap();

        let (s, outdated) = profile.load_social_and_outdated();
        assert_eq!(s.nickname, "동균");
        assert_eq!(s.declined, [declined]);
        // 이미 찾은 사람은 키에서 새 태그를 계산해 이어 가고, 못 찾은 사람은 버리고 이름을 알려 준다.
        assert_eq!(s.sent.len(), 2, "{:?}", s.sent);
        assert_eq!(s.sent[0].key, Some(found));
        assert_eq!(s.sent[0].handle, Handle::of(&found, "찾은 사람").unwrap());
        assert_eq!(s.sent[1].handle.nickname, "새 태그");
        assert_eq!(outdated, ["못 찾은 사람"]);

        // 한 번 저장하면 다음부터는 알리지 않는다.
        profile.save_social(&s).unwrap();
        assert_eq!(profile.load_social_and_outdated(), (s, vec![]));
    }

    #[test]
    fn friends_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path());
        assert!(profile.load_friends().unwrap().friends.is_empty());

        let key = Identity::generate().unwrap().public_key();
        let mut friends = Friends::default();
        friends.add("민수", key).unwrap();
        assert!(friends
            .add("민수", Identity::generate().unwrap().public_key())
            .is_err());
        assert!(friends.add("다른이름", key).is_err());
        profile.save_friends(&friends).unwrap();

        let loaded = profile.load_friends().unwrap();
        assert_eq!(loaded, friends);
        assert_eq!(loaded.display_name(&key), "민수");
        assert!(friends.remove("민수"));
        assert!(!friends.contains(&key));
    }

    fn key() -> PublicKey {
        Identity::generate().unwrap().public_key()
    }

    #[test]
    fn names_are_trimmed_and_unique() {
        let (a, b) = (key(), key());
        let mut f = Friends::default();
        assert!(f.add("  ", a).is_err());
        f.add(" 민수 ", a).unwrap();
        assert_eq!(f.get(&a).unwrap().name, "민수");
        assert!(f.add("민수", b).is_err());
        assert_eq!(f.friends.len(), 1);
        assert!(!f.remove("영희"));
        assert!(!f.unblock("영희"));
        assert_eq!(f.display_name(&b), format!("모르는 키 {}", b.short()));
    }

    #[test]
    fn same_nickname_gets_its_tag() {
        let (a, b, c) = (key(), key(), key());
        let mut f = Friends::default();
        let handle = |k: &PublicKey| Handle::of(k, "민수").unwrap();
        assert_eq!(f.add_handle(&handle(&a), a).unwrap(), "민수");
        let second = f.add_handle(&handle(&b), b).unwrap();
        assert_eq!(second, handle(&b).to_string());
        assert!(second.starts_with("민수#"));
        assert_eq!(f.display_name(&b), second);
        // 이미 친구인 키는 이름이 달라도 다시 넣지 않는다
        assert!(f.add_handle(&Handle::of(&a, "영희").unwrap(), a).is_err());
        f.block_key("민수", c);
        assert!(f.add_handle(&handle(&c), c).is_err());
        f.block_key("민수", a);
        assert!(
            f.get(&a).is_none() && f.contains(&b),
            "차단한 사람만 빠진다"
        );
    }

    #[test]
    fn blocked_key_is_never_a_friend() {
        let (a, b) = (key(), key());
        let mut f = Friends::default();
        f.block_key("모르는 사람", a);
        f.block_key("또", a);
        assert_eq!(f.blocked.len(), 1);
        assert!(!f.is_blocked(&b));
        // 파일을 손으로 고쳐 친구와 차단에 다 있어도 차단이 이긴다
        f.friends.push(Friend {
            name: "가".into(),
            key: a,
            color: None,
        });
        assert!(f.get(&a).is_some() && !f.contains(&a));
    }

    #[test]
    fn colors_of_friends_are_kept_and_old_files_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let p = Profile::at(dir.path());
        let (a, b) = (key(), key());
        let sky = Some(Color([0x6F, 0xA6, 0xCC]));
        let mut f = Friends::default();
        f.add("가", a).unwrap();
        f.add("나", b).unwrap();
        p.save_friends(&f).unwrap();
        let file = || fs::read_to_string(dir.path().join(FRIENDS_FILE)).unwrap();
        assert!(
            !file().contains("color"),
            "고르지 않은 친구는 옛 파일과 같다"
        );
        f.set_color(&b, sky);
        p.save_friends(&f).unwrap();
        let read = p.load_friends().unwrap();
        assert_eq!((read.friends[0].color, read.friends[1].color), (None, sky));
        // 색이 깨져도 친구는 그대로다
        fs::write(
            dir.path().join(FRIENDS_FILE),
            file().replace("#6FA6CC", "x"),
        )
        .unwrap();
        let read = p.load_friends().unwrap();
        assert_eq!((read.friends.len(), read.friends[1].color), (2, None));
    }

    #[test]
    fn revoking_a_stranger_blocks_it_under_its_key() {
        let lost = Identity::generate().unwrap();
        let mut f = Friends::default();
        assert_eq!(f.apply_revocation(&Revocation::create(&lost, 1)), None);
        let short = lost.public_key().short();
        assert_eq!(f.blocked[0].name, format!("폐기된 키 {short}"));
    }

    #[test]
    fn social_settings_round_trip_and_survive_damage() {
        let dir = tempfile::tempdir().unwrap();
        // 없는 폴더에 저장해도 만들어서 넣는다
        let p = Profile::at(dir.path().join("a").join("b"));
        assert_eq!(p.dir(), dir.path().join("a").join("b"));
        assert_eq!(p.load_social(), Social::default());
        let k = key();
        let social = Social {
            nickname: "가".into(),
            color: Some(Color([0x6F, 0xA6, 0xCC])),
            sent: vec![SentRequest {
                handle: Handle::of(&k, "나").unwrap(),
                key: Some(k),
            }],
            declined: vec![k],
        };
        p.save_social(&social).unwrap();
        assert_eq!(p.load_social(), social);
        let file = p.dir().join(SOCIAL_FILE);
        // 옛 버전이 쓴 파일에 없는 칸은 기본값
        fs::write(&file, r#"{"nickname":"가"}"#).unwrap();
        assert_eq!(p.load_social().nickname, "가");
        assert_eq!(p.load_social().color, None);
        // 색이 깨져도 닉네임까지 잃지 않는다
        fs::write(&file, r#"{"nickname":"가","color":"파랑"}"#).unwrap();
        assert_eq!(p.load_social().nickname, "가");
        fs::write(&file, "{").unwrap();
        assert_eq!(p.load_social(), Social::default());
    }

    #[test]
    fn broken_key_or_friend_file_is_an_error_not_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        let p = Profile::at(dir.path());
        fs::write(dir.path().join(IDENTITY_FILE), "깨짐").unwrap();
        fs::write(dir.path().join(FRIENDS_FILE), "{").unwrap();
        assert!(p.load_or_create_identity().is_err());
        assert!(p.load_friends().is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join(IDENTITY_FILE)).unwrap(),
            "깨짐",
            "새 키로 덮어쓰지 않는다"
        );
        // 쓸 수 없는 곳이면 저장했다고 하지 않는다
        let bad = Profile::at(dir.path().join(FRIENDS_FILE));
        assert!(bad.save_friends(&Friends::default()).is_err());
        assert!(bad.save_social(&Social::default()).is_err());
        assert!(bad.load_or_create_identity().is_err());
    }
}
