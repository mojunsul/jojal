//! 카메라 관련 명령: 연결된 카메라 목록, 켜서 재 보기.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use jojal_core::camera::{list_cameras, Camera, CameraTarget};
use jojal_core::video::I420Buffer;

use crate::probe::{average, ProcessProbe};
use crate::share::save_bmp;

#[derive(clap::Args, Debug)]
pub struct CameraTestArgs {
    /// 카메라 번호 (`jojal cameras`로 확인). 없으면 기본 카메라
    #[arg(long, conflicts_with = "pattern")]
    pub camera: Option<usize>,

    /// 진짜 카메라 대신 시험 영상
    #[arg(long)]
    pub pattern: bool,

    /// 몇 초 동안 잴지
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..=3600))]
    pub seconds: u64,

    /// 마지막 장면을 BMP 그림 파일로 저장한다 (찍힌 모습 확인용)
    #[arg(long)]
    pub snapshot: Option<PathBuf>,
}

/// `jojal cameras`
pub fn cameras() -> Result<()> {
    let found = list_cameras()?;
    if found.is_empty() {
        println!("연결된 카메라가 없어요.");
    }
    for (i, camera) in found.iter().enumerate() {
        println!("{i}: {}", camera.name);
    }
    Ok(())
}

/// `jojal camera-test`: 카메라만 켜서 실제로 찍히는 장 수와 CPU 사용률을 잰다.
pub fn camera_test(args: CameraTestArgs) -> Result<()> {
    let target = target(&args)?;
    let last: Arc<Mutex<Option<I420Buffer>>> = Arc::default();
    let slot = last.clone();
    let mut probe = ProcessProbe::new();
    let opening = Instant::now();
    let camera = Camera::open(
        target,
        move |picture| *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(picture),
        |problem| eprintln!("카메라 멈춤: {problem}"),
    )?;
    let (w, h) = camera.size();
    println!(
        "첫 장면: {w}x{h}, 켜는 데 {:.1}초",
        opening.elapsed().as_secs_f64()
    );
    let (started, before) = (Instant::now(), camera.frames());
    let mut cpu = Vec::new();
    while started.elapsed() < Duration::from_secs(args.seconds) {
        std::thread::sleep(Duration::from_secs(1));
        cpu.extend(probe.sample().map(|(c, _)| c));
    }
    let fps = (camera.frames() - before) as f64 / started.elapsed().as_secs_f64();
    let closing = Instant::now();
    drop(camera);
    println!("찍은 장 수: 1초에 {fps:.1}장");
    println!("끄는 데 {:.1}초", closing.elapsed().as_secs_f64());
    println!(
        "이 프로그램 CPU 사용률: {:.0}% (코어 하나 = 100%)",
        average(&cpu)
    );
    if let Some(path) = args.snapshot {
        match last.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(picture) => {
                save_bmp(&picture, &path)?;
                println!("마지막 장면을 저장했어요: {}", path.display());
            }
            None => println!("저장할 장면이 없어요."),
        }
    }
    Ok(())
}

fn target(args: &CameraTestArgs) -> Result<CameraTarget> {
    if args.pattern {
        return Ok(CameraTarget::Pattern {
            width: 1280,
            height: 720,
            person: 0,
        });
    }
    let id = match args.camera {
        None => None,
        Some(i) => match list_cameras()?.into_iter().nth(i) {
            Some(camera) => Some(camera.id),
            None => bail!("{i}번 카메라가 없어요 (`jojal cameras`로 번호를 보세요)"),
        },
    };
    Ok(CameraTarget::Device(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(clap::Parser)]
    struct Args {
        #[command(flatten)]
        args: CameraTestArgs,
    }

    fn parse(line: &[&str]) -> CameraTestArgs {
        Args::try_parse_from([&["x"], line].concat()).unwrap().args
    }

    #[test]
    fn the_default_camera_is_used_unless_one_is_chosen() {
        assert_eq!(target(&parse(&[])).unwrap(), CameraTarget::Device(None));
        let pattern = target(&parse(&["--pattern"])).unwrap();
        assert!(matches!(pattern, CameraTarget::Pattern { .. }));
        let error = target(&parse(&["--camera", "999"])).unwrap_err();
        assert!(error.to_string().contains("999번"), "{error}");
        assert!(Args::try_parse_from(["x", "--pattern", "--camera", "0"]).is_err());
    }

    #[test]
    fn the_test_picture_is_saved() {
        let path = std::env::temp_dir().join(format!("jojal-camera-{}.bmp", std::process::id()));
        let line = ["--pattern", "--seconds", "1", "--snapshot"];
        camera_test(parse(&[&line[..], &[path.to_str().unwrap()]].concat())).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(bytes.starts_with(b"BM") && bytes.len() > 1280 * 720 * 3);
    }
}
