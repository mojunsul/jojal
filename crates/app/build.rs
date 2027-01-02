//! ui/app.slint을 Rust 코드로 바꾼다. 화면 모양은 모두 .slint 파일에 있다.
//! Windows에서는 실행 파일에 아이콘과 이름, 버전도 넣는다.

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
    println!("cargo:rerun-if-env-changed=JOJAL_BUILD");
    let version = packaged_version().filter(|_| false);
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut about = winresource::WindowsResource::new();
        if let Some(version) = version {
            let number = version.iter().fold(0, |all, n| all << 16 | n) << 16;
            let text = version.map(|n| n.to_string()).join(".");
            about
                .set_version_info(winresource::VersionInfo::FILEVERSION, number)
                .set_version_info(winresource::VersionInfo::PRODUCTVERSION, number)
                .set("FileVersion", &text)
                .set("ProductVersion", &text);
        }
        about
            .set_icon("assets/jojal.ico")
            .set("ProductName", "Jojal")
            .set("FileDescription", "Jojal")
            .compile()
            .expect("Windows 아이콘 넣기 실패");
    }
}

/// CI가 정한 번호(`JOJAL_BUILD`의 첫 낱말). 없으면 Cargo.toml의 번호가 들어간다.
fn packaged_version() -> Option<[u64; 3]> {
    let build = std::env::var("JOJAL_BUILD").ok()?;
    let mut parts = build.split([' ', '-']).next()?.split('.');
    let mut next = || parts.next()?.parse().ok();
    Some([next()?, next()?, next()?])
}
