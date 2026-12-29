//! 통화 밖에서 친구와 따로 나누는 대화.
//!
//! 대화는 내 컴퓨터에만 암호화해서 남긴다. 서버에는 남기지 않고, 내용이 서버를 지나가지도 않는다.
//! 친구가 꺼져 있으면 내 컴퓨터에서 기다렸다가, 둘 다 켜졌을 때 직접 이어서 보낸다.
//!
//! - [`key`]: 저장한 대화를 여는 열쇠를 어디에 둘지
//! - [`store`]: 친구마다 하나씩 있는 대화 기록 (아직 못 보낸 말 포함)
//! - `link`: 두 컴퓨터 사이의 직접 연결. 보낼 말이 있을 때만 연다.
//! - `talks`: 언제 잇고, 무엇을 다시 보내고, 무엇을 받았다고 답할지
//!
//! 앱은 [`crate::lobby::LobbyHandle`]로 일을 시키고 [`ChatEvent`]를 받는다.

mod frame;
pub mod key;
mod link;
pub mod store;
pub(crate) mod talks;

use jojal_protocol::PublicKey;

pub use store::{check_text, Message, Page, MAX_PENDING, MAX_TEXT_BYTES};

/// 친구 한 명과의 대화에 일어나는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent {
    /// 목록에 보여 줄 숫자가 바뀜. 앱을 켰을 때도 0이 아닌 친구마다 한 번 온다.
    Counts {
        friend: PublicKey,
        /// 아직 읽지 않은 말
        unread: u32,
        /// 아직 못 보낸 말
        waiting: usize,
    },
    /// 읽어 달라고 한 대화 한 토막. `older`면 이미 보여 준 것보다 오래된 것이다.
    Page {
        friend: PublicKey,
        page: Page,
        older: bool,
    },
    /// 새 말 (내가 썼거나 친구에게서 받음)
    Message { friend: PublicKey, message: Message },
    /// 내가 쓴 말이 `upto`번까지 친구 컴퓨터에 닿음
    Delivered { friend: PublicKey, upto: u64 },
    /// 대화를 지웠음
    Cleared { friend: PublicKey },
}
