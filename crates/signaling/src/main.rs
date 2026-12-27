//! `jojal-signaling`: Jojal 시그널링 서버 실행 파일.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use jojal_signaling::{answer_discovery, serve, ServerConfig};
use tokio::net::{TcpListener, UdpSocket};

/// Jojal 시그널링 서버. 같은 방의 피어끼리 연결 정보를 전달한다 (통화 음성은 거치지 않음).
#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// 들을 주소와 포트
    #[arg(long, default_value = "0.0.0.0:8787", env = "JOJAL_SIGNALING_LISTEN")]
    listen: SocketAddr,

    /// 동시에 받을 최대 접속 수
    #[arg(long, default_value_t = 256)]
    max_connections: usize,

    /// 폐기된 키 목록 파일. 시작할 때 읽고, 새로 폐기된 키를 덧붙인다 (없으면 만든다)
    #[arg(long, env = "JOJAL_SIGNALING_REVOKED")]
    revoked: Option<PathBuf>,

    /// 같은 네트워크의 앱이 이 서버를 저절로 찾지 못하게 한다 (찾기는 같은 번호의 UDP 포트를 씀)
    #[arg(long)]
    no_discovery: bool,
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();

    let listener = match TcpListener::bind(args.listen).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            log::error!(
                "{} 을(를) 이미 다른 프로그램이 쓰고 있어요. 시그널링 서버나 Jojal 앱이 이미 켜져 \
                 있다면 따로 할 일이 없어요. 하나 더 켜려면 --listen 0.0.0.0:다른포트 를 주세요",
                args.listen
            );
            std::process::exit(1);
        }
        Err(e) => return Err(e),
    };
    let port = listener.local_addr()?.port();
    log::info!(
        "jojal-signaling {} 시작: ws://{}",
        env!("CARGO_PKG_VERSION"),
        listener.local_addr()?
    );
    let config = ServerConfig {
        max_connections: args.max_connections,
        revoked_file: args.revoked,
        ..ServerConfig::default()
    };
    if !args.no_discovery {
        match UdpSocket::bind((args.listen.ip(), port)).await {
            Ok(udp) => {
                tokio::spawn(answer_discovery(udp, port, config.server_id.clone()));
            }
            Err(e) => log::warn!("같은 네트워크에서 저절로 찾기를 켜지 못함 (UDP {port}): {e}"),
        }
    }

    tokio::select! {
        r = serve(listener, config) => r,
        _ = tokio::signal::ctrl_c() => {
            log::info!("종료");
            Ok(())
        }
    }
}
