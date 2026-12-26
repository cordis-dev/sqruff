use std::borrow::Cow;

/// How a SQL file is encoded: UTF-8, unless it starts with a UTF-16 byte order mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    pub fn detect(bytes: &[u8]) -> Self {
        match bytes {
            [0xFF, 0xFE, ..] => Self::Utf16Le,
            [0xFE, 0xFF, ..] => Self::Utf16Be,
            _ => Self::Utf8,
        }
    }

    /// The text with its byte order mark, or `None` if it has invalid bytes.
    pub fn decode(self, bytes: &[u8]) -> Option<Cow<'_, str>> {
        match self {
            Self::Utf8 => std::str::from_utf8(bytes).ok().map(Cow::Borrowed),
            Self::Utf16Le | Self::Utf16Be if bytes.len() % 2 == 1 => None,
            Self::Utf16Le | Self::Utf16Be => {
                String::from_utf16(&self.units(bytes)).ok().map(Cow::Owned)
            }
        }
    }

    /// Like [`Encoding::decode`], but invalid bytes become `U+FFFD`.
    pub fn decode_lossy(self, bytes: &[u8]) -> Cow<'_, str> {
        match self {
            Self::Utf8 => String::from_utf8_lossy(bytes),
            Self::Utf16Le | Self::Utf16Be => String::from_utf16_lossy(&self.units(bytes)).into(),
        }
    }

    pub fn encode(self, text: impl Into<String>) -> Vec<u8> {
        let text = text.into();
        match self {
            Self::Utf8 => text.into_bytes(),
            Self::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }

    fn units(self, bytes: &[u8]) -> Vec<u16> {
        bytes
            .as_chunks()
            .0
            .iter()
            .map(|&unit| match self {
                Self::Utf16Be => u16::from_be_bytes(unit),
                _ => u16::from_le_bytes(unit),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Encoding;

    #[test]
    fn utf16_round_trips_with_its_byte_order_mark() {
        let text = "\u{feff}select 'żółć 🦀';\r\n";
        for encoding in [Encoding::Utf16Le, Encoding::Utf16Be] {
            let bytes = encoding.encode(text);

            assert_eq!(Encoding::detect(&bytes), encoding);
            assert_eq!(encoding.decode(&bytes).unwrap(), text);
        }
    }

    #[test]
    fn invalid_utf16_is_not_decoded() {
        let half_a_character = b"\xFF\xFEa\0\x3D\xD8";
        let odd_length = b"\xFF\xFEa\0b";

        assert_eq!(Encoding::Utf16Le.decode(half_a_character), None);
        assert_eq!(Encoding::Utf16Le.decode(odd_length), None);
        assert_eq!(
            Encoding::Utf16Le.decode_lossy(half_a_character),
            "\u{feff}a\u{fffd}"
        );
    }
}
