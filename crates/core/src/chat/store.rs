//! 대화 기록을 내 컴퓨터에 암호화해서 남긴다.
//!
//! 프로필 폴더의 `chats` 안에 친구마다 파일이 두 개 있다. 파일 이름에서 누구인지 알 수 없다.
//!
//! - **`<이름>.<세대>.log`:** 쓴 차례대로 뒤에 덧붙이기만 하는 기록. 말 하나가 한 칸이고, 칸마다 따로
//!   암호화한다. 칸의 자리까지 함께 확인하므로 순서를 바꾸거나 다른 곳에 옮겨 붙이면 열리지 않는다.
//! - **`<이름>.state`:** 어디까지 전달됐고 읽었는지. 통째로 새로 써서 바꿔치기한다.
//!   켤 때는 이것을 읽고, 그 뒤에 덧붙은 칸만 마저 읽는다. 그래서 대화가 길어도 늦어지지 않는다.
//!
//! 칸은 `길이 | 암호문 | 길이` 모양이라 뒤에서부터도 읽을 수 있다.
//!
//! **한 번씩만, 차례대로:** 내가 쓴 말에는 1씩 늘어나는 번호가 붙는다. 받는 쪽은 파일에 남긴 다음에
//! "몇 번까지 받았다"고 답하고, 이미 받은 번호는 버린다. 답을 못 받은 말은 다시 보낸다.
//! 번호는 `stream`(기록을 새로 만들 때마다 정하는 임의 값) 안에서만 뜻이 있다.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use jojal_protocol::identity::random_bytes;
use jojal_protocol::PublicKey;
use ring::{aead, hkdf, hmac};
use serde::{Deserialize, Serialize};

use super::key::ChatKey;

/// 말 하나의 최대 길이 (통화 중 채팅과 같다).
pub const MAX_TEXT_BYTES: usize = 4 * 1024;
/// 친구 한 명에게 쌓아 둘 수 있는, 아직 못 보낸 말의 수.
pub const MAX_PENDING: usize = 1000;

/// 말 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// 내가 쓴 말인지
    pub mine: bool,
    /// 쓴 사람이 붙인 번호
    pub seq: u64,
    /// 쓴 시각 (유닉스 밀리초, 쓴 사람의 시계)
    pub at_ms: u64,
    pub text: String,
    /// 내가 썼는데 아직 상대가 받지 못했는지
    pub pending: bool,
}

/// 대화의 한 토막. 오래된 것부터 들어 있다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub messages: Vec<Message>,
    /// 더 오래된 말이 있으면, 이어서 읽을 자리
    pub earlier: Option<u64>,
}

/// 대화 폴더 이름.
const FOLDER: &str = "chats";
/// 열쇠가 맞는지 보는 파일과, 앱 하나만 쓰게 잠그는 파일.
const CHECK_FILE: &str = "check";
const LOCK_FILE: &str = "lock";
const CHECK_TEXT: &[u8] = b"jojal chats";
/// 상태를 다시 쓰지 않고 덧붙일 수 있는 칸 수. 켤 때 다시 읽는 양이 이보다 많아지지 않는다.
const SAVE_EVERY: u32 = 256;
/// 칸 앞뒤에 붙는 길이의 크기.
const LEN: u64 = 4;
/// 암호문 한 덩이의 최대 크기. 제어 문자만 있는 말도 들어간다.
const MAX_SEALED: u64 = 32 * 1024;
const MAX_STREAM_CHARS: usize = 64;

/// 암호화 열쇠 하나. 쓰는 곳마다 다른 열쇠를 만들어 쓴다.
struct Cipher(aead::LessSafeKey);

impl std::fmt::Debug for Cipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cipher(숨김)")
    }
}

impl Cipher {
    fn new(key: &ChatKey, purpose: &[&[u8]]) -> Self {
        let secret = hkdf::Salt::new(hkdf::HKDF_SHA256, b"jojal-chat-v1").extract(&key.0);
        let okm = secret
            .expand(purpose, &aead::CHACHA20_POLY1305)
            .expect("열쇠 길이는 늘 맞다");
        Self(aead::LessSafeKey::new(aead::UnboundKey::from(okm)))
    }

    /// `임의 값 | 암호문 | 확인 값`. `place`가 다르면 열리지 않는다.
    fn seal(&self, place: u64, plain: &[u8]) -> Result<Vec<u8>> {
        let nonce: [u8; aead::NONCE_LEN] = random_bytes()?;
        let mut out = nonce.to_vec();
        let mut body = plain.to_vec();
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(place.to_le_bytes()),
                &mut body,
            )
            .map_err(|_| anyhow::anyhow!("암호화 실패"))?;
        out.append(&mut body);
        Ok(out)
    }

    fn open(&self, place: u64, sealed: &[u8]) -> Option<Vec<u8>> {
        let (nonce, body) = sealed.split_at_checked(aead::NONCE_LEN)?;
        let mut body = body.to_vec();
        let plain = self
            .0
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(nonce).ok()?,
                aead::Aad::from(place.to_le_bytes()),
                &mut body,
            )
            .ok()?;
        Some(plain.to_vec())
    }
}

/// 기록 한 칸. 파일이 커지지 않게 이름을 짧게 쓴다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    #[serde(rename = "m")]
    mine: bool,
    #[serde(rename = "s")]
    stream: String,
    #[serde(rename = "q")]
    seq: u64,
    #[serde(rename = "a")]
    at_ms: u64,
    #[serde(rename = "t")]
    text: String,
}

/// 기록 말고 따로 기억해야 하는 것.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    /// 대화를 지울 때마다 1씩 늘고, 기록 파일과 열쇠가 함께 바뀐다.
    generation: u64,
    /// 내 번호가 속한 기록
    stream: String,
    next_seq: u64,
    /// 상대가 여기까지 받았다
    acked: u64,
    their_stream: String,
    their_seq: u64,
    unread: u32,
    /// 기록의 이 자리까지는 위의 숫자들에 이미 들어 있다.
    seen: u64,
    /// 이 자리보다 앞에는 기다리는 말이 없다.
    settled: u64,
}

/// 내 대화 기록 전체.
#[derive(Debug)]
pub struct ChatStore {
    dir: PathBuf,
    key: ChatKey,
    set_aside: Option<PathBuf>,
    lock: Arc<File>,
}

impl ChatStore {
    /// 프로필 폴더의 대화 기록을 연다.
    ///
    /// `key`로 열 수 없는 기록(열쇠를 잃었을 때)은 옆으로 옮겨 두고 새로 시작한다.
    /// 다른 Jojal이 같은 폴더를 쓰고 있으면 실패한다. 둘이 함께 쓰면 기록이 섞여 깨진다.
    pub fn open(profile_dir: &Path, key: &ChatKey) -> Result<Self> {
        let dir = profile_dir.join(FOLDER);
        let mut lock = lock(&dir)?;
        let cipher = Cipher::new(key, &[b"check"]);
        let check = dir.join(CHECK_FILE);
        let mut set_aside = None;
        match fs::read(&check) {
            Ok(sealed) if cipher.open(0, &sealed).as_deref() == Some(CHECK_TEXT) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !has_chats(&dir)? => {
                replace(&check, &cipher.seal(0, CHECK_TEXT)?)?;
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("{} 읽기 실패", check.display()));
            }
            _ => {
                // Windows는 열려 있는 파일이 든 폴더를 옮기지 못한다.
                drop(lock);
                let to = (1..)
                    .map(|n| profile_dir.join(format!("{FOLDER}-lost-{n}")))
                    .find(|p| !p.exists())
                    .expect("빈 이름은 언젠가 나온다");
                fs::rename(&dir, &to)
                    .with_context(|| format!("{} 로 옮기기 실패", to.display()))?;
                lock = self::lock(&dir)?;
                replace(&check, &cipher.seal(0, CHECK_TEXT)?)?;
                set_aside = Some(to);
            }
        }
        Ok(Self {
            dir,
            key: key.clone(),
            set_aside,
            lock: Arc::new(lock),
        })
    }

    /// 이번에 열쇠가 맞지 않아 옆으로 옮겨 둔 옛 기록이 있으면 그 폴더.
    pub fn set_aside(&self) -> Option<&Path> {
        self.set_aside.as_deref()
    }

    /// 친구와의 대화를 연다. 처음 쓰거나 받을 때까지 파일을 만들지 않는다.
    pub fn conversation(&self, friend: &PublicKey) -> Result<Conversation> {
        let mac = hmac::Key::new(hmac::HMAC_SHA256, &self.key.0);
        let mut input = b"name".to_vec();
        input.extend_from_slice(friend.as_bytes());
        let name: String = hmac::sign(&mac, &input).as_ref()[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Conversation::open(self, *friend, name)
    }
}

// 파일 잠금은 Rust 1.89부터 있다. 앱이 이미 1.95 이상에서만 빌드된다.
#[allow(clippy::incompatible_msrv)]
fn lock(dir: &Path) -> Result<File> {
    fs::create_dir_all(dir).with_context(|| format!("{} 폴더 만들기 실패", dir.display()))?;
    let path = dir.join(LOCK_FILE);
    let file = File::create(&path).with_context(|| format!("{} 만들기 실패", path.display()))?;
    if file.try_lock().is_err() {
        bail!("다른 Jojal이 이미 대화 기록을 쓰고 있음");
    }
    Ok(file)
}

/// 대화가 하나라도 있는지.
fn has_chats(dir: &Path) -> Result<bool> {
    for entry in fs::read_dir(dir).with_context(|| format!("{} 읽기 실패", dir.display()))? {
        if entry?.file_name() != LOCK_FILE {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 파일을 통째로 바꾼다. 쓰다가 꺼져도 옛 내용이나 새 내용 가운데 하나가 온전히 남는다.
fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let new = path.with_extension("state-new");
    let write = || {
        let mut f = File::create(&new)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&new, path)
    };
    write().with_context(|| format!("{} 쓰기 실패", path.display()))
}

/// 친구 한 명과의 대화.
#[derive(Debug)]
pub struct Conversation {
    dir: PathBuf,
    name: String,
    friend: PublicKey,
    key: ChatKey,
    state: State,
    state_cipher: Cipher,
    log_cipher: Cipher,
    log: Option<File>,
    len: u64,
    /// 기다리는 말의 번호와 자리
    pending: VecDeque<(u64, u64)>,
    /// 디스크에 다 내려갔는지 모르는 칸이 있음
    dirty: bool,
    /// 상태를 마지막으로 쓴 뒤에 덧붙은 칸 수
    unsaved: u32,
    /// 열 때 다시 읽은 칸 수
    replayed: u32,
    _lock: Arc<File>,
}

impl Conversation {
    fn open(store: &ChatStore, friend: PublicKey, name: String) -> Result<Self> {
        let state_cipher = Cipher::new(&store.key, &[b"state", friend.as_bytes()]);
        let saved: Option<State> = fs::read(store.dir.join(format!("{name}.state")))
            .ok()
            .and_then(|sealed| state_cipher.open(0, &sealed))
            .and_then(|json| serde_json::from_slice(&json).ok());
        let logs = logs(&store.dir, &name)?;
        let state = match saved {
            Some(s) => s,
            // 상태를 잃었으면 기록을 처음부터 다시 읽어 되살린다.
            None => State {
                generation: logs.iter().map(|(g, _)| *g).max().unwrap_or(0),
                stream: random_id()?,
                next_seq: 1,
                ..State::default()
            },
        };
        // 지우다가 꺼졌으면 마저 지운다.
        for (generation, path) in logs {
            if generation < state.generation {
                let _ = fs::remove_file(path);
            }
        }
        let mut talk = Self {
            dir: store.dir.clone(),
            log_cipher: log_cipher(&store.key, &friend, state.generation),
            name,
            friend,
            key: store.key.clone(),
            state,
            state_cipher,
            log: None,
            len: 0,
            pending: VecDeque::new(),
            dirty: false,
            unsaved: 0,
            replayed: 0,
            _lock: store.lock.clone(),
        };
        let path = talk.log_path();
        if path.exists() {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .with_context(|| format!("{} 열기 실패", path.display()))?;
            talk.len = file.metadata()?.len();
            talk.log = Some(file);
            talk.replay()?;
        } else {
            (talk.state.seen, talk.state.settled) = (0, 0);
        }
        Ok(talk)
    }

    fn log_path(&self) -> PathBuf {
        self.dir
            .join(format!("{}.{}.log", self.name, self.state.generation))
    }

    /// 상태를 쓴 뒤에 덧붙은 칸을 읽어 숫자를 맞추고, 기다리는 말을 찾는다.
    fn replay(&mut self) -> Result<()> {
        if self.state.seen > self.len || self.state.settled > self.state.seen {
            // 기록이 상태보다 짧다. 남은 것만 믿는다.
            self.state.seen = 0;
            self.state.settled = 0;
            self.state.their_seq = 0;
            self.state.unread = 0;
        }
        let mut at = self.state.settled;
        while at < self.len {
            let Some((entry, next)) = self.entry_at(at) else {
                if let Some((entry, start)) = self.entry_before(self.len) {
                    // 끝은 멀쩡하니 가운데만 깨졌다. 뒤에서부터 읽히는 데까지 살린다.
                    let mut rest = vec![(start, entry)];
                    while let Some((entry, start)) = self.entry_before(rest[rest.len() - 1].0) {
                        rest.push((start, entry));
                    }
                    log::warn!("대화 기록 가운데에 읽을 수 없는 부분이 있음");
                    for (start, entry) in rest.into_iter().rev() {
                        self.count(start, entry.as_ref());
                    }
                } else {
                    self.cut_tail(at)?;
                }
                break;
            };
            self.count(at, entry.as_ref());
            at = next;
        }
        self.state.seen = self.len;
        self.settle();
        Ok(())
    }

    fn count(&mut self, at: u64, entry: Option<&Entry>) {
        self.replayed += 1;
        let Some(e) = entry else { return };
        let new = at >= self.state.seen;
        if e.mine {
            if new {
                self.state.stream.clone_from(&e.stream);
                self.state.next_seq = self.state.next_seq.max(e.seq + 1);
            }
            if e.stream == self.state.stream && e.seq > self.state.acked {
                self.pending.push_back((e.seq, at));
            }
        } else if new && self.is_new(&e.stream, e.seq) {
            self.take(&e.stream, e.seq);
        }
    }

    /// 쓰다 만 끝부분을 잘라 낸다. 쓰다 만 칸 하나로 보이지 않으면 사본을 남긴다.
    fn cut_tail(&mut self, at: u64) -> Result<()> {
        let tail = self.bytes(at, self.len - at).unwrap_or_default();
        let one = tail.len() as u64 <= MAX_SEALED + 2 * LEN;
        if !one && tail.iter().any(|b| *b != 0) {
            let copy = self.log_path().with_extension("broken");
            let _ = fs::copy(self.log_path(), copy);
        }
        log::warn!("대화 기록의 끝 {}바이트를 읽을 수 없어 잘라 냄", tail.len());
        if let Some(f) = &self.log {
            f.set_len(at).context("대화 기록 고치기 실패")?;
        }
        self.len = at;
        Ok(())
    }

    // ── 칸 읽기 ──

    fn bytes(&self, at: u64, len: u64) -> Option<Vec<u8>> {
        if at.checked_add(len)? > self.len {
            return None;
        }
        let mut f = self.log.as_ref()?;
        let mut buf = vec![0; usize::try_from(len).ok()?];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut buf).ok()?;
        Some(buf)
    }

    fn length_at(&self, at: u64) -> Option<u64> {
        let raw: [u8; 4] = self.bytes(at, LEN)?.try_into().ok()?;
        let len = u64::from(u32::from_le_bytes(raw));
        (1..=MAX_SEALED).contains(&len).then_some(len)
    }

    /// `at`에서 시작하는 칸과 다음 칸의 자리. 모양이 틀리면 `None`,
    /// 모양은 맞는데 열리지 않으면 내용만 `None`.
    fn entry_at(&self, at: u64) -> Option<(Option<Entry>, u64)> {
        let len = self.length_at(at)?;
        let sealed = self.bytes(at + LEN, len)?;
        if self.length_at(at + LEN + len)? != len {
            return None;
        }
        let entry = self
            .log_cipher
            .open(at, &sealed)
            .and_then(|json| serde_json::from_slice(&json).ok());
        Some((entry, at + len + 2 * LEN))
    }

    /// `end`에서 끝나는 칸과 그 시작 자리.
    fn entry_before(&self, end: u64) -> Option<(Option<Entry>, u64)> {
        let len = self.length_at(end.checked_sub(LEN)?)?;
        let start = end.checked_sub(len + 2 * LEN)?;
        self.entry_at(start).map(|(entry, _)| (entry, start))
    }

    fn message(&self, e: Entry) -> Message {
        Message {
            pending: e.mine && e.stream == self.state.stream && e.seq > self.state.acked,
            mine: e.mine,
            seq: e.seq,
            at_ms: e.at_ms,
            text: e.text,
        }
    }

    // ── 쓰기 ──

    /// 뒤에 덧붙인다. 디스크에 내려갔는지는 [`Self::flush`]가 확인한다.
    fn append(&mut self, entry: &Entry) -> Result<()> {
        let sealed = self
            .log_cipher
            .seal(self.len, &serde_json::to_vec(entry)?)?;
        let len = u32::try_from(sealed.len())?.to_le_bytes();
        let record = [&len[..], &sealed, &len].concat();
        if self.log.is_none() {
            // 상태를 먼저 남겨야, 기록만 있고 상태는 없는 틈이 없다.
            self.save()?;
            let path = self.log_path();
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&path)
                .with_context(|| format!("{} 만들기 실패", path.display()))?;
            self.log = Some(file);
        }
        let mut f = self.log.as_ref().expect("방금 만듦");
        let write = f
            .seek(SeekFrom::Start(self.len))
            .and_then(|_| f.write_all(&record));
        if let Err(e) = write {
            // 반쯤 쓴 칸을 되돌린다 (디스크가 가득 찼을 때).
            let _ = f.set_len(self.len);
            return Err(e).context("대화를 저장하지 못함");
        }
        self.len += record.len() as u64;
        self.dirty = true;
        self.unsaved += 1;
        Ok(())
    }

    /// 덧붙인 것이 디스크에 내려가게 한다. 받은 말은 이것이 끝난 다음에 받았다고 답해야 한다.
    pub fn flush(&mut self) -> Result<()> {
        if let Some(f) = self.log.as_ref().filter(|_| self.dirty) {
            f.sync_data().context("대화를 저장하지 못함")?;
            self.dirty = false;
        }
        if self.unsaved >= SAVE_EVERY {
            self.save()?;
        }
        Ok(())
    }

    fn save(&mut self) -> Result<()> {
        if let Some(f) = self.log.as_ref().filter(|_| self.dirty) {
            // 상태가 기록보다 앞서가면 안 된다.
            f.sync_data().context("대화를 저장하지 못함")?;
            self.dirty = false;
        }
        self.state.seen = self.len;
        let json = serde_json::to_vec(&self.state)?;
        let path = self.dir.join(format!("{}.state", self.name));
        replace(&path, &self.state_cipher.seal(0, &json)?)?;
        self.unsaved = 0;
        Ok(())
    }

    fn settle(&mut self) {
        self.state.settled = self.pending.front().map_or(self.len, |(_, at)| *at);
    }

    // ── 내가 쓴 말 ──

    /// 내 번호가 속한 기록. 말과 함께 보낸다.
    pub fn stream(&self) -> &str {
        &self.state.stream
    }

    /// 말을 써서 기다리는 줄에 세운다. 돌아올 때는 이미 디스크에 있다.
    pub fn write(&mut self, text: &str, now_ms: u64) -> Result<Message> {
        check_text(text)?;
        if self.pending.len() >= MAX_PENDING {
            bail!("기다리는 말이 너무 많아요. 친구가 앱을 켜면 보내지니 그때 다시 써 주세요");
        }
        let message = self.add_mine(text, now_ms)?;
        self.flush()?;
        Ok(message)
    }

    fn add_mine(&mut self, text: &str, at_ms: u64) -> Result<Message> {
        let entry = Entry {
            mine: true,
            stream: self.state.stream.clone(),
            seq: self.state.next_seq,
            at_ms,
            text: text.to_owned(),
        };
        let at = self.len;
        self.append(&entry)?;
        self.state.next_seq += 1;
        self.pending.push_back((entry.seq, at));
        self.settle();
        Ok(self.message(entry))
    }

    /// 상대가 `seq`번까지 받았다고 답함. 새로 알게 된 것이 있으면 true.
    pub fn delivered(&mut self, seq: u64) -> Result<bool> {
        let seq = seq.min(self.state.next_seq - 1);
        if seq <= self.state.acked {
            return Ok(false);
        }
        self.state.acked = seq;
        self.pending.retain(|(s, _)| *s > seq);
        self.settle();
        self.save()?;
        Ok(true)
    }

    /// 기다리는 말 가운데 `after`번보다 뒤의 것을 쓴 차례대로 `limit`개까지.
    pub fn pending(&self, after: u64, limit: usize) -> Vec<Message> {
        self.pending
            .iter()
            .filter(|(seq, _)| *seq > after)
            .take(limit)
            .filter_map(|(_, at)| self.entry_at(*at)?.0)
            .map(|e| self.message(e))
            .collect()
    }

    /// 기다리는 말의 수.
    pub fn waiting(&self) -> usize {
        self.pending.len()
    }

    // ── 친구가 쓴 말 ──

    fn is_new(&self, stream: &str, seq: u64) -> bool {
        stream != self.state.their_stream || seq > self.state.their_seq
    }

    fn take(&mut self, stream: &str, seq: u64) {
        stream.clone_into(&mut self.state.their_stream);
        self.state.their_seq = seq;
        self.state.unread = self.state.unread.saturating_add(1);
    }

    /// 받은 말을 남긴다. 이미 받은 말이면 `None`. 여러 개를 받은 뒤 [`Self::flush`]를 한 번 부른다.
    pub fn receive(
        &mut self,
        stream: &str,
        seq: u64,
        at_ms: u64,
        text: &str,
    ) -> Result<Option<Message>> {
        check_text(text)?;
        if !(1..=MAX_STREAM_CHARS).contains(&stream.chars().count()) || seq == 0 {
            bail!("번호가 올바르지 않은 말");
        }
        if !self.is_new(stream, seq) {
            return Ok(None);
        }
        let entry = Entry {
            mine: false,
            stream: stream.to_owned(),
            seq,
            at_ms,
            text: text.to_owned(),
        };
        self.append(&entry)?;
        self.take(stream, seq);
        self.settle();
        Ok(Some(self.message(entry)))
    }

    /// 친구의 어느 기록을 몇 번까지 받았는지. 받았다고 답할 때 쓴다.
    pub fn received(&self) -> (&str, u64) {
        (&self.state.their_stream, self.state.their_seq)
    }

    /// 아직 읽지 않은 말의 수.
    pub fn unread(&self) -> u32 {
        self.state.unread
    }

    pub fn mark_read(&mut self) -> Result<()> {
        if self.state.unread == 0 {
            return Ok(());
        }
        self.state.unread = 0;
        self.save()
    }

    // ── 보기와 지우기 ──

    /// `before` 자리(없으면 맨 끝)보다 앞의 말을 `limit`개까지 읽는다.
    pub fn read(&self, before: Option<u64>, limit: usize) -> Page {
        let mut at = before.unwrap_or(self.len).min(self.len);
        let mut messages = vec![];
        while at > 0 && messages.len() < limit {
            let Some((entry, start)) = self.entry_before(at) else {
                // 여기부터는 읽을 수 없다.
                at = 0;
                break;
            };
            messages.extend(entry.map(|e| self.message(e)));
            at = start;
        }
        messages.reverse();
        Page {
            messages,
            earlier: (at > 0).then_some(at),
        }
    }

    /// 대화를 모두 지운다. 기다리던 말도 보내지 않는다. 파일에도 남지 않는다.
    pub fn clear(&mut self) -> Result<()> {
        let old = self.state.clone();
        self.state = State {
            generation: old.generation + 1,
            acked: old.next_seq - 1,
            unread: 0,
            settled: 0,
            ..old.clone()
        };
        let len = std::mem::take(&mut self.len);
        self.dirty = false;
        if let Err(e) = self.save() {
            self.state = old;
            self.len = len;
            return Err(e).context("대화를 지우지 못함");
        }
        self.log = None;
        self.pending.clear();
        self.log_cipher = log_cipher(&self.key, &self.friend, self.state.generation);
        for (generation, path) in logs(&self.dir, &self.name)? {
            if generation < self.state.generation {
                fs::remove_file(&path)
                    .with_context(|| format!("{} 지우기 실패", path.display()))?;
            }
        }
        Ok(())
    }
}

fn log_cipher(key: &ChatKey, friend: &PublicKey, generation: u64) -> Cipher {
    Cipher::new(key, &[b"log", friend.as_bytes(), &generation.to_le_bytes()])
}

/// 이 대화의 기록 파일들과 세대 (깨져서 남겨 둔 사본 포함).
fn logs(dir: &Path, name: &str) -> Result<Vec<(u64, PathBuf)>> {
    let mut found = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("{} 읽기 실패", dir.display()))? {
        let path = entry?.path();
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let generation = file
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('.'))
            .and_then(|rest| {
                rest.strip_suffix(".log")
                    .or_else(|| rest.strip_suffix(".broken"))
            })
            .and_then(|g| g.parse().ok());
        if let Some(g) = generation {
            found.push((g, path));
        }
    }
    Ok(found)
}

fn random_id() -> Result<String> {
    let bytes: [u8; 8] = random_bytes()?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// 보낼 수 있는 말인지 본다.
pub fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        bail!("빈 말은 보낼 수 없어요");
    }
    if text.len() > MAX_TEXT_BYTES {
        bail!("말이 너무 길어요. 나눠서 보내 주세요");
    }
    Ok(())
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
