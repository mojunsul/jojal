//! 재 보기용 (커밋하지 않음)
use crate::capture::bgra_to_i420_fit;
use crate::video::{I420Buffer, TestPattern, VideoBuffer};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
pub struct Lab { pub frames: Vec<I420Buffer>, pub order: Vec<usize>, out: Option<String>, t0: OnceLock<Instant>, rows: Mutex<Vec<String>> }
static LAB: OnceLock<Option<Lab>> = OnceLock::new();
fn stamp(b: &mut I420Buffer, n: u16) {
    let (sy, _, _) = b.strides(); let (y, _, _) = b.data_mut();
    for bit in 0..16usize { let v = if n >> bit & 1 == 1 { 235 } else { 16 };
        for r in 0..24 { let a = r * sy as usize + bit * 24; y[a..a + 24].fill(v); } }
}
pub fn copy(s: &I420Buffer) -> I420Buffer {
    let mut o = I420Buffer::new(s.width(), s.height());
    let (a, b, c) = s.strides(); let (x, y, z) = o.strides(); let (h, hh) = (s.height() as usize, s.height().div_ceil(2) as usize);
    let (w, ww) = (s.width() as usize, s.width().div_ceil(2) as usize);
    let (sy, su, sv) = s.data(); let (dy, du, dv) = o.data_mut();
    for (s, ss, d, ds, w, h) in [(sy, a, dy, x, w, h), (su, b, du, y, ww, hh), (sv, c, dv, z, ww, hh)] {
        for r in 0..h { d[r * ds as usize..][..w].copy_from_slice(&s[r * ss as usize..][..w]); } }
    o
}
/// JOJAL_LAB=폴더, JOJAL_LAB_PLAN="still:5,move:6,still:4"
pub fn lab() -> Option<&'static Lab> {
    LAB.get_or_init(|| {
        let dir = std::env::var("JOJAL_LAB").ok()?;
        let size = std::fs::read_to_string(format!("{dir}/size")).unwrap();
        let n: Vec<u32> = size.split_whitespace().map(|v| v.parse().unwrap()).collect();
        let frames: Vec<_> = (0..n[2]).map(|i| {
            let d = std::fs::read(format!("{dir}/f{i:04}.bgra")).unwrap();
            let mut b = bgra_to_i420_fit(&d, n[0] * 4, n[0], n[1], (1920, 1080)).unwrap(); stamp(&mut b, i as u16); b }).collect();
        let plan = std::env::var("JOJAL_LAB_PLAN").unwrap_or("still:6,move:6,still:6".into());
        let mut order = vec![]; let mut at = 0usize;
        for p in plan.split(',') { let (k, s) = p.split_once(':').unwrap();
            for _ in 0..(s.parse::<f64>().unwrap() * 60.0) as usize { if k == "move" { at = (at + 1) % frames.len(); } order.push(at); } }
        Some(Lab { frames, order, out: std::env::var("JOJAL_LAB_OUT").ok(), t0: OnceLock::new(), rows: Default::default() })
    }).as_ref()
}
fn psnr(a: &[u8], sa: u32, b: &[u8], sb: u32, w: usize, h: usize, skip: usize) -> f64 {
    let mut e = 0u64; for r in skip..h { let x = &a[r * sa as usize..][..w]; let y = &b[r * sb as usize..][..w];
        e += x.iter().zip(y).map(|(p, q)| { let d = *p as i32 - *q as i32; (d * d) as u64 }).sum::<u64>(); }
    let mse = e as f64 / (w * (h - skip)) as f64; if mse == 0.0 { 99.0 } else { 10.0 * (65025.0 / mse).log10() }
}
impl Lab {
    pub fn start(&self) { let _ = self.t0.set(Instant::now()); }
    pub fn received(&self, f: &dyn VideoBuffer) {
        let f = f.to_i420(); let t = self.t0.get().map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        let (w, h) = (f.width(), f.height());
        let r0 = &self.frames[0];
        let mut row = format!("{t:.3},{w},{h}");
        if (w, h) == (r0.width(), r0.height()) { if let Some(n) = TestPattern::read_counter_i420(&f).filter(|n| (*n as usize) < self.frames.len()) {
            let r = &self.frames[n as usize]; let (a, b, c) = f.data(); let (sa, sb, sc) = f.strides(); let (x, y, z) = r.data(); let (sx, sy, sz) = r.strides();
            let (w, h) = (w as usize, h as usize);
            row += &format!(",{n},{:.2},{:.2},{:.2}", psnr(a, sa, x, sx, w, h, 24), psnr(b, sb, y, sy, w / 2, h / 2, 12), psnr(c, sc, z, sz, w / 2, h / 2, 12));
        } }
        let mut rows = self.rows.lock().unwrap();
        if let Some(o) = &self.out {
            let last = rows.last().and_then(|l| l.split(',').next()?.parse::<f64>().ok()).unwrap_or(-1.0);
            let every = 1.0; if (last / every).floor() != (t / every).floor() {
                let mut d = vec![]; let (y, u, v) = f.data(); let (sy, su, sv) = f.strides();
                for (p, s, w, h) in [(y, sy, w, h), (u, su, w / 2, h / 2), (v, sv, w / 2, h / 2)] { for r in 0..h as usize { d.extend_from_slice(&p[r * s as usize..][..w as usize]); } }
                let _ = std::fs::write(format!("{o}-{:02}.yuv", t as u32), d); }
        }
        rows.push(row);
    }
    pub fn finish(&self) { if let Some(o) = &self.out { let _ = std::fs::write(format!("{o}.csv"), self.rows.lock().unwrap().join("\n")); } }
}
