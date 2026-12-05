//! Restrictive permissions for secrets and state files.

use std::path::Path;

#[cfg(unix)]
pub fn restrict(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if path.exists() {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
}

#[cfg(not(unix))]
pub fn restrict(_path: &Path, _mode: u32) {}
