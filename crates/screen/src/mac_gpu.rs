//! 찍은 화면을 Metal로 줄인다 (이슈 #234).
//!
//! Mac은 CPU와 GPU가 같은 메모리를 쓰므로, 화면을 GPU가 볼 수 있는 곳에 한 번 옮겨 적고 결과를 바로 읽는다.
//! 계산은 `shrink.metal`에 있고, 섞는 비율은 CPU로 줄일 때와 같은 것을 받는다.

use std::ptr::NonNull;

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_foundation::ns_string;
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLLibrary, MTLResourceOptions, MTLSize,
};

use crate::Mix;

// `MTLCreateSystemDefaultDevice`는 이 프레임워크가 연결되어 있어야 장치를 돌려준다.
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {}

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

/// `shrink.metal`의 `Sizes`와 같은 순서.
#[repr(C)]
struct Sizes {
    from_width: u32,
    stride: u32,
    to_width: u32,
    down_count: u32,
    across_count: u32,
}

/// 줄이는 크기가 같은 동안 다시 쓰는 것들.
struct Ready {
    /// 원본 너비, 높이, 한 줄의 바이트 수
    from: (u32, u32, u32),
    to: (u32, u32),
    source: Buffer,
    middle: Buffer,
    result: Buffer,
    sizes: Buffer,
    /// 세로와 가로의 시작 자리와 비율
    down: [Buffer; 2],
    across: [Buffer; 2],
}

/// 화면을 GPU로 줄이는 것.
pub struct GpuShrink {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    down: Pipeline,
    across: Pipeline,
    ready: Option<Ready>,
}

// SAFETY: 장치, 줄, 파이프라인, 버퍼는 어느 스레드에서 써도 되고, `&mut self`로만 써서 겹치지 않는다.
unsafe impl Send for GpuShrink {}

impl GpuShrink {
    /// GPU가 없거나 계산 코드를 만들지 못하면 까닭을 돌려준다.
    pub fn new() -> Result<Self, String> {
        autoreleasepool(|_| {
            let device = MTLCreateSystemDefaultDevice().ok_or("쓸 수 있는 GPU가 없음")?;
            let queue = device.newCommandQueue().ok_or("GPU 줄을 만들지 못함")?;
            let code = objc2_foundation::NSString::from_str(include_str!("shrink.metal"));
            let library = device
                .newLibraryWithSource_options_error(&code, None)
                .map_err(|e| e.to_string())?;
            let pipeline = |name| {
                let function = library.newFunctionWithName(name).ok_or("GPU 함수가 없음")?;
                device
                    .newComputePipelineStateWithFunction_error(&function)
                    .map_err(|e| e.to_string())
            };
            Ok(Self {
                down: pipeline(ns_string!("down"))?,
                across: pipeline(ns_string!("across"))?,
                device,
                queue,
                ready: None,
            })
        })
    }

    /// BGRA 화면을 `to` 크기로 줄인 BGRA를 돌려준다. 줄 사이에 빈 곳은 없다.
    ///
    /// `mixes`는 세로와 가로를 섞는 비율을 만든다. 크기가 바뀔 때만 부른다.
    /// 데이터가 모자라거나 GPU가 실패하면 `None`.
    pub fn shrink(
        &mut self,
        bgra: &[u8],
        stride: u32,
        (width, height): (u32, u32),
        to: (u32, u32),
        mixes: impl FnOnce() -> [Mix; 2],
    ) -> Option<&[u8]> {
        let needed = stride as usize * height as usize;
        if bgra.len() < needed || stride < width * 4 || stride % 4 != 0 || needed == 0 {
            return None;
        }
        let from = (width, height, stride);
        if !matches!(&self.ready, Some(r) if r.from == from && r.to == to) {
            self.ready = Some(self.prepare(from, to, mixes())?);
        }
        let ready = self.ready.as_ref()?;
        // SAFETY: `source`는 `needed`바이트로 만들었고, 앞서 맡긴 계산은 끝날 때까지 기다렸다.
        unsafe {
            let source = ready.source.contents().cast::<u8>().as_ptr();
            source.copy_from_nonoverlapping(bgra.as_ptr(), needed);
        }
        autoreleasepool(|_| {
            let commands = self.queue.commandBuffer()?;
            let encoder = commands.computeCommandEncoder()?;
            for (pipeline, buffers, size) in [
                (
                    &self.down,
                    [
                        &ready.source,
                        &ready.middle,
                        &ready.sizes,
                        &ready.down[0],
                        &ready.down[1],
                    ],
                    (width, to.1),
                ),
                (
                    &self.across,
                    [
                        &ready.middle,
                        &ready.result,
                        &ready.sizes,
                        &ready.across[0],
                        &ready.across[1],
                    ],
                    to,
                ),
            ] {
                encoder.setComputePipelineState(pipeline);
                for (i, buffer) in buffers.into_iter().enumerate() {
                    // SAFETY: `shrink.metal`이 읽고 쓰는 만큼의 크기로 만든 버퍼들이다.
                    unsafe { encoder.setBuffer_offset_atIndex(Some(buffer), 0, i) };
                }
                let grid = |width, height| MTLSize {
                    width: width as usize,
                    height: height as usize,
                    depth: 1,
                };
                encoder.dispatchThreads_threadsPerThreadgroup(grid(size.0, size.1), grid(32, 8));
            }
            encoder.endEncoding();
            commands.commit();
            commands.waitUntilCompleted();
            (commands.status() == MTLCommandBufferStatus::Completed).then_some(())
        })?;
        let size = to.0 as usize * to.1 as usize * 4;
        // SAFETY: `result`는 `size`바이트로 만들었고 계산이 끝났다. 다음 계산은 `&mut self`라 이 조각이 사라진 뒤다.
        Some(unsafe {
            std::slice::from_raw_parts(ready.result.contents().cast::<u8>().as_ptr(), size)
        })
    }

    fn prepare(&self, from: (u32, u32, u32), to: (u32, u32), mixes: [Mix; 2]) -> Option<Ready> {
        let [down, across] = mixes;
        let fits = |mix: &Mix, from: u32, to: u32| {
            mix.firsts.len() == to as usize
                && mix.shares.len() == to as usize * mix.count as usize
                && mix.firsts.iter().all(|first| first + mix.count <= from)
        };
        if !fits(&down, from.1, to.1) || !fits(&across, from.0, to.0) {
            return None;
        }
        let empty = |bytes: usize| {
            let options = MTLResourceOptions::StorageModeShared;
            self.device.newBufferWithLength_options(bytes, options)
        };
        let sizes = Sizes {
            from_width: from.0,
            stride: from.2 / 4,
            to_width: to.0,
            down_count: down.count,
            across_count: across.count,
        };
        let pixels = |w: u32, h: u32| w as usize * h as usize;
        Some(Ready {
            from,
            to,
            source: empty(pixels(from.2, from.1))?,
            middle: empty(pixels(from.0, to.1) * 8)?,
            result: empty(pixels(to.0, to.1) * 4)?,
            sizes: self.filled(&[sizes])?,
            down: [self.filled(&down.firsts)?, self.filled(&down.shares)?],
            across: [self.filled(&across.firsts)?, self.filled(&across.shares)?],
        })
    }

    /// `values`를 담은 버퍼.
    fn filled<T>(&self, values: &[T]) -> Option<Buffer> {
        let start = NonNull::from(values).cast();
        let options = MTLResourceOptions::StorageModeShared;
        // SAFETY: `values`의 바이트 수만큼만 복사해 간다.
        unsafe {
            self.device
                .newBufferWithBytes_length_options(start, size_of_val(values), options)
        }
    }
}
