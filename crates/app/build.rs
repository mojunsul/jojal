//! ui/app.slint을 Rust 코드로 바꾼다. 화면 모양은 모두 .slint 파일에 있다.
//! Windows에서는 실행 파일에 아이콘과 이름도 넣는다.

fn main() {
    // 시험은 단추를 이름으로 찾는다. 그러려면 이름표가 필요한데, 받는 앱(release)에는 넣지 않는다.
    let for_tests = std::env::var("PROFILE").as_deref() == Ok("debug");
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent".into())
            .with_debug_info(for_tests),
    )
    .expect("ui/app.slint 컴파일 실패");

    println!("cargo:rerun-if-changed=assets/jojal.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/jojal.ico")
            .set("ProductName", "Jojal")
            .set("FileDescription", "Jojal")
            .compile()
            .expect("Windows 아이콘 넣기 실패");
    }
}
