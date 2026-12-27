//! Linux에서 화면 캡처(libwebrtc의 PipeWire 화면 공유 경로)가 쓰는 GLib/GIO를 링크한다.
//!
//! libwebrtc(webrtc-sys)는 헤더만 쓰고 라이브러리 링크는 쓰는 쪽에 맡긴다.
//! 데스크톱 Linux에는 기본으로 들어 있는 라이브러리라 실행에 따로 설치할 것은 없다.
//! (빌드할 때는 libglib2.0-dev가 필요하다. CI와 README의 Linux 준비에 이미 들어 있다.)

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "linux" {
        for lib in ["gio-2.0", "gobject-2.0", "glib-2.0"] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }
}
