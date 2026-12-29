//! 실제 창으로 친구 화면의 전체 화면 보기에 들어갔다 나온다 (이슈 #208의 완료 조건 4, 16).
//!
//! 창을 띄우므로 `JOJAL_WINDOW_TEST=1`일 때만 돈다 (CI의 "실제 창에 영상 그리기 시험").

use std::process::Command;

use serde_json::Value;

/// 재는 모드로 켜서 전체 화면에 들어갔다 나온 기록.
fn visit(renderer: &str) -> Option<Value> {
    if std::env::var_os("JOJAL_WINDOW_TEST").is_none() {
        println!("건너뜀: JOJAL_WINDOW_TEST=1이 필요함");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("jojal-full-{}-{renderer}", std::process::id()));
    let report = dir.join("report.json");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_jojal-app"))
        .args(["--bench", "--view", "full", "--seconds", "3"])
        .args(["--size", "640x360", "--renderer", renderer, "--home"])
        .arg(&dir)
        .arg("--report")
        .arg(&report)
        .output()
        .unwrap();
    print!("{}", String::from_utf8_lossy(&out.stdout));
    print!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "앱이 실패함");
    let json = std::fs::read_to_string(&report).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    Some(serde_json::from_str(&json).unwrap())
}

#[test]
fn the_window_fills_the_monitor_and_comes_back() {
    // CI의 Mac은 OpenGL로 그리며 영상을 받으면 가끔 꺼져서(#163) CPU로 그린다.
    let Some(r) = visit("software") else { return };
    let v = &r["full_view"];
    println!("{v:#}");
    assert_eq!(v["entered"], true, "들어간 상태");
    assert_eq!(v["left"], true, "나온 상태");
    assert_eq!(v["followed_the_system"], true, "운영체제로 나온 것을 안다");
    assert_eq!(
        v["buttons_hidden"], true,
        "가만히 두면 버튼과 커서가 숨는다"
    );
    assert!(
        r["summary"]["presented"].as_u64().unwrap() > 0,
        "영상이 안 나옴"
    );
    // CI의 Linux에는 창 관리자가 없어서 창이 커지지 않는다.
    if !cfg!(target_os = "linux") {
        for (i, from) in ["창", "최대화한 창"].into_iter().enumerate() {
            let inside = &v["during"][i];
            assert_eq!(
                [&inside[0], &inside[1], &inside[2], &inside[3]],
                [&0.into(), &0.into(), &v["monitor"][0], &v["monitor"][1]],
                "{from}에서 모니터를 다 채운다"
            );
        }
    }
    assert_eq!(v["after"], v["before"], "크기와 자리가 돌아온다");
    assert_eq!(
        v["maximized"][1], v["maximized"][0],
        "최대화한 창도 그대로 돌아온다"
    );
    assert_eq!(
        v["after_system"], v["maximized"][0],
        "운영체제로 나와도 그대로 돌아온다"
    );
}
