//! 새 버전 확인과 내려받기 (이슈 #227의 완료 조건 1, 4, 5, 6).
//!
//! 이 컴퓨터 안에 릴리스처럼 파일을 주는 작은 서버를 띄운다. 열쇠 두 개는 이 시험에만 쓴다.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::prelude::{Engine, BASE64_STANDARD};
use jojal_update::{Offer, Os, Problem, Source, NOTICE};
use ring::digest::{digest, SHA256};
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use serde_json::{json, Value};

const OURS: &[u8] = include_bytes!("test-key.der");
const OTHER: &[u8] = include_bytes!("other-key.der");

const DMG: &str = "Jojal-mac.dmg";
const SETUP: &str = "Jojal-windows-setup.exe";

fn key(der: &[u8]) -> RsaKeyPair {
    RsaKeyPair::from_der(der).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn notice(built: u64, mac: &[u8], windows: &[u8]) -> Value {
    let file = |b: &[u8]| json!({"size": b.len(), "sha256": hex(digest(&SHA256, b).as_ref())});
    json!({
        "app": "jojal",
        "built": built,
        "label": "2027-01-02 abcdef0",
        "files": {DMG: file(mac), SETUP: file(windows)},
    })
}

fn sign(text: &str, der: &[u8]) -> String {
    let key = key(der);
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        text.as_bytes(),
        &mut signature,
    )
    .unwrap();
    BASE64_STANDARD.encode(signature)
}

/// 릴리스에 올라가는 모양: 서명한 글과 서명
fn signed(notice: &Value, der: &[u8]) -> Vec<u8> {
    let text = notice.to_string();
    json!({"signed": text, "signature": sign(&text, der)})
        .to_string()
        .into_bytes()
}

#[derive(Clone)]
enum Answer {
    File(Vec<u8>),
    /// 길이는 다 말해 놓고 이만큼만 주고 끊는다
    Cut(Vec<u8>, usize),
    /// 길이를 말하지 않고 다 준 다음에도 계속 준다
    Endless(Vec<u8>),
    /// GitHub처럼 다른 주소로 보낸다
    Moved(&'static str),
}

struct Release {
    files: Arc<Mutex<HashMap<String, Answer>>>,
    asked: Arc<Mutex<Vec<String>>>,
    base: String,
}

impl Release {
    fn start() -> Self {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", server.local_addr().unwrap());
        let files: Arc<Mutex<HashMap<String, Answer>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (f, a) = (files.clone(), asked.clone());
        std::thread::spawn(move || {
            for link in server.incoming().flatten() {
                let (f, a) = (f.clone(), a.clone());
                std::thread::spawn(move || answer(link, &f, &a));
            }
        });
        Self { files, asked, base }
    }

    fn put(&self, name: &str, what: Answer) {
        self.files.lock().unwrap().insert(name.into(), what);
    }

    /// `built` 버전을 올린다.
    fn publish(&self, built: u64, mac: &[u8], windows: &[u8]) {
        self.put(DMG, Answer::File(mac.into()));
        self.put(SETUP, Answer::File(windows.into()));
        let text = signed(&notice(built, mac, windows), OURS);
        self.put(NOTICE, Answer::File(text));
    }

    fn source(&self) -> Source {
        Source::new(&self.base, key(OURS).public().as_ref().to_vec())
    }
}

fn answer(
    mut link: TcpStream,
    files: &Mutex<HashMap<String, Answer>>,
    asked: &Mutex<Vec<String>>,
) -> Option<()> {
    let mut lines = BufReader::new(link.try_clone().ok()?).lines();
    let path = lines.next()?.ok()?.split(' ').nth(1)?.to_owned();
    while !lines.next()?.ok()?.is_empty() {}
    let name = path.trim_start_matches('/').to_owned();
    asked.lock().unwrap().push(name.clone());
    let what = files.lock().unwrap().get(&name).cloned();
    let mut head = |status: &str, more: &str| {
        write!(
            link,
            "HTTP/1.1 {status}\r\nConnection: close\r\n{more}\r\n\r\n"
        )
    };
    let length = |n: usize| format!("Content-Length: {n}");
    match what {
        None => head("404 Not Found", &length(0)).ok()?,
        Some(Answer::Moved(to)) => {
            head("302 Found", &format!("Location: /{to}\r\n{}", length(0))).ok()?
        }
        Some(Answer::File(b)) => {
            head("200 OK", &length(b.len())).ok()?;
            link.write_all(&b).ok()?;
        }
        Some(Answer::Cut(b, n)) => {
            head("200 OK", &length(b.len())).ok()?;
            link.write_all(&b[..n]).ok()?;
        }
        Some(Answer::Endless(b)) => {
            head("200 OK", "X-Length: unknown").ok()?;
            link.write_all(&b).ok()?;
            while link.write_all(&[0; 65536]).is_ok() {}
        }
    }
    Some(())
}

fn offer(r: &Release, os: Os, mine: u64) -> Option<Offer> {
    r.source().check(os, mine).unwrap()
}

fn refused(r: &Release) {
    match r.source().check(Os::Mac, 1) {
        Err(Problem::NotOurs(_)) => {}
        other => panic!("받아들이면 안 됨: {other:?}"),
    }
}

/// 끝까지 받는다. 몇 번에 나눠 얼마씩 받았다고 했는지도 준다.
fn download(r: &Release, o: &Offer, dir: &std::path::Path) -> (Result<Vec<u8>, Problem>, Vec<u64>) {
    let mut seen = vec![];
    let got = r
        .source()
        .download(o, dir, &mut |n| seen.push(n), &AtomicBool::new(false));
    (got.map(|p| fs::read(p).unwrap()), seen)
}

fn files_in(dir: &std::path::Path) -> Vec<String> {
    let names = fs::read_dir(dir).unwrap().flatten();
    names
        .map(|e| e.file_name().into_string().unwrap())
        .collect()
}

#[test]
fn a_newer_version_is_offered() {
    let r = Release::start();
    r.publish(200, b"mac!", b"windows");
    let o = offer(&r, Os::Mac, 199).unwrap();
    assert_eq!(
        (o.built, o.label.as_str(), o.size),
        (200, "2027-01-02 abcdef0", 4)
    );
    assert_eq!(offer(&r, Os::Windows, 1).unwrap().size, 7);
    assert_eq!(offer(&r, Os::Mac, 200), None, "같은 버전");
    assert_eq!(offer(&r, Os::Mac, 201), None, "지금보다 오래된 버전");
    let asked = r.asked.lock().unwrap();
    assert!(
        asked.iter().all(|a| a == NOTICE),
        "누르기 전에는 안내만 읽는다: {asked:?}"
    );
}

#[test]
fn files_may_live_at_another_address() {
    let r = Release::start();
    r.publish(2, b"mac!", b"windows");
    let text = signed(&notice(2, b"mac!", b"windows"), OURS);
    r.put("storage/1", Answer::File(text));
    r.put(NOTICE, Answer::Moved("storage/1"));
    r.put("storage/2", Answer::File(b"mac!".to_vec()));
    r.put(DMG, Answer::Moved("storage/2"));
    let o = offer(&r, Os::Mac, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(download(&r, &o, dir.path()).0.unwrap(), b"mac!");
}

#[test]
fn only_our_signature_counts() {
    let r = Release::start();
    let good = notice(9, b"mac!", b"windows");
    // 다른 열쇠
    r.put(NOTICE, Answer::File(signed(&good, OTHER)));
    refused(&r);
    // 서명 뒤에 글자 하나를 바꿈
    let text = good.to_string();
    let changed = text.replace("\"built\":9", "\"built\":8");
    assert_ne!(text, changed);
    let body = json!({"signed": changed, "signature": sign(&text, OURS)});
    r.put(NOTICE, Answer::File(body.to_string().into_bytes()));
    refused(&r);
    // 서명이 없거나 비어 있거나 글자가 깨짐
    for body in [
        json!({"signed": text}),
        json!({"signed": text, "signature": ""}),
        json!({"signed": text, "signature": "%%%"}),
        good.clone(),
    ] {
        r.put(NOTICE, Answer::File(body.to_string().into_bytes()));
        refused(&r);
    }
    for body in [&b""[..], b"<html>", b"\xff\xfe"] {
        r.put(NOTICE, Answer::File(body.to_vec()));
        refused(&r);
    }
    // 바른 서명이면 된다 (위의 시험이 다른 까닭으로 거절된 것이 아니다)
    r.put(NOTICE, Answer::File(signed(&good, OURS)));
    assert!(offer(&r, Os::Mac, 1).is_some());
}

#[test]
fn a_signature_made_for_something_else_is_refused() {
    let r = Release::start();
    let mut other = notice(9, b"mac!", b"windows");
    other["app"] = "다른 앱".into();
    r.put(NOTICE, Answer::File(signed(&other, OURS)));
    refused(&r);
    // 이 컴퓨터에 맞는 파일이 안내에 없다
    let mut other = notice(9, b"mac!", b"windows");
    other["files"].as_object_mut().unwrap().remove(DMG);
    r.put(NOTICE, Answer::File(signed(&other, OURS)));
    refused(&r);
    assert!(offer(&r, Os::Windows, 1).is_some());
    // 나중에 안내에 칸이 늘어도 예전 앱이 읽는다
    let mut more = notice(9, b"mac!", b"windows");
    more["notes"] = "새 칸".into();
    r.put(NOTICE, Answer::File(signed(&more, OURS)));
    assert!(offer(&r, Os::Mac, 1).is_some());
}

#[test]
fn an_endless_notice_is_not_read_forever() {
    let r = Release::start();
    let text = signed(&notice(9, b"mac!", b"windows"), OURS);
    r.put(NOTICE, Answer::Endless(text));
    let got = r.source().check(Os::Mac, 1);
    assert!(
        matches!(got, Err(Problem::NotOurs("안내가 너무 큼"))),
        "{got:?}"
    );
}

#[test]
fn no_internet_or_no_notice_is_a_network_problem() {
    let r = Release::start();
    let missing = r.source().check(Os::Mac, 1);
    assert!(matches!(missing, Err(Problem::Network(_))), "{missing:?}");
    // 아무도 듣지 않는 포트
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let nobody = Source::new(&format!("http://{port}/"), vec![]).check(Os::Mac, 1);
    assert!(matches!(nobody, Err(Problem::Network(_))), "{nobody:?}");
}

#[test]
fn the_whole_file_arrives_and_progress_only_grows() {
    let r = Release::start();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    r.publish(2, b"mac!", &big);
    let o = offer(&r, Os::Windows, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    // 지난번에 받다 만 것이 남아 있어도 된다
    fs::write(dir.path().join(format!("{SETUP}.part")), b"old").unwrap();
    fs::write(dir.path().join(SETUP), b"old").unwrap();
    let (got, seen) = download(&r, &o, &dir.path().join("."));
    assert_eq!(got.unwrap(), big);
    assert_eq!(seen.last(), Some(&(big.len() as u64)));
    assert!(seen.len() > 3, "받는 동안 여러 번 알린다: {}", seen.len());
    assert!(seen.is_sorted());
    assert_eq!(files_in(dir.path()), [SETUP], "받다 만 파일이 남지 않는다");
}

#[test]
fn a_different_file_is_thrown_away() {
    let r = Release::start();
    r.publish(2, b"mac!", b"windows");
    let o = offer(&r, Os::Mac, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    // 크기는 같고 내용이 다름, 짧음, 김, 끝나지 않음
    let bad = [
        Answer::File(b"mac?".to_vec()),
        Answer::File(b"mac".to_vec()),
        Answer::File(b"mac!!".to_vec()),
        Answer::Endless(b"mac!".to_vec()),
    ];
    for (i, file) in bad.into_iter().enumerate() {
        r.put(DMG, file);
        let (got, seen) = download(&r, &o, dir.path());
        let Err(Problem::Different(why)) = got else {
            panic!("{i}: {got:?}")
        };
        assert_eq!(why.contains("3바이트"), i == 1, "{i}: 로그에 까닭: {why}");
        assert!(seen.iter().all(|n| *n <= o.size), "{i}: 안내보다 많이 받음");
        assert!(files_in(dir.path()).is_empty(), "{i}: 파일이 남음");
    }
}

#[test]
fn a_cut_download_leaves_nothing() {
    let r = Release::start();
    let big = vec![7; 400_000];
    r.publish(2, &big, b"windows");
    let o = offer(&r, Os::Mac, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    r.put(DMG, Answer::Cut(big.clone(), 150_000));
    let got = download(&r, &o, dir.path()).0;
    assert!(matches!(got, Err(Problem::Network(_))), "{got:?}");
    assert!(files_in(dir.path()).is_empty());
    // 다시 하면 된다
    r.put(DMG, Answer::File(big.clone()));
    assert_eq!(download(&r, &o, dir.path()).0.unwrap(), big);
}

#[test]
fn it_stops_when_asked() {
    let r = Release::start();
    let big = vec![7; 5_000_000];
    r.publish(2, &big, b"windows");
    let o = offer(&r, Os::Mac, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let stop = AtomicBool::new(false);
    let mut seen = 0;
    let mut progress = |n| {
        seen = n;
        stop.store(true, Ordering::Relaxed);
    };
    let got = r.source().download(&o, dir.path(), &mut progress, &stop);
    assert!(matches!(got, Err(Problem::Stopped)), "{got:?}");
    assert!(seen < big.len() as u64, "다 받고 나서 멈춤");
    assert!(files_in(dir.path()).is_empty());
}

#[test]
fn a_folder_that_cannot_be_written_is_a_disk_problem() {
    let r = Release::start();
    r.publish(2, b"mac!", b"windows");
    let o = offer(&r, Os::Mac, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file"), "").unwrap();
    let got = download(&r, &o, &dir.path().join("file")).0;
    assert!(matches!(got, Err(Problem::Disk(_))), "{got:?}");
}

#[test]
fn the_address_can_only_be_this_computer() {
    assert_eq!(
        jojal_update::loopback("http://127.0.0.1:8000/").unwrap(),
        "http://127.0.0.1:8000/"
    );
    assert_eq!(
        jojal_update::loopback("http://127.0.0.1:8000").unwrap(),
        "http://127.0.0.1:8000/"
    );
    for outside in [
        "http://example.com/",
        "https://github.com/",
        "http://127.0.0.1.example.com/",
        "http://127.0.0.1:80@example.com/",
        "http://127.0.0.1/../x",
        "http://192.168.0.2:80/",
        "127.0.0.1:80",
        "",
    ] {
        assert!(jojal_update::loopback(outside).is_err(), "{outside}");
    }
}

#[test]
fn the_real_key_is_the_one_that_signs_the_mac_app() {
    // 릴리스의 안내가 이 공개키와 맞는지는 올릴 때 packaging/update-notice.py가 본다.
    let key = include_bytes!("../release-key.der");
    assert_eq!(key.len(), 398, "RSA 3072비트 공개키");
    assert_ne!(key[..], *self::key(OURS).public().as_ref());
}

/// 진짜 릴리스에 TLS로 접속해 본다. CI의 앱 묶기가 `JOJAL_RELEASE_TEST=1`로 돌린다.
#[test]
fn the_real_release_answers() {
    if std::env::var_os("JOJAL_RELEASE_TEST").is_none() {
        return;
    }
    match Source::release().check(Os::Mac, 0) {
        Ok(Some(o)) => println!("릴리스: {} ({}바이트)", o.label, o.size),
        // 이 기능이 처음 들어가기 전까지는 안내가 없다
        Err(Problem::Network(e)) if e.contains("404") => println!("안내가 아직 없음: {e}"),
        other => panic!("{other:?}"),
    }
}
