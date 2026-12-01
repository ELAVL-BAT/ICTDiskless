//! MS-VHDX mixed-endian GUID parsing/encoding and spec GUID constants (§9.6.2).

use uuid::Uuid;

/// All-zero GUID.
pub const ZERO_GUID: [u8; 16] = [0u8; 16];

const fn guid_le(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    Uuid::from_fields(d1, d2, d3, &d4).to_bytes_le()
}

/// BAT region GUID (`2DC27766-F623-4200-9D64-115E9BFD4A08`).
pub const REGION_BAT: [u8; 16] = guid_le(
    0x2DC2_7766,
    0xF623,
    0x4200,
    [0x9D, 0x64, 0x11, 0x5E, 0x9B, 0xFD, 0x4A, 0x08],
);

/// Metadata region GUID (`8B7CA206-4790-4B9A-B8FE-575F050F886E`).
pub const REGION_METADATA: [u8; 16] = guid_le(
    0x8B7C_A206,
    0x4790,
    0x4B9A,
    [0xB8, 0xFE, 0x57, 0x5F, 0x05, 0x0F, 0x88, 0x6E],
);

/// File Parameters metadata item GUID (`CAA16737-FA36-4D43-B3B6-33F0AA44E76B`).
pub const META_FILE_PARAMS: [u8; 16] = guid_le(
    0xCAA1_6737,
    0xFA36,
    0x4D43,
    [0xB3, 0xB6, 0x33, 0xF0, 0xAA, 0x44, 0xE7, 0x6B],
);

/// Virtual Disk Size metadata item GUID (`2FA54224-CD1B-4876-B211-5DBED83BF4B8`).
pub const META_DISK_SIZE: [u8; 16] = guid_le(
    0x2FA5_4224,
    0xCD1B,
    0x4876,
    [0xB2, 0x11, 0x5D, 0xBE, 0xD8, 0x3B, 0xF4, 0xB8],
);

/// Virtual Disk ID metadata item GUID (`BECA12AB-B2E6-4523-93EF-C309E000C746`).
pub const META_DISK_ID: [u8; 16] = guid_le(
    0xBECA_12AB,
    0xB2E6,
    0x4523,
    [0x93, 0xEF, 0xC3, 0x09, 0xE0, 0x00, 0xC7, 0x46],
);

/// Logical Sector Size metadata item GUID (`8141BF1D-A96F-4709-BA47-F233A8FAAB5F`).
pub const META_LOGICAL_SECTOR: [u8; 16] = guid_le(
    0x8141_BF1D,
    0xA96F,
    0x4709,
    [0xBA, 0x47, 0xF2, 0x33, 0xA8, 0xFA, 0xAB, 0x5F],
);

/// Physical Sector Size metadata item GUID (`CDA348C7-445D-4471-9CC9-E9885251C556`).
pub const META_PHYSICAL_SECTOR: [u8; 16] = guid_le(
    0xCDA3_48C7,
    0x445D,
    0x4471,
    [0x9C, 0xC9, 0xE9, 0x88, 0x52, 0x51, 0xC5, 0x56],
);

/// Parent Locator metadata item GUID (`A8D35F2D-B30B-454D-ABF7-D3D84834AB0C`).
pub const META_PARENT_LOCATOR: [u8; 16] = guid_le(
    0xA8D3_5F2D,
    0xB30B,
    0x454D,
    [0xAB, 0xF7, 0xD3, 0xD8, 0x48, 0x34, 0xAB, 0x0C],
);

/// VHDX Parent Locator type GUID (`B04AEFB7-D19E-4A81-B789-25B8E9445913`).
pub const PARENT_LOCATOR_VHDX: [u8; 16] = guid_le(
    0xB04A_EFB7,
    0xD19E,
    0x4A81,
    [0xB7, 0x89, 0x25, 0xB8, 0xE9, 0x44, 0x59, 0x13],
);

/// Converts a 16-byte MS-VHDX mixed-endian GUID into a `uuid::Uuid`.
#[must_use]
pub fn guid_le_to_uuid(bytes: [u8; 16]) -> Uuid {
    Uuid::from_bytes_le(bytes)
}

/// Converts a `uuid::Uuid` into a 16-byte MS-VHDX mixed-endian GUID.
#[must_use]
pub const fn uuid_to_guid_le(u: Uuid) -> [u8; 16] {
    u.to_bytes_le()
}

/// Formats a 16-byte MS-VHDX mixed-endian GUID as lowercase hyphenated string (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
#[must_use]
pub fn format_guid_le(bytes: [u8; 16]) -> String {
    guid_le_to_uuid(bytes).hyphenated().to_string()
}

/// Formats a 16-byte MS-VHDX mixed-endian GUID with curly braces (`{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`).
#[must_use]
pub fn format_guid_le_braced(bytes: [u8; 16]) -> String {
    format!("{{{}}}", format_guid_le(bytes))
}

/// Parses a GUID string (with or without `{}` braces) into a 16-byte MS-VHDX mixed-endian GUID.
#[must_use]
pub fn parse_guid_str_to_le(s: &str) -> Option<[u8; 16]> {
    let trimmed = s.trim();
    let stripped = trimmed
        .strip_prefix('{')
        .and_then(|x| x.strip_suffix('}'))
        .unwrap_or(trimmed);
    let parsed = Uuid::parse_str(stripped).ok()?;
    Some(parsed.to_bytes_le())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_guid_constants_roundtrip() {
        let cases = [
            (REGION_BAT, "2dc27766-f623-4200-9d64-115e9bfd4a08"),
            (REGION_METADATA, "8b7ca206-4790-4b9a-b8fe-575f050f886e"),
            (META_FILE_PARAMS, "caa16737-fa36-4d43-b3b6-33f0aa44e76b"),
            (META_DISK_SIZE, "2fa54224-cd1b-4876-b211-5dbed83bf4b8"),
            (META_DISK_ID, "beca12ab-b2e6-4523-93ef-c309e000c746"),
            (META_LOGICAL_SECTOR, "8141bf1d-a96f-4709-ba47-f233a8faab5f"),
            (META_PHYSICAL_SECTOR, "cda348c7-445d-4471-9cc9-e9885251c556"),
            (META_PARENT_LOCATOR, "a8d35f2d-b30b-454d-abf7-d3d84834ab0c"),
            (PARENT_LOCATOR_VHDX, "b04aefb7-d19e-4a81-b789-25b8e9445913"),
        ];

        for (bytes, expected_str) in cases {
            assert_eq!(format_guid_le(bytes), expected_str);
            assert_eq!(parse_guid_str_to_le(expected_str), Some(bytes));
            let braced = format!("{{{}}}", expected_str.to_uppercase());
            assert_eq!(parse_guid_str_to_le(&braced), Some(bytes));
        }
    }
}
