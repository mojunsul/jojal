use super::*;
use jojal_protocol::Identity;

struct Bench {
    dir: tempfile::TempDir,
    key: ChatKey,
    friend: PublicKey,
}

impl Bench {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            key: ChatKey([7; 32]),
            friend: someone(),
        }
    }

    /// 앱을 새로 켠 것처럼 연다.
    fn open(&self) -> (ChatStore, Conversation) {
        let store = ChatStore::open(self.dir.path(), &self.key).unwrap();
        let talk = store.conversation(&self.friend).unwrap();
        (store, talk)
    }

    /// 대화 폴더의 파일. 이름 순서.
    fn files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(self.dir.path().join(FOLDER))
            .unwrap()
            .map(|e| e.unwrap().path())
            // 앱이 켜져 있는 동안 Windows에서는 잠근 파일을 읽을 수 없다. 이 파일은 늘 비어 있다.
            .filter(|p| !p.ends_with(LOCK_FILE))
            .collect();
        files.sort();
        files
    }

    fn file(&self, extension: &str) -> PathBuf {
        let mut found = self.files();
        found.retain(|f| f.extension().is_some_and(|e| e == extension));
        assert_eq!(found.len(), 1, "{extension}: {found:?}");
        found.remove(0)
    }

    /// 파일 어디에도 이 글자가 없는지 본다 (대소문자와 base64는 따로 넣는다).
    fn nowhere(&self, needle: &[u8]) {
        for f in self.files() {
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            let bytes = fs::read(&f).unwrap();
            assert!(!contains(name.as_bytes(), needle), "이름에 있음: {name}");
            assert!(!contains(&bytes, needle), "내용에 있음: {name}");
        }
    }
}

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn someone() -> PublicKey {
    Identity::generate().unwrap().public_key()
}

fn texts(messages: &[Message]) -> Vec<&str> {
    messages.iter().map(|m| m.text.as_str()).collect()
}

fn all(talk: &mut Conversation) -> Vec<String> {
    let page = talk.read(None, usize::MAX);
    assert_eq!(page.earlier, None);
    page.messages.into_iter().map(|m| m.text).collect()
}

/// 기다리는 말 전부의 번호.
fn waiting(talk: &mut Conversation) -> Vec<u64> {
    let list = talk.pending(0, usize::MAX);
    assert_eq!(list.len(), talk.waiting());
    list.iter().map(|m| m.seq).collect()
}

// ── 1. 껐다 켜도 그대로 ──

#[test]
fn a_conversation_survives_a_restart() {
    let b = Bench::new();
    let stream = {
        let (_s, mut talk) = b.open();
        let first = talk.write("안녕", 100).unwrap();
        assert_eq!(
            first,
            Message {
                mine: true,
                seq: 1,
                at_ms: 100,
                text: "안녕".into(),
                pending: true
            }
        );
        let got = talk.receive("그쪽", 1, 200, "응 안녕").unwrap().unwrap();
        assert_eq!((got.mine, got.pending, got.at_ms), (false, false, 200));
        talk.flush().unwrap();
        assert!(talk.delivered(1).unwrap());
        assert_eq!(talk.write("뭐 해?\n밥?", 300).unwrap().seq, 2);
        talk.stream().to_owned()
    };
    let (_s, mut talk) = b.open();
    let page = talk.read(None, 10);
    assert_eq!(texts(&page.messages), ["안녕", "응 안녕", "뭐 해?\n밥?"]);
    let shape: Vec<_> = page
        .messages
        .iter()
        .map(|m| (m.mine, m.seq, m.at_ms, m.pending))
        .collect();
    assert_eq!(
        shape,
        [
            (true, 1, 100, false),
            (false, 1, 200, false),
            (true, 2, 300, true)
        ]
    );
    assert_eq!(talk.stream(), stream);
    assert!(!stream.is_empty());
    assert_eq!(waiting(&mut talk), [2]);
    assert_eq!(talk.unread(), 1);
    assert_eq!(talk.write("더", 400).unwrap().seq, 3, "번호가 이어진다");
}

#[test]
fn reading_is_remembered() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    for i in 1..=3 {
        talk.receive("그쪽", i, i, "말").unwrap();
    }
    assert_eq!(talk.unread(), 3);
    talk.mark_read().unwrap();
    assert_eq!(talk.unread(), 0);
    talk.receive("그쪽", 4, 4, "새 말").unwrap();
    talk.flush().unwrap();
    drop((s, talk));
    let (_s, talk) = b.open();
    assert_eq!(talk.unread(), 1);
}

#[test]
fn friends_do_not_share_a_conversation() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    let mut other = s.conversation(&someone()).unwrap();
    talk.write("가에게", 1).unwrap();
    other.write("나에게", 1).unwrap();
    assert_eq!(all(&mut talk), ["가에게"]);
    assert_eq!(all(&mut other), ["나에게"]);
    assert_ne!(talk.stream(), other.stream());
}

#[test]
fn looking_at_a_friend_leaves_no_file() {
    let b = Bench::new();
    let (_s, mut talk) = b.open();
    let before = b.files();
    assert_eq!(talk.read(None, 10), Page::default());
    talk.mark_read().unwrap();
    talk.flush().unwrap();
    assert_eq!(b.files(), before);
}

// ── 2. 파일만으로는 알 수 없음 ──

#[test]
fn files_do_not_tell_what_was_said_or_to_whom() {
    let b = Bench::new();
    let (_s, mut talk) = b.open();
    talk.write("비밀스러운 저녁 약속", 1).unwrap();
    talk.receive("stream-of-friend", 1, 2, "secret dinner plan")
        .unwrap();
    talk.flush().unwrap();
    talk.mark_read().unwrap();
    b.file("log");
    b.file("state");
    for needle in ["비밀", "약속", "secret", "dinner", "stream-of-friend"] {
        b.nowhere(needle.as_bytes());
    }
    b.nowhere(b.friend.as_bytes());
    b.nowhere(b.friend.short().as_bytes());
    let hex: String = b.friend.as_bytes()[..4]
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    b.nowhere(hex.as_bytes());
    b.nowhere(&b.key.0);
}

#[test]
fn the_same_words_look_different_every_time() {
    let b = Bench::new();
    let (_s, mut talk) = b.open();
    talk.write("같은 말", 1).unwrap();
    let one = fs::read(b.file("log")).unwrap();
    talk.write("같은 말", 1).unwrap();
    let two = fs::read(b.file("log")).unwrap();
    assert_eq!(two.len(), one.len() * 2);
    assert!(!contains(&two[one.len()..], &one[4..one.len() - 4]));
}

#[test]
fn swapped_or_edited_messages_are_not_shown() {
    let b = Bench::new();
    let mut ends = vec![0];
    {
        let (_s, mut talk) = b.open();
        for t in ["하나", "둘둘", "셋셋", "넷넷"] {
            talk.write(t, 1).unwrap();
            ends.push(fs::metadata(b.file("log")).unwrap().len() as usize);
        }
        talk.delivered(4).unwrap();
    }
    let path = b.file("log");
    let good = fs::read(&path).unwrap();
    // 길이가 같은 둘째와 셋째 칸을 바꾼다
    let mut swapped = good.clone();
    swapped[ends[1]..ends[2]].copy_from_slice(&good[ends[2]..ends[3]]);
    swapped[ends[2]..ends[3]].copy_from_slice(&good[ends[1]..ends[2]]);
    fs::write(&path, &swapped).unwrap();
    assert_eq!(all(&mut b.open().1), ["하나", "넷넷"]);
    // 셋째 칸의 글자 하나를 고친다
    let mut edited = good.clone();
    edited[ends[2] + 20] ^= 1;
    fs::write(&path, &edited).unwrap();
    assert_eq!(all(&mut b.open().1), ["하나", "둘둘", "넷넷"]);
}

#[test]
fn a_log_cannot_be_passed_off_as_another_friends() {
    let b = Bench::new();
    let other = someone();
    {
        let (s, mut talk) = b.open();
        talk.write("가에게 한 말", 1).unwrap();
        talk.delivered(1).unwrap();
        let mut second = s.conversation(&other).unwrap();
        second.write("나에게 한 말", 1).unwrap();
        second.delivered(1).unwrap();
    }
    let mut logs = b.files();
    logs.retain(|f| f.extension().is_some_and(|e| e == "log"));
    let (x, y) = (fs::read(&logs[0]).unwrap(), fs::read(&logs[1]).unwrap());
    fs::write(&logs[0], y).unwrap();
    fs::write(&logs[1], x).unwrap();
    let (s, mut talk) = b.open();
    assert!(all(&mut talk).is_empty());
    assert!(all(&mut s.conversation(&other).unwrap()).is_empty());
}

// ── 3. 지우기 ──

#[test]
fn a_cleared_conversation_is_gone_from_the_disk() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    for i in 1..=5 {
        talk.write("지울 말", i).unwrap();
        talk.receive("그쪽", i, i, "지울 답").unwrap();
    }
    talk.flush().unwrap();
    let old = fs::read(b.file("log")).unwrap();
    talk.clear().unwrap();
    assert!(all(&mut talk).is_empty());
    assert_eq!((talk.unread(), talk.waiting()), (0, 0));
    for f in b.files() {
        let bytes = fs::read(&f).unwrap();
        assert!(!contains(&bytes, &old[4..40]), "암호문도 남기지 않는다");
    }
    // 지운 뒤에도 번호는 이어져야, 다음 말을 상대가 이미 받은 말로 여기지 않는다.
    assert_eq!(talk.write("새 말", 9).unwrap().seq, 6);
    // 지운 말을 친구가 (답을 못 받아) 다시 보내도 되살아나지 않는다.
    assert_eq!(talk.receive("그쪽", 5, 5, "지울 답").unwrap(), None);
    drop((s, talk));
    let (_s, mut talk) = b.open();
    assert_eq!(all(&mut talk), ["새 말"]);
    assert_eq!(waiting(&mut talk), [6]);
    assert_eq!(talk.receive("그쪽", 5, 5, "지울 답").unwrap(), None);
    assert!(talk.receive("그쪽", 6, 6, "새 답").unwrap().is_some());
}

#[test]
fn a_power_cut_right_after_clearing_does_not_bring_words_back() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    for i in 1..=5 {
        talk.write("지울 말", i).unwrap();
        talk.receive("그쪽", i, i, "지울 답").unwrap();
    }
    talk.clear().unwrap();
    // 새 말은 기록에만 남고 상태는 지운 직후의 것이다
    let state = fs::read(b.file("state")).unwrap();
    talk.receive("그쪽", 6, 6, "새 답").unwrap();
    talk.write("새 말", 7).unwrap();
    talk.flush().unwrap();
    drop((s, talk));
    fs::write(b.file("state"), state).unwrap();
    let (_s, mut talk) = b.open();
    assert_eq!(all(&mut talk), ["새 답", "새 말"]);
    assert_eq!((talk.unread(), waiting(&mut talk)), (1, vec![6]));
    assert_eq!(talk.receive("그쪽", 5, 5, "지울 답").unwrap(), None);
    assert_eq!(talk.receive("그쪽", 6, 6, "새 답").unwrap(), None);
}

#[test]
fn clearing_that_was_cut_short_is_finished_next_time() {
    let b = Bench::new();
    let old = {
        let (_s, mut talk) = b.open();
        talk.write("지울 말", 1).unwrap();
        let path = b.file("log");
        let bytes = fs::read(&path).unwrap();
        talk.clear().unwrap();
        (path, bytes)
    };
    // 상태는 바뀌었는데 옛 파일을 지우기 전에 꺼진 것처럼
    fs::write(&old.0, &old.1).unwrap();
    let (_s, mut talk) = b.open();
    assert!(all(&mut talk).is_empty());
    assert!(!old.0.exists());
}

// ── 4. 쓰다가 꺼지거나 깨져도 ──

#[test]
fn a_message_cut_off_while_writing_does_not_hurt_the_others() {
    let b = Bench::new();
    let (whole, last) = {
        let (_s, mut talk) = b.open();
        talk.write("하나", 1).unwrap();
        talk.receive("그쪽", 1, 2, "둘").unwrap();
        talk.flush().unwrap();
        let start = fs::metadata(b.file("log")).unwrap().len() as usize;
        talk.write("쓰다 만 말", 3).unwrap();
        (fs::read(b.file("log")).unwrap(), start)
    };
    for cut in last..whole.len() {
        fs::write(b.file("log"), &whole[..cut]).unwrap();
        let (s, mut talk) = b.open();
        assert_eq!(all(&mut talk), ["하나", "둘"], "{cut}에서 끊김");
        talk.write("다시", 4).unwrap();
        drop((s, talk));
        let (_s, mut talk) = b.open();
        assert_eq!(all(&mut talk), ["하나", "둘", "다시"], "{cut}에서 끊김");
    }
}

#[test]
fn a_tail_of_zeros_after_a_power_cut_is_dropped() {
    let b = Bench::new();
    {
        let (_s, mut talk) = b.open();
        talk.write("하나", 1).unwrap();
    }
    let mut bytes = fs::read(b.file("log")).unwrap();
    bytes.extend([0; 700]);
    fs::write(b.file("log"), bytes).unwrap();
    {
        let (_s, mut talk) = b.open();
        assert_eq!(talk.write("둘", 2).unwrap().seq, 2);
    }
    assert_eq!(all(&mut b.open().1), ["하나", "둘"]);
}

#[test]
fn a_broken_middle_keeps_what_can_still_be_read() {
    let b = Bench::new();
    let mut ends = vec![0];
    {
        let (_s, mut talk) = b.open();
        for i in 0..6 {
            talk.write(&format!("말 {i}"), 1).unwrap();
            ends.push(fs::metadata(b.file("log")).unwrap().len() as usize);
        }
        talk.delivered(6).unwrap();
    }
    let path = b.file("log");
    let good = fs::read(&path).unwrap();
    // 셋째 칸의 앞뒤 길이까지 엉뚱한 값이 된다
    let mut bad = good.clone();
    bad[ends[2]..ends[3]].fill(0xff);
    fs::write(&path, &bad).unwrap();
    let (_s, mut talk) = b.open();
    let page = talk.read(None, 10);
    assert_eq!(texts(&page.messages), ["말 3", "말 4", "말 5"]);
    talk.write("이어서", 2).unwrap();
    assert_eq!(texts(&talk.read(None, 2).messages), ["말 5", "이어서"]);
    assert!(
        fs::read(&path).unwrap().starts_with(&bad),
        "읽지 못한 부분도 지우지 않는다"
    );
}

#[test]
fn what_can_be_read_is_saved_even_without_the_state() {
    let b = Bench::new();
    let mut ends = vec![0];
    {
        let (_s, mut talk) = b.open();
        for i in 1..=6 {
            talk.receive("그쪽", i, i, &format!("말 {i}")).unwrap();
            ends.push(fs::metadata(b.file("log")).unwrap().len() as usize);
        }
        talk.flush().unwrap();
    }
    let mut bytes = fs::read(b.file("log")).unwrap();
    bytes[ends[2]..ends[3]].fill(0xff);
    fs::write(b.file("log"), &bytes).unwrap();
    fs::remove_file(b.file("state")).unwrap();
    let (_s, mut talk) = b.open();
    assert_eq!(
        texts(&talk.read(None, 10).messages),
        ["말 4", "말 5", "말 6"]
    );
    assert_eq!(talk.unread(), 5, "깨진 하나만 빠진다");
    assert_eq!(talk.receive("그쪽", 6, 6, "말 6").unwrap(), None);
}

#[test]
fn a_large_unreadable_tail_is_copied_before_it_is_cut() {
    let b = Bench::new();
    b.open().1.write("하나", 1).unwrap();
    let mut bytes = fs::read(b.file("log")).unwrap();
    bytes.extend([0xab; 100_000]);
    fs::write(b.file("log"), &bytes).unwrap();
    let (_s, mut talk) = b.open();
    assert_eq!(all(&mut talk), ["하나"]);
    assert_eq!(fs::read(b.file("broken")).unwrap(), bytes);
    // 대화를 지우면 사본도 지운다
    talk.clear().unwrap();
    assert!(b
        .files()
        .iter()
        .all(|f| f.extension().is_none_or(|e| e != "broken")));
}

#[test]
fn a_lost_or_broken_state_file_loses_no_message() {
    for broken in [None, Some(&b"xx"[..]), Some(&[0u8; 200][..])] {
        let b = Bench::new();
        let stream = {
            let (_s, mut talk) = b.open();
            talk.write("하나", 1).unwrap();
            talk.receive("그쪽", 7, 2, "둘").unwrap();
            talk.write("셋", 3).unwrap();
            talk.delivered(1).unwrap();
            talk.stream().to_owned()
        };
        let state = b.file("state");
        match broken {
            None => fs::remove_file(&state).unwrap(),
            Some(bytes) => fs::write(&state, bytes).unwrap(),
        }
        let (_s, mut talk) = b.open();
        assert_eq!(all(&mut talk), ["하나", "둘", "셋"]);
        assert_eq!(
            talk.stream(),
            stream,
            "같은 번호를 이어 써야 상대가 거를 수 있다"
        );
        // 어디까지 갔는지 모르니 모두 다시 보낸다. 상대가 겹치는 것을 버린다.
        assert_eq!(waiting(&mut talk), [1, 2]);
        assert_eq!(talk.write("넷", 4).unwrap().seq, 3);
        assert_eq!(talk.receive("그쪽", 7, 2, "둘").unwrap(), None);
    }
}

#[test]
fn a_log_shorter_than_the_state_says_is_counted_again() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    talk.write("갔던 말", 1).unwrap();
    talk.write("기다리는 말", 2).unwrap();
    talk.receive("그쪽", 1, 3, "남은 말").unwrap();
    let whole = fs::metadata(b.file("log")).unwrap().len();
    talk.receive("그쪽", 2, 4, "사라질 말").unwrap();
    talk.delivered(1).unwrap();
    talk.mark_read().unwrap();
    talk.flush().unwrap();
    drop((s, talk));
    let log = OpenOptions::new().write(true).open(b.file("log")).unwrap();
    log.set_len(whole).unwrap();
    drop(log);
    let (_s, mut talk) = b.open();
    assert_eq!(all(&mut talk), ["갔던 말", "기다리는 말", "남은 말"]);
    assert_eq!(waiting(&mut talk), [2], "간 말을 다시 보내지 않는다");
    assert!(talk.receive("그쪽", 2, 4, "사라질 말").unwrap().is_some());
}

#[test]
fn a_lost_state_after_clearing_still_finds_the_messages() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    talk.write("지울 말", 1).unwrap();
    talk.clear().unwrap();
    talk.write("지운 뒤의 말", 2).unwrap();
    talk.flush().unwrap();
    drop((s, talk));
    fs::remove_file(b.file("state")).unwrap();
    assert_eq!(all(&mut b.open().1), ["지운 뒤의 말"]);
}

#[test]
fn only_a_tail_too_large_for_one_message_is_copied() {
    let one = usize::try_from(MAX_SEALED + 2 * LEN).unwrap();
    for (tail, copied) in [
        (vec![0xff; one], false),
        (vec![0xff; one + 1], true),
        (vec![0; one + 1], false),
    ] {
        let b = Bench::new();
        b.open().1.write("멀쩡한 말", 1).unwrap();
        let mut log = OpenOptions::new().append(true).open(b.file("log")).unwrap();
        log.write_all(&tail).unwrap();
        drop(log);
        assert_eq!(all(&mut b.open().1), ["멀쩡한 말"]);
        let found = b
            .files()
            .iter()
            .any(|f| f.extension().is_some_and(|e| e == "broken"));
        assert_eq!(found, copied, "{}바이트", tail.len());
    }
}

#[test]
fn a_half_written_new_state_is_ignored() {
    let b = Bench::new();
    {
        let (_s, mut talk) = b.open();
        talk.write("하나", 1).unwrap();
        talk.delivered(1).unwrap();
    }
    let half = b.file("state").with_extension("state-new");
    fs::write(&half, "쓰다 맘").unwrap();
    let (_s, mut talk) = b.open();
    assert!(waiting(&mut talk).is_empty());
    talk.receive("그쪽", 1, 1, "둘").unwrap();
    talk.mark_read().unwrap();
    assert!(!half.exists());
}

// ── 5. 열쇠를 잃었을 때 ──

#[test]
fn with_another_key_old_files_are_moved_aside_not_deleted() {
    let mut b = Bench::new();
    b.open().1.write("옛 열쇠로 쓴 말", 1).unwrap();
    let old: Vec<Vec<u8>> = b.files().iter().map(|f| fs::read(f).unwrap()).collect();
    b.key = ChatKey([8; 32]);
    let (s, mut talk) = b.open();
    assert!(all(&mut talk).is_empty());
    let aside = s.set_aside().expect("옮겨 둔 폴더").to_owned();
    let mut kept: Vec<Vec<u8>> = fs::read_dir(&aside)
        .unwrap()
        .map(|e| fs::read(e.unwrap().path()).unwrap())
        .collect();
    kept.sort();
    for bytes in old {
        assert!(kept.contains(&bytes));
    }
    talk.write("새 열쇠로 쓴 말", 2).unwrap();
    drop((s, talk));
    let (s, mut talk) = b.open();
    assert_eq!(all(&mut talk), ["새 열쇠로 쓴 말"]);
    assert_eq!(s.set_aside(), None, "한 번만 알린다");
    drop((s, talk));
    // 또 잃어도 먼저 옮겨 둔 것을 덮어쓰지 않는다
    b.key = ChatKey([9; 32]);
    let again = b.open().0.set_aside().unwrap().to_owned();
    assert_ne!(again, aside);
    assert!(aside.exists() && again.exists());
}

#[test]
fn a_first_start_moves_nothing_aside() {
    let b = Bench::new();
    assert_eq!(b.open().0.set_aside(), None);
    assert_eq!(b.open().0.set_aside(), None);
    let folders = fs::read_dir(b.dir.path()).unwrap().count();
    assert_eq!(folders, 1, "대화 폴더뿐이다");
}

#[test]
fn chats_without_the_check_file_are_not_mixed_with_new_ones() {
    let b = Bench::new();
    b.open().1.write("먼저 있던 말", 1).unwrap();
    let check = b.dir.path().join(FOLDER).join(CHECK_FILE);
    fs::remove_file(&check).unwrap();
    let (s, mut talk) = b.open();
    let aside = s.set_aside().expect("열쇠가 맞는지 알 수 없어 옮긴다");
    assert!(all(&mut talk).is_empty() && aside.exists());
    drop((s, talk));

    // 읽지 못하는 까닭이 다른 데 있으면 아무것도 옮기지 않고 알린다
    fs::remove_file(&check).unwrap();
    fs::create_dir(&check).unwrap();
    let err = ChatStore::open(b.dir.path(), &b.key).unwrap_err();
    assert!(format!("{err:#}").contains("읽기 실패"), "{err:#}");
    assert!(check.exists());
}

#[test]
fn only_one_app_uses_the_files_at_a_time() {
    let b = Bench::new();
    let (s, talk) = b.open();
    let err = ChatStore::open(b.dir.path(), &b.key).unwrap_err();
    assert!(format!("{err:#}").contains("이미"), "{err:#}");
    drop(talk);
    drop(s);
    ChatStore::open(b.dir.path(), &b.key).unwrap();
}

#[test]
fn the_files_stay_locked_while_a_conversation_is_in_use() {
    let b = Bench::new();
    let (s, talk) = b.open();
    drop(s);
    assert!(ChatStore::open(b.dir.path(), &b.key).is_err());
    drop(talk);
    b.open();
}

// ── 7, 8. 차례대로 한 번씩만 ──

#[test]
fn messages_wait_in_order_until_the_friend_has_them() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    for i in 1..=5 {
        talk.write(&format!("{i}"), i).unwrap();
        talk.receive("그쪽", i, i, "사이에 온 말").unwrap();
    }
    assert_eq!(waiting(&mut talk), [1, 2, 3, 4, 5]);
    let some = talk.pending(1, 2);
    assert_eq!(texts(&some), ["2", "3"]);
    assert!(some.iter().all(|m| m.mine && m.pending));
    assert!(talk.delivered(3).unwrap());
    assert_eq!(waiting(&mut talk), [4, 5]);
    assert!(!talk.delivered(3).unwrap(), "이미 아는 답");
    assert!(!talk.delivered(1).unwrap(), "늦게 온 답이 되돌리지 않는다");
    assert_eq!(waiting(&mut talk), [4, 5]);
    drop((s, talk));
    let (_s, mut talk) = b.open();
    assert_eq!(waiting(&mut talk), [4, 5]);
    let page = talk.read(None, usize::MAX);
    let mine: Vec<bool> = page
        .messages
        .iter()
        .filter(|m| m.mine)
        .map(|m| m.pending)
        .collect();
    assert_eq!(mine, [false, false, false, true, true]);
}

#[test]
fn an_answer_for_something_never_sent_does_not_swallow_later_messages() {
    let b = Bench::new();
    let (_s, mut talk) = b.open();
    talk.write("하나", 1).unwrap();
    talk.delivered(1000).unwrap();
    assert!(waiting(&mut talk).is_empty());
    talk.write("둘", 2).unwrap();
    assert_eq!(waiting(&mut talk), [2]);
    drop((_s, talk));
    assert_eq!(waiting(&mut b.open().1), [2], "다시 켜도 기다린다");
}

#[test]
fn a_message_that_comes_twice_is_kept_once() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    assert!(talk.receive("그쪽", 1, 1, "하나").unwrap().is_some());
    assert!(talk.receive("그쪽", 1, 1, "하나").unwrap().is_none());
    assert!(talk.receive("그쪽", 3, 3, "셋").unwrap().is_some());
    assert!(talk.receive("그쪽", 2, 2, "늦은 둘").unwrap().is_none());
    talk.flush().unwrap();
    drop((s, talk));
    let (_s, mut talk) = b.open();
    assert!(talk.receive("그쪽", 3, 3, "셋").unwrap().is_none());
    assert_eq!(all(&mut talk), ["하나", "셋"]);
    assert_eq!(talk.unread(), 2);
}

#[test]
fn a_friend_who_started_over_can_talk_again() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    talk.write("기다리는 말", 1).unwrap();
    for i in 1..=3 {
        talk.receive("옛 기록", i, i, "말").unwrap();
    }
    // 친구가 기록을 잃어 번호를 1부터 다시 쓴다
    assert!(talk.receive("새 기록", 1, 9, "다시").unwrap().is_some());
    assert!(talk.receive("새 기록", 1, 9, "다시").unwrap().is_none());
    talk.mark_read().unwrap();
    drop((s, talk));
    let (_s, mut talk) = b.open();
    assert!(talk.receive("새 기록", 1, 9, "다시").unwrap().is_none());
    assert_eq!(talk.unread(), 0, "읽은 것을 다시 세지 않는다");
    assert!(talk.receive("새 기록", 2, 9, "또").unwrap().is_some());
    assert_eq!(all(&mut talk).len(), 6);
}

#[test]
fn limits_on_what_can_be_written_and_received() {
    // 두 앱의 판이 달라도 같아야 한다. 받는 쪽이 더 짧으면 그 말은 영영 가지 않는다.
    assert_eq!(MAX_TEXT_BYTES, 4096);
    let b = Bench::new();
    let (_s, mut talk) = b.open();
    for bad in ["", "  \n ", &"가".repeat(MAX_TEXT_BYTES / 3 + 1)] {
        assert!(talk.write(bad, 1).is_err());
        assert!(talk.receive("그쪽", 1, 1, bad).is_err());
    }
    assert!(talk.receive("", 1, 1, "말").is_err());
    assert!(talk.receive(&"s".repeat(65), 1, 1, "말").is_err());
    assert!(talk.receive("그쪽", 0, 1, "말").is_err());
    assert!(all(&mut talk).is_empty());
    talk.write(&"a".repeat(MAX_TEXT_BYTES), 1).unwrap();
    // 따옴표와 제어 문자는 파일에서 여섯 배로 늘어난다
    let long = "\u{1}".repeat(MAX_TEXT_BYTES);
    talk.write(&long, 1).unwrap();
    assert_eq!(talk.read(None, 1).messages[0].text, long);
    for _ in 2..MAX_PENDING {
        talk.add_mine("말", 1).unwrap();
    }
    let err = talk.write("하나 더", 1).unwrap_err();
    assert!(format!("{err}").contains("기다리는 말이 너무 많"), "{err}");
    talk.delivered(1).unwrap();
    talk.write("하나 더", 1).unwrap();
}

// ── 14. 길어도 가볍게 ──

#[test]
fn long_conversations_are_read_a_page_at_a_time() {
    let b = Bench::new();
    let (_s, mut talk) = b.open();
    for i in 1..=95 {
        talk.receive("그쪽", i, i, &format!("{i}")).unwrap();
    }
    let (mut seen, mut before, mut pages) = (vec![], None, 0);
    loop {
        let page = talk.read(before, 10);
        assert!(page.messages.len() <= 10);
        let mut part: Vec<u64> = page.messages.iter().map(|m| m.seq).collect();
        part.append(&mut seen);
        seen = part;
        pages += 1;
        before = page.earlier;
        if before.is_none() {
            break;
        }
    }
    assert_eq!(seen, (1..=95).collect::<Vec<u64>>());
    assert_eq!(pages, 10);
    // 엉뚱한 자리를 넣어도 멈추지 않는다
    assert_eq!(talk.read(Some(3), 10), Page::default());
    assert_eq!(talk.read(Some(u64::MAX), 1).messages[0].seq, 95);
    assert_eq!(talk.read(None, 0).messages, []);
}

#[test]
fn opening_reads_only_the_end_of_a_long_conversation() {
    let b = Bench::new();
    let (s, mut talk) = b.open();
    for i in 1..=2000u64 {
        talk.receive("그쪽", i, i, "말").unwrap();
        if i % 10 == 0 {
            talk.flush().unwrap();
        }
    }
    drop((s, talk));
    let (_s, talk) = b.open();
    assert_eq!(talk.unread(), 2000);
    assert!(
        (1..SAVE_EVERY).contains(&talk.replayed),
        "{}칸을 다시 읽음",
        talk.replayed
    );
}
