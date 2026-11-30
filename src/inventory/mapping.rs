use super::{FileKind, Inventory, InventoryError, Result, has_file_ancestor, paths};
use std::collections::BTreeMap;

/// Check the planner's proposed KTX2 writes (exact package ID, exact layout path)
/// and their declared companions against a complete scan of all selected packages.
/// This checks virtual names only; it neither validates texture contents nor
/// authorizes filesystem access from a saved inventory.
pub fn validate_overlay_mapping(
    inventory: &Inventory,
    replacements: &[(&str, &str)],
) -> Result<()> {
    // None denotes multiple possible source owners, never a chosen winner.
    let mut owners = BTreeMap::new();
    for (id, package) in &inventory.packages {
        if package.files.is_empty() {
            return Err(InventoryError::new(
                "mapping requires a fresh inventory with file records",
            )
            .in_package(id));
        }
        for path in package.files.keys() {
            owners
                .entry(paths::folded(path))
                .and_modify(|owner| *owner = None)
                .or_insert(Some((id.as_str(), path.as_str())));
        }
    }

    let mut writes = BTreeMap::new();
    let mut replacements = replacements.to_vec();
    replacements.sort_unstable();
    for (id, path) in replacements {
        let file = inventory
            .packages
            .get(id)
            .and_then(|p| p.files.get(path))
            .filter(|f| f.kind == FileKind::Ktx2)
            .ok_or_else(|| {
                InventoryError::at("replacement is not an inventoried KTX2", path).in_package(id)
            })?;
        let key = paths::folded(path);
        if owners.get(&key) != Some(&Some((id, path))) {
            return Err(InventoryError::at("ambiguous texture destination", path).in_package(id));
        }
        if writes.insert(key, (id, path)).is_some() {
            return Err(InventoryError::at("duplicate replacement", path).in_package(id));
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
                writes.insert(key, (id, sidecar));
            }
            _ => return Err(InventoryError::at("ambiguous texture sidecar", path).in_package(id)),
        }
    }
    for (key, (id, path)) in &writes {
        let directory_prefix = format!("{key}/");
        let has_descendant = owners
            .range(directory_prefix.clone()..)
            .next()
            .is_some_and(|(candidate, _)| candidate.starts_with(&directory_prefix));
        if has_file_ancestor(key, &owners) || has_descendant {
            return Err(
                InventoryError::at("overlay file also maps to a directory", path).in_package(id),
            );
        }
    }
    Ok(())
}
