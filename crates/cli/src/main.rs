//! `jojal`: Jojal 명령줄 클라이언트.
//!
//! 터미널에서 친구와 통화(1:1, 최대 8명 그룹)하고 화면을 공유한다.
//!
//! ```text
//! jojal id                                  내 공개키 보기
//! jojal friend add 민수 <민수의 공개키>       친구 추가
//! jojal call --server ws://192.168.0.10:8787 --room 우리방
//! jojal sources                             공유할 수 있는 화면과 창 목록
//! jojal codecs                              쓸 수 있는 영상 인코더 (하드웨어 여부)
//! jojal share-bench --share-source screen   컴퓨터 한 대에서 화면 공유 비트레이트·CPU 재기
//! jojal capture-test --seconds 5            화면 캡처만 돌려서 속도와 CPU 재기
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use jojal_core::call::{
    list_audio_devices, start_call, AudioMode, CallConfig, CallEvent, IceServerConfig,
};
use jojal_core::media_key::MediaEncryption;
use jojal_core::profile::Profile;
use jojal_core::signaling::submit_revocation;
use jojal_core::PublicKey;
use jojal_core::Revocation;
use tokio::io::{AsyncBufReadExt, BufReader};

mod bench;
mod camera;
mod group_bench;
mod probe;
mod share;

/// Jojal: 친구끼리 쓰는 가벼운 P2P 음성 통화
#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    /// 신원 키와 친구 목록을 둘 폴더 (기본: 운영체제 설정 폴더)
    #[arg(long, global = true, env = "JOJAL_HOME")]
    home: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// 내 공개키를 보여준다 (처음 실행이면 신원 키를 만든다)
    Id,

    /// 이 기기를 잃어버렸을 때 쓸 키 폐기 증명서를 만든다. 다른 곳(휴대폰 메모, 종이)에 보관해 두세요
    RevokeCert {
        /// 증명서를 쓸 파일 (없으면 화면에만 보여 줌)
        #[arg(long)]
        out: Option<PathBuf>,
    },

    /// 잃어버린 기기의 키 폐기 증명서를 적용한다: 내 친구 목록에서 그 키를 차단하고,
    /// --server를 주면 시그널링 서버에도 올려 그 키로는 방에 들어오지 못하게 한다
    Revoke {
        /// 증명서 글자(jojal-revoke:로 시작) 또는 그 글자가 든 파일 경로
        cert: String,
        /// 시그널링 서버 주소 (예: ws://192.168.0.10:8787)
        #[arg(long, env = "JOJAL_SERVER")]
        server: Option<String>,
    },

    /// 친구 목록 관리
    #[command(subcommand)]
    Friend(FriendCommand),

    /// 마이크와 스피커 목록을 보여준다
    Devices,

    /// 친구와 통화한다 (같은 방의 친구 모두와 연결, 최대 8명)
    Call(CallArgs),

    /// 공유할 수 있는 화면과 창 목록을 보여준다
    Sources,

    /// 연결된 카메라 목록을 보여준다
    Cameras,

    /// 카메라만 켜서 찍히는 크기와 장 수, CPU 사용률을 잰다 (아무에게도 보내지 않음)
    CameraTest(camera::CameraTestArgs),

    /// 이 컴퓨터에서 쓸 수 있는 영상 인코더(하드웨어, 소프트웨어)를 보여준다
    Codecs,

    /// 화면 캡처만 돌려서 찍히는 장 수, 변환 시간, CPU 사용률을 잰다
    CaptureTest(share::CaptureTestArgs),

    /// 컴퓨터 한 대에서 화면 공유 전체(캡처, 압축, 전송, 풀기)를 돌려 비트레이트와 CPU를 잰다
    ShareBench(bench::ShareBenchArgs),

    /// 컴퓨터 한 대에서 그룹 통화(여러 명 음성 + 한 명 화면 공유)를 오래 돌려 업로드, 끊김, CPU, 메모리를 본다
    GroupBench(group_bench::GroupBenchArgs),
}

#[derive(Subcommand, Debug)]
enum FriendCommand {
    /// 친구를 추가한다
    Add {
        /// 내가 부를 이름
        name: String,
        /// 친구의 공개키 (친구가 `jojal id`로 확인한 43자)
        key: String,
    },
    /// 친구 목록을 보여준다
    List,
    /// 친구를 지운다
    Remove {
        /// 지울 친구의 이름
        name: String,
    },
    /// 친구를 차단한다 (친구 목록에서 빼고, 같은 방에 있어도 연결하지 않음)
    Block {
        /// 차단할 친구의 이름
        name: String,
    },
    /// 차단을 푼다 (다시 통화하려면 친구로 다시 추가)
    Unblock {
        /// 차단을 풀 이름
        name: String,
    },
}

#[derive(clap::Args, Debug)]
struct CallArgs {
    /// 시그널링 서버 주소 (예: ws://192.168.0.10:8787)
    #[arg(long, env = "JOJAL_SERVER")]
    server: String,

    /// 방 이름. 친구와 같은 이름을 써야 만난다 (글자, 숫자, -, _)
    #[arg(long, env = "JOJAL_ROOM")]
    room: String,

    /// STUN/TURN 서버 (여러 번 줄 수 있음). 예: stun:stun.example.com:3478
    #[arg(long = "ice")]
    ice: Vec<String>,

    /// IP 숨기기: 항상 TURN 서버를 거쳐 친구에게 내 IP가 보이지 않게 한다 (--ice에 turn: 주소가 있어야 함)
    #[arg(long)]
    hide_ip: bool,

    /// TURN 서버 사용자 이름
    #[arg(long, env = "JOJAL_ICE_USERNAME", default_value = "")]
    ice_username: String,

    /// TURN 서버 비밀번호
    #[arg(
        long,
        env = "JOJAL_ICE_PASSWORD",
        default_value = "",
        hide_env_values = true
    )]
    ice_password: String,

    /// 쓸 마이크 번호 (`jojal devices`로 확인, 기본은 시스템 기본 장치)
    #[arg(long)]
    mic: Option<u16>,

    /// 쓸 스피커 번호 (`jojal devices`로 확인, 기본은 시스템 기본 장치)
    #[arg(long)]
    speaker: Option<u16>,

    /// 마이크 대신 시험음(0.5초 삐, 0.5초 쉼)을 보낸다. 높이를 Hz로 줄 수 있다 (기본 440).
    /// 상대 소리는 그대로 스피커로 들린다. 마이크 없는 컴퓨터에서 소리 전달을 확인할 때 쓴다.
    #[arg(long, value_name = "HZ", num_args = 0..=1, default_missing_value = "440",
          value_parser = clap::value_parser!(u32).range(50..=4000), conflicts_with = "mic")]
    tone: Option<u32>,

    /// 시작하자마자 화면을 공유한다 (통화 중에 `/share`, `/unshare`로 켜고 끌 수도 있음)
    #[arg(long)]
    share: bool,

    #[command(flatten)]
    share_opts: share::ShareArgs,

    #[command(flatten)]
    quality: share::QualityArgs,

    /// 받거나 보내는 화면 공유 숫자를 몇 초마다 보여줄지 (0이면 안 보여줌)
    #[arg(long, default_value_t = 5)]
    stats_every: u64,
}

#[tokio::main]
async fn main() {
    // libwebrtc 내부 로그는 기본으로 숨긴다. 문제를 볼 때는 RUST_LOG=libwebrtc=warn 으로 켠다.
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,libwebrtc=off"),
    )
    .init();
    let cli = Cli::parse();
    if let Err(e) = run(cli).await {
        eprintln!("오류: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let profile = match cli.home {
        Some(dir) => Profile::at(dir),
        None => Profile::default_location()?,
    };
    match cli.command {
        Command::Id => show_id(&profile),
        Command::RevokeCert { out } => revoke_cert(&profile, out),
        Command::Revoke { cert, server } => revoke(&profile, &cert, server).await,
        Command::Friend(cmd) => friend(&profile, cmd),
        Command::Devices => devices(),
        Command::Call(args) => call(&profile, args).await,
        Command::Sources => share::sources(),
        Command::Cameras => camera::cameras(),
        Command::CameraTest(args) => tokio::task::block_in_place(|| camera::camera_test(args)),
        Command::Codecs => share::codecs(),
        // 캡처는 자기 스레드에서 돌고, 여기서는 1초마다 숫자만 읽으므로 막아도 괜찮다.
        Command::CaptureTest(args) => tokio::task::block_in_place(|| share::capture_test(args)),
        Command::ShareBench(args) => bench::share_bench(args).await,
        Command::GroupBench(args) => group_bench::group_bench(args).await,
    }
}

fn revoke_cert(profile: &Profile, out: Option<PathBuf>) -> Result<()> {
    let (id, _) = profile.load_or_create_identity()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let text = Revocation::create(&id, now).to_text();
    if let Some(path) = &out {
        std::fs::write(path, format!("{text}\n"))
            .with_context(|| format!("{} 에 쓰지 못함", path.display()))?;
        println!("폐기 증명서를 {} 에 저장했어요.", path.display());
    }
    println!("이 기기({}…)의 키 폐기 증명서:", id.public_key().short());
    println!();
    println!("{text}");
    println!();
    println!("이 기기가 아닌 곳(휴대폰 메모, 종이, 다른 컴퓨터)에 보관해 두세요.");
    println!("이 기기를 잃어버리면 다른 기기에서 아래처럼 쓰면 됩니다:");
    println!("  jojal revoke <증명서 파일> --server ws://서버PC주소:8787   (서버에서 막기)");
    println!(
        "그리고 친구들에게 증명서를 보내 `jojal revoke <증명서 파일>`을 실행해 달라고 하세요."
    );
    println!("증명서가 새면 누구나 이 키를 폐기할 수 있지만, 키를 훔치거나 나인 척할 수는 없어요.");
    Ok(())
}

async fn revoke(profile: &Profile, cert: &str, server: Option<String>) -> Result<()> {
    let text = match std::fs::read_to_string(cert) {
        Ok(t) => t,
        Err(_) => cert.to_owned(),
    };
    let revocation = Revocation::from_text(&text).map_err(|e| {
        anyhow::anyhow!("{e}. 증명서 글자 전체(jojal-revoke:...)나 파일 경로를 넣어 주세요")
    })?;
    let key = revocation.key;
    let (me, _) = profile.load_or_create_identity()?;
    if key == me.public_key() {
        println!("⚠️  이 증명서는 지금 이 기기의 키예요. 이 기기를 쓰지 않을 때만 폐기하세요.");
    } else {
        let mut friends = profile.load_friends()?;
        match friends.apply_revocation(&revocation) {
            Some(name) => println!(
                "'{name}' 님의 키({}…)를 친구 목록에서 빼고 차단했어요.",
                key.short()
            ),
            None => println!(
                "친구 목록에 없는 키({}…)예요. 앞으로 만나지 않도록 차단 목록에 넣었어요.",
                key.short()
            ),
        }
        profile.save_friends(&friends)?;
    }
    if let Some(url) = server {
        submit_revocation(&url, &revocation).await?;
        println!("시그널링 서버({url})에도 폐기를 올렸어요. 이제 그 키로는 방에 들어올 수 없어요.");
    }
    Ok(())
}

fn show_id(profile: &Profile) -> Result<()> {
    let (id, created) = profile.load_or_create_identity()?;
    if created {
        println!("새 신원 키를 만들었어요: {}", profile.dir().display());
    }
    let key = id.public_key();
    println!("내 공개키: {key}");
    println!();
    println!("친구에게 아래 줄을 보내 주세요. 친구가 그대로 실행하면 나를 친구로 추가합니다.");
    println!("  jojal friend add <내 이름> {key}");
    Ok(())
}

fn friend(profile: &Profile, cmd: FriendCommand) -> Result<()> {
    let mut friends = profile.load_friends()?;
    match cmd {
        FriendCommand::Add { name, key } => {
            let key: PublicKey = key.parse().context(
                "공개키 형식이 틀렸어요. 친구가 `jojal id`로 본 43자를 그대로 넣어 주세요",
            )?;
            let (me, _) = profile.load_or_create_identity()?;
            if key == me.public_key() {
                bail!("내 공개키는 친구로 추가할 수 없어요");
            }
            friends.add(&name, key)?;
            profile.save_friends(&friends)?;
            println!("'{name}' 님을 친구로 추가했어요 ({}…)", key.short());
        }
        FriendCommand::List => {
            if friends.friends.is_empty() {
                println!("아직 친구가 없어요. `jojal friend add <이름> <공개키>`로 추가하세요.");
            }
            for f in &friends.friends {
                println!("{}\t{}", f.name, f.key);
            }
            for b in &friends.blocked {
                println!("{}\t{}\t(차단됨)", b.name, b.key);
            }
        }
        FriendCommand::Block { name } => {
            let key = friends.block(&name)?;
            profile.save_friends(&friends)?;
            println!(
                "'{name}' 님을 차단했어요 ({}…). 같은 방에 있어도 연결하지 않아요",
                key.short()
            );
        }
        FriendCommand::Unblock { name } => {
            if !friends.unblock(&name) {
                bail!("'{name}' 이름으로 차단한 키가 없어요");
            }
            profile.save_friends(&friends)?;
            println!("'{name}' 님 차단을 풀었어요. 다시 통화하려면 친구로 추가하세요");
        }
        FriendCommand::Remove { name } => {
            if !friends.remove(&name) {
                bail!("'{name}' 이름의 친구가 없어요");
            }
            profile.save_friends(&friends)?;
            println!("'{name}' 님을 친구 목록에서 지웠어요");
        }
    }
    Ok(())
}

fn devices() -> Result<()> {
    let d = list_audio_devices()?;
    println!("마이크:");
    for (i, name) in d.microphones.iter().enumerate() {
        println!("  {i}: {name}");
    }
    println!("스피커:");
    for (i, name) in d.speakers.iter().enumerate() {
        println!("  {i}: {name}");
    }
    Ok(())
}

async fn call(profile: &Profile, args: CallArgs) -> Result<()> {
    let (identity, _) = profile.load_or_create_identity()?;
    let friends = profile.load_friends()?;
    if friends.friends.is_empty() {
        bail!("친구가 없어요. 먼저 `jojal friend add <이름> <공개키>`로 친구를 추가하세요");
    }
    let ice_servers = if args.ice.is_empty() {
        vec![]
    } else {
        vec![IceServerConfig {
            urls: args.ice,
            username: args.ice_username,
            password: args.ice_password,
        }]
    };
    let tone = args.tone;
    let config = CallConfig {
        server_url: args.server,
        room: args.room.clone(),
        ice_servers,
        audio: match args.tone {
            Some(hz) => AudioMode::Tone {
                hz,
                speaker: args.speaker,
            },
            None => AudioMode::Device {
                mic: args.mic,
                speaker: args.speaker,
            },
        },
        share: args.quality.to_settings(),
        hide_ip: args.hide_ip,
    };

    println!("내 공개키: {}", identity.public_key());
    let names = friends.clone();
    let (handle, mut events) = start_call(Arc::new(identity), friends, config).await?;
    println!(
        "방 '{}'에 들어왔어요. 끝내려면 Ctrl+C 또는 /quit",
        args.room
    );
    if let Some(hz) = tone {
        println!("마이크 대신 {hz}Hz 시험음을 보내요 (0.5초 삐, 0.5초 쉼)");
    }
    println!("연결되면 한 줄을 입력해 채팅을 보낼 수 있어요. /share 화면 공유 시작, /unshare 멈춤");
    println!("/kick 이름: 내보내기 (방장만), /block 이름: 차단 (친구 목록에서도 빠짐)");
    println!("/uplink: 참가자별 업로드 (화면 공유 포워딩을 누가 맡을지 정하는 근거)");
    let share_config = args.share_opts.to_config();
    let start_share = |handle: &jojal_core::call::CallHandle| {
        if share_config.target == jojal_core::capture::CaptureTarget::Picker {
            println!("macOS 고르기 화면이 뜨면 공유할 창을 골라 주세요.");
        }
        match tokio::task::block_in_place(|| handle.start_share(share_config.clone())) {
            Ok(()) => println!("화면 공유를 시작해요: {}", share_config.target.label()),
            Err(e) => println!("⚠️  화면 공유를 시작하지 못했어요: {e:#}"),
        }
    };
    if args.share {
        start_share(&handle);
    }
    // 친구별로 받은 화면 프레임 수
    let mut secure: std::collections::HashMap<String, MediaEncryption> =
        std::collections::HashMap::new();
    let mut received: std::collections::BTreeMap<String, std::sync::Arc<share::ReceiveCounter>> =
        Default::default();
    let mut probe = probe::ProcessProbe::new();
    let mut stats_tick =
        tokio::time::interval(std::time::Duration::from_secs(args.stats_every.max(1)));
    stats_tick.tick().await;

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdin_open = true;
    let result = loop {
        tokio::select! {
            ev = events.recv() => {
                let Some(ev) = ev else { break Ok(()) };
                if let CallEvent::RemoteVideo { name, video } = ev {
                    let counter = std::sync::Arc::new(share::ReceiveCounter::default());
                    received.insert(name, counter.clone());
                    tokio::spawn(share::count_frames(video, counter));
                    continue;
                }
                if let Some(code) = print_event(ev) {
                    break code;
                }
            }
            line = lines.next_line(), if stdin_open => {
                match line {
                    Ok(Some(line)) => {
                        let line = line.trim();
                        if line == "/quit" || line == "/q" {
                            break Ok(());
                        }
                        if line == "/share" {
                            start_share(&handle);
                            continue;
                        }
                        if line == "/unshare" {
                            handle.stop_share();
                            continue;
                        }
                        if line == "/uplink" {
                            for p in handle.uplinks().await? {
                                let who = if p.me { "나".to_string() } else { format!("{} 님", p.name) };
                                match p.uplink {
                                    Some(u) => println!("📶 {who}: {}", u.line()),
                                    None => println!("📶 {who}: 아직 모름"),
                                }
                            }
                            continue;
                        }
                        if let Some(name) = line.strip_prefix("/kick ") {
                            match names.friends.iter().find(|f| f.name == name.trim()) {
                                Some(f) => handle.kick(f.key)?,
                                None => println!("'{}' 이름의 친구가 없어요", name.trim()),
                            }
                            continue;
                        }
                        if let Some(name) = line.strip_prefix("/block ") {
                            let name = name.trim();
                            let mut saved = profile.load_friends()?;
                            match saved.block(name) {
                                Ok(key) => {
                                    profile.save_friends(&saved)?;
                                    handle.block(key)?;
                                }
                                Err(e) => println!("차단하지 못했어요: {e}"),
                            }
                            continue;
                        }
                        if !line.is_empty() {
                            handle.send_text(line)?;
                        }
                    }
                    // 입력이 닫혀도(파이프 등) 통화는 계속한다.
                    _ => stdin_open = false,
                }
            }
            _ = stats_tick.tick(), if args.stats_every > 0 => {
                let peers = handle.stats().await.unwrap_or_default();
                for p in &peers {
                    if secure.get(&p.name) != Some(&p.encryption) {
                        secure.insert(p.name.clone(), p.encryption);
                        if p.encryption != MediaEncryption::Unknown {
                            println!("🔒 {} 님 소리·영상: {}", p.name, p.encryption.label());
                        }
                    }
                }
                if let Some(c) = handle.share_counters() {
                    println!("[내 화면 캡처] 찍은 장 수 {} (캡처 {:.1}ms, 변환 {:.1}ms)", c.frames, c.capture_ms, c.convert_ms);
                    for p in &peers {
                        if let Some(line) = p.stats.send_line() {
                            println!("[내 화면 → {}] {line}", p.name);
                        }
                    }
                }
                for (name, counter) in &received {
                    if let Some(line) = counter.report() {
                        println!("[{name} 님 화면] {line}");
                        let stats = peers.iter().find(|p| &p.name == name);
                        if let Some(line) = stats.and_then(|p| p.stats.recv_line()) {
                            println!("[{name} 님 화면 수신] {line}");
                        }
                    }
                }
                if let Some((cpu, mem)) = probe.sample() {
                    if handle.is_sharing() || received.values().any(|c| c.has_frames()) {
                        println!("[이 프로그램] CPU {cpu:.0}% (코어 하나 = 100%), 메모리 {mem:.0}MB");
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                println!();
                break Ok(());
            }
        }
    };
    println!("통화를 끝내는 중...");
    handle.hang_up().await;
    result
}

/// 이벤트를 화면에 보여준다. 프로그램을 끝내야 하면 결과를 돌려준다.
fn print_event(ev: CallEvent) -> Option<Result<()>> {
    match ev {
        CallEvent::Joined { others_in_room } => {
            if others_in_room > 0 {
                println!("방에 {others_in_room}명이 먼저 와 있어요");
            }
        }
        CallEvent::WaitingForFriend => println!("친구를 기다리는 중..."),
        CallEvent::StrangerIgnored { key } => {
            println!(
                "친구 목록에 없는 키({}…)가 방에 있어요. 연결하지 않습니다",
                key.short()
            );
        }
        CallEvent::Connecting { name } => println!("{name} 님과 연결하는 중..."),
        CallEvent::Connected { name, elapsed } => {
            println!(
                "✅ {name} 님과 직접 연결됐어요 ({}ms). 이제 말하면 들려요",
                elapsed.as_millis()
            );
        }
        CallEvent::ChatReady { .. } => {}
        CallEvent::Chat { name, text } => println!("[{name}] {text}"),
        CallEvent::RemoteAudio { .. }
        | CallEvent::RemoteShareAudio { .. }
        | CallEvent::RemoteShareSound { .. }
        | CallEvent::RemoteVideo { .. }
        | CallEvent::RemoteCameraVideo { .. } => {}
        CallEvent::RemoteCamera { name, on: true } => println!("📷 {name} 님이 카메라를 켰어요"),
        CallEvent::RemoteCamera { name, .. } => println!("{name} 님이 카메라를 껐어요"),
        CallEvent::CameraStopped { problem: Some(p) } => println!("⚠️  카메라가 멈췄어요: {p}"),
        CallEvent::CameraStopped { .. } => println!("카메라를 껐어요"),
        CallEvent::RemoteShare { name, sharing } => {
            if sharing {
                println!("🖥️  {name} 님이 화면 공유를 시작했어요");
            } else {
                println!("{name} 님이 화면 공유를 멈췄어요");
            }
        }
        CallEvent::ShareStarted { width, height } => {
            println!("🖥️  내 화면을 {width}x{height}로 보내기 시작했어요");
        }
        CallEvent::ShareResized { width, height } => {
            println!("내 화면 공유 크기가 {width}x{height}로 바뀌었어요");
        }
        CallEvent::ShareLowered { name, height } => match height {
            Some(h) => println!("📶 신호가 약해서 {name} 님에게 {h}p로 보내는 중"),
            None => println!("{name} 님에게 다시 원래 크기로 보내요"),
        },
        CallEvent::RemoteShareLowered { name, height } => match height {
            Some(h) => println!("📶 신호가 약해서 {name} 님 화면을 {h}p로 받는 중"),
            None => println!("{name} 님 화면을 다시 원래 크기로 받아요"),
        },
        CallEvent::ShareStopped { reason } => match reason {
            Some(r) => println!("⚠️  화면 공유가 멈췄어요: {r}"),
            None => println!("화면 공유를 멈췄어요"),
        },
        CallEvent::PeerLeft { name } => println!("{name} 님이 나갔어요"),
        CallEvent::Host { name, me } => {
            if me {
                println!("👑 내가 방장이에요 (/kick 이름 으로 내보낼 수 있어요)");
            } else {
                println!("👑 방장: {name} 님");
            }
        }
        CallEvent::PeerKicked { name, by } => println!("🚪 {by} 님이 {name} 님을 내보냈어요"),
        CallEvent::PeerBlocked { name } => {
            println!("🚫 {name} 님을 차단했어요 (친구 목록에서도 뺌)")
        }
        CallEvent::ConnectionLost { name, reason } => {
            println!("⚠️  {name} 님과 연결이 끊겼어요: {reason}");
        }
        CallEvent::RelayPlan {
            sharer,
            me_sharing,
            forwarder,
            via,
            me_forwarding,
            short,
        } => {
            let whose = if me_sharing {
                "내 화면".to_string()
            } else {
                format!("{sharer} 님 화면")
            };
            match forwarder {
                None => println!("🔀 {whose}: 모두에게 직접 보내요"),
                Some(f) => {
                    let who = if me_forwarding {
                        "내가".to_string()
                    } else {
                        format!("{f} 님이")
                    };
                    println!(
                        "🔀 {whose}: {who} {}에게 대신 보내요{}",
                        via.join(", "),
                        if short {
                            ", 업로드가 모자라 화질이 낮아질 수 있어요"
                        } else {
                            ""
                        }
                    );
                }
            }
        }
        CallEvent::ServerLost => {
            println!("⚠️  서버와 끊겼어요. 이어진 통화는 계속되고, 저절로 다시 붙어요")
        }
        CallEvent::ServerBack => println!("✅ 서버와 다시 이어졌어요"),
        CallEvent::Warning(msg) => println!("⚠️  {msg}"),
        CallEvent::Stopped { reason } => {
            return Some(Err(anyhow::anyhow!(
                "시그널링 서버 연결이 끊겼어요: {reason}"
            )));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojal_core::Identity;

    fn parse(args: &str) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("jojal").chain(args.split_whitespace()))
    }

    fn call_args(rest: &str) -> CallArgs {
        match parse(&format!("call --server ws://a --room r {rest}"))
            .unwrap()
            .command
        {
            Command::Call(a) => a,
            other => panic!("{other:?}"),
        }
    }

    fn profile() -> (tempfile::TempDir, Profile) {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path().join("나"));
        (dir, profile)
    }

    fn add(profile: &Profile, name: &str, id: &Identity) -> Result<()> {
        friend(
            profile,
            FriendCommand::Add {
                name: name.into(),
                key: id.public_key().to_string(),
            },
        )
    }

    #[test]
    fn command_line_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn tone_replaces_the_microphone() {
        assert_eq!(call_args("").tone, None);
        assert_eq!(call_args("--tone").tone, Some(440));
        assert_eq!(call_args("--tone 880").tone, Some(880));
        for bad in ["--tone 49", "--tone 4001", "--tone --mic 0"] {
            assert!(
                parse(&format!("call --server ws://a --room r {bad}")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn ice_servers_can_be_given_many_times() {
        let a = call_args("--ice stun:a --ice turn:b --hide-ip --ice-username u");
        assert_eq!(a.ice, ["stun:a", "turn:b"]);
        assert!(a.hide_ip && !a.share);
        assert_eq!((a.ice_username.as_str(), a.stats_every), ("u", 5));
    }

    #[test]
    fn group_bench_takes_two_to_eight_people() {
        assert!(parse("group-bench --peers 2").is_ok());
        assert!(parse("group-bench --peers 8").is_ok());
        assert!(parse("group-bench --peers 1").is_err());
        assert!(parse("group-bench --peers 9").is_err());
        assert!(parse("group-bench --cameras 5 --face-height 180").is_ok());
        assert!(parse("group-bench --cameras 9").is_err());
        assert!(parse("group-bench --face-height 721").is_err());
    }

    #[tokio::test]
    async fn home_folder_is_where_the_key_goes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("집");
        let cli = Cli {
            home: Some(home.clone()),
            command: Command::Id,
        };
        run(cli).await.unwrap();
        let (_, created) = Profile::at(home).load_or_create_identity().unwrap();
        assert!(!created, "`jojal id`가 이미 만들었다");
    }

    #[test]
    fn friends_can_be_added_blocked_and_removed() {
        let (_dir, p) = profile();
        let minsu = Identity::generate().unwrap();
        let names = |p: &Profile| {
            let f = p.load_friends().unwrap();
            let name = |v: &[jojal_core::profile::Friend]| {
                v.iter().map(|f| f.name.clone()).collect::<Vec<_>>()
            };
            (name(&f.friends), name(&f.blocked))
        };
        let named = |name: &str| name.to_string();

        add(&p, "민수", &minsu).unwrap();
        assert_eq!(names(&p), (vec![named("민수")], vec![]));
        friend(&p, FriendCommand::List).unwrap();
        friend(
            &p,
            FriendCommand::Block {
                name: named("민수"),
            },
        )
        .unwrap();
        assert_eq!(names(&p), (vec![], vec![named("민수")]));
        friend(&p, FriendCommand::List).unwrap();
        assert!(friend(
            &p,
            FriendCommand::Unblock {
                name: named("영희")
            }
        )
        .is_err());
        friend(
            &p,
            FriendCommand::Unblock {
                name: named("민수"),
            },
        )
        .unwrap();
        assert_eq!(names(&p), (vec![], vec![]));

        add(&p, "민수", &minsu).unwrap();
        assert!(friend(
            &p,
            FriendCommand::Remove {
                name: named("영희")
            }
        )
        .is_err());
        friend(
            &p,
            FriendCommand::Remove {
                name: named("민수"),
            },
        )
        .unwrap();
        assert_eq!(names(&p), (vec![], vec![]));
    }

    #[test]
    fn wrong_keys_are_not_added() {
        let (_dir, p) = profile();
        let (me, _) = p.load_or_create_identity().unwrap();
        assert!(add(&p, "나", &me).is_err());
        let typo = FriendCommand::Add {
            name: "민수".into(),
            key: "짧은키".into(),
        };
        assert!(friend(&p, typo).is_err());
        assert!(p.load_friends().unwrap().friends.is_empty());
    }

    #[tokio::test]
    async fn lost_key_is_blocked_with_its_certificate_file() {
        let (dir, lost) = profile();
        let file = dir.path().join("증명서.txt");
        revoke_cert(&lost, Some(file.clone())).unwrap();
        let (lost_id, _) = lost.load_or_create_identity().unwrap();

        // 친구의 기기에서 적용하면 그 키가 차단된다. 파일 경로와 글자 둘 다 된다
        let text = std::fs::read_to_string(&file).unwrap();
        for (i, cert) in [file.to_str().unwrap(), text.trim()].iter().enumerate() {
            let p = Profile::at(dir.path().join(format!("친구{i}")));
            add(&p, "민수", &lost_id).unwrap();
            revoke(&p, cert, None).await.unwrap();
            let f = p.load_friends().unwrap();
            assert!(f.friends.is_empty());
            assert!(f.is_blocked(&lost_id.public_key()));
        }

        // 내 키의 증명서를 내 기기에서 읽어도 나를 차단하지 않는다
        revoke(&lost, &text, None).await.unwrap();
        assert!(lost.load_friends().unwrap().blocked.is_empty());
        assert!(revoke(&lost, "아무 글자", None).await.is_err());
        assert!(revoke_cert(&lost, Some(dir.path().into())).is_err());
    }

    #[tokio::test]
    async fn calling_without_friends_says_so() {
        let (_dir, p) = profile();
        let e = call(&p, call_args("")).await.unwrap_err();
        assert!(e.to_string().contains("friend add"), "{e}");
    }

    #[test]
    fn only_a_stopped_call_ends_the_program() {
        assert!(print_event(CallEvent::ServerLost).is_none());
        assert!(print_event(CallEvent::ConnectionLost {
            name: "가".into(),
            reason: "끊김".into()
        })
        .is_none());
        let end = print_event(CallEvent::Stopped {
            reason: "꺼짐".into(),
        });
        assert!(end.unwrap().unwrap_err().to_string().contains("꺼짐"));
    }
}
