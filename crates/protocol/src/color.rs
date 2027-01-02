//! 사람이 고른 새의 색.
//!
//! 친구가 보낸 값이 그림(SVG)을 만드는 데 들어가므로, 글로 들고 다니지 않고 읽자마자 숫자 셋으로 바꾼다.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// 빨강, 초록, 파랑.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub [u8; 3]);

/// 색상 코드로 읽을 수 없는 글.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("색상 코드는 #6FA6CC처럼 적어 주세요")]
pub struct ColorError;

impl Color {
    /// 파일이나 친구에게서 온 값. `#6FA6CC` 꼴만 믿는다.
    fn strict(text: &str) -> Option<Self> {
        Self::six(text.strip_prefix('#')?)
    }

    fn six(digits: &str) -> Option<Self> {
        // from_str_radix는 앞의 `+`도 받으므로 글자를 먼저 본다.
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
        Some(Self([r, g, b]))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02X}{g:02X}{b:02X}")
    }
}

/// 사람이 친 글을 읽는다: `#6FA6CC`, `6fa6cc`, `#6ac`.
impl FromStr for Color {
    type Err = ColorError;

    fn from_str(text: &str) -> Result<Self, ColorError> {
        let text = text.trim();
        let digits = text.strip_prefix('#').unwrap_or(text);
        // 세 자리는 한 자리씩 두 번 쓴 것과 같다 (CSS와 같은 약속).
        let long: String = if digits.len() == 3 {
            digits.chars().flat_map(|c| [c, c]).collect()
        } else {
            digits.to_owned()
        };
        Self::six(&long).ok_or(ColorError)
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// 없거나 읽을 수 없으면 `None`. 색 하나 때문에 메시지나 파일 전체를 버리지 않는다.
pub fn or_none<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Color>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(value.as_str().and_then(Color::strict))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKY: Color = Color([0x6F, 0xA6, 0xCC]);

    #[test]
    fn people_can_type_a_code_in_a_few_ways() {
        for text in ["#6FA6CC", "6fa6cc", " #6Fa6cC "] {
            assert_eq!(text.parse(), Ok(SKY), "{text}");
        }
        assert_eq!("#6ac".parse(), Ok(Color([0x66, 0xAA, 0xCC])));
        assert_eq!("000".parse(), Ok(Color([0, 0, 0])));
        for text in [
            "",
            "#",
            "#6",
            "#6FA6C",
            "#6FA6CCF",
            "##6FA6CC",
            "하늘색",
            "#하늘",
            "+6FA6C",
            "6FA 6C",
            "#GGGGGG",
        ] {
            assert_eq!(text.parse::<Color>(), Err(ColorError), "{text}");
        }
    }

    #[test]
    fn a_color_is_written_as_six_capital_digits() {
        assert_eq!(SKY.to_string(), "#6FA6CC");
        assert_eq!(Color([0, 7, 255]).to_string(), "#0007FF");
        assert_eq!(serde_json::to_value(SKY).unwrap(), "#6FA6CC");
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Holder {
        name: String,
        #[serde(default, deserialize_with = "or_none")]
        color: Option<Color>,
    }

    #[test]
    fn only_a_plain_code_is_trusted_and_the_rest_still_arrives() {
        let read = |color: &str| -> Holder {
            serde_json::from_str(&format!(r#"{{"name":"가"{color}}}"#)).unwrap()
        };
        let named = |color| Holder {
            name: "가".into(),
            color,
        };
        assert_eq!(read(r##","color":"#6FA6CC""##), named(Some(SKY)));
        assert_eq!(read(r##","color":"#6fa6cc""##), named(Some(SKY)));
        for bad in [
            "",
            r#","color":null"#,
            r#","color":7"#,
            r#","color":{"r":1}"#,
            r#","color":"6FA6CC""#,
            r##","color":"#6ac""##,
            r##","color":" #6FA6CC""##,
            r##","color":"#6FA6CC\"/><image href=\"x""##,
            r#","color":"red""#,
            r##","color":"#é6FA6""##,
        ] {
            assert_eq!(read(bad), named(None), "{bad}");
        }
    }
}
