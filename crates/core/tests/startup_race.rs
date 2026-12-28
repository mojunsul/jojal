//! 탐침: 소리 장치 찾기와 창 목록 만들기를 동시에 해 본다.
#![allow(unsafe_code)]
#![cfg(windows)]
use jojal_core::capture::SourceKind;
use std::ffi::c_void;
use std::sync::Barrier;
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoIncrementMTAUsage(cookie: *mut *mut c_void) -> i32;
    fn CoInitializeEx(r: *mut c_void, f: u32) -> i32;
}
fn child(mode: &str) {
    if mode == "mta" {
        let mut c = std::ptr::null_mut();
        unsafe { CoIncrementMTAUsage(&mut c) };
    }
    let kinds: &[SourceKind] = match mode {
        "window" => &[SourceKind::Window],
        "screen" => &[SourceKind::Screen],
        _ => &[SourceKind::Window, SourceKind::Screen],
    };
    for _ in 0..3 {
        let b = Barrier::new(2);
        std::thread::scope(|s| {
            s.spawn(|| {
                b.wait();
                let _ = jojal_core::call::list_audio_devices();
            });
            s.spawn(|| {
                if mode == "init" {
                    unsafe { CoInitializeEx(std::ptr::null_mut(), 0) };
                }
                b.wait();
                for k in kinds {
                    let _ = jojal_core::capture::list_sources(*k);
                }
            });
        });
    }
}
#[test]
fn probe() {
    if let Ok(mode) = std::env::var("RACE") {
        return child(&mode);
    }
    for mode in ["asis", "mta", "init", "window", "screen", "asis"] {
        let mut codes = std::collections::BTreeMap::new();
        for _ in 0..60 {
            let s = std::process::Command::new(std::env::current_exe().unwrap())
                .env("RACE", mode)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            *codes
                .entry(format!("{:#x}", s.code().unwrap_or(-1)))
                .or_insert(0) += 1;
        }
        println!("RACE mode={mode} {codes:?}");
    }
}
