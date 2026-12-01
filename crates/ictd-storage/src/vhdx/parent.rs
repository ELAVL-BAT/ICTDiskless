//! VHDX parent locator resolution and DataWriteGuid linkage verification (§9.6.2).

use crate::device::StorageError;
use crate::vhdx::guid::format_guid_le;
use crate::vhdx::metadata::ParentLocator;
use std::path::{Path, PathBuf};

/// Resolves the parent VHDX path in priority order:
/// `relative_path` (relative to child's directory) -> `absolute_win32_path` -> `volume_path`.
pub fn resolve_parent_path(
    child_path: &Path,
    locator: &ParentLocator,
) -> Result<PathBuf, StorageError> {
    let child_dir = child_path.parent().unwrap_or_else(|| Path::new("."));
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(3);

    if let Some(rel) = &locator.relative_path {
        if !rel.is_empty() {
            candidates.push(child_dir.join(rel));
        }
    }
    if let Some(abs) = &locator.absolute_win32_path {
        if !abs.is_empty() {
            candidates.push(PathBuf::from(abs));
        }
    }
    if let Some(vol) = &locator.volume_path {
        if !vol.is_empty() {
            candidates.push(PathBuf::from(vol));
        }
    }

    for candidate in &candidates {
        if candidate.exists() {
            return Ok(candidate.clone());
        }
    }

    Err(StorageError::ChainBroken {
        child: child_path.to_path_buf(),
        reason: format!(
            "parent VHDX file not found (tried {:?})",
            candidates
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
        ),
    })
}

/// Verifies that the opened parent's `DataWriteGuid` matches `parent_linkage` or `parent_linkage2`.
pub fn verify_parent_linkage(
    child_path: &Path,
    locator: &ParentLocator,
    parent_data_write_guid: [u8; 16],
) -> Result<(), StorageError> {
    let matches_primary = locator
        .parent_linkage
        .is_some_and(|g| g == parent_data_write_guid);
    let matches_secondary = locator
        .parent_linkage2
        .is_some_and(|g| g == parent_data_write_guid);

    if matches_primary || matches_secondary {
        return Ok(());
    }

    let expected = locator
        .parent_linkage
        .map(format_guid_le)
        .unwrap_or_else(|| "<none>".to_string());
    let actual = format_guid_le(parent_data_write_guid);
    Err(StorageError::ChainBroken {
        child: child_path.to_path_buf(),
        reason: format!(
            "Chain broken: parent was modified (expected DataWriteGuid {expected}, got {actual})"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vhdx::guid::PARENT_LOCATOR_VHDX;
    use tempfile::TempDir;

    #[test]
    fn resolves_relative_before_absolute() {
        let dir = TempDir::new().unwrap();
        let parent = dir.path().join("base.vhdx");
        std::fs::write(&parent, b"dummy").unwrap();
        let child = dir.path().join("child.vhdx");

        let loc = ParentLocator {
            locator_type: PARENT_LOCATOR_VHDX,
            parent_linkage: Some([1u8; 16]),
            parent_linkage2: None,
            relative_path: Some("base.vhdx".into()),
            volume_path: None,
            absolute_win32_path: Some(r"Z:\nonexistent\base.vhdx".into()),
            entries: vec![],
        };

        let resolved = resolve_parent_path(&child, &loc).unwrap();
        assert_eq!(resolved, parent);
    }

    #[test]
    fn linkage_check_accepts_primary_or_secondary_and_rejects_mismatch() {
        let loc = ParentLocator {
            locator_type: PARENT_LOCATOR_VHDX,
            parent_linkage: Some([0xAAu8; 16]),
            parent_linkage2: Some([0xBBu8; 16]),
            relative_path: None,
            volume_path: None,
            absolute_win32_path: None,
            entries: vec![],
        };

        assert!(verify_parent_linkage(Path::new("c.vhdx"), &loc, [0xAAu8; 16]).is_ok());
        assert!(verify_parent_linkage(Path::new("c.vhdx"), &loc, [0xBBu8; 16]).is_ok());
        assert!(matches!(
            verify_parent_linkage(Path::new("c.vhdx"), &loc, [0xCCu8; 16]),
            Err(StorageError::ChainBroken { .. })
        ));
    }
}
