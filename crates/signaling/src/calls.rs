//! 지금 통화가 있는지를 파일 하나에 적어 둔다 (#256).
//!
//! 서버 PC의 `jojal-server`가 이것을 보고 통화가 없을 때만 새 판으로 바꾼다. 적는 것은 `busy`와 `idle`뿐이다.
//! 누가, 몇 명이, 어느 방에 있는지는 적지 않고, 네트워크로 내보내지도 않는다.

use std::path::Path;

/// 누가 방에 들어오거나 나갈 때마다 적는다. 그래서 `idle`인 파일이 바뀐 시각이 마지막 통화가 끝난 시각이다.
pub(crate) fn write(path: &Path, busy: bool) {
    if let Err(e) = std::fs::write(path, if busy { "busy" } else { "idle" }) {
        // 옛 값이 남아 통화 중인데 없다고 읽히지 않게 지운다. 파일이 없으면 업데이트는 기다린다.
        log::warn!("통화가 있는지 적지 못함 ({}): {e}", path.display());
        let _ = std::fs::remove_file(path);
    }
}
