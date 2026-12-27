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

    /// Cloudflare Tunnel로 인터넷에 열었을 때 켠다. 이 컴퓨터의 cloudflared를 거쳐 온 접속을
    /// Cloudflare가 알려 주는 실제 주소로 세어, 한 주소가 자리를 다 차지하지 못하게 한다
    #[arg(
        long,
        env = "JOJAL_SIGNALING_CLOUDFLARE_TUNNEL",
        value_parser = clap::builder::FalseyValueParser::new(),
        action = clap::ArgAction::SetTrue
    )]
    cloudflare_tunnel: bool,
}

impl Args {
    fn config(&self) -> ServerConfig {
        ServerConfig {
            max_connections: self.max_connections,
            revoked_file: self.revoked.clone(),
            cloudflare_tunnel: self.cloudflare_tunnel,
            ..ServerConfig::default()
        }
    }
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
    let config = args.config();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_port_is_the_one_the_app_looks_for() {
        use clap::CommandFactory;
        let command = Args::command();
        let listen = command
            .get_arguments()
            .find(|a| a.get_id() == "listen")
            .unwrap();
        let default = listen.get_default_values()[0].to_str().unwrap();
        let port = jojal_protocol::discovery::DEFAULT_PORT;
        assert_eq!(default, format!("0.0.0.0:{port}"));
    }

    #[test]
    fn options_are_read() {
        let a = Args::try_parse_from(["x"]).unwrap();
        assert_eq!((a.max_connections, a.no_discovery), (256, false));
        let a = Args::try_parse_from(["x", "--listen", "127.0.0.1:1", "--no-discovery"]).unwrap();
        assert_eq!((a.listen.port(), a.no_discovery), (1, true));
        assert!(Args::try_parse_from(["x", "--listen", "8787"]).is_err());
        let config = Args::try_parse_from(["x", "--max-connections", "3", "--revoked", "a"])
            .unwrap()
            .config();
        assert_eq!(config.max_connections, 3);
        assert_eq!(config.revoked_file, Some("a".into()));
        assert!(!config.cloudflare_tunnel, "터널 헤더는 켰을 때만 믿는다");
        let tunnel = Args::try_parse_from(["x", "--cloudflare-tunnel"]).unwrap();
        assert!(tunnel.config().cloudflare_tunnel);
        assert!(
            !config.local_only,
            "따로 켠 서버는 집 밖에서도 붙을 수 있다"
        );
    }
}
