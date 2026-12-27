//! 이 컴퓨터가 인터넷에서 어떤 주소로 보이는지 STUN 서버에 물어본다.
//!
//! 같은 컴퓨터에서 도는 TURN의 주소를 앱에 알려 주려면 집의 공인 주소를 알아야 하는데, 통신사가
//! 가끔 바꾼다. 그래서 설정에 적어 두지 않고 때마다 물어본다. 공유기 뒤라 IPv4만 본다.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jojal_protocol::identity::random_bytes;
use tokio::net::UdpSocket;
use tokio::time::timeout;

/// 이 컴퓨터의 두 주소.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    /// 인터넷에서 보이는 주소 (집의 공인 주소)
    pub public: Ipv4Addr,
    /// 집 안에서 보이는 주소
    pub local: Ipv4Addr,
}

impl Place {
    /// `visitor`(집 안에서 왔으면 `None`)가 이 컴퓨터에 닿을 때 쓸 주소들.
    ///
    /// 집 안에서 집의 공인 주소로 접속하는 것을 막는 공유기가 많다. 그래서 집에서 온 사람에게는
    /// 집 안 주소도 알려 준다. 터널을 거쳐도 공인 주소가 같으면 같은 집이다.
    pub(crate) fn reachable_from(&self, visitor: Option<IpAddr>) -> Vec<Ipv4Addr> {
        match visitor {
            Some(ip) if ip != self.public => vec![self.public],
            _ => vec![self.local, self.public],
        }
    }
}

/// 지금까지 알아낸 주소. 아직 모르면 `None`.
pub(crate) type Here = Arc<Mutex<Option<Place>>>;

/// 답을 기다리는 시간. UDP라 잃어버릴 수 있어 이만큼 기다린 뒤 다시 묻는다.
const PATIENCE: Duration = Duration::from_millis(700);
const TRIES: usize = 4;
/// STUN 메시지를 알아보는 값 (RFC 8489)
const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

/// `stun:주소:포트`에 내 공인 주소를 물어본다. 답이 없으면 `None`.
pub async fn ask(stun: &str) -> Option<Ipv4Addr> {
    look(stun).await.map(|place| place.public)
}

async fn look(stun: &str) -> Option<Place> {
    let server = stun.strip_prefix("stun:")?;
    let mut found = tokio::net::lookup_host(server).await.ok()?;
    let server = found.find(SocketAddr::is_ipv4)?;
    let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    socket.connect(server).await.ok()?;
    let IpAddr::V4(local) = socket.local_addr().ok()?.ip() else {
        return None;
    };
    let id = random_bytes().ok()?;
    let mut buf = [0u8; 1500];
    for _ in 0..TRIES {
        socket.send(&question(&id)).await.ok()?;
        let reply = async {
            loop {
                let n = socket.recv(&mut buf).await.ok()?;
                if let Some(public) = answer(&buf[..n], &id) {
                    return Some(Place { public, local });
                }
            }
        };
        if let Ok(reply) = timeout(PATIENCE, reply).await {
            return reply;
        }
    }
    None
}

/// 주소를 `every`마다 다시 물어 `here`에 적는다. 끝나지 않는다.
/// 답을 받지 못하면 알던 주소를 그대로 둔다.
pub(crate) async fn watch(stun: Vec<String>, every: Duration, here: Here) {
    loop {
        let mut found = None;
        for server in &stun {
            found = look(server).await;
            if found.is_some() {
                break;
            }
        }
        let known = *here.lock().expect("주소 잠금");
        if found.is_none() {
            log::warn!("STUN 서버가 답하지 않아 공인 주소를 알아내지 못함");
        } else if found != known {
            log::info!("TURN을 알려 줄 주소가 바뀜");
            *here.lock().expect("주소 잠금") = found;
        }
        tokio::time::sleep(pause(every, found.or(known))).await;
    }
}

/// 다음에 물어볼 때까지 쉬는 시간. 켜질 때 인터넷이 아직 안 됐을 수 있어, 모르면 빨리 다시 묻는다.
fn pause(every: Duration, known: Option<Place>) -> Duration {
    match known {
        Some(_) => every,
        None => every.min(Duration::from_secs(15)),
    }
}

/// 주소를 묻는 메시지 (바인딩 요청).
fn question(id: &[u8; 12]) -> [u8; 20] {
    let mut message = [0; 20];
    message[1] = 1;
    message[4..8].copy_from_slice(&COOKIE);
    message[8..].copy_from_slice(id);
    message
}

/// `id`로 물은 것의 답에서 내 IPv4 주소를 읽는다.
fn answer(message: &[u8], id: &[u8; 12]) -> Option<Ipv4Addr> {
    let (head, mut rest) = message.split_at_checked(20)?;
    if head[..2] != [1, 1] || head[4..8] != COOKIE || head[8..] != *id {
        return None;
    }
    // 속성: 종류(2), 길이(2), 값. 값은 4바이트에 맞춰 채워져 있다.
    while let Some((&[kind_high, kind_low, len_high, len_low], after)) = rest.split_first_chunk() {
        let len = usize::from(u16::from_be_bytes([len_high, len_low]));
        let value = after.get(..len)?;
        // XOR-MAPPED-ADDRESS: 0, 종류(1이 IPv4), 포트(2), 주소(4). 주소는 COOKIE와 XOR되어 있다.
        if let ([0x00, 0x20], &[_, 1, _, _, a, b, c, d]) = ([kind_high, kind_low], value) {
            let mask = u32::from_be_bytes(COOKIE);
            return Some(Ipv4Addr::from(u32::from_be_bytes([a, b, c, d]) ^ mask));
        }
        rest = after.get(len.next_multiple_of(4)..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [u8; 12] = [
        0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae,
    ];

    /// RFC 5769 2.2의 예시 답 (SOFTWARE, XOR-MAPPED-ADDRESS 192.0.2.1:32853, 서명, 지문)
    const ANSWER: [u8; 80] = [
        0x01, 0x01, 0x00, 0x3c, 0x21, 0x12, 0xa4, 0x42, 0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6,
        0x86, 0xfa, 0x87, 0xdf, 0xae, 0x80, 0x22, 0x00, 0x0b, 0x74, 0x65, 0x73, 0x74, 0x20, 0x76,
        0x65, 0x63, 0x74, 0x6f, 0x72, 0x20, 0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0xa1, 0x47, 0xe1,
        0x12, 0xa6, 0x43, 0x00, 0x08, 0x00, 0x14, 0x2b, 0x91, 0xf5, 0x99, 0xfd, 0x9e, 0x90, 0xc3,
        0x8c, 0x74, 0x89, 0xf9, 0x2a, 0xf9, 0xba, 0x53, 0xf0, 0x6b, 0xe7, 0xd7, 0x80, 0x28, 0x00,
        0x04, 0xc0, 0x7d, 0x4c, 0x96,
    ];

    #[test]
    fn the_question_is_a_binding_request() {
        let q = question(&ID);
        assert_eq!(q[..8], [0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
        assert_eq!(q[8..], ID);
    }

    #[test]
    fn the_answer_is_read_like_the_rfc_example() {
        assert_eq!(answer(&ANSWER, &ID), Some(Ipv4Addr::new(192, 0, 2, 1)));
    }

    #[test]
    fn strange_answers_are_ignored() {
        let mut other = ID;
        other[0] ^= 1;
        assert_eq!(answer(&ANSWER, &other), None, "내가 물은 것의 답이 아님");
        let broken = |at: usize, to: u8| {
            let mut m = ANSWER;
            m[at] = to;
            answer(&m, &ID)
        };
        assert_eq!(broken(1, 0x11), None, "오류 답");
        assert_eq!(broken(4, 0), None, "STUN이 아님");
        assert_eq!(broken(41, 2), None, "IPv6");
        assert_eq!(broken(39, 2), None, "주소가 짧음");
        assert_eq!(broken(23, 0xff), None, "길이가 메시지를 넘음");
        for cut in 0..48 {
            assert_eq!(answer(&ANSWER[..cut], &ID), None, "{cut}바이트에서 잘림");
        }
    }

    #[test]
    fn an_unknown_address_is_asked_again_soon() {
        let every = Duration::from_secs(300);
        let known = Place {
            public: Ipv4Addr::new(203, 0, 113, 1),
            local: Ipv4Addr::new(192, 168, 0, 9),
        };
        assert_eq!(pause(every, Some(known)), every);
        assert_eq!(pause(every, None), Duration::from_secs(15));
        let often = Duration::from_millis(10);
        assert_eq!(pause(often, None), often);
    }

    #[tokio::test]
    async fn addresses_that_cannot_be_asked_give_nothing() {
        for bad in [
            "",
            "stun:",
            "stun:127.0.0.1",
            "turn:127.0.0.1:1",
            "stun:[::1]:1",
        ] {
            assert_eq!(ask(bad).await, None, "{bad}");
        }
    }
}
