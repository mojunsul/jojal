//! I420 프레임을 OpenGL 셰이더로 RGBA 텍스처에 옮긴다.
//!
//! 색 공식은 CPU 변환(libyuv의 `I420ToABGR`)과 같은 BT.601 영상 범위이다. 규격의 파랑 계수는
//! 2.017이지만 libyuv는 2.0을 쓰므로 여기서도 2.0을 쓴다. 절반 크기인 색 판은 둘레를 이어 가며
//! 늘리고, 밝기가 바뀌는 만큼 색도 바꿔서 색 있는 글자가 번지지 않게 한다 ([`super::color`]).
//!
//! 보이는 자리와 크기가 다르면 가로, 세로 차례로 한 번씩 더 그려 크기를 맞춘다([`super::scale`]).

// OpenGL 함수는 모두 unsafe다. 여기 있는 함수는 Slint의 그리기 알림 안에서만, 즉 이 창의 OpenGL이
// 지금 스레드에 잡혀 있을 때만 부른다.
#![allow(unsafe_code)]

use std::ffi::{c_void, CStr};

use glow::{HasContext, PixelUnpackData};
use jojal_core::video::{I420Buffer, VideoBuffer};
use slint::{BorrowedOpenGLTextureBuilder, Image};

use super::color::{NOISE, SLACK};
use super::scale::{fitted, SHARPNESS};
use super::{Converter, Place};

const VERTEX: &str = "
in vec2 corner;
void main() {
    gl_Position = vec4(corner, 0.0, 1.0);
}
";

/// 색을 바꾼다. 색을 되살리는 식은 [`super::color::restored`]와 같다.
const FRAGMENT: &str = "
uniform sampler2D luma;
uniform sampler2D chroma_u;
uniform sampler2D chroma_v;
uniform float noise;
uniform float slack;
out vec4 color;
void main() {
    ivec2 at = ivec2(gl_FragCoord.xy);
    ivec2 cell = at / 2;
    ivec2 side = (at - cell * 2) * 2 - 1;
    ivec2 end = textureSize(chroma_u, 0) - 1;
    vec2 size = vec2(textureSize(luma, 0));
    vec3 mean = vec3(0.0);
    vec3 both = vec3(0.0);
    vec2 low = vec2(1.0);
    vec2 high = vec2(0.0);
    for (int j = 0; j < 2; j++) {
        for (int i = 0; i < 2; i++) {
            ivec2 c = clamp(cell + side * ivec2(i, j), ivec2(0), end);
            float share = (i == 0 ? 0.75 : 0.25) * (j == 0 ? 0.75 : 0.25);
            vec3 s;
            s.x = texelFetch(chroma_u, c, 0).r;
            s.y = texelFetch(chroma_v, c, 0).r;
            // 네 픽셀이 만나는 자리를 읽으면 그래픽 카드가 평균을 준다
            s.z = texture(luma, vec2(c * 2 + 1) / size).r;
            mean += share * s;
            both += share * s.z * s;
            low = min(low, s.xy);
            high = max(high, s.xy);
        }
    }
    float y = texelFetch(luma, at, 0).r;
    vec3 spread = both - mean * mean.z;
    vec2 uv = mean.xy + spread.xy / (spread.z + noise) * (y - mean.z);
    vec2 over = slack * (high - low);
    uv = clamp(uv, max(low - over, 0.0), min(high + over, 1.0)) - 128.0 / 255.0;
    y = 1.164383 * (y - 16.0 / 255.0);
    color = vec4(y + 1.596027 * uv.y, y - 0.391762 * uv.x - 0.812968 * uv.y, y + 2.0 * uv.x, 1.0);
}
";

/// 한 방향(`along`)으로만 크기를 바꾼다. [`super::scale::weight`]와 같은 식이다.
const RESIZE: &str = "
uniform sampler2D source;
uniform ivec2 along;
uniform float ratio;
uniform float sharpness;
out vec4 color;
float weight(float x) {
    float c = sharpness;
    if (x < 1.0) return ((2.0 - c) * x + (c - 3.0)) * x * x + 1.0;
    if (x < 2.0) return ((-c * x + 5.0 * c) * x - 8.0 * c) * x + 4.0 * c;
    return 0.0;
}
void main() {
    ivec2 at = ivec2(gl_FragCoord.xy);
    ivec2 across = at * (ivec2(1) - along);
    ivec2 spread = at * along;
    ivec2 room = textureSize(source, 0) * along;
    int end = room.x + room.y - 1;
    float center = (float(spread.x + spread.y) + 0.5) * ratio - 0.5;
    float wide = max(1.0, ratio);
    int last = int(floor(center + 2.0 * wide));
    vec3 sum = vec3(0.0);
    float total = 0.0;
    for (int i = int(ceil(center - 2.0 * wide)); i <= last; i++) {
        float share = weight(abs(float(i) - center) / wide);
        sum += share * texelFetch(source, across + along * clamp(i, 0, end), 0).rgb;
        total += share;
    }
    color = vec4(sum / total, 1.0);
}
";

/// 화면을 다 덮는 삼각형 하나.
const CORNERS: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];

/// 셰이더 첫 줄. 필요한 기능(한 바이트 텍스처, 줄 간격, 텍스처에 그리기)이 없는 OpenGL이면 `None`.
fn shader_header(embedded: bool, major: u32, minor: u32) -> Option<&'static str> {
    match (embedded, major, minor) {
        (true, 3.., _) => {
            Some("#version 300 es\nprecision highp float;\nprecision highp sampler2D;\n")
        }
        // Mac은 3.2부터 새 문법만 받는다
        (false, 3, 2..) | (false, 4.., _) => Some("#version 150\n"),
        (false, 3, _) => Some("#version 130\n"),
        _ => None,
    }
}

/// 그래픽 카드 없이 CPU로 흉내 내는 OpenGL인지. 여기서는 셰이더도 CPU가 돌려서 오히려 더 바쁘다.
fn is_emulated(renderer: &str) -> bool {
    let renderer = renderer.to_lowercase();
    ["llvmpipe", "softpipe", "swrast", "software"]
        .iter()
        .any(|name| renderer.contains(name))
}

pub struct GlConverter {
    gl: glow::Context,
    program: glow::Program,
    resize: glow::Program,
    along: Option<glow::UniformLocation>,
    ratio: Option<glow::UniformLocation>,
    vertices: glow::VertexArray,
    corners: glow::Buffer,
    textures: [Option<Textures>; Place::COUNT],
}

/// 한 자리의 텍스처. 프레임 크기가 바뀔 때만 새로 만든다.
struct Textures {
    size: (u32, u32),
    /// 밝기, 색 U, 색 V
    planes: [glow::Texture; 3],
    /// 색을 바꾼 그림 (받은 크기 그대로)
    rgba: Canvas,
    /// 가로만 맞춘 그림과 다 맞춘 그림. 받은 크기 그대로 보이면 없다.
    resized: Option<[Canvas; 2]>,
}

/// 그려 넣을 수 있는 RGBA 텍스처.
struct Canvas {
    size: (u32, u32),
    texture: glow::Texture,
    target: glow::Framebuffer,
}

impl GlConverter {
    /// 셰이더를 만든다. OpenGL 판을 함께 준다. 못 쓰는 OpenGL이면 까닭을 준다.
    /// `force`면 흉내 내는 OpenGL도 쓴다.
    pub fn new(
        get_proc_address: &dyn Fn(&CStr) -> *const c_void,
        force: bool,
    ) -> Result<(Self, String), String> {
        // SAFETY: Slint가 지금 잡혀 있는 OpenGL의 함수 주소를 준다.
        unsafe {
            let gl = glow::Context::from_loader_function_cstr(get_proc_address);
            let renderer = gl.get_parameter_string(glow::RENDERER);
            let version = format!("{}, {renderer}", gl.get_parameter_string(glow::VERSION));
            let v = gl.version();
            let header = shader_header(v.is_embedded, v.major, v.minor)
                .ok_or_else(|| format!("OpenGL이 오래됨: {version}"))?;
            if is_emulated(&renderer) && !force {
                return Err(format!("그래픽 카드를 쓰지 않는 OpenGL: {version}"));
            }
            let state = State::save(&gl);
            let made = Self::with_context(&gl, header);
            state.restore(&gl);
            let ([program, resize], vertices, corners) = made?;
            let converter = Self {
                along: gl.get_uniform_location(resize, "along"),
                ratio: gl.get_uniform_location(resize, "ratio"),
                program,
                resize,
                vertices,
                corners,
                textures: Default::default(),
                gl,
            };
            Ok((converter, version))
        }
    }

    unsafe fn with_context(
        gl: &glow::Context,
        header: &str,
    ) -> Result<([glow::Program; 2], glow::VertexArray, glow::Buffer), String> {
        let resize = build_program(gl, header, RESIZE)?;
        gl.use_program(Some(resize));
        gl.uniform_1_i32(gl.get_uniform_location(resize, "source").as_ref(), 0);
        let sharpness = gl.get_uniform_location(resize, "sharpness");
        gl.uniform_1_f32(sharpness.as_ref(), SHARPNESS);
        let program = build_program(gl, header, FRAGMENT)?;
        gl.use_program(Some(program));
        for (unit, name) in ["luma", "chroma_u", "chroma_v"].iter().enumerate() {
            gl.uniform_1_i32(gl.get_uniform_location(program, name).as_ref(), unit as i32);
        }
        for (name, value) in [("noise", NOISE / 255.0 / 255.0), ("slack", SLACK)] {
            gl.uniform_1_f32(gl.get_uniform_location(program, name).as_ref(), value);
        }
        let vertices = gl.create_vertex_array()?;
        let corners = gl.create_buffer()?;
        gl.bind_vertex_array(Some(vertices));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(corners));
        let bytes: Vec<u8> = CORNERS.iter().flat_map(|c| c.to_ne_bytes()).collect();
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 0, 0);
        Ok(([program, resize], vertices, corners))
    }

    /// 프레임을 올리고 색을 바꿔 그린다. 부르는 쪽이 OpenGL 상태를 되돌린다.
    unsafe fn draw(&mut self, place: Place, frame: &I420Buffer) -> Result<(), String> {
        let gl = &self.gl;
        let slot = &mut self.textures[place.index()];
        let size = (frame.width(), frame.height());
        let fresh = slot.as_ref().is_none_or(|t| t.size != size);
        if fresh {
            // 앞서 다른 곳에서 난 오류를 여기 것으로 여기지 않게 비운다.
            let _ = gl_error(gl);
            if let Some(old) = slot.take() {
                old.delete(gl);
            }
            *slot = Some(Textures::new(gl, size)?);
            log::info!("영상 텍스처를 만듦 ({}x{})", size.0, size.1);
        }
        let textures = self.textures[place.index()]
            .as_ref()
            .expect("바로 위에서 만듦");

        let (y, u, v) = frame.data();
        let (stride_y, stride_u, stride_v) = frame.strides();
        let half = (size.0.div_ceil(2), size.1.div_ceil(2));
        let planes = [
            (y, stride_y, size),
            (u, stride_u, half),
            (v, stride_v, half),
        ];
        gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        for (unit, (bytes, stride, (w, h))) in planes.into_iter().enumerate() {
            // OpenGL은 버퍼 끝을 모르므로 넘어서 읽지 않는지 먼저 본다.
            let needed = stride as usize * (h as usize - 1) + w as usize;
            if stride < w || bytes.len() < needed {
                return Err(format!("프레임이 크기보다 짧음 ({w}x{h}, 줄 {stride})"));
            }
            gl.active_texture(glow::TEXTURE0 + unit as u32);
            gl.bind_texture(glow::TEXTURE_2D, Some(textures.planes[unit]));
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, stride as i32);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                w as i32,
                h as i32,
                glow::RED,
                glow::UNSIGNED_BYTE,
                PixelUnpackData::Slice(Some(bytes)),
            );
        }

        gl.use_program(Some(self.program));
        self.fill(&textures.rgba);

        if fresh {
            // 매번 묻지 않는다: 같은 크기면 처음에 된 일이 그대로 된다.
            check(gl, size)?;
        }
        Ok(())
    }

    /// 지금 고른 셰이더로 `canvas`를 다 채운다.
    unsafe fn fill(&self, canvas: &Canvas) {
        let gl = &self.gl;
        for c in State::SWITCHES {
            gl.disable(c);
        }
        gl.color_mask(true, true, true, true);
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(canvas.target));
        gl.viewport(0, 0, canvas.size.0 as i32, canvas.size.1 as i32);
        gl.bind_vertex_array(Some(self.vertices));
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }

    /// 색을 바꾼 그림을 `area`에 맞춰 줄이거나 키운다. 크기가 같으면 그대로 쓴다.
    unsafe fn fit(&mut self, place: Place, area: (u32, u32)) -> Result<Image, String> {
        let gl = &self.gl;
        let textures = self.textures[place.index()]
            .as_mut()
            .ok_or("맞출 그림이 없음")?;
        let (from, to) = (textures.size, fitted(textures.size, area));
        let sizes = [(to.0, from.1), to];
        let fits = |c: &[Canvas; 2]| [c[0].size, c[1].size] == sizes;
        let fresh = from != to && !textures.resized.as_ref().is_some_and(fits);
        if from == to || fresh {
            for old in textures.resized.take().into_iter().flatten() {
                old.delete(gl);
            }
        }
        if fresh {
            let _ = gl_error(gl);
            let across = Canvas::new(gl, sizes[0])?;
            match Canvas::new(gl, sizes[1]) {
                Ok(whole) => textures.resized = Some([across, whole]),
                Err(why) => {
                    across.delete(gl);
                    return Err(why);
                }
            }
        }
        let textures = self.textures[place.index()].as_ref().expect("위에서 봄");
        let Some([across, whole]) = &textures.resized else {
            return Ok(textures.rgba.image());
        };
        gl.use_program(Some(self.resize));
        gl.active_texture(glow::TEXTURE0);
        for (source, canvas, along, ratio) in [
            (&textures.rgba, across, (1, 0), from.0 as f32 / to.0 as f32),
            (across, whole, (0, 1), from.1 as f32 / to.1 as f32),
        ] {
            gl.bind_texture(glow::TEXTURE_2D, Some(source.texture));
            gl.uniform_2_i32(self.along.as_ref(), along.0, along.1);
            gl.uniform_1_f32(self.ratio.as_ref(), ratio);
            self.fill(canvas);
        }
        if fresh {
            check(gl, to)?;
        }
        Ok(whole.image())
    }

    /// `work`를 하고 OpenGL 상태를 되돌린다.
    unsafe fn borrowing_state<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        let state = State::save(&self.gl);
        let done = work(self);
        state.restore(&self.gl);
        debug_assert_eq!(state, State::save(&self.gl), "상태를 돌려놓지 않음");
        done
    }

    /// 지금 보여 주는 그림의 크기.
    fn shown(&self, place: Place) -> Option<(u32, u32)> {
        let textures = self.textures[place.index()].as_ref()?;
        let whole = textures.resized.as_ref().map(|[_, whole]| whole);
        Some(whole.unwrap_or(&textures.rgba).size)
    }
}

impl Converter for GlConverter {
    fn convert(
        &mut self,
        place: Place,
        frame: &I420Buffer,
        area: (u32, u32),
    ) -> Result<Image, String> {
        if frame.width() == 0 || frame.height() == 0 {
            return Err("빈 프레임".into());
        }
        // SAFETY: 그리기 알림 안에서만 부른다 (위 설명).
        unsafe { self.borrowing_state(|c| c.draw(place, frame).and_then(|()| c.fit(place, area))) }
    }

    fn refit(&mut self, place: Place, area: (u32, u32)) -> Option<Result<Image, String>> {
        let from = self.textures[place.index()].as_ref()?.size;
        if self.shown(place) == Some(fitted(from, area)) {
            return None;
        }
        // SAFETY: 그리기 알림 안에서만 부른다 (위 설명).
        unsafe { Some(self.borrowing_state(|c| c.fit(place, area))) }
    }

    fn free(&mut self) {
        // SAFETY: 그리기 알림 안에서만 부른다. 여기서 만든 것만 지운다.
        unsafe {
            for textures in self.textures.iter_mut().filter_map(Option::take) {
                textures.delete(&self.gl);
            }
            self.gl.delete_program(self.program);
            self.gl.delete_program(self.resize);
            self.gl.delete_vertex_array(self.vertices);
            self.gl.delete_buffer(self.corners);
        }
    }
}

impl Textures {
    unsafe fn new(gl: &glow::Context, size: (u32, u32)) -> Result<Self, String> {
        let half = (size.0.div_ceil(2), size.1.div_ceil(2));
        let plane = |size, filter| texture(gl, size, glow::R8, glow::RED, filter);
        let planes = [
            plane(size, glow::LINEAR)?,
            plane(half, glow::NEAREST)?,
            plane(half, glow::NEAREST)?,
        ];
        Ok(Self {
            size,
            planes,
            rgba: Canvas::new(gl, size)?,
            resized: None,
        })
    }

    unsafe fn delete(self, gl: &glow::Context) {
        for t in self.planes {
            gl.delete_texture(t);
        }
        for c in self.resized.into_iter().flatten().chain([self.rgba]) {
            c.delete(gl);
        }
    }
}

impl Canvas {
    unsafe fn new(gl: &glow::Context, size: (u32, u32)) -> Result<Self, String> {
        // 창 크기가 막 바뀐 동안에는 Slint가 잠깐 늘리거나 줄이므로 부드럽게 잇는다.
        let texture = texture(gl, size, glow::RGBA8, glow::RGBA, glow::LINEAR)?;
        let target = gl.create_framebuffer()?;
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
        gl.framebuffer_texture_2d(
            glow::DRAW_FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        let made = Self {
            size,
            texture,
            target,
        };
        match gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER) {
            glow::FRAMEBUFFER_COMPLETE => Ok(made),
            status => {
                made.delete(gl);
                Err(format!(
                    "텍스처에 그릴 수 없음 0x{status:x} ({}x{})",
                    size.0, size.1
                ))
            }
        }
    }

    unsafe fn delete(self, gl: &glow::Context) {
        gl.delete_framebuffer(self.target);
        gl.delete_texture(self.texture);
    }

    /// 첫 줄부터 차례로 그렸으므로 Slint의 기본값(왼쪽 위가 처음)과 맞는다.
    unsafe fn image(&self) -> Image {
        let size = [self.size.0, self.size.1].into();
        BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(self.texture.0, size).build()
    }
}

unsafe fn texture(
    gl: &glow::Context,
    (width, height): (u32, u32),
    internal: u32,
    format: u32,
    filter: u32,
) -> Result<glow::Texture, String> {
    let texture = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        internal as i32,
        width as i32,
        height as i32,
        0,
        format,
        glow::UNSIGNED_BYTE,
        PixelUnpackData::Slice(None),
    );
    for (name, value) in [
        (glow::TEXTURE_MIN_FILTER, filter),
        (glow::TEXTURE_MAG_FILTER, filter),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
    }
    Ok(texture)
}

unsafe fn build_program(
    gl: &glow::Context,
    header: &str,
    fragment: &str,
) -> Result<glow::Program, String> {
    let program = gl.create_program()?;
    let mut failed = None;
    for (kind, body) in [
        (glow::VERTEX_SHADER, VERTEX),
        (glow::FRAGMENT_SHADER, fragment),
    ] {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, &format!("{header}{body}"));
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) {
            failed = Some(gl.get_shader_info_log(shader));
        }
        gl.attach_shader(program, shader);
        // 프로그램에 붙어 있는 동안은 남아 있다가 프로그램과 함께 지워진다.
        gl.delete_shader(shader);
    }
    if failed.is_none() {
        gl.bind_attrib_location(program, 0, "corner");
        gl.link_program(program);
        if gl.get_program_link_status(program) {
            return Ok(program);
        }
        failed = Some(gl.get_program_info_log(program));
    }
    gl.delete_program(program);
    Err(format!(
        "셰이더를 만들지 못함: {}",
        failed.unwrap_or_default().trim()
    ))
}

/// 새 텍스처에 처음 그린 뒤 오류가 났는지 본다.
unsafe fn check(gl: &glow::Context, (w, h): (u32, u32)) -> Result<(), String> {
    match gl_error(gl) {
        Some(code) => Err(format!("OpenGL 오류 0x{code:x} ({w}x{h})")),
        None => Ok(()),
    }
}

/// 쌓인 오류를 비우고 첫 번째 것을 준다.
unsafe fn gl_error(gl: &glow::Context) -> Option<u32> {
    // 연결이 끊긴 OpenGL은 끝없이 오류를 주므로 몇 번만 읽는다.
    let mut errors = (0..16)
        .map(|_| gl.get_error())
        .take_while(|e| *e != glow::NO_ERROR);
    let first = errors.next();
    errors.for_each(drop);
    first
}

/// Slint가 쓰던 OpenGL 상태 가운데 여기서 바꾸는 것. 그리기 알림은 상태를 그대로 돌려놓아야 한다.
#[derive(Debug, PartialEq)]
struct State {
    program: Option<glow::Program>,
    vertices: Option<glow::VertexArray>,
    array_buffer: Option<glow::Buffer>,
    unpack_buffer: Option<glow::Buffer>,
    framebuffer: Option<glow::Framebuffer>,
    active_texture: i32,
    textures: [Option<glow::Texture>; 3],
    viewport: [i32; 4],
    color_mask: [bool; 4],
    switches: [bool; State::SWITCHES.len()],
    unpack: [i32; State::UNPACK.len()],
}

impl State {
    const SWITCHES: [u32; 5] = [
        glow::BLEND,
        glow::CULL_FACE,
        glow::DEPTH_TEST,
        glow::SCISSOR_TEST,
        glow::STENCIL_TEST,
    ];
    const UNPACK: [u32; 2] = [glow::UNPACK_ALIGNMENT, glow::UNPACK_ROW_LENGTH];

    unsafe fn save(gl: &glow::Context) -> Self {
        let active_texture = gl.get_parameter_i32(glow::ACTIVE_TEXTURE);
        let textures = [0, 1, 2].map(|unit| {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.get_parameter_texture(glow::TEXTURE_BINDING_2D)
        });
        gl.active_texture(active_texture as u32);
        let mut viewport = [0; 4];
        gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
        Self {
            program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
            vertices: gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING),
            array_buffer: gl.get_parameter_buffer(glow::ARRAY_BUFFER_BINDING),
            unpack_buffer: gl.get_parameter_buffer(glow::PIXEL_UNPACK_BUFFER_BINDING),
            framebuffer: gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
            active_texture,
            textures,
            viewport,
            color_mask: gl.get_parameter_bool_array(glow::COLOR_WRITEMASK),
            switches: Self::SWITCHES.map(|c| gl.is_enabled(c)),
            unpack: Self::UNPACK.map(|p| gl.get_parameter_i32(p)),
        }
    }

    unsafe fn restore(&self, gl: &glow::Context) {
        gl.use_program(self.program);
        gl.bind_vertex_array(self.vertices);
        gl.bind_buffer(glow::ARRAY_BUFFER, self.array_buffer);
        gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.unpack_buffer);
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.framebuffer);
        for (unit, texture) in self.textures.into_iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + unit as u32);
            gl.bind_texture(glow::TEXTURE_2D, texture);
        }
        gl.active_texture(self.active_texture as u32);
        let [x, y, w, h] = self.viewport;
        gl.viewport(x, y, w, h);
        let [r, g, b, a] = self.color_mask;
        gl.color_mask(r, g, b, a);
        for (switch, on) in Self::SWITCHES.into_iter().zip(self.switches) {
            if on {
                gl.enable(switch);
            } else {
                gl.disable(switch);
            }
        }
        for (name, value) in Self::UNPACK.into_iter().zip(self.unpack) {
            gl.pixel_store_i32(name, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_emulated, shader_header};

    #[test]
    fn old_opengl_is_not_used() {
        for (embedded, major, minor) in [(false, 2, 1), (true, 2, 0), (false, 1, 4)] {
            assert_eq!(shader_header(embedded, major, minor), None);
        }
    }

    #[test]
    fn opengl_run_by_the_cpu_is_recognized() {
        for renderer in [
            "llvmpipe (LLVM 21.1.8, 256 bits)",
            "softpipe",
            "Apple Software Renderer",
        ] {
            assert!(is_emulated(renderer), "{renderer}");
        }
        for renderer in [
            "Apple M4",
            "NVIDIA GeForce RTX 4070/PCIe/SSE2",
            "AMD Radeon RX 6800",
            "Intel(R) UHD Graphics 770",
        ] {
            assert!(!is_emulated(renderer), "{renderer}");
        }
    }

    #[test]
    fn shaders_are_written_for_the_running_opengl() {
        let first_line = |embedded, major, minor| {
            let header = shader_header(embedded, major, minor).unwrap();
            header.lines().next().unwrap()
        };
        assert_eq!(first_line(false, 3, 0), "#version 130");
        assert_eq!(first_line(false, 3, 1), "#version 130");
        // Mac(3.2 이상 core)은 150부터만 받는다
        assert_eq!(first_line(false, 3, 2), "#version 150");
        assert_eq!(first_line(false, 4, 1), "#version 150");
        assert_eq!(first_line(true, 3, 0), "#version 300 es");
        assert_eq!(first_line(true, 3, 2), "#version 300 es");
        assert!(shader_header(true, 3, 0).unwrap().contains("highp float"));
    }
}
