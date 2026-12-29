//! Mac: AVFoundation.

use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
    AVCaptureOutput, AVCaptureSession, AVCaptureSessionPreset1280x720, AVCaptureSessionPresetHigh,
    AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaType,
    AVMediaTypeVideo,
};
use objc2_core_foundation::CFString;
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVReturnSuccess, CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

use crate::{CameraInfo, Frame, Problem, Session, Wanted, FIRST_FRAME};

/// 이만큼마다 깨어나 멈추라는 말이 있는지, 카메라가 아직 꽂혀 있는지 본다.
const CHECK: Duration = Duration::from_millis(100);
/// `AVErrorDeviceInUseByAnotherApplication`, `AVErrorDeviceAlreadyUsedByAnotherSession`
const IN_USE: [isize; 2] = [-11815, -11804];

fn video() -> Result<&'static AVMediaType, Problem> {
    // SAFETY: 운영체제가 만들어 둔 바뀌지 않는 글이다.
    unsafe { AVMediaTypeVideo }.ok_or_else(|| Problem::Other("AVFoundation이 없어요".into()))
}

pub(crate) fn list() -> Result<Vec<CameraInfo>, Problem> {
    let video = video()?;
    Ok(autoreleasepool(|_| {
        // 대신 쓰라는 AVCaptureDeviceDiscoverySession은 카메라 종류를 하나씩 적어야 하고, 종류 이름이
        // macOS 판마다 다르다. 이것은 판과 상관없이 모두 돌려준다.
        // SAFETY: 받은 목록은 우리가 가진다.
        #[allow(deprecated)]
        let devices = unsafe { AVCaptureDevice::devicesWithMediaType(video) };
        devices
            .iter()
            .map(|d| CameraInfo {
                // SAFETY: 살아 있는 카메라의 글을 읽기만 한다.
                id: unsafe { d.uniqueID() }.to_string(),
                name: unsafe { d.localizedName() }.to_string(),
            })
            .collect()
    }))
}

/// 카메라를 써도 되는지 본다. 아직 물은 적이 없으면 운영체제가 묻고, 답할 때까지 기다린다.
pub(crate) fn ask_permission() -> Result<(), Problem> {
    let video = video()?;
    // SAFETY: 인자는 운영체제가 준 종류 이름이다.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
    if status == AVAuthorizationStatus::Authorized {
        return Ok(());
    }
    if status != AVAuthorizationStatus::NotDetermined {
        return Err(Problem::NoPermission);
    }
    let (tx, rx) = mpsc::channel();
    let answer = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    // SAFETY: 블록은 한 번 불리고, 운영체제가 그때까지 가지고 있는다.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answer) };
    drop(answer);
    match rx.recv() {
        Ok(true) => Ok(()),
        _ => Err(Problem::NoPermission),
    }
}

/// 운영체제의 줄에서 카메라 스레드로 넘어오는 일.
struct Ivars {
    /// 카메라 스레드의 [`Session`]. 카메라 스레드가 끝나기 전에 줄을 비우고 지운다.
    session: Mutex<Option<SessionPtr>>,
}

struct SessionPtr(*mut Session);
// SAFETY: 가리키는 Session은 Send인 것만 담고 있고, Mutex로 한 번에 한 스레드만 만진다.
// 카메라 스레드는 이것을 지운 다음에야 Session을 다시 쓰거나 버린다.
unsafe impl Send for SessionPtr {}

define_class!(
    // 찍힌 장면을 받는 객체.
    #[unsafe(super(NSObject))]
    #[name = "JojalCameraOutput"]
    #[ivars = Ivars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Output {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn did_output(
            &self,
            _output: &AVCaptureOutput,
            buffer: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            // SAFETY: 운영체제가 넘긴 살아 있는 버퍼다.
            let Some(image) = (unsafe { buffer.image_buffer() }) else {
                return;
            };
            let mut slot = self
                .ivars()
                .session
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ptr) = slot.as_mut() {
                // SAFETY: 칸에 있는 동안 Session은 살아 있고, 잠금을 쥔 우리만 쓴다.
                pass(&image, unsafe { &mut *ptr.0 });
            }
        }
    }
);

impl Output {
    fn new(session: *mut Session) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars {
            session: Mutex::new(Some(SessionPtr(session))),
        });
        // SAFETY: NSObject의 init은 언제나 부를 수 있다.
        unsafe { msg_send![super(this), init] }
    }

    fn with_session<T>(&self, f: impl FnOnce(&mut Session) -> T) -> Option<T> {
        let mut slot = self
            .ivars()
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // SAFETY: `did_output`과 같다.
        slot.as_mut().map(|ptr| f(unsafe { &mut *ptr.0 }))
    }

    fn forget_session(&self) {
        self.ivars()
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

/// 버퍼를 잠그고 두 면을 넘긴다.
fn pass(image: &CVPixelBuffer, session: &mut Session) {
    if CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange {
        return;
    }
    // SAFETY: 살아 있는 버퍼를 읽기용으로 잠그고, 다 읽은 뒤 같은 방법으로 푼다.
    if unsafe { CVPixelBufferLockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) }
        != kCVReturnSuccess
    {
        return;
    }
    let plane = |i: usize| -> Option<(&[u8], u32)> {
        let start = CVPixelBufferGetBaseAddressOfPlane(image, i) as *const u8;
        let stride = CVPixelBufferGetBytesPerRowOfPlane(image, i);
        let rows = CVPixelBufferGetHeightOfPlane(image, i);
        // SAFETY: 잠긴 동안 운영체제가 면마다 `줄 간격 × 줄 수` 바이트를 잡아 둔다.
        (!start.is_null()).then(|| {
            (
                unsafe { std::slice::from_raw_parts(start, stride * rows) },
                stride as u32,
            )
        })
    };
    if let (Some((y, stride_y)), Some((uv, stride_uv))) = (plane(0), plane(1)) {
        session.frame(Frame {
            width: CVPixelBufferGetWidth(image) as u32,
            height: CVPixelBufferGetHeight(image) as u32,
            y,
            stride_y,
            uv,
            stride_uv,
        });
    }
    // SAFETY: 위에서 잠근 버퍼다.
    unsafe { CVPixelBufferUnlockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) };
}

pub(crate) fn run(wanted: Wanted, session: &mut Session) {
    autoreleasepool(|_| {
        if let Err(problem) = capture(&wanted, session) {
            session.failed(problem);
        }
    });
}

fn capture(wanted: &Wanted, session: &mut Session) -> Result<(), Problem> {
    let video = video()?;
    // SAFETY: 이 함수의 AVFoundation 객체는 모두 이 스레드에서만 만지고, 장면을 받는 객체만 운영체제의
    // 줄에서 불린다. 그 객체는 끝내기 전에 떼고 줄을 비운다.
    unsafe {
        let device = match &wanted.id {
            Some(id) => AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id)),
            None => AVCaptureDevice::defaultDeviceWithMediaType(video),
        }
        .ok_or(Problem::NoCamera)?;
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(|e| {
            if IN_USE.contains(&e.code()) {
                Problem::Busy
            } else {
                Problem::Other(e.localizedDescription().to_string())
            }
        })?;

        let capture = AVCaptureSession::new();
        capture.beginConfiguration();
        if !capture.canAddInput(&input) {
            return Err(Problem::Busy);
        }
        capture.addInput(&input);
        // 720p로 찍을 수 있으면 그렇게 하고, 아니면 카메라가 고른 크기로 찍어 받는 쪽이 줄인다.
        for preset in [AVCaptureSessionPreset1280x720, AVCaptureSessionPresetHigh] {
            if capture.canSetSessionPreset(preset) {
                capture.setSessionPreset(preset);
                break;
            }
        }

        let output = AVCaptureVideoDataOutput::new();
        output.setAlwaysDiscardsLateVideoFrames(true);
        let key: &CFString = kCVPixelBufferPixelFormatTypeKey;
        // CFString과 NSString은 같은 객체다 (toll-free bridging).
        let key = &*(key as *const CFString as *const NSString);
        let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        let format: &AnyObject = &format;
        output.setVideoSettings(Some(&NSDictionary::from_slices(&[key], &[format])));
        let queue = DispatchQueue::new("io.github.mojunsul.jojal.camera", None);
        let delegate = Output::new(session);
        output.setSampleBufferDelegate_queue(
            Some(ProtocolObject::from_ref(&*delegate)),
            Some(&queue),
        );
        if !capture.canAddOutput(&output) {
            delegate.forget_session();
            return Err(Problem::Other("찍은 화면을 받을 수 없어요".into()));
        }
        capture.addOutput(&output);
        capture.commitConfiguration();
        capture.startRunning();

        let started = Instant::now();
        let mut result = Ok(());
        loop {
            std::thread::sleep(CHECK);
            let (stopping, waiting) = delegate
                .with_session(|s| (s.stopping(), s.ready.is_some()))
                .unwrap_or((true, false));
            if stopping {
                break;
            }
            if !device.isConnected() {
                result = Err(Problem::Unplugged);
                break;
            }
            if waiting && started.elapsed() >= FIRST_FRAME {
                break;
            }
            if !capture.isRunning() {
                result = Err(if device.isInUseByAnotherApplication() {
                    Problem::Busy
                } else {
                    Problem::Other("카메라가 멈췄어요".into())
                });
                break;
            }
        }
        // 이 뒤로는 장면이 와도 Session을 만지지 않는다.
        delegate.forget_session();
        capture.stopRunning();
        output.setSampleBufferDelegate_queue(None, None);
        capture.removeInput(&input);
        result
    }
}
