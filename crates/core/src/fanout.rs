//! 찍은 그림 하나를 연결마다 따로 둔 영상 소스에 나눠 준다.
//!
//! libwebrtc는 소스 하나를 여러 연결이 함께 쓰면, 그 가운데 가장 느린 연결에 맞춰 소스를 통째로 늦추고
//! 줄인다. 그러면 친구 한 명의 인터넷이 느려질 때 모두가 보는 화면이 함께 느려진다 (#237). 연결마다
//! 소스를 따로 두면 느린 연결만 낮아진다. 그림은 복사하지 않고 함께 가리킨다.

use std::sync::{Arc, Mutex, Weak};

use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;

/// 그리기 전 영상의 크기. 아주 작은 검은 화면이라 보내는 양이 거의 없다.
const IDLE_SIZE: u32 = 16;

/// 그림이 들어가는 곳. 연결마다 [`Outlet`]을 하나씩 받아 간다.
pub(crate) struct Fanout {
    /// 화면 공유인지. 그러면 libwebrtc가 움직임보다 선명도를 우선한다.
    screen: bool,
    outlets: Mutex<Vec<Weak<Outlet>>>,
}

/// 연결 하나가 그림을 받는 곳. 버리면 더 받지 않는다.
pub(crate) struct Outlet(NativeVideoSource);

impl Outlet {
    /// 트랙을 만들 소스.
    pub(crate) fn source(&self) -> NativeVideoSource {
        self.0.clone()
    }
}

impl Fanout {
    pub(crate) fn new(screen: bool) -> Arc<Self> {
        Arc::new(Self {
            screen,
            outlets: Mutex::default(),
        })
    }

    /// 새 연결이 받을 곳. tokio 런타임 안에서 불러야 한다 (libwebrtc 영상 소스가 런타임에 작은 태스크를
    /// 띄운다).
    pub(crate) fn outlet(&self) -> Arc<Outlet> {
        let size = VideoResolution {
            width: IDLE_SIZE,
            height: IDLE_SIZE,
        };
        let source = NativeVideoSource::new(size, self.screen);
        // libwebrtc(LiveKit)는 첫 프레임이 들어오기 전까지 검은 화면을 1초에 10장씩 넣는다.
        // 그림이 없는 동안 아무것도 보내지 않도록, 트랙을 만들기 전에 작은 검은 프레임 한 장을 넣어 멈춘다.
        source.capture_frame(&VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            timestamp_us: 0,
            frame_metadata: None,
            buffer: I420Buffer::new_black(IDLE_SIZE, IDLE_SIZE),
        });
        let outlet = Arc::new(Outlet(source));
        self.lock().push(Arc::downgrade(&outlet));
        outlet
    }

    /// 그림 한 장을 모든 연결에 준다.
    pub(crate) fn send(&self, frame: &VideoFrame<I420Buffer>) {
        let mut live = Vec::new();
        self.lock().retain(|o| {
            let outlet = o.upgrade();
            live.extend(outlet.clone());
            outlet.is_some()
        });
        for outlet in live {
            outlet.0.capture_frame(frame);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Weak<Outlet>>> {
        self.outlets.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::{FutureExt, StreamExt};
    use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
    use libwebrtc::peer_connection_factory::PeerConnectionFactory;
    use libwebrtc::video_stream::native::NativeVideoStream;

    use super::*;

    fn picture(width: u32, at_ms: i64) -> VideoFrame<I420Buffer> {
        VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            timestamp_us: at_ms * 1000,
            frame_metadata: None,
            buffer: I420Buffer::new_black(width, 90),
        }
    }

    /// 이미 와 있는 다음 그림의 너비.
    fn next(s: &mut NativeVideoStream) -> Option<u32> {
        let frame = s.next().now_or_never().flatten()?;
        Some(frame.buffer.width())
    }

    #[tokio::test]
    async fn every_connection_gets_pictures_until_it_ends() {
        let factory = PeerConnectionFactory::default();
        let fanout = Fanout::new(true);
        let (early, late) = (fanout.outlet(), fanout.outlet());
        let watch = |name: &str, o: &Outlet| {
            NativeVideoStream::new(factory.create_video_track(name, o.source()))
        };
        let (mut a, mut b) = (watch("a", &early), watch("b", &late));
        fanout.send(&picture(160, 1000));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!((next(&mut a), next(&mut b)), (Some(160), Some(160)));

        // 끝난 연결에는 주지 않고 자리도 남기지 않는다
        drop(early);
        fanout.send(&picture(320, 2000));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!((next(&mut a), next(&mut b)), (None, Some(320)));
        assert_eq!(fanout.lock().len(), 1);
    }
}
