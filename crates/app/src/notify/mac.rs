//! Mac: UserNotifications로 앱이 직접 띄운다. 이름과 아이콘은 macOS가 Jojal.app에서 가져간다.
//!
//! 앱 묶음(Jojal.app) 없이 실행 파일만 켜면(`cargo run`) macOS가 알림을 받아 주지 않는다.
//! 그때 알림 센터를 부르면 앱이 죽으므로 먼저 묶음인지 본다.

#![allow(unsafe_code)]

use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_foundation::{NSBundle, NSError, NSString, NSUUID};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions as Present, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use super::Style;

/// 운영체제가 대답하기를 기다리는 시간
const WAIT: Duration = Duration::from_secs(5);

struct Ivars {
    on_click: Box<dyn Fn() + Send + Sync>,
}

define_class!(
    // 앱이 앞에 있을 때 알림을 어떻게 보일지 정하고, 알림을 눌렀는지 듣는 객체.
    #[unsafe(super(NSObject))]
    #[name = "JojalNotificationDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        // 앱이 앞에 있을 때만 불리고, 그대로 두면 macOS가 배너를 띄우지 않는다. 여기까지 왔으면
        // 앱은 앞에 있어도 창은 최소화돼 있어 앱 안 알림이 안 보이므로 배너를 띄운다.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            done: &DynBlock<dyn Fn(Present)>,
        ) {
            done.call((Present::Banner | Present::List | Present::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn clicked(
            &self,
            _center: &UNUserNotificationCenter,
            _response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            (self.ivars().on_click)();
            done.call(());
        }
    }
);

impl Delegate {
    fn new(on_click: impl Fn() + Send + Sync + 'static) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars {
            on_click: Box::new(on_click),
        });
        // SAFETY: NSObject의 init은 언제나 불러도 된다.
        unsafe { msg_send![super(this), init] }
    }
}

/// 알림 센터. 앱 묶음 없이 켰으면 `None`.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

pub fn prepare(on_click: impl Fn() + Send + Sync + 'static) {
    let Some(center) = center() else {
        log::info!("시스템 알림: 앱 묶음(Jojal.app) 없이 켜서 쓰지 않음");
        return;
    };
    let delegate = Delegate::new(on_click);
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // 알림 센터는 약하게만 잡고 있으므로 앱이 끝날 때까지 버리지 않는다.
    std::mem::forget(delegate);

    // 처음 한 번만 묻는다. 다음부터는 정해 둔 답이 바로 온다.
    log::info!("시스템 알림: 허용할지 macOS에 물어봄");
    let answered = RcBlock::new(|granted: Bool, error: *mut NSError| {
        match reason(error) {
            Some(why) => log::warn!("시스템 알림: 쓸 수 없음 ({why})"),
            None if granted.as_bool() => log::info!("시스템 알림: 허용됨"),
            None => log::info!("시스템 알림: 허용하지 않음, 앱 안 알림만 씀"),
        };
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &answered,
    );
}

pub fn send(title: &str, body: &str, style: Style) -> Result<(), String> {
    match style {
        Style::Banner => send_banner(title, body),
        Style::SoundOnly => play_sound(),
    }
}

fn play_sound() -> Result<(), String> {
    let status = Command::new("/usr/bin/afplay")
        .arg("/System/Library/Sounds/Ping.aiff")
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("소리를 내지 못함 ({status})"))
    }
}

fn send_banner(title: &str, body: &str) -> Result<(), String> {
    let center = center().ok_or("앱 묶음(Jojal.app) 없이 켬")?;
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSUUID::new().UUIDString(),
        &content(title, body),
        None,
    );
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |error: *mut NSError| {
        let _ = tx.send(reason(error));
    });
    center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
    match rx.recv_timeout(WAIT) {
        Ok(None) => Ok(()),
        Ok(Some(why)) => Err(why),
        Err(_) => Err("macOS가 대답하지 않음".into()),
    }
}

fn content(title: &str, body: &str) -> Retained<UNMutableNotificationContent> {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    content
}

fn reason(error: *mut NSError) -> Option<String> {
    // SAFETY: 운영체제가 완료 블록에 넘긴 오류이고(없으면 null), 블록 안에서만 읽는다.
    unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 시험 프로그램은 앱 묶음이 아니다. `cargo run`으로 켠 앱과 같다.
    #[test]
    fn works_without_the_app_bundle() {
        prepare(|| {});
        assert!(send("제목", "내용", Style::Banner)
            .unwrap_err()
            .contains("앱 묶음"));
    }

    #[test]
    fn names_are_plain_text() {
        let (title, body) = ("%@ <b>-e 님의 전화", "$(id) \"%s\"");
        let c = content(title, body);
        assert_eq!(c.title().to_string(), title);
        assert_eq!(c.body().to_string(), body);
        assert!(c.sound().is_some());
    }
}
