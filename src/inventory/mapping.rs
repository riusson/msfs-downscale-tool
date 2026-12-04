use super::{FileKind, Inventory, InventoryError, Result, has_file_ancestor, paths};
use std::collections::BTreeMap;

pub(crate) struct MappingBlocker {
    pub package: String,
    /// Proposed texture, even when its companion causes the conflict.
    pub path: String,
    pub reason: &'static str,
    conflicting_sidecar: Option<String>,
}

impl MappingBlocker {
    fn new(package: &str, path: &str, reason: &'static str) -> Self {
        Self {
            package: package.into(),
            path: path.into(),
            reason,
            conflicting_sidecar: None,
        }
    }
}

/// Check the planner's proposed texture writes (exact package ID, exact layout path)
/// and their declared companions against a complete scan of all selected packages.
/// This checks virtual names only; it neither validates texture contents nor
/// authorizes filesystem access from a saved inventory.
pub fn validate_overlay_mapping(
    inventory: &Inventory,
    replacements: &[(&str, &str)],
) -> Result<()> {
    if let Some(blocker) = overlay_mapping_blockers(inventory, replacements)?
        .into_iter()
        .next()
    {
        return Err(InventoryError {
            reason: blocker.reason,
            local_package: Some(blocker.package),
            local_path: Some(blocker.conflicting_sidecar.unwrap_or(blocker.path)),
        });
    }
    Ok(())
}

/// Collect conflicts in replacement order, followed by directory conflicts in
/// folded destination order. Check even packages without proposed writes.
pub(crate) fn overlay_mapping_blockers(
    inventory: &Inventory,
    replacements: &[(&str, &str)],
) -> Result<Vec<MappingBlocker>> {
    // None denotes multiple possible source owners, never a chosen winner.
    let mut owners = BTreeMap::new();
    for (id, package) in &inventory.packages {
        if package.files.is_empty() {
            return Err(InventoryError::new(
                "mapping requires a fresh inventory with file records",
            )
            .in_package(id));
        }
        for path in package.files.keys().chain(&package.missing) {
            owners
                .entry(paths::folded(path))
                .and_modify(|owner| *owner = None)
                .or_insert(Some((id.as_str(), path.as_str())));
        }
    }

    let mut writes = BTreeMap::new();
    let mut blockers = Vec::new();
    let mut replacements = replacements.to_vec();
    replacements.sort_unstable();
    for (id, path) in replacements {
        let mut block = |reason| blockers.push(MappingBlocker::new(id, path, reason));
        let Some(file) = inventory
            .packages
            .get(id)
            .and_then(|p| p.files.get(path))
            .filter(|f| matches!(f.kind, FileKind::Ktx2 | FileKind::Dds))
        else {
            block("replacement is not an inventoried texture");
            continue;
        };
        let key = paths::folded(path);
        if owners.get(&key) != Some(&Some((id, path))) {
            block("ambiguous texture destination");
            continue;
        }
        if writes.insert(key, (id, path, path)).is_some() {
            block("duplicate replacement");
            continue;
        }

        let expected = format!("{path}.json");
        let key = paths::folded(&expected);
        match (owners.get(&key), file.sidecar.as_deref()) {
            (None, None) => (),
            (Some(Some((owner, spelling))), Some(sidecar))
                if *owner == id
                    && *spelling == sidecar
                    && sidecar.eq_ignore_ascii_case(&expected) =>
            {
                writes.insert(key, (id, path, sidecar));
            }
            _ => block("ambiguous texture sidecar"),
        }
    }
    for (key, &(id, path, write)) in &writes {
        let directory_prefix = format!("{key}/");
        let has_descendant = owners
            .range(directory_prefix.clone()..)
            .next()
            .is_some_and(|(candidate, _)| candidate.starts_with(&directory_prefix));
        if has_file_ancestor(key, &owners) || has_descendant {
            let mut blocker =
                MappingBlocker::new(id, path, "overlay file also maps to a directory");
            blocker.conflicting_sidecar = (path != write).then(|| write.to_owned());
            blockers.push(blocker);
        }
    }
    Ok(blockers)
}
