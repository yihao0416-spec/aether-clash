//! Data-root resolution.
//!
//! Order of preference:
//! 1. `<exe_dir>/data` (portable layout — the publish/ folder ships `data/cores/...`);
//! 2. `<exe_dir>/../data` (running from `publish/` next to the repo `data/`);
//! 3. `%LOCALAPPDATA%\AetherClash` (installed layout).

use std::path::PathBuf;

pub fn resolve_data_root() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));

    if let Some(dir) = &exe_dir {
        let portable = dir.join("data");
        if portable.join("cores").is_dir() {
            return portable;
        }
        if let Some(parent) = dir.parent() {
            let sibling = parent.join("data");
            if sibling.join("cores").is_dir() {
                return sibling;
            }
        }
    }

    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("AetherClash")
}

/// Parse `v1.19.35` / `1.19.35` / `1.19.35-beta.1` into `(major, minor, patch)`.
///
/// The pre-release suffix is ignored for ordering purposes: a stable release
/// outranks its own pre-releases (handled in [`semver_cmp`]).
pub fn parse_version(tag: &str) -> Option<(u64, u64, u64)> {
    let s = tag.trim().trim_start_matches(|c| c == 'v' || c == 'V');
    // Drop build metadata (`+…`) and the pre-release tail (`-…`).
    let s = s.split('+').next().unwrap_or(s);
    let core = s.split('-').next().unwrap_or(s);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Order two version tags. `None` sorts below any parseable version.
///
/// A tag with a pre-release suffix (`-beta.1`) sorts below the same numeric
/// version without one, matching SemVer 2.0.0 §11.
pub fn semver_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let pa = parse_version(a);
    let pb = parse_version(b);
    match (pa, pb) {
        (Some(x), Some(y)) => match x.cmp(&y) {
            Ordering::Equal => {
                let a_pre = has_prerelease(a);
                let b_pre = has_prerelease(b);
                // stable > pre-release
                b_pre.cmp(&a_pre)
            }
            other => other,
        },
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

fn has_prerelease(tag: &str) -> bool {
    let s = tag.trim().trim_start_matches(|c| c == 'v' || c == 'V');
    let s = s.split('+').next().unwrap_or(s);
    s.contains('-')
}

/// Directory name under `<data_root>/cores/` for a version tag.
pub fn version_dir_name(tag: &str) -> String {
    let trimmed = tag.trim();
    if trimmed.starts_with('v') || trimmed.starts_with('V') {
        format!("v{}", &trimmed[1..])
    } else {
        format!("v{trimmed}")
    }
}

/// Marker file written inside `<data_root>/cores/<version>/` when an installed
/// kernel failed to start / take over and must never be selected again.
pub const KERNEL_QUARANTINE_MARKER: &str = ".aether-quarantined";

/// Whether a `<data_root>/cores/<version>` directory has been quarantined after
/// a failed kernel update. Shared convention with `aether-service`'s scanner.
pub fn is_quarantined_kernel_dir(dir: &std::path::Path) -> bool {
    dir.join(KERNEL_QUARANTINE_MARKER).exists()
}

/// Highest-version `mihomo.exe` under `<data_root>/cores/<ver>/`.
///
/// Versions are compared numerically ([`semver_cmp`]), not lexicographically:
/// with a plain string sort `v1.19.9` would beat `v1.19.35` and the app would
/// keep launching the older kernel after an update. Directories carrying
/// [`KERNEL_QUARANTINE_MARKER`] are skipped so a failed update is not re-selected
/// on the next launch.
pub fn find_kernel(data_root: &std::path::Path) -> Option<PathBuf> {
    let cores = data_root.join("cores");
    let mut dirs: Vec<(String, PathBuf)> = std::fs::read_dir(&cores)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && !is_quarantined_kernel_dir(p))
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().into_owned();
            Some((name, p))
        })
        .collect();
    dirs.sort_by(|a, b| semver_cmp(&a.0, &b.0));
    dirs.into_iter()
        .rev()
        .map(|(_, d)| d.join("mihomo.exe"))
        .find(|p| p.is_file())
}

/// Version tag of the kernel binary at `exe` (its parent directory name), or
/// `None` when the path does not follow the `cores/<version>/` layout.
pub fn version_of_kernel_path(exe: &std::path::Path) -> Option<String> {
    let parent = exe.parent()?;
    let dir = parent.file_name()?.to_string_lossy().into_owned();
    let under_cores = parent
        .parent()
        .and_then(|p| p.file_name())
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("cores"));
    if under_cores && parse_version(&dir).is_some() {
        Some(dir)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn semver_orders_numerically_not_lexicographically() {
        // The bug this guards: plain string sort puts "v1.19.9" above "v1.19.35".
        assert_eq!(semver_cmp("v1.19.9", "v1.19.35"), Ordering::Less);
        assert_eq!(semver_cmp("v1.19.35", "v1.19.9"), Ordering::Greater);
        assert_eq!(semver_cmp("v1.19.35", "v1.19.35"), Ordering::Equal);
        assert_eq!(semver_cmp("v1.2.0", "v1.10.0"), Ordering::Less);
        assert_eq!(semver_cmp("v2.0.0", "v1.99.99"), Ordering::Greater);
        assert_eq!(semver_cmp("v1.19.35", "1.19.35"), Ordering::Equal);
    }

    #[test]
    fn prerelease_sorts_below_stable() {
        assert_eq!(semver_cmp("v1.19.35-beta.1", "v1.19.35"), Ordering::Less);
        assert_eq!(semver_cmp("v1.19.35", "v1.19.35-beta.1"), Ordering::Greater);
        assert_eq!(semver_cmp("v1.19.35-beta.1", "v1.19.34"), Ordering::Greater);
    }

    #[test]
    fn unparseable_tags_sort_below_parseable() {
        assert_eq!(semver_cmp("nightly", "v1.0.0"), Ordering::Less);
        assert_eq!(semver_cmp("v1.0.0", "nightly"), Ordering::Greater);
    }

    #[test]
    fn parse_version_handles_common_shapes() {
        assert_eq!(parse_version("v1.19.35"), Some((1, 19, 35)));
        assert_eq!(parse_version("1.19.35"), Some((1, 19, 35)));
        assert_eq!(parse_version("v1.19"), Some((1, 19, 0)));
        assert_eq!(parse_version("v2"), Some((2, 0, 0)));
        assert_eq!(parse_version("v1.19.35-beta.1"), Some((1, 19, 35)));
        assert_eq!(parse_version("v1.19.35+build7"), Some((1, 19, 35)));
        assert_eq!(parse_version("nightly"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn version_dir_name_normalises_the_v_prefix() {
        assert_eq!(version_dir_name("v1.19.35"), "v1.19.35");
        assert_eq!(version_dir_name("1.19.35"), "v1.19.35");
        assert_eq!(version_dir_name("V1.19.35"), "v1.19.35");
        assert_eq!(version_dir_name("  v1.20.0 "), "v1.20.0");
    }

    #[test]
    fn version_of_kernel_path_reads_the_parent_directory() {
        let p = std::path::Path::new("/data/cores/v1.19.35/mihomo.exe");
        assert_eq!(version_of_kernel_path(p).as_deref(), Some("v1.19.35"));
        let q = std::path::Path::new("/data/cores/mihomo.exe");
        assert_eq!(version_of_kernel_path(q), None);
    }

    #[test]
    fn version_of_kernel_path_requires_cores_layout() {
        assert_eq!(
            version_of_kernel_path(std::path::Path::new("/tmp/stage/v1.19.35/mihomo.exe")),
            None
        );
        assert_eq!(
            version_of_kernel_path(std::path::Path::new("/data/CORES/v1.19.35/mihomo.exe"))
                .as_deref(),
            Some("v1.19.35")
        );
    }

    #[test]
    fn find_kernel_skips_quarantined_versions() {
        let root = std::env::temp_dir().join(format!(
            "aether-paths-quarantine-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let old = root.join("cores").join("v1.19.35");
        let bad = root.join("cores").join("v1.19.36");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(old.join("mihomo.exe"), b"old").unwrap();
        std::fs::write(bad.join("mihomo.exe"), b"bad").unwrap();

        assert_eq!(find_kernel(&root), Some(bad.join("mihomo.exe")));
        assert!(!is_quarantined_kernel_dir(&bad));

        std::fs::write(bad.join(KERNEL_QUARANTINE_MARKER), b"failed to start").unwrap();
        assert!(is_quarantined_kernel_dir(&bad));
        assert_eq!(find_kernel(&root), Some(old.join("mihomo.exe")));

        std::fs::remove_file(bad.join(KERNEL_QUARANTINE_MARKER)).unwrap();
        assert_eq!(find_kernel(&root), Some(bad.join("mihomo.exe")));

        let _ = std::fs::remove_dir_all(&root);
    }
}
