//! 고른 색 하나에서 새의 나머지 색을 만든다 (이슈 #233).
//!
//! 눈에 보이는 밝기가 고르게 바뀌는 OKLCH로 셈한다. RGB로 밝기를 바꾸면 노랑과 파랑의 차이가 너무 크다.

use jojal_core::Color;

/// 밝기(0~1), 짙기, 색 방향(라디안)
#[derive(Clone, Copy)]
struct Lch(f32, f32, f32);

fn linear(v: u8) -> f32 {
    let v = f32::from(v) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn gamma(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let v = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round() as u8
}

fn oklab(c: Color) -> [f32; 3] {
    let [r, g, b] = c.0.map(linear);
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

impl Lch {
    fn of(c: Color) -> Self {
        let [l, a, b] = oklab(c);
        Self(l, a.hypot(b), b.atan2(a))
    }

    /// 화면이 낼 수 없는 색이면 짙기를 줄인다.
    fn color(self) -> Color {
        let Self(light, mut chroma, hue) = self;
        loop {
            let (a, b) = (chroma * hue.cos(), chroma * hue.sin());
            let l = (light + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
            let m = (light - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
            let s = (light - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
            let rgb = [
                4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
                -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
                -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
            ];
            if chroma < 0.001 || rgb.iter().all(|v| (-0.001..=1.001).contains(v)) {
                return Color(rgb.map(gamma));
            }
            chroma *= 0.93;
        }
    }
}

/// 날개와 꼬리: 조금 어둡게. 더 어두워질 수 없는 색이면 밝게.
pub fn wing(cap: Color) -> Color {
    let Lch(l, c, h) = Lch::of(cap);
    let light = if l < 0.3 {
        (l + 0.1).max(0.28)
    } else {
        l * 0.79
    };
    Lch(light, c * 0.9, h).color()
}

/// 밝은 깃털인지. 이때는 동그란 바탕을 어둡게, 부리를 밝게 한다.
pub fn is_light(cap: Color) -> bool {
    Lch::of(cap).0 > 0.7
}

/// 머리 뒤의 동그란 바탕
pub fn back(cap: Color) -> Color {
    let Lch(_, c, h) = Lch::of(cap);
    if is_light(cap) {
        Lch(0.4, (c * 0.55).min(0.055), h).color()
    } else {
        Lch(0.9, (c * 0.3).min(0.035), h).color()
    }
}

/// 눈이 깃털에 묻히는 아주 어두운 새의 눈가
pub fn eye_ring(cap: Color) -> Option<Color> {
    let Lch(l, c, h) = Lch::of(cap);
    (l < 0.3).then(|| Lch(0.56, c.min(0.04), h).color())
}

/// 몸이나 꼬리가 바탕에 묻히는지
pub fn melts_into(cap: Color, ground: Color) -> bool {
    let apart = |a: Color, b: Color| {
        let (a, b) = (oklab(a), oklab(b));
        (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
    };
    let both_dark = [cap, ground].iter().all(|c| Lch::of(*c).0 < 0.25);
    both_dark || apart(cap, ground) < 0.11 || apart(wing(cap), ground) < 0.06
}
