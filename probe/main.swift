import AppKit
import UserNotifications
class D: NSObject, NSApplicationDelegate, UNUserNotificationCenterDelegate {
  func log(_ s: String) { let l = s + "\n"
    let u = URL(fileURLWithPath: CommandLine.arguments[1]); let h = try! FileHandle(forWritingTo: u); h.seekToEndOfFile(); h.write(l.data(using: .utf8)!); h.closeFile() }
  func applicationDidFinishLaunching(_ n: Notification) {
    let w = NSWindow(contentRect: NSRect(x: 200, y: 200, width: 400, height: 300), styleMask: [.titled], backing: .buffered, defer: false)
    w.title = "Jojal"; w.makeKeyAndOrderFront(nil)
    let c = UNUserNotificationCenter.current(); c.delegate = self
    c.getNotificationSettings { s in self.log("before: \(s.authorizationStatus.rawValue)") }
    c.requestAuthorization(options: [.alert, .sound]) { ok, e in
      self.log("auth: \(ok) \(String(describing: e))")
      c.getNotificationSettings { s in self.log("after: \(s.authorizationStatus.rawValue) alert \(s.alertSetting.rawValue) style \(s.alertStyle.rawValue)") }
      let k = UNMutableNotificationContent(); k.title = "나래 님의 전화"; k.body = "Jojal에서 받을 수 있어요"; k.sound = .default
      c.add(UNNotificationRequest(identifier: UUID().uuidString, content: k, trigger: nil)) { e in self.log("add: \(String(describing: e))") }
    }
  }
  func userNotificationCenter(_ c: UNUserNotificationCenter, willPresent n: UNNotification, withCompletionHandler h: @escaping (UNNotificationPresentationOptions) -> Void) {
    log("willPresent main=\(Thread.isMainThread) active=\(NSApp.isActive)"); h([.banner, .list, .sound]) }
  func userNotificationCenter(_ c: UNUserNotificationCenter, didReceive r: UNNotificationResponse, withCompletionHandler h: @escaping () -> Void) {
    log("click main=\(Thread.isMainThread) active=\(NSApp.isActive)"); h() }
}
let d = D(); NSApplication.shared.setActivationPolicy(.regular); NSApplication.shared.delegate = d; NSApplication.shared.run()
