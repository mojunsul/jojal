// Retina에서 SCK가 어떤 크기로 찍는지 (PR 아님)
#import <AppKit/AppKit.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <vector>
#include <sys/resource.h>
@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(NSUInteger)w height:(NSUInteger)h refreshRate:(double)r;
@end
@interface CGVirtualDisplaySettings : NSObject
@property(retain) NSArray* modes; @property unsigned int hiDPI;
@end
@interface CGVirtualDisplayDescriptor : NSObject
@property(retain) dispatch_queue_t queue; @property(retain) NSString* name; @property unsigned int maxPixelsWide, maxPixelsHigh, productID, vendorID, serialNum; @property CGSize sizeInMillimeters; @property(copy) void (^terminationHandler)(id, id);
@end
@interface CGVirtualDisplay : NSObject
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor*)d; - (BOOL)applySettings:(CGVirtualDisplaySettings*)s; @property(readonly) unsigned int displayID;
@end
@interface Page : NSView @property int shift; @end
@implementation Page
- (BOOL)isFlipped { return YES; }
- (void)drawRect:(NSRect)r {
  [[NSColor colorWithSRGBRed:30/255. green:30/255. blue:30/255. alpha:1] set]; NSRectFill(self.bounds);
  static NSArray* lines = [[NSString stringWithContentsOfFile:@"crates/core/src/capture.rs" encoding:NSUTF8StringEncoding error:nil] componentsSeparatedByString:@"\n"];
  NSFont* f = [NSFont fontWithName:@"Menlo" size:12]; NSColor* cs[] = {[NSColor colorWithSRGBRed:106/255. green:153/255. blue:85/255. alpha:1],[NSColor colorWithSRGBRed:156/255. green:220/255. blue:254/255. alpha:1],[NSColor colorWithSRGBRed:206/255. green:145/255. blue:120/255. alpha:1],[NSColor colorWithSRGBRed:212/255. green:212/255. blue:212/255. alpha:1]};
  for (int i = 0; i < 80; i++) { NSString* t = lines[i + self.shift]; int c = [t hasPrefix:@"//"] || [t containsString:@"///"] ? 0 : i % 4 == 0 ? 3 : i % 4; [t drawAtPoint:NSMakePoint(40, 8 + i * 17) withAttributes:@{NSFontAttributeName : f, NSForegroundColorAttributeName : cs[c]}]; }
  [[NSColor whiteColor] set]; NSRectFill(NSMakeRect(900, 0, 800, 1200));
  for (int i = 0; i < 60; i++) [(i % 3 ? @"화면을 공유하면 친구가 내 화면의 글자를 그대로 읽을 수 있어야 합니다. 1080" : @"Screen sharing should keep small text readable while the page scrolls") drawAtPoint:NSMakePoint(930, 10 + i * 22) withAttributes:@{NSFontAttributeName : [NSFont systemFontOfSize:13], NSForegroundColorAttributeName : i % 4 == 1 ? [NSColor systemRedColor] : [NSColor blackColor]}];
}
@end
static void spin(double s) { NSDate* e = [NSDate dateWithTimeIntervalSinceNow:s]; do { @autoreleasepool { NSEvent* v = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:e inMode:NSDefaultRunLoopMode dequeue:YES]; if (v) [NSApp sendEvent:v]; } } while (e.timeIntervalSinceNow > 0); }
static double cpu() { rusage u; getrusage(RUSAGE_SELF, &u); return u.ru_utime.tv_sec + u.ru_stime.tv_sec + (u.ru_utime.tv_usec + u.ru_stime.tv_usec) / 1e6; }
@interface Out : NSObject <SCStreamOutput> @property int n; @property(strong) NSString* save; @end
@implementation Out
- (void)stream:(SCStream*)s didOutputSampleBuffer:(CMSampleBufferRef)b ofType:(SCStreamOutputType)t { CVPixelBufferRef p = CMSampleBufferGetImageBuffer(b); if (!p) return; self.n++; if (!self.save) return;
  NSDictionary* a = ((__bridge NSArray*)CMSampleBufferGetSampleAttachmentsArray(b, NO))[0]; NSDictionary* r = a[SCStreamFrameInfoBoundingRect]; double k = [a[SCStreamFrameInfoScaleFactor] doubleValue];
  CVPixelBufferLockBaseAddress(p, 1); size_t W = CVPixelBufferGetWidth(p), H = CVPixelBufferGetHeight(p), S = CVPixelBufferGetBytesPerRow(p); size_t w = MIN(W, (size_t)([r[@"Width"] doubleValue] * k)), h = MIN(H, (size_t)([r[@"Height"] doubleValue] * k));
  printf("    흐름에서 %zux%zu, 배율 %.1f contentScale %.2f bounding %.0fx%.0f → libwebrtc가 쓰는 크기 %zux%zu\n", W, H, k, [a[SCStreamFrameInfoContentScale] doubleValue], [r[@"Width"] doubleValue], [r[@"Height"] doubleValue], w, h);
  FILE* o = fopen([NSString stringWithFormat:@"st-%@-%zux%zu.bgra", self.save, w, h].UTF8String, "wb"); for (size_t y = 0; y < h; y++) fwrite((char*)CVPixelBufferGetBaseAddress(p) + y * S, 4, w, o); fclose(o); CVPixelBufferUnlockBaseAddress(p, 1); self.save = nil; }
@end
int main() { setvbuf(stdout, nullptr, _IONBF, 0); @autoreleasepool {
  [NSApplication sharedApplication]; [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular]; [NSApp finishLaunching];
  printf("화면 %lu개, 권한 %d\n", NSScreen.screens.count, CGPreflightScreenCaptureAccess());
  CGVirtualDisplayDescriptor* d = [CGVirtualDisplayDescriptor new]; d.queue = dispatch_get_main_queue(); d.name = @"Retina"; d.maxPixelsWide = 3420; d.maxPixelsHigh = 2224; d.sizeInMillimeters = CGSizeMake(290, 188); d.productID = 0x1234; d.vendorID = 0x3456; d.serialNum = 1;
  CGVirtualDisplay* v = [[CGVirtualDisplay alloc] initWithDescriptor:d];
  CGVirtualDisplaySettings* s = [CGVirtualDisplaySettings new]; s.hiDPI = 1; s.modes = @[ [[CGVirtualDisplayMode alloc] initWithWidth:1710 height:1112 refreshRate:60] ];
  printf("가상 화면 %d id %u\n", [v applySettings:s], v.displayID); spin(3);
  CGDirectDisplayID ids[8]; uint32_t n = 0; CGGetOnlineDisplayList(8, ids, &n); for (uint32_t i = 0; i < n; i++) { CGRect b = CGDisplayBounds(ids[i]); CGDisplayModeRef m = CGDisplayCopyDisplayMode(ids[i]); printf("  CG %u 켜짐 %d %.0f,%.0f %.0fx%.0f 픽셀 %zu\n", ids[i], CGDisplayIsActive(ids[i]), b.origin.x, b.origin.y, b.size.width, b.size.height, m ? CGDisplayModeGetPixelWidth(m) : 0); }
  NSScreen* scr = nil; for (NSScreen* x in NSScreen.screens) { printf("  %s 배율 %.1f\n", NSStringFromRect(x.frame).UTF8String, x.backingScaleFactor); if ([x.deviceDescription[@"NSScreenNumber"] unsignedIntValue] == v.displayID) scr = x; }
  if (!scr) { puts("가상 화면 없음"); return 1; }
  NSRect fr = scr.frame;
  NSWindow* w = [[NSWindow alloc] initWithContentRect:fr styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO]; Page* page = [Page new]; w.contentView = page; [w setFrame:fr display:YES]; w.level = NSScreenSaverWindowLevel; [w orderFrontRegardless]; spin(2);
  if (getenv("HOLD")) { w.title = @"jojaltest"; w.level = NSNormalWindowLevel; [NSApp activateIgnoringOtherApps:YES]; [w makeKeyAndOrderFront:nil]; NSDate* t0 = [NSDate date]; double t = 0; BOOL big = NO; [w setFrame:NSMakeRect(fr.origin.x + 100, fr.origin.y + 100, 972, 656) display:YES];
    while (t < 32) { spin(.016); t = -t0.timeIntervalSinceNow; if (!getenv("STILL")) { page.shift = (page.shift + 1) % 4; page.needsDisplay = YES; } if (!big && t > 17) { big = YES; [w setFrame:fr display:YES]; } } return 0; }
  __block SCShareableContent* c = nil; __block BOOL done = NO;
  [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent* x, NSError* e) { c = x; if (e) NSLog(@"%@", e); done = YES; }]; while (!done) spin(.1);
  SCDisplay* disp = nil; for (SCDisplay* x in c.displays) if (x.displayID == v.displayID) disp = x; SCWindow* win = nil; for (SCWindow* x in c.windows) if (x.windowID == (CGWindowID)w.windowNumber) win = x;
  for (int kind = 0; kind < 2; kind++) {
    SCContentFilter* f = kind ? [[SCContentFilter alloc] initWithDesktopIndependentWindow:win] : [[SCContentFilter alloc] initWithDisplay:disp excludingWindows:@[]];
    CGFloat pw = f.contentRect.size.width * f.pointPixelScale, ph = f.contentRect.size.height * f.pointPixelScale;
    printf("%s contentRect %s pointPixelScale %.1f\n", kind ? "창" : "화면", NSStringFromRect(f.contentRect).UTF8String, f.pointPixelScale);
    struct { const char* n; SCCaptureResolutionType r; double w, h; BOOL fit; } cs[] = {{"nominal", SCCaptureResolutionNominal, pw, ph, NO}, {"best", SCCaptureResolutionBest, pw, ph, NO}, {"best-sck", SCCaptureResolutionBest, 1660, 1080, YES}, {"nominal-fit", SCCaptureResolutionNominal, 1660, 1080, YES}};
    for (auto& q : cs) {
      SCStreamConfiguration* g = [SCStreamConfiguration new]; g.pixelFormat = kCVPixelFormatType_32BGRA; g.colorSpaceName = kCGColorSpaceSRGB; g.captureResolution = q.r; g.width = q.w; g.height = q.h; if (q.fit) g.scalesToFit = YES;
      __block BOOL ok = NO;
      [SCScreenshotManager captureSampleBufferWithFilter:f configuration:g completionHandler:^(CMSampleBufferRef b, NSError* e) {
        if (e || !b) { NSLog(@"%@", e); ok = YES; return; }
        NSArray* at = (__bridge NSArray*)CMSampleBufferGetSampleAttachmentsArray(b, NO); CVPixelBufferRef p = CMSampleBufferGetImageBuffer(b); CVPixelBufferLockBaseAddress(p, 1);
        size_t W = CVPixelBufferGetWidth(p), H = CVPixelBufferGetHeight(p), S = CVPixelBufferGetBytesPerRow(p); NSDictionary* a = at.count ? at[0] : @{};
        printf("  %s 정한 %.0fx%.0f 나온 %zux%zu scaleFactor %s contentScale %s rect %s\n", q.n, q.w, q.h, W, H, [[a[SCStreamFrameInfoScaleFactor] description] UTF8String], [[a[SCStreamFrameInfoContentScale] description] UTF8String], [[[a[SCStreamFrameInfoContentRect] description] stringByReplacingOccurrencesOfString:@"\n" withString:@""] UTF8String]);
        FILE* o = fopen([[NSString stringWithFormat:@"px-%d-%s-%zux%zu.bgra", kind, q.n, W, H] UTF8String], "wb"); for (size_t y = 0; y < H; y++) fwrite((char*)CVPixelBufferGetBaseAddress(p) + y * S, 4, W, o); fclose(o);
        CVPixelBufferUnlockBaseAddress(p, 1); ok = YES; }];
      while (!ok) spin(.05);
      // 60fps로 움직일 때 CPU
      SCStream* st = [[SCStream alloc] initWithFilter:f configuration:g delegate:nil]; Out* out = [Out new]; g.minimumFrameInterval = CMTimeMake(1, 60); [st updateConfiguration:g completionHandler:nil]; [st addStreamOutput:out type:SCStreamOutputTypeScreen sampleHandlerQueue:nil error:nil];
      __block BOOL on = NO; [st startCaptureWithCompletionHandler:^(NSError* e) { if (e) NSLog(@"%@", e); on = YES; }]; while (!on) spin(.05);
      spin(.5); out.save = [NSString stringWithFormat:@"%d-%s", kind, q.n]; page.needsDisplay = YES; spin(.7); double c0 = cpu(); NSDate* t0 = [NSDate date]; out.n = 0; while (-t0.timeIntervalSinceNow < 3) { page.shift = (page.shift + 1) % 200; page.needsDisplay = YES; spin(1 / 60.); }
      printf("    흐름 %.0ffps CPU %.0f%% (그리기 포함)\n", out.n / 3., (cpu() - c0) / 3 * 100); on = NO; [st stopCaptureWithCompletionHandler:^(NSError* e) { on = YES; }]; while (!on) spin(.05); page.shift = 0; page.needsDisplay = YES; spin(.5);
    } }
  // 찍는 중에 창이 커지면 (libwebrtc처럼 contentScale을 보고 크기를 다시 정한다)
  [w setFrame:NSMakeRect(fr.origin.x + 100, fr.origin.y + 100, 972, 656) display:YES]; spin(1); done = NO;
  [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent* x, NSError* e) { c = x; done = YES; }]; while (!done) spin(.1);
  for (SCWindow* x in c.windows) if (x.windowID == (CGWindowID)w.windowNumber) win = x;
  for (int best = 0; best < 2; best++) { [w setFrame:NSMakeRect(fr.origin.x + 100, fr.origin.y + 100, 972, 656) display:YES]; spin(1);
    SCContentFilter* f = [[SCContentFilter alloc] initWithDesktopIndependentWindow:win]; SCStreamConfiguration* g = [SCStreamConfiguration new]; g.pixelFormat = kCVPixelFormatType_32BGRA; g.captureResolution = best ? SCCaptureResolutionBest : SCCaptureResolutionNominal; g.width = 972 * 2; g.height = 656 * 2;
    SCStream* st = [[SCStream alloc] initWithFilter:f configuration:g delegate:nil]; Out* out = [Out new]; [st addStreamOutput:out type:SCStreamOutputTypeScreen sampleHandlerQueue:nil error:nil]; __block BOOL on = NO; [st startCaptureWithCompletionHandler:^(NSError* e) { on = YES; }]; while (!on) spin(.05);
    printf("창 키우기, %s\n", best ? "best" : "nominal"); for (NSString* step in @[ @"작을때", @"커진뒤", @"다시정한뒤" ]) { if ([step isEqual:@"커진뒤"]) [w setFrame:fr display:YES]; if ([step isEqual:@"다시정한뒤"]) { g.width = 3420; g.height = 2224; [st updateConfiguration:g completionHandler:nil]; } spin(1); page.needsDisplay = YES; spin(.3); out.save = [NSString stringWithFormat:@"grow%d-%@", best, step]; page.shift++; page.needsDisplay = YES; spin(.7); }
    on = NO; [st stopCaptureWithCompletionHandler:^(NSError* e) { on = YES; }]; while (!on) spin(.05); }
} return 0; }
