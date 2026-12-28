//! Mac: ScreenCaptureKit 소리 녹음 (macOS 13 이상).
//!
//! 화면 전체를 대상으로 스트림을 열되 화면은 가장 작고 드물게 찍고, 소리만 쓴다.
//! `excludesCurrentProcessAudio`를 켜서 우리 앱이 내는 소리(상대 목소리, 상대가 공유한 소리)는
//! 녹음에서 뺀다. 화면 공유에 쓰는 화면 기록 권한 말고 새 권한은 필요 없다.

use std::ptr::{self, NonNull};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_core_audio_types::{kAudioFormatFlagIsFloat, AudioBuffer, AudioBufferList};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMSampleBuffer, CMTime,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use crate::{downmix_interleaved, downmix_planar, OnSamples, OnStopped, SAMPLE_RATE};

/// 운영체제가 대답하기를 기다리는 시간
const WAIT: Duration = Duration::from_secs(5);
/// `kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment`
const ASSURE_16_BYTE_ALIGNMENT: u32 = 1 << 0;

struct Ivars {
    on_samples: Mutex<OnSamples>,
    on_stopped: Mutex<Option<OnStopped>>,
}

define_class!(
    // 녹음한 소리를 받고, 스트림이 멈추면 알림을 받는 객체.
    #[unsafe(super(NSObject))]
    #[name = "JojalShareAudioOutput"]
    #[ivars = Ivars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            buffer: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Audio {
                // 화면은 쓰지 않는다 (받는 곳이 없으면 운영체제가 버린다는 기록을 계속 남긴다)
                return;
            }
            let mut mono = Vec::new();
            // SAFETY: 운영체제가 넘긴 살아 있는 버퍼이고, 이 함수 안에서만 읽는다.
            if unsafe { read_mono(buffer, &mut mono) } && !mono.is_empty() {
                let mut on_samples = self
                    .ivars()
                    .on_samples
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                on_samples(&mono);
            }
        }
    }

    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            let reason = format!(
                "컴퓨터 소리 녹음이 멈췄어요 ({})",
                error.localizedDescription()
            );
            log::warn!("{reason}");
            let stopped = self
                .ivars()
                .on_stopped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(f) = stopped {
                f(reason);
            }
        }
    }
);

impl Output {
    fn new(on_samples: OnSamples, on_stopped: OnStopped) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars {
            on_samples: Mutex::new(on_samples),
            on_stopped: Mutex::new(Some(on_stopped)),
        });
        // SAFETY: NSObject의 init은 언제나 부를 수 있다.
        unsafe { msg_send![super(this), init] }
    }
}

/// 채널 하나 분량의 f32 샘플.
///
/// # Safety
/// `b.mData`는 null이거나 `mDataByteSize` 바이트의 f32 샘플을 가리켜야 한다.
unsafe fn floats(b: &AudioBuffer) -> &[f32] {
    if b.mData.is_null() {
        return &[];
    }
    // SAFETY: 함수 설명대로
    unsafe {
        std::slice::from_raw_parts(
            b.mData.cast::<f32>(),
            b.mDataByteSize as usize / std::mem::size_of::<f32>(),
        )
    }
}

/// 소리 버퍼를 48kHz 모노로 섞어 `out`에 붙인다. 모르는 형식이면 `false`.
///
/// # Safety
/// `buffer`는 ScreenCaptureKit이 넘긴 소리 버퍼여야 한다.
unsafe fn read_mono(buffer: &CMSampleBuffer, out: &mut Vec<f32>) -> bool {
    unsafe {
        let Some(desc) = buffer.format_description() else {
            return false;
        };
        let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(&desc);
        let Some(asbd) = asbd.as_ref() else {
            return false;
        };
        if asbd.mFormatFlags & kAudioFormatFlagIsFloat == 0
            || asbd.mBitsPerChannel != 32
            || asbd.mSampleRate as u32 != SAMPLE_RATE
        {
            log::debug!(
                "모르는 소리 형식 (깃발 {:#x}, {}비트, {}Hz)",
                asbd.mFormatFlags,
                asbd.mBitsPerChannel,
                asbd.mSampleRate
            );
            return false;
        }

        // 버퍼 목록에 필요한 크기를 먼저 묻는다 (채널마다 버퍼가 따로 있으면 커진다).
        let mut needed: usize = 0;
        buffer.audio_buffer_list_with_retained_block_buffer(
            &mut needed,
            ptr::null_mut(),
            0,
            None,
            None,
            0,
            ptr::null_mut(),
        );
        if needed < std::mem::size_of::<AudioBufferList>() {
            return false;
        }
        let mut storage = vec![0u64; needed.div_ceil(8)];
        let list = storage.as_mut_ptr().cast::<AudioBufferList>();
        let mut block: *mut CMBlockBuffer = ptr::null_mut();
        let status = buffer.audio_buffer_list_with_retained_block_buffer(
            ptr::null_mut(),
            list,
            needed,
            None,
            None,
            ASSURE_16_BYTE_ALIGNMENT,
            &mut block,
        );
        // 받은 블록 버퍼는 이 함수가 끝날 때 놓는다 (버퍼 목록의 샘플이 여기에 있다).
        let _block = NonNull::new(block).map(|b| CFRetained::from_raw(b));
        if status != 0 {
            return false;
        }
        let count = (*list).mNumberBuffers as usize;
        let first = ptr::addr_of!((*list).mBuffers).cast::<AudioBuffer>();
        let buffers = std::slice::from_raw_parts(first, count);
        match buffers {
            [] => return false,
            [one] => downmix_interleaved(floats(one), one.mNumberChannels.max(1) as usize, out),
            many => {
                let channels: Vec<&[f32]> = many.iter().map(|b| floats(b)).collect();
                downmix_planar(&channels, out);
            }
        }
        true
    }
}

/// 스레드를 넘겨도 되는 ScreenCaptureKit 객체.
struct Sendable<T>(T);
// SAFETY: ScreenCaptureKit 객체는 어느 스레드에서 써도 된다 (완료 블록도 아무 스레드에서 불린다).
unsafe impl<T> Send for Sendable<T> {}

/// 첫 번째 화면. 화면 기록 권한이 없으면 여기서 실패한다.
fn first_display() -> Result<Retained<SCDisplay>, String> {
    let (tx, rx) = mpsc::channel::<Result<Sendable<Retained<SCShareableContent>>, String>>();
    let done = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: 운영체제가 넘긴 객체 (없으면 null)
            let result = match unsafe { Retained::retain(content) } {
                Some(c) => Ok(Sendable(c)),
                None => Err(unsafe { error.as_ref() }
                    .map(|e| e.localizedDescription().to_string())
                    .unwrap_or_else(|| "까닭 모름".into())),
            };
            let _ = tx.send(result);
        },
    );
    // SAFETY: 완료 블록은 한 번 불린다.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    let content = match rx.recv_timeout(WAIT) {
        Ok(Ok(c)) => c.0,
        Ok(Err(why)) => {
            return Err(format!(
                "화면 기록 권한이 필요해요 ({why}). 시스템 설정 > 개인정보 보호 및 보안 > 화면 기록에서 Jojal을 켜 주세요"
            ))
        }
        Err(_) => return Err("화면 목록을 받지 못했어요".into()),
    };
    // SAFETY: 읽기만 한다.
    unsafe { content.displays() }
        .firstObject()
        .ok_or_else(|| "녹음할 화면이 없어요".into())
}

pub(crate) struct Capture {
    stream: Retained<SCStream>,
    _output: Retained<Output>,
    _queue: DispatchRetained<DispatchQueue>,
}

// SAFETY: ScreenCaptureKit 스트림은 어느 스레드에서 멈춰도 된다. 받는 객체는 자기 Mutex로 지킨다.
unsafe impl Send for Capture {}

impl Capture {
    pub(crate) fn start(on_samples: OnSamples, on_stopped: OnStopped) -> Result<Self, String> {
        if !objc2::available!(macos = 13.0) {
            return Err("macOS 13 이상에서만 컴퓨터 소리를 보낼 수 있어요".into());
        }
        let display = first_display()?;
        let output = Output::new(on_samples, on_stopped);
        let queue = DispatchQueue::new("jojal.share-audio", None);
        // SAFETY: 모두 Apple이 정한 순서대로 만들고 부른다. 객체는 `Capture`가 끝까지 잡고 있다.
        let stream = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::<SCWindow>::new(),
            );
            let config = SCStreamConfiguration::new();
            config.setCapturesAudio(true);
            config.setExcludesCurrentProcessAudio(true);
            config.setSampleRate(SAMPLE_RATE as isize);
            config.setChannelCount(2);
            // 화면은 쓰지 않으므로 가장 작게, 1초에 한 장만 찍는다.
            config.setWidth(2);
            config.setHeight(2);
            config.setMinimumFrameInterval(CMTime::new(1, 1));
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*output)),
            );
            for kind in [SCStreamOutputType::Audio, SCStreamOutputType::Screen] {
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(
                        ProtocolObject::from_ref(&*output),
                        kind,
                        Some(&queue),
                    )
                    .map_err(|e| {
                        format!(
                            "컴퓨터 소리 녹음을 준비하지 못했어요 ({})",
                            e.localizedDescription()
                        )
                    })?;
            }
            stream
        };

        let (tx, rx) = mpsc::channel::<Option<String>>();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: 운영체제가 넘긴 오류 (없으면 null)
            let why = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            let _ = tx.send(why);
        });
        // SAFETY: 완료 블록은 한 번 불린다.
        unsafe { stream.startCaptureWithCompletionHandler(Some(&done)) };
        let capture = Self {
            stream,
            _output: output,
            _queue: queue,
        };
        match rx.recv_timeout(WAIT) {
            Ok(None) => Ok(capture),
            Ok(Some(why)) => Err(format!("컴퓨터 소리 녹음을 시작하지 못했어요 ({why})")),
            Err(_) => Err("컴퓨터 소리 녹음이 시작되지 않았어요".into()),
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: 멈추기는 여러 번 불러도 된다. 끝을 기다리지 않는다.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}
