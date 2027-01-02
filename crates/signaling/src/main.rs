//! `jojal-signaling`: Jojal 시그널링 서버 실행 파일.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use jojal_signaling::{serve, IceConfig, ServerConfig, UpdateSignal};
use tokio::net::TcpListener;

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

    /// 지금 통화가 있는지(busy, idle)를 적어 둘 파일. 통화 중에 업데이트하지 않으려고 쓴다
    #[arg(long, env = "JOJAL_SIGNALING_CALLS")]
    calls: Option<PathBuf>,

    /// 새 판이 나왔다는 신호를 받으면 만들 파일. 서버 PC의 자동 업데이트가 이것을 보고 시작한다
    #[arg(long, env = "JOJAL_SIGNALING_UPDATE", requires = "update_enabled")]
    update: Option<PathBuf>,

    /// 자동 업데이트를 켜 두었으면 있는 파일. 없으면 신호를 받지 않는다
    #[arg(long, env = "JOJAL_SIGNALING_UPDATE_ENABLED")]
    update_enabled: Option<PathBuf>,

    /// Cloudflare Tunnel로 인터넷에 열었을 때 켠다. 이 컴퓨터의 cloudflared를 거쳐 온 접속을
    /// Cloudflare가 알려 주는 실제 주소로 세어, 한 주소가 자리를 다 차지하지 못하게 한다
    #[arg(
        long,
        env = "JOJAL_SIGNALING_CLOUDFLARE_TUNNEL",
        value_parser = clap::builder::FalseyValueParser::new(),
        action = clap::ArgAction::SetTrue
    )]
    cloudflare_tunnel: bool,

    /// 서로 다른 네트워크의 앱끼리 이을 때 쓰라고 알려 줄 STUN 주소 (쉼표로 여러 개)
    #[arg(
        long,
        env = "JOJAL_ICE_STUN",
        value_delimiter = ',',
        value_name = "stun:주소:포트"
    )]
    stun: Vec<String>,

    /// 직접 연결이 안 될 때 쓰라고 알려 줄 TURN 주소 (쉼표로 여러 개). 비밀 값이 있어야 한다
    #[arg(
        long,
        env = "JOJAL_ICE_TURN",
        value_delimiter = ',',
        value_name = "turn:주소:포트"
    )]
    turn: Vec<String>,

    /// coturn의 static-auth-secret과 같은 값. 다른 사용자에게 보이지 않게 환경 변수로 주는 것이 좋다
    #[arg(
        long,
        env = "JOJAL_ICE_TURN_SECRET",
        hide_env_values = true,
        default_value = ""
    )]
    turn_secret: String,
}

/// 비어 있는 설정(`JOJAL_ICE_STUN=`)은 없는 것으로 본다.
fn filled(list: &[String]) -> Vec<String> {
    let items = list.iter().map(|s| s.trim()).filter(|s| !s.is_empty());
    items.map(str::to_owned).collect()
}

impl Args {
    fn config(&self) -> ServerConfig {
        ServerConfig {
            max_connections: self.max_connections,
            revoked_file: self.revoked.clone(),
            calls_file: self.calls.clone(),
            update_signal: self
                .update
                .clone()
                .zip(self.update_enabled.clone())
                .map(|(wanted, enabled)| UpdateSignal { wanted, enabled }),
            cloudflare_tunnel: self.cloudflare_tunnel,
            ice: IceConfig {
                stun: filled(&self.stun),
                turn: filled(&self.turn),
                turn_secret: self.turn_secret.clone(),
            },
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
                "{} 을(를) 이미 다른 프로그램이 쓰고 있어요. 시그널링 서버가 이미 켜져 있다면 \
                 따로 할 일이 없어요. 하나 더 켜려면 --listen 0.0.0.0:다른포트 를 주세요",
                args.listen
            );
            std::process::exit(1);
        }
        Err(e) => return Err(e),
    };
    log::info!(
        "jojal-signaling {} 시작: ws://{}",
        env!("CARGO_PKG_VERSION"),
        listener.local_addr()?
    );
    tokio::select! {
        r = serve(listener, args.config()) => r,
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
    fn options_are_read() {
        let a = Args::try_parse_from(["x"]).unwrap();
        assert_eq!(a.max_connections, 256);
        // 배포 스크립트와 README가 이 포트로 안내한다
        assert_eq!(a.listen, "0.0.0.0:8787".parse().unwrap());
        let a = Args::try_parse_from(["x", "--listen", "127.0.0.1:1"]).unwrap();
        assert_eq!(a.listen.port(), 1);
        assert!(Args::try_parse_from(["x", "--listen", "8787"]).is_err());
        let config = Args::try_parse_from(["x", "--max-connections", "3", "--revoked", "a"])
            .unwrap()
            .config();
        assert_eq!(config.max_connections, 3);
        assert_eq!(config.revoked_file, Some("a".into()));
        assert_eq!(config.calls_file, None);
        let calls = Args::try_parse_from(["x", "--calls", "b"]).unwrap();
        assert_eq!(calls.config().calls_file, Some("b".into()));
        assert!(config.update_signal.is_none());
        let update = ["x", "--update", "c", "--update-enabled", "d"];
        let signal = Args::try_parse_from(update).unwrap().config().update_signal;
        let signal = signal.unwrap();
        assert_eq!(signal.wanted, PathBuf::from("c"));
        assert_eq!(signal.enabled, PathBuf::from("d"));
        assert!(Args::try_parse_from(&update[..3]).is_err());
        assert!(config.ice.stun.is_empty() && config.ice.turn.is_empty());
        let ice = Args::try_parse_from(["x", "--stun", "stun:a:1, stun:b:2,", "--turn", ""])
            .unwrap()
            .config()
            .ice;
        assert_eq!(ice.stun, ["stun:a:1", "stun:b:2"]);
        assert!(ice.turn.is_empty(), "빈 값은 없는 것이다");
        assert!(!config.cloudflare_tunnel, "터널 헤더는 켰을 때만 믿는다");
        let tunnel = Args::try_parse_from(["x", "--cloudflare-tunnel"]).unwrap();
        assert!(tunnel.config().cloudflare_tunnel);
    }
}
