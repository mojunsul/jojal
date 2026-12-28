# 확인용: 켠 뒤 정한 간격으로 알림을 띄우고, 포커스를 두 가지 방법으로 적는다. 이 브랜치에만 있다.
p='crates/app/src/notify.rs'; s=open(p,encoding='utf-8').read()
def sub(a,b):
    global s; assert s.count(a)==1,a; s=s.replace(a,b)
sub("""    let weak = window.as_weak();
    os::prepare(""","""    window.window().on_winit_window_event(|_, e| {
        if let slint::winit_030::winit::event::WindowEvent::Focused(f) = e { log::info!("확인용 포커스 이벤트 {f}"); }
        slint::winit_030::EventResult::Propagate
    });
    if let Ok(at) = std::env::var("JOJAL_PROBE_NOTIFY").or_else(|_| std::fs::read_to_string(std::env::temp_dir().join("jojal-probe-notify"))) {
        let weak = window.as_weak();
        std::thread::spawn(move || {
            for n in 1.. {
                std::thread::sleep(std::time::Duration::from_secs(at.trim().parse().unwrap()));
                show(&weak, format!("나래 님의 전화 {n}"), "Jojal에서 받을 수 있어요");
            }
        });
    }
    let weak = window.as_weak();
    os::prepare(""")
sub("        let style = style(is_focused(&w));","        let style = style(is_focused(&w));\n        log::info!(\"확인용 알림 {title}: {style:?}\");")
sub("fn bring_to_front(window: &AppWindow) {","fn bring_to_front(window: &AppWindow) {\n    log::info!(\"알림을 누름\");")
open(p,'w',encoding='utf-8',newline='\n').write(s)
