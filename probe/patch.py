# 확인용: 켠 뒤 정한 시각에 알림을 띄운다. 이 브랜치에만 있다.
p='crates/app/src/notify.rs'; s=open(p).read()
s=s.replace('''    let weak = window.as_weak();
    os::prepare(''','''    if let Ok(at) = std::env::var("JOJAL_PROBE_NOTIFY").or_else(|_| std::fs::read_to_string(std::env::temp_dir().join("jojal-probe-notify"))) {
        std::thread::spawn(move || {
            for n in 1.. {
                std::thread::sleep(std::time::Duration::from_secs(at.trim().parse().unwrap()));
                log::info!("확인용 알림 {n}: 포커스 {}", FOCUSED.load(Ordering::Relaxed));
                show(format!("나래 님의 전화 {n}"), "Jojal에서 받을 수 있어요");
            }
        });
    }
    let weak = window.as_weak();
    os::prepare(''',1)
s=s.replace('''fn bring_to_front(window: &AppWindow) {
''','''fn bring_to_front(window: &AppWindow) {
    log::info!("알림을 누름");
''')
open(p,'w').write(s)
