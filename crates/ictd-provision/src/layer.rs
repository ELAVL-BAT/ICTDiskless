//! Client L1 differencing VHDX path layout (§7, §9.8 step 3).

use std::path::{Path, PathBuf};

/// Returns `<clients_dir>\<client_id:04>\layer-<slug>-v<version:03>.vhdx`.
#[must_use]
pub fn client_layer_path(clients_dir: &Path, client_id: i64, slug: &str, version: i64) -> PathBuf {
    clients_dir
        .join(format!("{client_id:04}"))
        .join(format!("layer-{slug}-v{version:03}.vhdx"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_zero_padded_client_layer_path() {
        let path = client_layer_path(Path::new(r"D:\ICTDiskless\clients"), 7, "win11-edu", 2);
        assert_eq!(
            path,
            PathBuf::from(r"D:\ICTDiskless\clients\0007\layer-win11-edu-v002.vhdx")
        );
    }
}
