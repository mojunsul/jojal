import subprocess,sys,re,os
shard=int(sys.argv[1]); G='crates/app/src/gpu_video.rs'; L='crates/app/src/gpu_video/gl.rs'; C='crates/core/src/video.rs'; S='crates/app/src/share.rs'
app=['cargo','test','-p','jojal-app','--bin','jojal-app','--','--test-threads=1','gpu_video','share::']
core=['cargo','test','-p','jojal-core','--lib','--','--test-threads=1','video::tests']
win=['xvfb-run','-a','-s','-screen 0 1920x1080x24','cargo','test','-p','jojal-app','--test','gpu_video','--','--nocapture','--test-threads=1','pattern_colors_match']
M=[
('색 바꾸기: U와 V를 바꿈',L,'["luma", "chroma_u", "chroma_v"]','["luma", "chroma_v", "chroma_u"]',win),
('줄 간격 무시',L,'gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, stride as i32);','gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);',win),
('홀수 크기의 색 자리 어긋남',L,'(floor(floor(at) * 0.5) + 0.5) / chroma_size','at / luma_size',win),
('빨강 계수',L,'1.596027','1.55',win),
('위아래 뒤집힘',L,'            [size.0, size.1].into(),\n        )\n','            [size.0, size.1].into(),\n        )\n        .origin(slint::BorrowedOpenGLTextureOrigin::BottomLeft)\n',win),
('프로그램을 안 돌려놓음',L,'        gl.use_program(self.program);\n        gl.bind_vertex_array(self.vertices);','        gl.bind_vertex_array(self.vertices);',win),
('줄 간격 설정을 안 돌려놓음',L,'            gl.pixel_store_i32(name, value);','            let _ = (name, value);',win),
('장마다 새 텍스처',L,'is_none_or(|t| t.size != size)','is_none_or(|_| true)',win),
('다시 그려 달라고 안 함',G,'                w.window().request_redraw();\n','',win),
('관찰: 셰이더가 안 만들어짐',L,'out vec4 color;','out vec4 colour;',win),
('관찰: 도는 중에 실패',L,'            let image = self.draw(place, frame);','            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);\n            let image = if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 60 { Err("일부러".into()) } else { self.draw(place, frame) };',win),
('오래된 OpenGL도 씀',L,'        (true, 3.., _)','        (true, 2.., _)',app),
('3.2에 130 문법',L,'(false, 3, 2..)','(false, 3, 3..)',app),
('앞 프레임을 남김',G,'                self.waiting[i] = Some(frame);','                self.waiting[i].get_or_insert(frame);',app),
('CPU 그림이 와도 기다리던 것을 둠',G,'        self.waiting[place as usize] = None;\n','',app),
('실패해도 GPU를 계속 씀',G,'                    self.stop_gpu(Some(w));\n','',app),
('지운 텍스처 그림을 남김',G,'                    place.set(w, Image::default());','                    let _ = w;',app),
('실패한 장을 안 보여 줌',G,'                    self.set_cpu(w, place, cpu_image(frame.i420()));\n','',app),
('텍스처를 안 지움',G,'            converter.free();','            let _ = &mut converter;',app),
('작업 스레드가 늘 RGBA로',G,'        if gpu {\n            Self::Yuv','        if gpu && false {\n            Self::Yuv',app),
('GPU가 없어도 그대로 넘김',G,'        if gpu {\n            Self::Yuv','        if gpu || true {\n            Self::Yuv',app),
('번호 기준 밝기',C,'                0..=67 => Some(false),','                0..=68 => Some(false),',core),
('번호 줄 간격',C,'match luma[y * stride + x]','match luma[y * frame.width() as usize + x]',core),
('I420도 복사',C,'        if buffer.as_i420().is_some() {','        if false {',core),
]
n=int(sys.argv[2])
for k,(name,path,a,b,cmd) in enumerate(M):
    if k%n!=shard: continue
    s=open(path,encoding='utf-8').read()
    if s.count(a)<1: print('#### ??? 못 찾음',name,flush=True); continue
    open(path,'w',encoding='utf-8').write(s.replace(a,b,1))
    r=subprocess.run(cmd,capture_output=True,text=True,env={**os.environ,'JOJAL_WINDOW_TEST':'1','JOJAL_TEST_PATIENCE':'5'})
    open(path,'w',encoding='utf-8').write(s)
    o=r.stdout+r.stderr
    v='컴파일 실패' if 'could not compile' in o else ('잡음' if r.returncode else '못 잡음')
    print('#### %s: %s'%(v,name),flush=True)
    for l in o.splitlines():
        if re.search(r'^error|panicked|FAILED$|색 바꾸기|WARN  jojal|표시  |assertion|에 .*장만|다름',l): print('      ',l[:200],flush=True)
