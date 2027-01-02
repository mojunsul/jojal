//! 새 버전이 있는지 확인하고 설치 파일을 받는다.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::prelude::{Engine, BASE64_STANDARD};
use ring::digest::{Context, SHA256};
use ring::signature::{UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use serde::Deserialize;

use crate::Problem;

/// 앱을 올리는 곳. 바꿀 수 있는 설정은 두지 않는다.
pub const RELEASE: &str = "https://github.com/mojunsul/jojal/releases/download/app-latest/";
/// 새 버전 안내 파일의 이름
pub const NOTICE: &str = "update.json";

/// 안내에 서명하는 열쇠(`MAC_SIGNING_KEY`)의 공개키. Mac 앱의 서명에도 똑같이 들어 있는 공개된 값이다.
/// 열쇠를 바꾸면 이것도 바꿔야 하고, 그전에 나간 앱은 한 번 직접 깔아야 한다.
const KEY: &[u8] = include_bytes!("../release-key.der");

/// 안내 파일은 수백 바이트다. 그보다 훨씬 크면 안내가 아니다.
const NOTICE_LIMIT: u64 = 64 * 1024;
/// 이만큼 아무것도 오지 않으면 끊긴 것으로 본다.
const SILENCE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
}

impl Os {
    /// 설치 파일을 올리지 않는 운영체제면 `None`
    pub fn here() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::Mac)
        } else if cfg!(windows) {
            Some(Self::Windows)
        } else {
            None
        }
    }

    fn file(self) -> &'static str {
        match self {
            Os::Mac => "Jojal-mac.dmg",
            Os::Windows => "Jojal-windows-setup.exe",
        }
    }
}

/// 지금보다 새로운 버전
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// 커밋 시각 (1970년부터 초). 클수록 새 버전이다
    pub built: u64,
    /// "2027-01-02 523de0b"
    pub label: String,
    /// 받을 크기 (바이트)
    pub size: u64,
    pub sha256: String,
    pub file: &'static str,
}

/// 릴리스에 올라가는 모양. 서명한 글을 글자 그대로 담아, 다시 쓰다가 달라지지 않게 한다.
#[derive(Deserialize)]
struct Signed {
    signed: String,
    signature: String,
}

#[derive(Deserialize)]
struct Notice {
    app: String,
    built: u64,
    label: String,
    files: HashMap<String, Installer>,
}

#[derive(Deserialize)]
struct Installer {
    size: u64,
    sha256: String,
}

pub struct Source {
    base: String,
    key: Vec<u8>,
    agent: ureq::Agent,
}

impl Source {
    /// 우리 릴리스
    pub fn release() -> Self {
        Self::new(RELEASE, KEY.to_vec())
    }

    /// 시험할 때: 이 컴퓨터에서 여는 서버. 서명은 진짜와 똑같이 확인한다.
    pub fn local(base: &str) -> Self {
        Self::new(base, KEY.to_vec())
    }

    #[allow(deprecated)] // ring을 쓰는 까닭은 crates/core/src/tls.rs에 있다
    pub fn new(base: &str, key: Vec<u8>) -> Self {
        let ring = Arc::new(rustls::crypto::ring::default_provider());
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(ring)
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .user_agent("Jojal")
            .timeout_resolve(Some(SILENCE))
            .timeout_connect(Some(SILENCE))
            .timeout_recv_response(Some(SILENCE))
            .build()
            .into();
        Self {
            base: base.into(),
            key,
            agent,
        }
    }

    fn get(&self, file: &str) -> Result<ureq::Body, Problem> {
        let got = self.agent.get(format!("{}{file}", self.base)).call();
        Ok(got.map_err(network)?.into_body())
    }

    /// `mine`보다 새로운 버전이 있으면 알려 준다.
    pub fn check(&self, os: Os, mine: u64) -> Result<Option<Offer>, Problem> {
        let mut body = self.get(NOTICE)?;
        let mut text = vec![];
        body.as_reader()
            .take(NOTICE_LIMIT + 1)
            .read_to_end(&mut text)
            .map_err(network)?;
        if text.len() as u64 > NOTICE_LIMIT {
            return Err(Problem::NotOurs("안내가 너무 큼"));
        }
        let notice = self.open(&text)?;
        let file = os.file();
        let installer = notice
            .files
            .get(file)
            .ok_or(Problem::NotOurs("이 컴퓨터에 맞는 파일이 없음"))?;
        Ok((notice.built > mine).then(|| Offer {
            built: notice.built,
            label: notice.label.clone(),
            size: installer.size,
            sha256: installer.sha256.clone(),
            file,
        }))
    }

    /// 서명을 확인한 다음에만 안을 읽는다.
    fn open(&self, text: &[u8]) -> Result<Notice, Problem> {
        let outer: Signed =
            serde_json::from_slice(text).map_err(|_| Problem::NotOurs("모양이 다름"))?;
        let signature = BASE64_STANDARD
            .decode(&outer.signature)
            .map_err(|_| Problem::NotOurs("서명을 읽을 수 없음"))?;
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, &self.key)
            .verify(outer.signed.as_bytes(), &signature)
            .map_err(|_| Problem::NotOurs("서명이 맞지 않음"))?;
        let notice: Notice = serde_json::from_str(&outer.signed)
            .map_err(|_| Problem::NotOurs("내용을 읽을 수 없음"))?;
        if notice.app != "jojal" {
            return Err(Problem::NotOurs("Jojal의 안내가 아님"));
        }
        Ok(notice)
    }

    /// 설치 파일을 `dir`에 받는다. 안내와 똑같을 때만 그 자리를 돌려주고, 아니면 지운다.
    /// 받은 만큼을 `progress`로 알리고, `stop`이 켜지면 그만둔다.
    pub fn download(
        &self,
        offer: &Offer,
        dir: &Path,
        progress: &mut dyn FnMut(u64),
        stop: &AtomicBool,
    ) -> Result<PathBuf, Problem> {
        fs::create_dir_all(dir).map_err(disk)?;
        let part = dir.join(format!("{}.part", offer.file));
        let whole = dir.join(offer.file);
        let done = self
            .fetch(offer, &part, progress, stop)
            .and_then(|_| fs::rename(&part, &whole).map_err(disk));
        if done.is_err() {
            let _ = fs::remove_file(&part);
        }
        done.map(|_| whole)
    }

    fn fetch(
        &self,
        offer: &Offer,
        part: &Path,
        progress: &mut dyn FnMut(u64),
        stop: &AtomicBool,
    ) -> Result<(), Problem> {
        let mut file = File::create(part).map_err(disk)?;
        let mut body = self.get(offer.file)?;
        let mut reader = body.as_reader();
        let mut hash = Context::new(&SHA256);
        let mut buffer = vec![0; 64 * 1024];
        let mut have = 0;
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Problem::Stopped);
            }
            let n = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(network(e)),
            };
            have += n as u64;
            if have > offer.size {
                return Err(Problem::Different("안내보다 큼".into()));
            }
            hash.update(&buffer[..n]);
            file.write_all(&buffer[..n]).map_err(disk)?;
            progress(have);
        }
        if have != offer.size {
            return Err(Problem::Different(format!(
                "{}바이트여야 하는데 {have}바이트",
                offer.size
            )));
        }
        let got: String = hash
            .finish()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if got != offer.sha256 {
            return Err(Problem::Different(format!("SHA-256이 {got}")));
        }
        file.sync_all().map_err(disk)
    }
}

fn network(e: impl std::fmt::Display) -> Problem {
    Problem::Network(e.to_string())
}

fn disk(e: std::io::Error) -> Problem {
    Problem::Disk(e.to_string())
}

/// 시험할 때 쓰는 주소는 이 컴퓨터(`http://127.0.0.1:포트/`)만 받는다.
pub fn loopback(address: &str) -> Result<String, String> {
    address
        .strip_prefix("http://")
        .map(|rest| rest.strip_suffix('/').unwrap_or(rest))
        .and_then(|rest| rest.parse::<SocketAddr>().ok())
        .filter(|at| at.ip().is_loopback())
        .map(|at| format!("http://{at}/"))
        .ok_or_else(|| "http://127.0.0.1:포트/ 모양이어야 해요".into())
}
