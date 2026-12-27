//! 이 컴퓨터가 인터넷에서 어떤 주소로 보이는지 STUN 서버에 물어본다.
//!
//! 같은 컴퓨터에서 도는 TURN의 주소를 앱에 알려 주려면 집의 공인 주소를 알아야 하는데, 통신사가
//! 가끔 바꾼다. 그래서 설정에 적어 두지 않고 때마다 물어본다. 공유기 뒤라 IPv4만 본다.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 지금까지 알아낸 주소. 아직 모르면 `None`.
pub(crate) type Here = Arc<Mutex<Option<Ipv4Addr>>>;

/// `stun:주소:포트`에 내 주소를 물어본다. 답이 없으면 `None`.
pub async fn ask(_stun: &str) -> Option<Ipv4Addr> {
    None
}

/// 주소를 `every`마다 다시 물어 `here`에 적는다. 끝나지 않는다.
pub(crate) async fn watch(_stun: Vec<String>, _every: Duration, _here: Here) {}

fn question(_id: &[u8; 12]) -> [u8; 20] {
    [0; 20]
}

fn answer(_message: &[u8], _id: &[u8; 12]) -> Option<Ipv4Addr> {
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
