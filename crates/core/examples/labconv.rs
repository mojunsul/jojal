use jojal_core::video::*;
fn main(){ let a:Vec<String>=std::env::args().collect(); let (w,h):(u32,u32)=(a[2].parse().unwrap(),a[3].parse().unwrap());
 let d=std::fs::read(&a[1]).unwrap(); let t=std::time::Instant::now(); let mut f=None; for _ in 0..20 { f=jojal_core::capture::bgra_to_i420_fit(&d,w*4,w,h,(1920,1080)); }
 let f=f.unwrap(); eprintln!("{}x{} {:.2}ms",f.width(),f.height(),t.elapsed().as_secs_f64()*50.0);
 let mut o=vec![0u8;rgba_len(f.width(),f.height())]; write_rgba(&f,&mut o); std::fs::write(&a[4],o).unwrap(); }
