use super::{InventoryError, Result, parse_manifest_fields, paths::root_spelling};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

const A320: &str = "fnx-aircraft-320";
const COMMON: &str = "fnx-aircraft-a32x-common";
const EXPANSION: &str = "fnx-aircraft-319-321";

pub(crate) fn optional_family(
    roots: &[super::Root],
) -> Option<([&super::Root; 2], Option<&super::Root>)> {
    if !is_family(roots) {
        return None;
    }
    let find = |id: &str| {
        roots.iter().find(|r| {
            r.spelling
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case(id))
        })
    };
    Some(([find(A320)?, find(COMMON)?], find(EXPANSION)))
}

pub(crate) fn is_optional_member(id: &str) -> bool {
    id.eq_ignore_ascii_case(EXPANSION)
}

fn member_id(name: &str) -> Option<&'static str> {
    [A320, COMMON, EXPANSION]
        .into_iter()
        .find(|id| id.eq_ignore_ascii_case(name))
}

pub(crate) fn secondary_fenix_member(path: &Path) -> bool {
    matches!(
        path.file_name()
            .and_then(|n| n.to_str())
            .and_then(member_id),
        Some(COMMON | EXPANSION)
    )
}

/// Return source roots in the selected installation (including linked package
/// folders). Inventory validates the manifests and layouts of these candidates.
pub fn discover_packages(selected: &Path) -> Result<Vec<PathBuf>> {
    let (paths, missing) = discover_available(selected)?;
    match missing {
        Some(error) => Err(error),
        None => Ok(paths),
    }
}

// Recovery may match an older standalone record even if a required sibling is absent.
pub(crate) fn discover_available(
    selected: &Path,
) -> Result<(Vec<PathBuf>, Option<InventoryError>)> {
    let selected = root_spelling(selected)?;
    let Some(selected_id) = selected
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(member_id)
    else {
        return Ok((vec![selected], None));
    };
    let parent = selected
        .parent()
        .ok_or(InventoryError::new("missing package parent"))?;
    let read_error =
        |_| InventoryError::new("cannot list sibling packages").in_package(selected_id);
    let mut members = std::collections::BTreeMap::new();
    for entry in fs::read_dir(parent).map_err(read_error)? {
        let entry = entry.map_err(read_error)?;
        let Some(id) = entry.file_name().to_str().and_then(member_id) else {
            continue;
        };
        if members.insert(id, entry.path()).is_some() {
            return Err(InventoryError::new("ambiguous package identifier").in_package(id));
        }
        if !fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()) {
            return Err(InventoryError::new("cannot open family package directory").in_package(id));
        }
    }
    let missing = |id| InventoryError::new("required Fenix package is missing").in_package(id);
    if !members.contains_key(selected_id) {
        return Err(missing(selected_id));
    }
    let incomplete = [A320, COMMON]
        .into_iter()
        .find(|id| !members.contains_key(id))
        .map(missing);
    Ok((members.into_values().collect(), incomplete))
}

pub(super) fn is_family(roots: &[super::paths::Root]) -> bool {
    let Some(first) = roots.first() else {
        return false;
    };
    let mut base = false;
    let mut common = false;
    for root in roots {
        let path = &root.spelling;
        if path.parent() != first.spelling.parent() {
            return false;
        }
        match path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(member_id)
        {
            Some(A320) => base = true,
            Some(COMMON) => common = true,
            Some(EXPANSION) => (),
            _ => return false,
        }
    }
    base && common
}

pub(super) fn validate_manifest(id: &str, text: &str, version: &str) -> Result<()> {
    #[derive(Deserialize)]
    struct Identity {
        creator: String,
        content_type: String,
        title: String,
    }
    let manifest: Identity = parse_manifest_fields(text)?;
    let title_has = |word: &str| {
        manifest
            .title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|token| token.eq_ignore_ascii_case(word))
    };
    let declared_member = match (
        title_has("A320"),
        title_has("A32X") && title_has("Common"),
        title_has("A319") && title_has("A321"),
    ) {
        (true, false, false) => Some(A320),
        (false, true, false) => Some(COMMON),
        (false, false, true) => Some(EXPANSION),
        _ => None,
    };
    if declared_member != member_id(id)
        || !manifest
            .creator
            .trim()
            .eq_ignore_ascii_case("Fenix Simulations")
        || !manifest
            .content_type
            .trim()
            .eq_ignore_ascii_case("AIRCRAFT")
    {
        return Err(InventoryError::at(
            "manifest does not identify the expected Fenix family member",
            "manifest.json",
        ));
    }
    if !version
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err(InventoryError::at(
            "invalid Fenix package version",
            "manifest.json",
        ));
    }
    Ok(())
}
