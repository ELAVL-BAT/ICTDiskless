//! Canonical MAC address representation and parsing.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// A 6-byte Ethernet MAC address, displayed in canonical lowercase hyphen form (`52-54-00-12-34-56`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Mac([u8; 6]);

/// Errors returned when parsing a MAC address string.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid MAC address '{0}'")]
pub struct MacParseError(pub String);

impl Mac {
    /// Creates a `Mac` from 6 raw octets.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }

    /// Returns the 6 raw octets.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 6] {
        &self.0
    }

    /// Formats the MAC as 12 lowercase hex characters without separators (used in initiator IQNs).
    #[must_use]
    pub fn to_raw_hex(&self) -> String {
        format!(
            "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[4], self.0[5]
        )
    }

    /// Parses a MAC address from `xx-xx-xx-xx-xx-xx`, `xx:xx:xx:xx:xx:xx`, `xxxx.xxxx.xxxx`,
    /// or `xxxxxxxxxxxx` (case-insensitive).
    pub fn parse(input: &str) -> Result<Self, MacParseError> {
        let trimmed = input.trim();
        let hex_only: String = if trimmed.len() == 17 {
            let bytes = trimmed.as_bytes();
            let sep = bytes[2];
            if sep != b'-' && sep != b':' {
                return Err(MacParseError(input.to_string()));
            }
            for idx in [5usize, 8, 11, 14] {
                if bytes[idx] != sep {
                    return Err(MacParseError(input.to_string()));
                }
            }
            trimmed.chars().filter(|c| *c != sep as char).collect()
        } else if trimmed.len() == 14 {
            let bytes = trimmed.as_bytes();
            if bytes[4] != b'.' || bytes[9] != b'.' {
                return Err(MacParseError(input.to_string()));
            }
            trimmed.chars().filter(|c| *c != '.').collect()
        } else if trimmed.len() == 12 {
            trimmed.to_string()
        } else {
            return Err(MacParseError(input.to_string()));
        };

        if hex_only.len() != 12 || !hex_only.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(MacParseError(input.to_string()));
        }

        let mut out = [0u8; 6];
        for (i, slot) in out.iter_mut().enumerate() {
            let start = i * 2;
            *slot = u8::from_str_radix(&hex_only[start..start + 2], 16)
                .map_err(|_| MacParseError(input.to_string()))?;
        }
        Ok(Self(out))
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02x}-{:02x}-{:02x}-{:02x}-{:02x}-{:02x}",
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[4], self.0[5]
        )
    }
}

impl FromStr for Mac {
    type Err = MacParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for Mac {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Mac {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_supported_formats() {
        let expected = Mac::from_bytes([0x52, 0x54, 0x00, 0x12, 0x34, 0xAB]);
        assert_eq!(Mac::parse("52-54-00-12-34-AB").unwrap(), expected);
        assert_eq!(Mac::parse("52:54:00:12:34:ab").unwrap(), expected);
        assert_eq!(Mac::parse("5254.0012.34ab").unwrap(), expected);
        assert_eq!(Mac::parse("5254001234AB").unwrap(), expected);
        assert_eq!(expected.to_string(), "52-54-00-12-34-ab");
        assert_eq!(expected.to_raw_hex(), "5254001234ab");
    }

    #[test]
    fn rejects_invalid_macs() {
        assert!(Mac::parse("").is_err());
        assert!(Mac::parse("52-54:00-12-34-56").is_err());
        assert!(Mac::parse("52-54-00-12-34-GG").is_err());
        assert!(Mac::parse("52-54-00-12-34").is_err());
    }
}
