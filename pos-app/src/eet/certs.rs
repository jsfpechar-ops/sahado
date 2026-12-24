//! Certificate files uploaded through the admin page. Every upload gets its own
//! file, so the active and the rollback certificate never overwrite each other.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Deletes the uploaded `eet_*.p12` files in `dir` that are not listed in `keep`
/// and returns what was removed. Other files, such as the playground
/// certificates, are never touched.
pub fn prune_unreferenced(dir: &Path, keep: &[PathBuf]) -> std::io::Result<Vec<PathBuf>> {
    let keep: HashSet<PathBuf> = keep.iter().filter_map(|p| p.canonicalize().ok()).collect();
    let mut removed = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !(name.starts_with("eet_") && name.ends_with(".p12")) {
            continue;
        }
        let Ok(canonical) = path.canonicalize() else { continue };
        if keep.contains(&canonical) {
            continue;
        }
        std::fs::remove_file(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_only_uploaded_files_that_nothing_points_to() {
        let dir = std::env::temp_dir().join(format!("pos_certs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["eet_CZ1_1.p12", "eet_CZ1_2.p12", "eet_CZ1_3.p12", "CA_EET-Playground.p12", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let keep = [dir.join("eet_CZ1_3.p12"), dir.join("eet_CZ1_2.p12")];
        let removed = prune_unreferenced(&dir, &keep).unwrap();
        assert_eq!(removed, vec![dir.join("eet_CZ1_1.p12")]);
        assert!(dir.join("eet_CZ1_2.p12").exists());
        assert!(dir.join("eet_CZ1_3.p12").exists());
        assert!(dir.join("CA_EET-Playground.p12").exists());
        assert!(dir.join("notes.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_directory_is_an_error_not_a_panic() {
        let dir = std::env::temp_dir().join("pos_certs_does_not_exist_9f3a");
        assert!(prune_unreferenced(&dir, &[]).is_err());
    }
}
