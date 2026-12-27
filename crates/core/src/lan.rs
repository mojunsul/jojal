//! 같은 네트워크(같은 집)에서 시그널링 서버 찾기와, 앱 안에서 서버 켜기.
//!
//! 형식은 [`jojal_protocol::discovery`]에 있다. 답을 준 서버를 믿지 않는다: 시그널링 서버가 거짓이어도
//! 메시지가 모두 서명되어 있어 엿듣거나 바꿔치기할 수 없고, 막는 것만 할 수 있다.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result};
use jojal_protocol::discovery::{Answer, QUERY};
use jojal_signaling::{answer_discovery, is_local_network, serve, ServerConfig};
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::JoinHandle;

/// 한 번에 받아들일 최대 서버 수. 가짜 답이 쏟아져도 접속이 늘어나지 않게 한다.
const MAX_SERVERS: usize = 4;
/// 앱이 켠 서버의 최대 접속 수. 친구 몇 명이 쓰는 용도라 작게 잡는다.
const HOST_MAX_CONNECTIONS: usize = 64;

/// 찾은 서버.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundServer {
    /// 서버가 켜질 때마다 정하는 값
    pub id: String,
    /// `ws://주소:포트`
    pub url: String,
}

/// 같은 네트워크에 질문을 보내고 `wait` 동안 답을 모은다.
///
/// `port`는 찾기용 UDP 포트. 이 컴퓨터(127.0.0.1)와 네트워크 장치마다의 브로드캐스트 주소로 보낸다.
/// (255.255.255.255만 쓰면 Windows에서 가상 네트워크 장치로만 나가는 일이 있다.)
pub async fn discover(port: u16, wait: Duration) -> Vec<FoundServer> {
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await else {
        return vec![];
    };
    let _ = socket.set_broadcast(true);
    let targets = query_targets();
    let mut found: HashMap<String, SocketAddr> = HashMap::new();
    let deadline = tokio::time::Instant::now() + wait;
    // UDP는 사라질 수 있으므로 두 번 묻는다.
    let mut again = tokio::time::interval(wait / 3);
    let mut asked = 0;
    let mut buf = [0u8; 256];
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            _ = again.tick(), if asked < 2 => {
                asked += 1;
                for ip in &targets {
                    let _ = socket.send_to(QUERY, (*ip, port)).await;
                }
            }
            got = socket.recv_from(&mut buf) => {
                // Windows는 앞서 보낸 질문이 닿지 않으면 받기에서 오류를 낸다. 계속 받으면 된다.
                let Ok((n, from)) = got else {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                };
                // 서버도 집 안 질문에만 답하므로, 집 밖 주소에서 온 답은 가짜다.
                if !is_local_network(&from.ip()) {
                    continue;
                }
                let Some(answer) = Answer::from_bytes(&buf[..n]) else { continue };
                let addr = SocketAddr::new(from.ip(), answer.port);
                let better = match found.get(&answer.server) {
                    // 같은 서버가 두 주소로 답하면 네트워크 주소 쪽을 고른다.
                    Some(old) => old.ip().is_loopback(),
                    None => found.len() < MAX_SERVERS,
                };
                if better {
                    found.insert(answer.server, addr);
                }
            }
        }
    }
    found
        .into_iter()
        .map(|(id, addr)| FoundServer {
            id,
            url: format!("ws://{addr}"),
        })
        .collect()
}

fn query_targets() -> Vec<Ipv4Addr> {
    let ifaces = if_addrs::get_if_addrs().unwrap_or_default().into_iter();
    targets_for(
        ifaces
            .filter(|i| !i.is_loopback())
            .filter_map(|i| match i.addr {
                if_addrs::IfAddr::V4(v4) => Some((v4.ip, v4.broadcast)),
                _ => None,
            }),
    )
}

/// 네트워크 장치의 (주소, 브로드캐스트 주소)로 질문을 보낼 곳을 고른다. 집 안 네트워크에만 묻는다.
fn targets_for(ifaces: impl Iterator<Item = (Ipv4Addr, Option<Ipv4Addr>)>) -> Vec<Ipv4Addr> {
    let mut targets = vec![Ipv4Addr::LOCALHOST, Ipv4Addr::BROADCAST];
    for (ip, broadcast) in ifaces {
        if let (true, Some(b)) = (ip.is_private(), broadcast) {
            if !targets.contains(&b) && targets.len() < 10 {
                targets.push(b);
            }
        }
    }
    targets
}

/// 앱이 켜는 서버의 설정: 집 안에서 온 접속만, 몇 명만 받는다.
fn host_config() -> ServerConfig {
    ServerConfig {
        max_connections: HOST_MAX_CONNECTIONS,
        local_only: true,
        ..ServerConfig::default()
    }
}

/// 앱 안에서 켠 시그널링 서버. 버리면 꺼진다.
pub struct HostedServer {
    pub id: String,
    pub port: u16,
    tasks: Vec<JoinHandle<()>>,
}

impl HostedServer {
    /// 서버를 켠다. `listen`의 포트가 이미 쓰이면 비어 있는 다른 포트를 쓴다.
    ///
    /// 찾기용 UDP 포트(`discovery_port`)를 열지 못하면 같은 네트워크의 다른 기기가 이 서버를 찾지
    /// 못하므로 실패로 본다. 보통 이 컴퓨터에 다른 서버가 이미 있다는 뜻이다.
    pub async fn start(listen: SocketAddr, discovery_port: u16) -> Result<Self> {
        let udp = UdpSocket::bind((listen.ip(), discovery_port))
            .await
            .with_context(|| format!("찾기용 UDP {discovery_port}번을 열 수 없음"))?;
        let listener = match TcpListener::bind(listen).await {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                TcpListener::bind((listen.ip(), 0)).await?
            }
            Err(e) => return Err(e).context("시그널링 서버를 켤 수 없음"),
        };
        let port = listener.local_addr()?.port();
        let config = host_config();
        let id = config.server_id.clone();
        let tasks = vec![
            tokio::spawn(answer_discovery(udp, port, id.clone())),
            tokio::spawn(async move {
                if let Err(e) = serve(listener, config).await {
                    log::error!("앱 안의 시그널링 서버가 멈춤: {e}");
                }
            }),
        ];
        Ok(Self { id, port, tasks })
    }

    /// 이 앱이 붙을 주소.
    pub fn local_url(&self) -> String {
        format!("ws://{}:{}", IpAddr::V4(Ipv4Addr::LOCALHOST), self.port)
    }
}

impl Drop for HostedServer {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hosted_server_is_found_and_disappears() {
        // 비어 있는 UDP 포트를 하나 얻어 시험용 찾기 포트로 쓴다.
        let port = UdpSocket::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let wait = Duration::from_millis(400);
        assert!(discover(port, wait).await.is_empty());
        let host = HostedServer::start("127.0.0.1:0".parse().unwrap(), port)
            .await
            .unwrap();
        let found = discover(port, wait).await;
        assert_eq!(
            found,
            vec![FoundServer {
                id: host.id.clone(),
                url: host.local_url()
            }]
        );
        drop(host);
        assert!(discover(port, wait).await.is_empty());
    }

    #[tokio::test]
    async fn busy_port_falls_back_to_another() {
        let busy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = busy.local_addr().unwrap();
        let host = HostedServer::start(addr, 0).await.unwrap();
        assert_ne!(host.port, addr.port());
    }

    #[test]
    fn questions_go_to_this_computer_and_the_home_network() {
        let targets = query_targets();
        assert_eq!(targets[..2], [Ipv4Addr::LOCALHOST, Ipv4Addr::BROADCAST]);
        assert!(targets.len() <= 10);
        assert!(targets[2..].iter().all(|t| t.is_private()));
    }

    #[test]
    fn only_home_networks_are_asked_once_each() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        let home = (ip("192.168.0.7"), Some(ip("192.168.0.255")));
        let targets = targets_for(
            [
                home,
                home,
                (ip("203.0.113.5"), Some(ip("203.0.113.255"))),
                (ip("10.0.0.2"), None),
                (ip("10.1.0.2"), Some(ip("10.1.255.255"))),
            ]
            .into_iter(),
        );
        assert_eq!(targets[2..], [ip("192.168.0.255"), ip("10.1.255.255")]);
        // 가상 네트워크가 많은 컴퓨터에서도 열 곳까지만 묻는다
        let many = (0..20).map(|i| {
            let net = |last| Ipv4Addr::new(192, 168, i, last);
            (net(2), Some(net(255)))
        });
        assert_eq!(targets_for(many).len(), 10);
    }

    #[test]
    fn server_in_the_app_is_only_for_the_home() {
        let config = host_config();
        assert!(config.local_only);
        assert_eq!(config.max_connections, HOST_MAX_CONNECTIONS);
        assert!(config.max_connections < ServerConfig::default().max_connections);
    }

    #[tokio::test]
    async fn broken_answers_are_ignored_and_the_list_is_short() {
        // 질문마다 깨진 답 하나와 서로 다른 서버인 척하는 답 여섯 개를 보내는 가짜 서버
        let fake = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = fake.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            while let Ok((n, from)) = fake.recv_from(&mut buf).await {
                if &buf[..n] != QUERY {
                    continue;
                }
                let _ = fake.send_to(b"junk", from).await;
                for i in 0..6u16 {
                    let answer = Answer::new(1000 + i, format!("s{i}"));
                    let _ = fake.send_to(&answer.to_bytes(), from).await;
                }
            }
        });
        let found = discover(port, Duration::from_millis(1500)).await;
        server.abort();
        assert_eq!(found.len(), MAX_SERVERS);
        for f in &found {
            let i: u16 = f.id.strip_prefix('s').unwrap().parse().unwrap();
            assert_eq!(f.url, format!("ws://127.0.0.1:{}", 1000 + i));
        }
    }

    #[tokio::test]
    async fn second_host_on_the_same_computer_is_refused() {
        let first = HostedServer::start("127.0.0.1:0".parse().unwrap(), 0)
            .await
            .unwrap();
        assert_eq!(first.local_url(), format!("ws://127.0.0.1:{}", first.port));
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let taken = udp.local_addr().unwrap().port();
        let second = HostedServer::start("127.0.0.1:0".parse().unwrap(), taken).await;
        assert!(second.is_err());
    }
}
