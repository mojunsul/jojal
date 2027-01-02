//! Windows: 받은 설치 파일을 돌린다. 설치 파일(`packaging/windows/jojal.iss`)은 `/UPDATE=1`이면
//! 아무것도 묻지 않고 앱이 꺼지기를 기다렸다가 바꾸고, 됐든 안 됐든 Jojal을 다시 연다.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::Problem;

/// 설치 프로그램을 띄우고 바로 돌아온다. 이어서 앱을 닫아야 한다.
pub fn run(setup: &Path, log: &Path) -> Result<(), Problem> {
    command(setup, log)
        .spawn()
        .map(drop)
        .map_err(|e| Problem::Install(e.to_string()))
}

fn command(setup: &Path, log: &Path) -> Command {
    let mut log_option = std::ffi::OsString::from("/LOG=");
    log_option.push(log);
    let mut c = Command::new(setup);
    c.args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=1"])
        .arg(log_option)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installer_asks_nothing_and_knows_it_is_an_update() {
        let c = command(
            Path::new("/x y/setup.exe"),
            Path::new("/로그 폴더/update.log"),
        );
        let args: Vec<_> = c.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(c.get_program(), "/x y/setup.exe");
        assert!(args.contains(&"/SILENT") && args.contains(&"/SUPPRESSMSGBOXES"));
        assert!(args.contains(&"/NORESTART") && args.contains(&"/UPDATE=1"));
        assert!(args.contains(&"/LOG=/로그 폴더/update.log"));
    }

    #[test]
    fn a_missing_installer_is_a_problem() {
        let got = run(Path::new("/없는/파일.exe"), Path::new("x"));
        assert!(matches!(got, Err(Problem::Install(_))), "{got:?}");
    }
}
