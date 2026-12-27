//! 인터넷에 연 시그널링 서버(`wss://`)에 접속할 때 쓰는 TLS 설정.
//!
//! 인증서가 브라우저가 믿는 기관이 준 것이고 이름이 맞을 때만 접속한다. 확인을 끄는 방법은 두지 않는다.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::{ClientConfig, RootCertStore};
use tokio_tungstenite::Connector;

/// 암호 계산은 ring으로 한다. 폐기 예정 표시는 ring에 양자 내성 키 교환이 없다는 뜻이다.
/// 이 TLS가 가리는 것은 누가 누구에게 전화했는지뿐이고(통화는 따로 암호화된다), 대신 쓸 aws-lc-rs는
/// 세 OS에서 C 빌드 도구를 더 요구해서 ring을 쓴다.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// `wss://`는 인증서를 확인하는 TLS로, `ws://`는 그대로 잇는다.
pub(crate) fn connector() -> Connector {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[cfg(test)]
    let roots = tests::with_extra(roots);
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("ring은 TLS 1.2와 1.3을 지원함")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Connector::Rustls(Arc::new(config))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use jojal_protocol::Identity;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc::UnboundedReceiver;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;
    use crate::lobby::{start_lobby, LobbyEvent, LobbyHandle, LobbyOptions, LobbyState};
    use crate::profile::Profile;
    use crate::signaling::{open, SignalingClient};

    /// 시험에서만 더 믿는 인증 기관. 실제 앱에는 들어가지 않는다.
    static EXTRA_ROOTS: Mutex<Vec<CertificateDer<'static>>> = Mutex::new(Vec::new());

    pub(super) fn with_extra(mut roots: RootCertStore) -> RootCertStore {
        for ca in EXTRA_ROOTS.lock().unwrap().iter() {
            roots.add(ca.clone()).unwrap();
        }
        roots
    }

    /// 시험용 인증 기관.
    struct Ca(rcgen::CertifiedIssuer<'static, rcgen::KeyPair>);

    impl Ca {
        /// 이름이 서로 달라야 다른 기관으로 구분된다.
        fn new(name: &str) -> Self {
            let mut params = rcgen::CertificateParams::new(vec![]).unwrap();
            params
                .distinguished_name
                .push(rcgen::DnType::CommonName, name);
            params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            let key = rcgen::KeyPair::generate().unwrap();
            Self(rcgen::CertifiedIssuer::self_signed(params, key).unwrap())
        }

        /// 이 시험을 도는 동안 이 기관을 믿는다.
        fn trust(&self) {
            EXTRA_ROOTS.lock().unwrap().push(self.0.der().clone());
        }

        /// `name`의 인증서를 가진 TLS 설정.
        fn server(&self, name: &str) -> Arc<rustls::ServerConfig> {
            let key = rcgen::KeyPair::generate().unwrap();
            let cert = rcgen::CertificateParams::new(vec![name.to_owned()])
                .unwrap()
                .signed_by(&key, &self.0)
                .unwrap();
            let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
            let config = rustls::ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.der().clone()], key)
                .unwrap();
            Arc::new(config)
        }
    }

    /// Cloudflare Tunnel처럼 TLS를 풀어 안쪽 `ws://` 서버로 넘기는 프록시.
    struct Proxy {
        port: u16,
        task: JoinHandle<()>,
        links: Arc<Mutex<Vec<JoinHandle<()>>>>,
    }

    impl Proxy {
        async fn start(tls: Arc<rustls::ServerConfig>) -> Self {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let inner = server.local_addr().unwrap();
            tokio::spawn(jojal_signaling::serve(
                server,
                jojal_signaling::ServerConfig::default(),
            ));
            let outer = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = outer.local_addr().unwrap().port();
            let acceptor = tokio_rustls::TlsAcceptor::from(tls);
            let links = Arc::new(Mutex::new(Vec::new()));
            let kept = links.clone();
            let task = tokio::spawn(async move {
                while let Ok((tcp, _)) = outer.accept().await {
                    let acceptor = acceptor.clone();
                    let link = tokio::spawn(async move {
                        let Ok(mut tls) = acceptor.accept(tcp).await else {
                            return;
                        };
                        let mut plain = TcpStream::connect(inner).await.unwrap();
                        let _ = tokio::io::copy_bidirectional(&mut tls, &mut plain).await;
                    });
                    kept.lock().unwrap().push(link);
                }
            });
            Self { port, task, links }
        }

        fn url(&self, name: &str) -> String {
            format!("wss://{name}:{}", self.port)
        }

        /// 이어져 있던 접속을 모두 끊는다 (Cloudflare가 서버를 다시 켤 때처럼).
        fn cut(&self) {
            for link in self.links.lock().unwrap().drain(..) {
                link.abort();
            }
        }
    }

    impl Drop for Proxy {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn lobby(
        url: &str,
    ) -> (
        LobbyHandle,
        UnboundedReceiver<LobbyEvent>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::at(dir.path());
        let (id, _) = profile.load_or_create_identity().unwrap();
        let mut social = profile.load_social();
        social.nickname = "가".into();
        social.lan = false;
        social.servers = vec![url.to_owned()];
        profile.save_social(&social).unwrap();
        let (handle, events) = start_lobby(Arc::new(id), profile, LobbyOptions::default()).unwrap();
        (handle, events, dir)
    }

    async fn wait_state(
        events: &mut UnboundedReceiver<LobbyEvent>,
        what: &str,
        ok: impl Fn(&LobbyState) -> bool,
    ) {
        let found = timeout(Duration::from_secs(20), async {
            while let Some(ev) = events.recv().await {
                if matches!(&ev, LobbyEvent::State(s) if ok(s)) {
                    return true;
                }
            }
            false
        });
        assert!(matches!(found.await, Ok(true)), "{what}");
    }

    #[tokio::test]
    async fn joins_lobby_and_room_over_wss_and_reconnects() {
        let ca = Ca::new("믿는 기관 1");
        ca.trust();
        let proxy = Proxy::start(ca.server("localhost")).await;
        let url = proxy.url("localhost");

        let (_handle, mut events, _dir) = lobby(&url);
        wait_state(&mut events, "wss 로비에 붙지 못함", |s| {
            s.connected == [url.clone()]
        })
        .await;

        let id = Arc::new(Identity::generate().unwrap());
        let joined = SignalingClient::connect(&url, "방", id).await.unwrap();
        assert!(joined.peers.is_empty());

        proxy.cut();
        wait_state(&mut events, "끊긴 것을 모름", |s| {
            s.connected.is_empty()
        })
        .await;
        wait_state(&mut events, "다시 붙지 않음", |s| {
            s.connected == [url.clone()]
        })
        .await;
    }

    #[tokio::test]
    async fn refuses_a_certificate_from_an_unknown_authority() {
        let proxy = Proxy::start(Ca::new("모르는 기관").server("localhost")).await;
        let err = open(&proxy.url("localhost")).await.unwrap_err();
        assert!(format!("{err:#}").contains("UnknownIssuer"), "{err:#}");
    }

    #[tokio::test]
    async fn refuses_a_certificate_for_another_name() {
        let ca = Ca::new("믿는 기관 2");
        ca.trust();
        let proxy = Proxy::start(ca.server("other.example.com")).await;
        let err = open(&proxy.url("localhost")).await.unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("not valid for name"), "{text}");
    }
}
