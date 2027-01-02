//! 실제 창과 OpenGL로 영상을 그려 본다.
//!
//! 창을 띄우므로 `JOJAL_WINDOW_TEST=1`일 때만 돈다 (CI의 "실제 창에 영상 그리기 시험").
//! OpenGL이 없는 기기(CI의 Windows)에서는 예전 방식으로 돌아가는지를 본다.

use std::process::Command;

use serde_json::Value;

/// CI의 Mac 가상 머신은 OpenGL을 흉내 내서 한 장에 1초 가까이 걸린다. 색은 보되 장 수는 보지 않는다.
const SLOW_OPENGL: bool = cfg!(target_os = "macos");

/// 앱을 측정 모드로 잠깐 켰다가 결과를 읽는다. 창을 띄우지 않는 곳이면 `None`.
fn bench(name: &str, options: &[&str]) -> Option<(Value, String)> {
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
        .env("RUST_LOG", "warn,jojal_app=info,libwebrtc=off")
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    println!("{text}");
    assert!(out.status.success(), "앱이 실패함");
    let json = std::fs::read_to_string(&report).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let json: Value = serde_json::from_str(&json).unwrap();
    // 1초마다 바뀌는 숫자 때문에 다시 그려지는 것(4번쯤)보다는 많아야 영상이 움직인 것이다.
    let presented = json["summary"]["presented"].as_u64().unwrap();
    assert!(presented >= 8 || SLOW_OPENGL, "화면에 {presented}장만 나옴");
    Some((json, text))
}

fn has_opengl(report: &Value) -> bool {
    report["renderer"].as_str().unwrap().starts_with("GPU")
}

/// GPU에서 색과 크기를 바꾼 그림이 같은 식으로 CPU에서 만든 것과 같다 (#219).
fn gpu_colors_match(source: &str) {
    let Some((r, text)) = bench(source, &["--source", source, "--frames", "gpu"]) else {
        return;
    };
    if has_opengl(&r) {
        assert_eq!(r["frames"], "gpu");
        let diff = r["color_diff"].as_u64().expect("그림을 견주지 못함");
        // 그래픽 카드마다 반올림이 조금 다르다. 색 있는 글자에서는 밝기 평균의 반올림이 색까지 번져
        // 5까지 벌어졌다 (#248). 식이 틀리면 11부터 벌어졌다.
        assert!(diff <= 8, "그림이 다름: 255 중 {diff}");
        // 다 잰 뒤 견줄 그림(2560x1440)을 그리기 전까지는 영상 크기가 그대로다
        let made = "영상 텍스처를 만듦";
        let (playing, _) = text.split_once(&format!("{made} (2560x1440)")).unwrap();
        let count = playing.matches(made).count();
        assert!(
            count == 1 || (SLOW_OPENGL && count == 0),
            "크기가 바뀔 때만 텍스처를 만들어야 함: {count}번"
        );
    } else if cfg!(windows) {
        assert_eq!(r["frames"], "cpu");
    } else {
        panic!("이 기기에서는 OpenGL이 열려야 함");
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
        // CI의 Linux에는 그래픽 카드가 없어서, 고르지 않으면 CPU에서 바꾸는 쪽이 낫다
        #[cfg(target_os = "linux")]
        ("auto", ["--frames", "auto"]),
        ("software", ["--renderer", "software"]),
    ] {
        let Some((r, _)) = bench(name, &options) else {
            return;
        };
        assert_eq!(r["frames"], "cpu", "{name}");
        assert!(r["color_diff"].is_null(), "{name}");
    }
}
