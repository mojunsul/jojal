//! Linux: `notify-send`. 닉네임은 명령이 아니라 인자로만 넘긴다.

use std::process::Command;

use super::Style;

/// 알림을 눌러도 앱에 알려 주지 않으므로 할 일이 없다.
pub fn prepare(_on_click: impl Fn() + Send + Sync + 'static) {}

pub fn send(title: &str, body: &str, style: Style) -> Result<(), String> {
    match style {
        Style::Banner => run(&mut command(title, body)),
        Style::SoundOnly => Ok(()),
    }
}

fn command(title: &str, body: &str) -> Command {
    let mut cmd = Command::new("notify-send");
    cmd.args(["--app-name=Jojal", "--", title, body]);
    cmd
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 닉네임이 옵션이나 명령으로 읽히면 안 된다.
    #[test]
    fn names_are_passed_as_plain_text() {
        let cmd = command("-e 님의 전화", "$(id)");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args[1..], ["--", "-e 님의 전화", "$(id)"]);
    }

    #[test]
    fn no_banner_while_looking_at_the_app() {
        // 띄우려 했다면 notify-send가 없거나 화면이 없는 시험 컴퓨터에서 실패한다
        assert_eq!(send("제목", "내용", Style::SoundOnly), Ok(()));
    }

    #[test]
    fn failure_says_why() {
        let sh = |script: &str| run(Command::new("sh").args(["-c", script]));
        assert_eq!(sh("exit 0"), Ok(()));
        assert_eq!(sh("echo ' 안 돼요' >&2; exit 3"), Err("안 돼요".to_owned()));
        assert!(run(&mut Command::new("/없는/프로그램")).is_err());
    }
}
