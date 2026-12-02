use super::{InventoryError, Result};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

// Conservative Unicode comparison on all hosts, including multi-letter
// uppercase mappings (ß) and distinct uppercase forms with a common lower (K).
pub(crate) fn folded(name: &str) -> String {
    name.to_lowercase().to_uppercase()
}

fn valid_component(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = stem.to_uppercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || r#"\/:"<>|?*"#.contains(c))
        && !matches!(
            upper.as_str(),
            "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
        )
        && !upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

/// Validate the wire spelling before passing it to any host filesystem API.
pub fn validate_virtual_path(path: &str) -> Result<()> {
    if path.split('/').all(valid_component) {
        Ok(())
    } else {
        Err(InventoryError::new("unsafe virtual path"))
    }
}

pub(super) fn root_spelling(path: &Path) -> Result<PathBuf> {
    #[cfg(windows)]
    if path.has_root() != path.is_absolute()
        || matches!(path.components().next(), Some(Component::Prefix(_))) && !path.is_absolute()
    {
        return Err(InventoryError::new("root path is drive-relative"));
    }
    if path.as_os_str().is_empty()
        || path.components().any(|c| match c {
            Component::ParentDir => true,
            Component::Normal(name) => !name.to_str().is_some_and(valid_component),
            #[cfg(windows)]
            Component::Prefix(prefix) => {
                use std::path::Prefix::*;
                !matches!(
                    prefix.kind(),
                    Disk(_) | VerbatimDisk(_) | UNC(_, _) | VerbatimUNC(_, _)
                )
            }
            _ => false,
        })
    {
        return Err(InventoryError::new("unsafe root path"));
    }
    std::path::absolute(path).map_err(|_| InventoryError::new("cannot resolve root path"))
}

/// Resolve the existing prefix of a proposed directory. Do not treat a
/// dangling link or a non-directory ancestor as a not-yet-created directory.
pub(crate) fn resolved_root(path: &Path, allow_missing: bool) -> Result<(PathBuf, &Path)> {
    let mut ancestor = path;
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => break,
            Err(e) if allow_missing && e.kind() == ErrorKind::NotFound => {
                ancestor = ancestor
                    .parent()
                    .ok_or(InventoryError::new("no existing root ancestor"))?;
            }
            Err(_) => return Err(InventoryError::new("cannot inspect root directory")),
        }
    }
    let resolved = fs::canonicalize(ancestor)
        .map_err(|_| InventoryError::new("cannot resolve root directory"))?;
    if !resolved.is_dir() {
        return Err(InventoryError::new("root is not a directory"));
    }
    let suffix = path
        .strip_prefix(ancestor)
        .map_err(|_| InventoryError::new("invalid root ancestor"))?;
    Ok((resolved, suffix))
}

pub(super) fn folded_root(path: &Path) -> Result<PathBuf> {
    path.to_str()
        .map(|s| PathBuf::from(folded(s)))
        .ok_or(InventoryError::new("root path is not Unicode"))
}

/// Check selected packages and all proposed writable roots pairwise (in both
/// directions). Writable directories need not exist. This creates nothing.
pub fn validate_roots(sources: &[PathBuf], writable: &[PathBuf]) -> Result<()> {
    checked_sources(sources, writable).map(|_| ())
}

pub(super) fn checked_sources(
    sources: &[PathBuf],
    writable: &[PathBuf],
) -> Result<Vec<(PathBuf, PathBuf)>> {
    if sources.is_empty() {
        return Err(InventoryError::new("no source package selected"));
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    let mounts = (sources.len() > 1 || !writable.is_empty())
        .then(super::linux::Mounts::read)
        .transpose()?;
    #[cfg(target_os = "linux")]
    let mut backing: Vec<(&str, PathBuf)> = Vec::new();
    #[cfg(windows)]
    let mut local_roots = Vec::new();
    let mut result = Vec::new();
    for (i, path) in sources.iter().chain(writable).enumerate() {
        let spelling = root_spelling(path)?;
        let (mut resolved, missing) = resolved_root(&spelling, i >= sources.len())?;
        #[cfg(target_os = "linux")]
        if let Some(mounts) = &mounts {
            let current = mounts.backing_paths(&resolved, missing)?;
            for (device, path) in &current {
                if backing.iter().any(|(dev, other)| {
                    device == dev && (other.starts_with(path) || path.starts_with(other))
                }) {
                    return Err(InventoryError::new("source or writable roots overlap"));
                }
            }
            backing.extend(current);
        }
        #[cfg(windows)]
        if sources.len() > 1 || !writable.is_empty() {
            let local = super::windows::LocalRoot::new(&spelling, &resolved, missing)?;
            for other in &local_roots {
                if local.overlaps(other)? {
                    return Err(InventoryError::new("source or writable roots overlap"));
                }
            }
            local_roots.push(local);
        }
        resolved.extend(missing.components());
        let names = [folded_root(&spelling)?, folded_root(&resolved)?];
        for name in &names {
            if seen
                .iter()
                .any(|other| name.starts_with(other) || other.starts_with(name))
            {
                return Err(InventoryError::new("source or writable roots overlap"));
            }
        }
        seen.extend(names);
        if i < sources.len() {
            result.push((spelling, resolved));
        }
    }
    Ok(result)
}

pub(super) fn resolve_file(canonical_root: &Path, path: &str) -> Result<PathBuf> {
    validate_virtual_path(path)?;
    let candidate = canonical_root.join(path);
    let resolved = match fs::canonicalize(&candidate) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // Only a missing suffix below an in-package directory is optional.
            let (ancestor, suffix) =
                resolved_root(&candidate, true).map_err(|e| InventoryError::at(e.reason, path))?;
            if !ancestor.starts_with(canonical_root) {
                return Err(InventoryError::at(
                    "source file resolves outside package",
                    path,
                ));
            }
            if suffix.as_os_str().is_empty() {
                return Err(super::changed(path));
            }
            return Err(InventoryError::at(super::SOURCE_NOT_FOUND, path));
        }
        Err(_) => return Err(InventoryError::at("cannot resolve source file", path)),
    };
    // A case-insensitive comparison here would authorize a distinct sibling on Linux.
    if !resolved.starts_with(canonical_root) {
        return Err(InventoryError::at(
            "source file resolves outside package",
            path,
        ));
    }
    Ok(resolved)
}

/// Open a relative source entry read-only. A saved V1 path alone is not an
/// authorization to open it; build callers must also revalidate the snapshot.
pub fn open_source_file(root: &Path, path: &str) -> Result<fs::File> {
    let (root, _) = resolved_root(&root_spelling(root)?, false)?;
    open_resolved_source(&root, path)
}

pub(super) fn open_resolved_source(root: &Path, path: &str) -> Result<fs::File> {
    let resolved = resolve_file(root, path)?;
    if !resolved.is_file() {
        return Err(InventoryError::at(
            "source entry is not a regular file",
            path,
        ));
    }
    #[cfg(windows)]
    return super::windows::source_file(root, &resolved, path);
    #[cfg(not(windows))]
    fs::File::open(resolved).map_err(|_| InventoryError::at("cannot open source file", path))
}
