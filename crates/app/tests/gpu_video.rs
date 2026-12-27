//! 실제 창과 OpenGL로 영상을 그려 본다.
//!
//! 창을 띄우므로 `JOJAL_WINDOW_TEST=1`일 때만 돈다 (CI의 "실제 창에 영상 그리기 시험").
//! OpenGL이 없는 기기(CI의 Windows)에서는 예전 방식으로 돌아가는지를 본다.

use std::process::Command;

use serde_json::Value;

/// 앱을 측정 모드로 잠깐 켰다가 결과를 읽는다. 창을 띄우지 않는 곳이면 `None`.
fn bench(name: &str, options: &[&str]) -> Option<Value> {
    if std::env::var_os("JOJAL_WINDOW_TEST").is_none() {
        println!("건너뜀: JOJAL_WINDOW_TEST=1이 필요함");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("jojal-gpu-video-{}-{name}", std::process::id()));
    let report = dir.join("report.json");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_jojal-app"))
        .args(["--bench", "--seconds", "4", "--size", "640x360", "--home"])
        .arg(&dir)
        .arg("--report")
        .arg(&report)
        .args(options)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    println!("{text}");
    assert!(out.status.success(), "앱이 실패함");
    let json = std::fs::read_to_string(&report).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert!(
        json["summary"]["presented"].as_u64().unwrap() > 0,
        "화면에 나온 장이 없음"
    );
    Some(json)
}

fn has_opengl(report: &Value) -> bool {
    report["renderer"].as_str().unwrap().starts_with("GPU")
}

/// GPU에서 색을 바꾼 그림이 CPU에서 바꾼 것과 같다.
fn gpu_colors_match(source: &str) {
    let Some(r) = bench(source, &["--source", source]) else {
        return;
    };
    if has_opengl(&r) {
        assert_eq!(r["frames"], "gpu");
        let diff = r["color_diff"].as_u64().expect("색을 비교하지 못함");
        assert!(diff <= 2, "색이 다름: 255 중 {diff}");
    } else {
        assert!(cfg!(windows), "이 기기에서는 OpenGL이 열려야 함");
        assert_eq!(r["frames"], "cpu");
    }
}

#[test]
fn pattern_colors_match() {
    gpu_colors_match("synthetic");
}

#[test]
fn received_video_colors_match() {
    gpu_colors_match("loopback");
}

#[test]
fn colors_can_still_be_changed_on_the_cpu() {
    for (name, options) in [
        ("cpu", ["--frames", "cpu"]),
        ("software", ["--renderer", "software"]),
    ] {
        let Some(r) = bench(name, &options) else {
            return;
        };
        assert_eq!(r["frames"], "cpu", "{name}");
        assert!(r["color_diff"].is_null(), "{name}");
    }
}
