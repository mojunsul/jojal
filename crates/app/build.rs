//! ui/app.slint을 Rust 코드로 바꾼다. 화면 모양은 모두 .slint 파일에 있다.

fn main() {
    slint_build::compile_with_config(
        "ui/app.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent-dark".into()),
    )
    .expect("ui/app.slint 컴파일 실패");
}
