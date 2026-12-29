//! Windows: Media Foundation (Source Reader).

use windows::core::{Error, GUID, HRESULT, PWSTR};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};

use crate::{choose, CameraInfo, Frame, Problem, Session, Shape, Wanted};

/// 카메라의 영상 줄. 소리가 같이 있는 카메라도 있다.
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// `ERROR_BUSY`, `ERROR_SHARING_VIOLATION`을 HRESULT로 바꾼 것
const BUSY: [HRESULT; 2] = [
    HRESULT(0x8007_00AA_u32 as i32),
    HRESULT(0x8007_0020_u32 as i32),
];

impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        let code = e.code();
        if code == E_ACCESSDENIED {
            // 설정의 카메라 접근이 꺼져 있다.
            Problem::NoPermission
        } else if code == MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED {
            Problem::Unplugged
        } else if code == MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED
            || code == MF_E_HW_MFT_FAILED_START_STREAMING
            || BUSY.contains(&code)
        {
            Problem::Busy
        } else if code == MF_E_NO_CAPTURE_DEVICES_AVAILABLE {
            Problem::NoCamera
        } else {
            Problem::Other(e.to_string())
        }
    }
}

/// 이 스레드에서 COM과 Media Foundation을 쓰는 동안 들고 있는 것.
struct Media {
    com: bool,
}

impl Media {
    fn start() -> Result<Self, Problem> {
        // SAFETY: 켠 만큼 버릴 때 끈다. 이미 다른 방식으로 켜져 있으면(실패) 그대로 쓰고 끄지 않는다.
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                if com {
                    CoUninitialize();
                }
                // 영상 기능을 뺀 Windows(N 판)에는 Media Foundation이 없다.
                return Err(Problem::Other(e.to_string()));
            }
            Ok(Self { com })
        }
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        // SAFETY: `start`에서 켠 것과 짝이 맞는다.
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

/// 연결된 카메라들. [`Media`]가 켜져 있어야 한다.
fn devices() -> Result<Vec<IMFActivate>, Problem> {
    // SAFETY: 돌려받은 목록의 칸마다 있는 것을 꺼내 가지고, 목록 메모리는 우리가 버린다.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.ok_or_else(empty)?;
        attributes.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0;
        MFEnumDeviceSources(&attributes, &mut list, &mut count)?;
        if list.is_null() {
            return Ok(vec![]);
        }
        let found = (0..count as usize)
            .filter_map(|i| (*list.add(i)).take())
            .collect();
        CoTaskMemFree(Some(list as *const _));
        Ok(found)
    }
}

fn empty() -> Problem {
    Problem::Other("Media Foundation이 빈 값을 돌려줬어요".into())
}

fn text(device: &IMFActivate, key: &GUID) -> Option<String> {
    // SAFETY: 운영체제가 잡아 준 글을 복사한 뒤 버린다.
    unsafe {
        let mut raw = PWSTR::null();
        let mut len = 0;
        device.GetAllocatedString(key, &mut raw, &mut len).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        text
    }
}

fn id(device: &IMFActivate) -> Option<String> {
    text(
        device,
        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
    )
}

pub(crate) fn list() -> Result<Vec<CameraInfo>, Problem> {
    // 부른 스레드의 COM 상태를 건드리지 않게 잠깐 쓰는 스레드에서 읽는다.
    std::thread::spawn(|| {
        let _media = Media::start()?;
        let found = devices()?;
        Ok(found
            .iter()
            .filter_map(|d| {
                Some(CameraInfo {
                    id: id(d)?,
                    name: text(d, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?,
                })
            })
            .collect())
    })
    .join()
    .unwrap_or_else(|_| Err(empty()))
}

/// Windows는 앱마다 묻지 않는다. 설정이 꺼져 있으면 카메라를 켤 때 거절한다.
pub(crate) fn ask_permission() -> Result<(), Problem> {
    Ok(())
}

pub(crate) fn run(wanted: Wanted, session: &mut Session) {
    let result = Media::start().and_then(|_media| capture(&wanted, session));
    if let Err(problem) = result {
        session.failed(problem);
    }
}

/// 두 수를 한 값에 담은 속성 (크기, fps)
fn pair(kind: &IMFMediaType, key: &GUID) -> Option<(u32, u32)> {
    // SAFETY: 살아 있는 객체의 값을 읽기만 한다.
    let v = unsafe { kind.GetUINT64(key) }.ok()?;
    Some(((v >> 32) as u32, v as u32))
}

/// 카메라가 낼 수 있는 모양과 그 형식. 크기를 모르는 것은 뺀다.
fn shapes(reader: &IMFSourceReader) -> Vec<(Shape, IMFMediaType)> {
    // SAFETY: 번호가 끝나면 오류를 돌려주므로 거기서 멈춘다.
    (0..)
        .map_while(|i| unsafe { reader.GetNativeMediaType(VIDEO, i) }.ok())
        .filter_map(|kind| {
            let (width, height) = pair(&kind, &MF_MT_FRAME_SIZE)?;
            let (num, den) = pair(&kind, &MF_MT_FRAME_RATE)?;
            // SAFETY: 살아 있는 객체의 값을 읽기만 한다.
            let format = unsafe { kind.GetGUID(&MF_MT_SUBTYPE) }.ok()?;
            let plain = [
                MFVideoFormat_NV12,
                MFVideoFormat_YUY2,
                MFVideoFormat_UYVY,
                MFVideoFormat_I420,
            ];
            let shape = Shape {
                width,
                height,
                fps: num as f64 / den.max(1) as f64,
                packed: !plain.contains(&format),
            };
            Some((shape, kind))
        })
        .collect()
}

/// 카메라가 끝나면 놓는다 (`Shutdown`을 부르지 않으면 카메라 불이 켜진 채 남을 수 있다).
struct Source(IMFMediaSource);

impl Drop for Source {
    fn drop(&mut self) {
        // SAFETY: 한 번만 부르고 그 뒤로 쓰지 않는다.
        unsafe {
            let _ = self.0.Shutdown();
        }
    }
}

fn capture(wanted: &Wanted, session: &mut Session) -> Result<(), Problem> {
    let found = devices()?;
    let device = match &wanted.id {
        Some(want) => found.iter().find(|d| id(d).as_ref() == Some(want)),
        None => found.first(),
    }
    .ok_or(Problem::NoCamera)?;

    // SAFETY: 이 함수의 Media Foundation 객체는 모두 이 스레드에서만 쓴다. 버퍼는 잠근 동안만 읽는다.
    unsafe {
        let source = Source(device.ActivateObject::<IMFMediaSource>()?);
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.ok_or_else(empty)?;
        // MJPEG를 풀고 NV12로 바꾸는 일을 운영체제가 하게 한다.
        attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromMediaSource(&source.0, &attributes)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(VIDEO, true)?;

        // 카메라가 낼 모양을 먼저 고르고, 그 크기 그대로 NV12로 바꿔 받는다.
        let mut shapes = shapes(&reader);
        let list: Vec<Shape> = shapes.iter().map(|(s, _)| *s).collect();
        let output = MFCreateMediaType()?;
        output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        if let Some(best) = choose(&list, wanted) {
            let (_, native) = shapes.swap_remove(best);
            reader.SetCurrentMediaType(VIDEO, None, &native)?;
            for key in [&MF_MT_FRAME_SIZE, &MF_MT_FRAME_RATE] {
                if let Ok(v) = native.GetUINT64(key) {
                    output.SetUINT64(key, v)?;
                }
            }
        }
        reader.SetCurrentMediaType(VIDEO, None, &output)?;

        let mut size = frame_size(&reader)?;
        while !session.stopping() {
            let (mut flags, mut sample) = (0, None);
            reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            let has = |flag: MF_SOURCE_READER_FLAG| flags & flag.0 as u32 != 0;
            if has(MF_SOURCE_READERF_ERROR) || has(MF_SOURCE_READERF_ENDOFSTREAM) {
                return Err(Problem::Unplugged);
            }
            if has(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) {
                size = frame_size(&reader)?;
            }
            // 장면 없이 알림만 오기도 한다.
            let Some(sample) = sample else { continue };
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            if !data.is_null() {
                pass(
                    std::slice::from_raw_parts(data, len as usize),
                    size,
                    session,
                );
            }
            buffer.Unlock()?;
        }
    }
    Ok(())
}

fn frame_size(reader: &IMFSourceReader) -> Result<(u32, u32), Problem> {
    // SAFETY: 지금 형식을 읽기만 한다.
    let now = unsafe { reader.GetCurrentMediaType(VIDEO) }?;
    pair(&now, &MF_MT_FRAME_SIZE).ok_or_else(empty)
}

/// 이어 붙은 NV12: 줄 사이에 빈 곳이 없고, 밝기 면 바로 뒤에 색 면이 온다.
fn pass(data: &[u8], (width, height): (u32, u32), session: &mut Session) {
    let luma = width as usize * height as usize;
    if let Some((y, uv)) = data.split_at_checked(luma) {
        session.frame(Frame {
            width,
            height,
            y,
            stride_y: width,
            uv,
            stride_uv: width,
        });
    }
}
