//! 서로 닿지 않는 두 사람이 서버 PC의 TURN으로 통화하는지, 진짜 설정과 가상 네트워크로 본다 (#30).
//!
//! 네트워크를 만들려면 관리자 권한, coturn, nftables가 있어야 해서 `JOJAL_NETNS`가 있을 때만 돈다
//! (CI의 Linux). 네트워크 모양은 `turn_only_net.sh`에 있다. 한 프로세스는 네트워크 하나에만 있을 수
//! 있으므로, 이 시험 파일을 네트워크마다 다시 실행한다 ([`role`]).

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use jojal_core::call::{start_call, AudioMode, CallConfig, CallEvent};
use jojal_core::profile::Friends;
use jojal_core::Identity;
use jojal_signaling::{serve, IceConfig, ServerConfig};
use tokio::time::{sleep, timeout};

const NET: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/turn_only_net.sh");

fn net(args: &[&str]) -> bool {
    let status = Command::new("sudo")
        .arg("bash")
        .arg(NET)
        .args(args)
        .status();
    status.unwrap().success()
}

/// 이 파일의 [`role`]을 네트워크 `place`에서 `name` 역할로 실행한다.
fn run(place: &str, name: &str, env: &[(&str, &str)]) -> Child {
    let me = std::env::current_exe().unwrap();
    let mut command = Command::new("sudo");
    command.args(["ip", "netns", "exec", place, "env"]);
    command.arg(format!("JOJAL_ROLE={name}"));
    command.args(env.iter().map(|(k, v)| format!("{k}={v}")));
    command.arg(me);
    command.args(["--exact", "role", "--ignored", "--nocapture"]);
    command.stdout(Stdio::piped()).spawn().unwrap()
}

/// `a`에 있는 사람과 b가 통화해서 연결된 길. 연결되지 않으면 `None`.
fn call(a: &str, turn: bool) -> Option<String> {
    let mut server = run(
        "jojal-s",
        "server",
        &[("TURN", if turn { "yes" } else { "no" })],
    );
    std::thread::sleep(Duration::from_secs(2));
    let keys = [0, 1].map(|_| Identity::generate().unwrap().to_secret_string());
    let sides = [(a, 0, 1), ("jojal-b", 1, 0)].map(|(place, me, friend)| {
        run(
            place,
            "side",
            &[("ME", &keys[me]), ("FRIEND", &keys[friend])],
        )
    });
    let routes = sides.map(|side| {
        let out = String::from_utf8(side.wait_with_output().unwrap().stdout).unwrap();
        println!("{out}");
        let route = out.lines().find_map(|l| l.strip_prefix("길: "));
        route.map(str::to_owned)
    });
    let _ = Command::new("sudo")
        .args(["pkill", "-f", "JOJAL_ROLE=server"])
        .status();
    let _ = server.wait();
    assert_eq!(routes[0].is_some(), routes[1].is_some());
    routes[0].clone()
}

#[test]
fn people_who_cannot_reach_each_other_talk_through_the_server_pc() {
    if std::env::var_os("JOJAL_NETNS").is_none() {
        println!("JOJAL_NETNS가 없어 건너뜀");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("turn.conf");
    assert!(net(&["up", conf.to_str().unwrap()]), "네트워크 만들기");
    let without = call("jojal-a", false);
    let with = call("jojal-a", true);
    let home = call("jojal-h", true);
    assert!(net(&["open"]));
    let direct = call("jojal-a", true);
    net(&["down"]);
    assert_eq!(without, None, "TURN 없이는 이어지지 않는 네트워크여야 함");
    assert_eq!(with.as_deref(), Some("relay"), "TURN으로 이어지지 않음");
    assert_eq!(home.as_deref(), Some("relay"), "집 안에서 TURN에 못 닿음");
    let direct = direct.expect("서로 닿는데 이어지지 않음");
    assert_ne!(direct, "relay", "서로 닿으면 서버 PC를 거치지 않아야 함");
}

/// 네트워크마다 다시 실행하는 부분.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "위 시험이 네트워크 안에서 실행한다"]
async fn role() {
    let env = |name: &str| std::env::var(name).unwrap();
    match env("JOJAL_ROLE").as_str() {
        "server" => {
            let listener = tokio::net::TcpListener::bind("0.0.0.0:8787").await.unwrap();
            let config = ServerConfig {
                ice: IceConfig {
                    stun: vec!["stun:203.0.113.9:3478".into()],
                    turn_port: (env("TURN") == "yes").then_some(3478),
                    turn_secret: "secret".into(),
                    ..IceConfig::default()
                },
                ..ServerConfig::default()
            };
            serve(listener, config).await.unwrap();
        }
        _ => {
            let key = |name: &str| Arc::new(Identity::from_secret_string(&env(name)).unwrap());
            let mut friends = Friends::default();
            friends.add("상대", key("FRIEND").public_key()).unwrap();
            let config = CallConfig {
                server_url: "ws://203.0.113.1:8787".into(),
                room: "방".into(),
                ice_servers: vec![],
                audio: AudioMode::Synthetic,
                share: Default::default(),
                hide_ip: false,
            };
            let (call, mut events) = start_call(key("ME"), friends, config).await.unwrap();
            let connected = async {
                while let Some(event) = events.recv().await {
                    if matches!(event, CallEvent::Connected { .. }) {
                        return;
                    }
                }
            };
            if timeout(Duration::from_secs(12), connected).await.is_ok() {
                // 더 나은 길이 있으면 바꿔 탈 시간을 준다
                sleep(Duration::from_secs(3)).await;
                let stats = call.stats().await.unwrap();
                println!("길: {}", stats[0].stats.route.clone().unwrap_or_default());
                sleep(Duration::from_secs(1)).await;
            }
        }
    }
}
