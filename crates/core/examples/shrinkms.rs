use jojal_core::{capture::bgra_to_i420_fit, video::*};
fn main() {
    for (w, h) in [(3420u32, 2224u32), (2560, 1440), (1710, 1112), (3840, 2160)] {
        let d: Vec<u8> = (0..w * h * 4)
            .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
            .collect();
        for max in [(9999, 9999), (1920, 1080)] {
            let mut best = f64::MAX;
            let mut s = (0, 0);
            for _ in 0..40 {
                let t = std::time::Instant::now();
                let f = bgra_to_i420_fit(&d, w * 4, w, h, max).unwrap();
                best = best.min(t.elapsed().as_secs_f64() * 1e3);
                s = (f.width(), f.height());
            }
            println!("{w}x{h} → {s:?} {best:.2}ms");
        }
    }
}
