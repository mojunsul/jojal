use jojal_core::capture::*;
fn main() {
    let list = list_sources(SourceKind::Window).unwrap();
    println!("창 {} {:?}", list.len(), list.iter().map(|s| &s.title).collect::<Vec<_>>());
    let Some(w) = list.iter().find(|s| s.title.contains("jojaltest")) else { return println!("시험 창 없음") };
    let c = ScreenCapture::start(
        CaptureConfig { target: CaptureTarget::Window(Some(w.id)), fps: 60, max_size: (1920, 1080), ..Default::default() },
        |_| {}, |e| println!("    {e:?}"),
    ).unwrap();
    let cpu = || { let o = std::process::Command::new("ps").args(["-o", "time=", "-p", &std::process::id().to_string()]).output().unwrap(); let t = String::from_utf8(o.stdout).unwrap(); t.trim().rsplit(':').enumerate().map(|(i, v)| v.parse::<f64>().unwrap_or(0.0) * 60f64.powi(i as i32)).sum::<f64>() };
    for _ in 0..2 {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let (a, t) = (c.counters(), cpu());
        std::thread::sleep(std::time::Duration::from_secs(8));
        println!("    {} CPU {:.0}%", c.counters().rate_line(&a, 8.0), (cpu() - t) / 8.0 * 100.0);
    }
}
