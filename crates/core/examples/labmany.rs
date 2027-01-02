// 표준 입력의 BGRA 화면들을 앱의 코드로 줄여 NV12로 내보낸다: labmany 너비 높이
use jojal_core::{capture::bgra_to_i420_fit, video::*};
use std::io::{Read, Write};
fn main() {
    let a: Vec<u32> = std::env::args().skip(1).map(|v| v.parse().unwrap()).collect();
    let (w, h) = (a[0], a[1]);
    let mut d = vec![0u8; (w * h * 4) as usize];
    let (mut i, mut o) = (std::io::stdin().lock(), std::io::stdout().lock());
    while i.read_exact(&mut d).is_ok() {
        let f = bgra_to_i420_fit(&d, w * 4, w, h, (1920, 1080)).unwrap();
        let (fw, fh) = (f.width() as usize, f.height() as usize);
        let ((y, u, v), (sy, su, sv)) = (f.data(), f.strides());
        for r in 0..fh { o.write_all(&y[r * sy as usize..][..fw]).unwrap(); }
        for r in 0..fh / 2 {
            let (u, v) = (&u[r * su as usize..][..fw / 2], &v[r * sv as usize..][..fw / 2]);
            o.write_all(&u.iter().zip(v).flat_map(|(a, b)| [*a, *b]).collect::<Vec<_>>()).unwrap();
        }
    }
}
