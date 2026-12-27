//! 인터넷 주소마다의 상한: 한 사람이 서버 자리를 다 차지하거나 폐기 목록을 채우지 못하게 한다.
//!
//! 집 안 주소는 세지 않는다. Cloudflare Tunnel 뒤에서는 모두 이 컴퓨터에서 온 것처럼 보이므로,
//! 터널을 쓴다고 설정했을 때만 Cloudflare가 적어 주는 실제 주소를 센다.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::{is_local_network, RateLimit};

/// 주소 하나가 새로 접속하는 속도 (초당, 몰아서).
const ARRIVAL_RATE: f64 = 0.5;
const ARRIVAL_BURST: f64 = 60.0;
/// 주소 하나가 키를 폐기하는 속도. 기기를 잃어버렸을 때만 하는 일이라 아주 드물다.
const REVOKE_RATE: f64 = 1.0 / 600.0;
const REVOKE_BURST: f64 = 5.0;
/// 접속이 없는 주소를 기억하는 시간. 이 시간이면 위의 상한이 모두 처음으로 돌아온다.
const REMEMBER: Duration = Duration::from_secs(3600);
/// 기억하는 주소 수의 상한.
const MAX_ADDRESSES: usize = 10_000;

/// 실제로 접속한 사람의 주소. `header`는 `CF-Connecting-IP` 값이다.
///
/// 이 헤더는 누구나 지어내 보낼 수 있다. 터널을 쓴다고 설정했고(`tunnel`) 이 컴퓨터에서 도는
/// `cloudflared`를 거쳐 왔을 때만 믿는다.
pub(crate) fn visitor(peer: IpAddr, header: Option<&str>, tunnel: bool) -> IpAddr {
    if !tunnel || !peer.is_loopback() {
        return peer;
    }
    header.and_then(|h| h.trim().parse().ok()).unwrap_or(peer)
}

/// 상한을 셀 단위. 집 안 주소면 `None`이고, IPv6는 한 집이 통째로 받는 /64로 묶는다.
fn unit(ip: IpAddr) -> Option<IpAddr> {
    match ip.to_canonical() {
        ip if is_local_network(&ip) => None,
        IpAddr::V6(v6) => {
            let net = u128::from(v6) & !u128::from(u64::MAX);
            Some(IpAddr::V6(Ipv6Addr::from(net)))
        }
        v4 => Some(v4),
    }
}

struct Entry {
    open: usize,
    arrivals: RateLimit,
    revokes: RateLimit,
    last: Instant,
}

#[derive(Default)]
struct Book {
    entries: HashMap<IpAddr, Entry>,
    /// 오래된 주소를 마지막으로 치운 시각
    cleaned: Option<Instant>,
}

impl Book {
    /// 새 주소를 적을 자리를 만든다.
    fn make_room(&mut self, now: Instant) {
        let due = self
            .cleaned
            .is_none_or(|at| now.duration_since(at) >= REMEMBER);
        if due || self.entries.len() >= MAX_ADDRESSES {
            self.cleaned = Some(now);
            self.entries
                .retain(|_, e| e.open > 0 || now.duration_since(e.last) < REMEMBER);
        }
        if self.entries.len() >= MAX_ADDRESSES {
            // 새 사람을 막는 대신, 접속이 없는 주소 가운데 가장 오래된 것을 잊는다.
            let idle = self.entries.iter().filter(|(_, e)| e.open == 0);
            if let Some(oldest) = idle.min_by_key(|(_, e)| e.last).map(|(ip, _)| *ip) {
                self.entries.remove(&oldest);
            }
        }
    }
}

/// 주소마다의 기록.
#[derive(Clone)]
pub(crate) struct Limits {
    max_open: usize,
    book: Arc<Mutex<Book>>,
}

/// 접속 하나가 차지한 자리. 버리면 돌려준다.
pub(crate) struct Seat {
    limits: Limits,
    unit: Option<IpAddr>,
}

impl Limits {
    pub(crate) fn new(max_open: usize) -> Self {
        Self {
            max_open,
            book: Arc::default(),
        }
    }

    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().expect("주소 기록 잠금")
    }

    /// 새 접속에 자리를 준다. 상한에 걸리면 `None`.
    pub(crate) fn enter(&self, ip: IpAddr, now: Instant) -> Option<Seat> {
        let unit = unit(ip);
        if let Some(ip) = unit {
            let mut book = self.book();
            if !book.entries.contains_key(&ip) {
                book.make_room(now);
            }
            let entry = book.entries.entry(ip).or_insert_with(|| Entry {
                open: 0,
                arrivals: RateLimit::starting(ARRIVAL_RATE, ARRIVAL_BURST, now),
                revokes: RateLimit::starting(REVOKE_RATE, REVOKE_BURST, now),
                last: now,
            });
            entry.last = now;
            if entry.open >= self.max_open || !entry.arrivals.allow_at(now) {
                return None;
            }
            entry.open += 1;
        }
        Some(Seat {
            limits: self.clone(),
            unit,
        })
    }
}

impl Seat {
    /// 상한을 세는 주소. 집 안에서 왔으면 `None`.
    pub(crate) fn address(&self) -> Option<IpAddr> {
        self.unit
    }

    /// 이 주소가 지금 키를 폐기해도 되는지. 되면 한 번 쓴 것으로 친다.
    pub(crate) fn may_revoke(&self, now: Instant) -> bool {
        let Some(ip) = self.unit else {
            return true;
        };
        self.limits.book().entries.get_mut(&ip).is_some_and(|e| {
            e.last = now;
            e.revokes.allow_at(now)
        })
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        if let Some(ip) = self.unit {
            if let Some(e) = self.limits.book().entries.get_mut(&ip) {
                e.open -= 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn the_header_counts_only_from_our_own_tunnel() {
        let (tunnel, guest) = (ip("127.0.0.1"), ip("203.0.113.7"));
        assert_eq!(visitor(tunnel, Some("203.0.113.7"), true), guest);
        assert_eq!(visitor(ip("::1"), Some(" 203.0.113.7 "), true), guest);
        assert_eq!(
            visitor(tunnel, Some("2001:db8::1"), true),
            ip("2001:db8::1")
        );
        // 설정을 켜지 않았거나, 터널이 아닌 곳에서 온 헤더는 지어낸 것일 수 있다.
        assert_eq!(visitor(tunnel, Some("203.0.113.7"), false), tunnel);
        let outside = ip("198.51.100.1");
        assert_eq!(visitor(outside, Some("203.0.113.7"), true), outside);
        let home = ip("192.168.0.9");
        assert_eq!(visitor(home, Some("203.0.113.7"), true), home);
        // 헤더가 없거나 주소가 아니면 터널 자신으로 본다.
        assert_eq!(visitor(tunnel, None, true), tunnel);
        assert_eq!(visitor(tunnel, Some("203.0.113.7, 1.1.1.1"), true), tunnel);
    }

    #[test]
    fn an_address_holds_only_so_many_connections() {
        let (l, now) = (Limits::new(2), Instant::now());
        let (a, b) = (ip("203.0.113.1"), ip("203.0.113.2"));
        let first = l.enter(a, now).unwrap();
        let _second = l.enter(a, now).unwrap();
        assert!(l.enter(a, now).is_none(), "셋째는 거절");
        assert!(l.enter(b, now).is_some(), "다른 주소는 그대로");
        drop(first);
        assert!(l.enter(a, now).is_some(), "하나가 나가면 다시 들어온다");
    }

    #[test]
    fn ipv6_is_counted_by_its_64_bit_network() {
        let (l, now) = (Limits::new(1), Instant::now());
        let _one = l.enter(ip("2001:db8:1:2::1"), now).unwrap();
        assert!(l.enter(ip("2001:db8:1:2:ffff::9"), now).is_none());
        assert!(l.enter(ip("2001:db8:1:3::1"), now).is_some());
        // IPv6로 적힌 IPv4 주소는 그 IPv4 주소다.
        let _v4 = l.enter(ip("203.0.113.1"), now).unwrap();
        assert!(l.enter(ip("::ffff:203.0.113.1"), now).is_none());
    }

    #[test]
    fn home_addresses_are_not_counted() {
        let (l, now) = (Limits::new(1), Instant::now());
        for home in ["127.0.0.1", "192.168.0.9", "::1", "::ffff:192.168.0.9"] {
            let seats: Vec<_> = (0..100).map(|_| l.enter(ip(home), now)).collect();
            assert!(seats.iter().all(Option::is_some), "{home}");
            assert!((0..100).all(|_| seats[0].as_ref().unwrap().may_revoke(now)));
        }
        assert!(l.book().entries.is_empty());
    }

    #[test]
    fn hammering_is_slowed_down() {
        let (l, now) = (Limits::new(1000), Instant::now());
        let a = ip("203.0.113.1");
        let burst = ARRIVAL_BURST as usize;
        for i in 0..burst {
            assert!(l.enter(a, now).is_some(), "{i}번째");
        }
        assert!(l.enter(a, now).is_none(), "들락날락해도 세어 둔다");
        assert!(l.enter(ip("203.0.113.2"), now).is_some());
        let later = now + Duration::from_secs_f64(1.1 / ARRIVAL_RATE);
        assert!(l.enter(a, later).is_some(), "시간이 지나면 풀린다");
        assert!(l.enter(a, later).is_none());
    }

    #[test]
    fn revoking_is_rare_per_address_even_after_reconnecting() {
        let (l, now) = (Limits::new(10), Instant::now());
        let a = ip("203.0.113.1");
        let allowed = (0..20)
            .filter(|_| l.enter(a, now).unwrap().may_revoke(now))
            .count();
        assert_eq!(allowed, REVOKE_BURST as usize);
        assert!(l.enter(ip("203.0.113.2"), now).unwrap().may_revoke(now));
    }

    #[test]
    fn the_address_book_does_not_grow_forever() {
        let (l, now) = (Limits::new(10), Instant::now());
        let nth = |i: usize| IpAddr::from([11, (i >> 16) as u8, (i >> 8) as u8, i as u8]);
        let stay = l.enter(nth(0), now).unwrap();
        for i in 1..MAX_ADDRESSES + 500 {
            let _ = l.enter(nth(i), now);
        }
        assert!(l.book().entries.len() <= MAX_ADDRESSES);
        // 한참 지나면 접속이 없는 주소는 잊고, 접속 중인 주소는 남긴다.
        let later = now + REMEMBER + Duration::from_secs(1);
        let _new = l.enter(ip("203.0.113.9"), later).unwrap();
        assert_eq!(l.book().entries.len(), 2);
        drop(stay);
    }
}
