//! Windows computer name validation per IMPLEMENTATION_PLAN §9.4.5.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

const RESERVED_NAMES: &[&str] = &[
    "LOCALHOST",
    "ANONYMOUS",
    "BATCH",
    "BUILTIN",
    "DIALUP",
    "GATEWAY",
    "GROUP",
    "INTERACTIVE",
    "INTERNET",
    "NETWORK",
    "NULL",
    "SERVER",
    "SERVICE",
    "SYSTEM",
    "USERS",
    "WORLD",
];

/// A validated, uppercase Windows NetBIOS computer name (1–15 chars).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientName(String);

/// Validation errors for client computer names.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ClientNameError {
    #[error("PC name cannot be empty")]
    Empty,
    #[error("PC name '{0}' is too long (maximum 15 characters)")]
    TooLong(String),
    #[error("PC name '{0}' contains invalid characters (allowed: letters, digits, hyphen)")]
    InvalidCharacters(String),
    #[error("PC name '{0}' cannot start or end with a hyphen")]
    LeadingOrTrailingHyphen(String),
    #[error("PC name '{0}' cannot consist only of digits")]
    AllDigits(String),
    #[error("PC name '{0}' is a reserved Windows name")]
    Reserved(String),
}

impl ClientName {
    /// Validates and normalizes a raw PC name according to §9.4.5 rules.
    pub fn parse(raw: &str) -> Result<Self, ClientNameError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ClientNameError::Empty);
        }
        if trimmed.len() > 15 {
            return Err(ClientNameError::TooLong(trimmed.to_string()));
        }
        if !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(ClientNameError::InvalidCharacters(trimmed.to_string()));
        }
        if trimmed.starts_with('-') || trimmed.ends_with('-') {
            return Err(ClientNameError::LeadingOrTrailingHyphen(
                trimmed.to_string(),
            ));
        }
        if trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Err(ClientNameError::AllDigits(trimmed.to_string()));
        }
        let upper = trimmed.to_ascii_uppercase();
        if RESERVED_NAMES.contains(&upper.as_str()) {
            return Err(ClientNameError::Reserved(upper));
        }
        Ok(Self(upper))
    }

    /// Returns the uppercase computer name slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the wrapper and returns the inner uppercase `String`.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl AsRef<str> for ClientName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClientName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ClientName {
    type Err = ClientNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for ClientName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ClientName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names_normalize_to_uppercase() {
        assert_eq!(
            ClientName::parse(" lab1-pc01 ").unwrap().as_str(),
            "LAB1-PC01"
        );
        assert_eq!(ClientName::parse("pc1").unwrap().as_str(), "PC1");
        assert_eq!(
            ClientName::parse("A12345678901234").unwrap().as_str(),
            "A12345678901234"
        );
    }

    #[test]
    fn enforces_all_validation_rules() {
        assert_eq!(ClientName::parse("   "), Err(ClientNameError::Empty));
        assert!(matches!(
            ClientName::parse("TOO-LONG-NAME-12"),
            Err(ClientNameError::TooLong(_))
        ));
        assert!(matches!(
            ClientName::parse("PC 01"),
            Err(ClientNameError::InvalidCharacters(_))
        ));
        assert!(matches!(
            ClientName::parse("PC_01"),
            Err(ClientNameError::InvalidCharacters(_))
        ));
        assert!(matches!(
            ClientName::parse("-PC01"),
            Err(ClientNameError::LeadingOrTrailingHyphen(_))
        ));
        assert!(matches!(
            ClientName::parse("PC01-"),
            Err(ClientNameError::LeadingOrTrailingHyphen(_))
        ));
        assert!(matches!(
            ClientName::parse("12345"),
            Err(ClientNameError::AllDigits(_))
        ));
        for word in ["localhost", "System", "SERVER", "null"] {
            assert!(matches!(
                ClientName::parse(word),
                Err(ClientNameError::Reserved(_))
            ));
        }
    }
}
