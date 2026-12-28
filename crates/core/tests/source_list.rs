//! 공유할 창 목록을 만드는 동안 다른 스레드가 소리 장치를 닫아도 앱이 꺼지지 않는지 (#164).
//!
//! 앱을 켜면 두 일이 동시에 돈다. Windows의 소리 장치 코드는 스레드마다 COM을 켰다 끄는데,
//! 창 목록 코드가 그 COM에 얹혀 있으면 소리 쪽이 끝낼 때 쓰던 DLL이 내려가 프로세스가 통째로 죽는다.
//! 죽는 것을 보아야 하므로 이 시험 파일을 자식 프로세스로 다시 실행한다.
#![cfg(windows)]

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use jojal_core::call::list_audio_devices;
use jojal_core::capture::{list_sources, SourceKind};

/// 이 변수가 있으면 자식 프로세스다.
const CHILD: &str = "JOJAL_TEST_SOURCE_LIST_CHILD";
const CHILDREN: usize = 20;

/// 소리 장치를 열고 닫는 내내 창 목록을 되풀이해 만든다.
fn list_while_audio_closes() {
    let closed = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            // 장치가 없는 컴퓨터에서는 오류지만, 그때도 COM은 켰다 끈다.
            let _ = list_audio_devices();
            closed.store(true, Ordering::Relaxed);
        });
        while !closed.load(Ordering::Relaxed) {
            list_sources(SourceKind::Window).expect("창 목록을 만들 수 없음");
        }
    });
}

#[test]
fn window_list_survives_audio_devices_closing() {
    if std::env::var_os(CHILD).is_some() {
        return list_while_audio_closes();
    }
    let crashed: Vec<String> = (0..CHILDREN)
        .filter_map(|_| {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "window_list_survives_audio_devices_closing"])
                .env(CHILD, "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            (!status.success()).then(|| match status.code() {
                Some(code) => format!("{code:#010x}"),
                None => "종료 코드 없음".into(),
            })
        })
        .collect();
    assert!(
        crashed.is_empty(),
        "{CHILDREN}번 중 {}번 죽음: {crashed:?}",
        crashed.len()
    );
}
