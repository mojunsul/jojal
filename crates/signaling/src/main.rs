//! `jojal-signaling`: Jojal 시그널링 서버 실행 파일.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use jojal_signaling::{serve, ServerConfig};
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
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();

    let listener = TcpListener::bind(args.listen).await?;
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

    tokio::select! {
        r = serve(listener, config) => r,
        _ = tokio::signal::ctrl_c() => {
            log::info!("종료");
            Ok(())
        }
    }
}
