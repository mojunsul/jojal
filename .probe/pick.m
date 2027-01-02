// 고르기 화면 대신 시험 창을 골라 주는 것 (GitHub의 Mac에서는 누를 사람이 없다)
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <objc/runtime.h>
static id<SCContentSharingPickerObserver> seen; static IMP add0;
static void add(id s, SEL c, id o) { seen = o; printf("    받는 곳 %s\n", object_getClassName(o)); ((void (*)(id, SEL, id))add0)(s, c, o); }
static void show(SCContentSharingPicker* s) {
  [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent* x, NSError* e) {
    for (SCWindow* w in x.windows) if ([w.title isEqual:@"jojaltest"]) {
      printf("    창을 골라 줌 %s\n", NSStringFromRect(w.frame).UTF8String);
      [seen contentSharingPicker:s didUpdateWithFilter:[[SCContentFilter alloc] initWithDesktopIndependentWindow:w] forStream:nil]; return; }
    puts("    시험 창 없음"); }];
}
static void p0(id s, SEL c) { show(s); } static void p1(id s, SEL c, long a) { show(s); } static void p2(id s, SEL c, id a) { show(s); } static void p3(id s, SEL c, id a, long b) { show(s); }
__attribute__((constructor)) static void go(void) { setvbuf(stdout, NULL, _IONBF, 0); Class k = SCContentSharingPicker.class;
  Method a = class_getInstanceMethod(k, @selector(addObserver:)); add0 = method_getImplementation(a); method_setImplementation(a, (IMP)add);
  method_setImplementation(class_getInstanceMethod(k, @selector(present)), (IMP)p0); method_setImplementation(class_getInstanceMethod(k, @selector(presentPickerUsingContentStyle:)), (IMP)p1);
  method_setImplementation(class_getInstanceMethod(k, @selector(presentPickerForStream:)), (IMP)p2); method_setImplementation(class_getInstanceMethod(k, @selector(presentPickerForStream:usingContentStyle:)), (IMP)p3); }
