use super::*;

// A linked expansion can resolve to a different volume. Remember both the
// selected sibling entry and its backing parent, as well as the surviving base pair.
#[derive(Serialize, Deserialize)]
pub(super) struct OptionalMember {
    bases: [(PathBuf, String); 2],
    entry: PathBuf,
    parent_identity: String,
}

impl OptionalMember {
    pub(super) fn record(roots: &[Root]) -> io::Result<Option<Self>> {
        let Some(([base, common], Some(expansion))) = inventory::optional_family(roots) else {
            return Ok(None);
        };
        let parent = expansion
            .existing
            .parent()
            .ok_or_else(|| invalid("missing expansion parent"))?;
        Ok(Some(Self {
            bases: [
                (base.existing.clone(), identity(&base.dir)?),
                (common.existing.clone(), identity(&common.dir)?),
            ],
            entry: expansion.spelling.clone(),
            parent_identity: identity(&Root::open(parent, false).map_err(local)?.dir)?,
        }))
    }

    pub(super) fn matches_family(&self, roots: &[Root]) -> io::Result<bool> {
        let Some((bases, _)) = inventory::optional_family(roots) else {
            return Ok(false);
        };
        for (root, (path, id)) in bases.iter().zip(&self.bases) {
            if &root.existing != path || &identity(&root.dir)? != id {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn absent_optional(
    id: &str,
    pkg: &Package,
    roots: &[Root],
    record: &Transaction,
) -> io::Result<bool> {
    if !inventory::is_optional_member(id) {
        return Ok(false);
    }
    let Some((bases, None)) = inventory::optional_family(roots) else {
        return Ok(false);
    };
    let entry = bases[0].spelling.with_file_name(id);
    let parent = pkg
        .root
        .parent()
        .ok_or_else(|| invalid("missing expansion parent"))?;
    let parent = Root::open(parent, false).map_err(local)?;
    if let Some(proof) = &record.optional_member {
        if !proof.matches_family(roots)?
            || proof.entry != entry
            || identity(&parent.dir)? != proof.parent_identity
        {
            return Ok(false);
        }
    } else {
        // Old records can prove absence for ordinary siblings only.
        for base in bases {
            let Some(original) = record.packages.get(source_id(base).map_err(local)?) else {
                return Ok(false);
            };
            if base.existing.parent() != Some(&parent.existing)
                || original.root != base.existing
                || original.identity != identity(&base.dir)?
            {
                return Ok(false);
            }
        }
        if pkg.root.file_name() != Some(id.as_ref()) {
            return Ok(false);
        }
    }
    for path in [&entry, &pkg.root] {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Ok(_) => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

pub struct Retirement {
    pub id: String,
    pub summary: String,
}

pub fn review_retirement(source: &Path, cancelled: impl Fn() -> bool) -> io::Result<Retirement> {
    retirement(source, &state_path()?, None, &checked(&cancelled))
}

pub fn retire_previous(
    source: &Path,
    reviewed: &str,
    cancelled: impl Fn() -> bool,
) -> io::Result<()> {
    retirement(source, &state_path()?, Some(reviewed), &checked(&cancelled)).map(|_| ())
}

pub(super) fn retirement(
    source: &Path,
    state_path: &Path,
    reviewed: Option<&str>,
    check: &Check<'_>,
) -> io::Result<Retirement> {
    with_recovery_state(source, state_path, |roots, discovered, state, active| {
        let Some((name, mut record)) = active else {
            return staging::archive_unverified_preparation(
                source, roots, discovered, state, state_path, reviewed, check,
            );
        };
        let name = name.as_str();
        let swap = format!("{name}.swap");
        let pending: Option<serde_json::Value> = match state.open(&swap) {
            Ok(file) => Some(serde_json::from_reader(file)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let mut stale = Vec::new();
        let mut missing = Vec::new();
        let mut identities = BTreeMap::new();
        let mut summary = format!("Backup kept at {}.", record.backup.display());
        for (id, pkg) in &record.packages {
            check()?;
            let root = roots
                .iter()
                .find(|r| r.existing == pkg.root && r.spelling.file_name() == Some(id.as_ref()));
            let Some(root) = root else {
                if !absent_optional(id, pkg, roots, &record)? {
                    return Err(invalid(format!(
                        "select the original package set, including {id}"
                    )));
                }
                missing.push(id);
                stale.push(id.clone());
                summary.push_str(&format!(
                    "\n{id}: optional expansion is absent; archive only its previous record."
                ));
                continue;
            };
            root.check_location().map_err(local)?;
            let current = identity(&root.dir)?;
            if current == pkg.identity {
                summary.push_str(&format!("\n{id}: keep active for Restore originals."));
            } else {
                stale.push(id.clone());
                summary.push_str(&format!("\n{id}: archive the record for the previous folder; leave the reinstall untouched."));
            }
            #[cfg(target_os = "linux")]
            summary.push_str(&format!(
                " Retained files: {}.",
                swap::retention_path(&pkg.root).display()
            ));
            identities.insert(id, current);
        }
        if stale.is_empty() {
            return Err(invalid(
                "the installed folder identities still match; use Restore originals",
            ));
        }
        let mut archive_swap = false;
        if let Some(intent) = &pending {
            let package = intent["package"]
                .as_str()
                .ok_or_else(|| invalid("invalid recovery package"))?;
            let pkg = record
                .packages
                .get(package)
                .ok_or_else(|| invalid("unknown recovery package"))?;
            let path = intent["installed_path"]
                .as_str()
                .ok_or_else(|| invalid("missing recovery target"))?;
            let scratch = intent["scratch"]
                .as_str()
                .ok_or_else(|| invalid("missing recovery directory"))?;
            let location = pkg.root.join(path).with_file_name(scratch);
            #[cfg(target_os = "linux")]
            let location = if intent["external"] == true {
                swap::retention_path(&pkg.root).join(scratch)
            } else {
                location
            };
            summary.push_str(&format!(
                "\n{package}: recorded recovery location {}.",
                location.display()
            ));
            archive_swap = stale.iter().any(|id| id == package);
        }
        let archive = (&record, &pending);
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &(name, &archive, identities, &missing))?;
        let id = format!("{:x}", hash.finalize());
        if let Some(reviewed) = reviewed {
            if id != reviewed {
                return Err(invalid(
                    "installation or recovery record changed; review retirement again",
                ));
            }
            for root in roots {
                root.check_location().map_err(local)?;
            }
            check()?;
            for id in missing {
                if !absent_optional(id, &record.packages[id], roots, &record)? {
                    return Err(invalid(
                        "expansion availability changed; review retirement again",
                    ));
                }
            }
            // Archive first. After a crash either the original or the reduced
            // active record remains, and no interrupted swap metadata is lost.
            write_record(state, &format!("{id}.retired"), &archive)?;
            staging::mark_cleanup_only(state, name)?;
            if archive_swap {
                state.remove_file(swap)?;
                sync_dir(state)?;
            }
            record.packages.retain(|id, _| !stale.contains(id));
            if stale.iter().any(|id| inventory::is_optional_member(id)) {
                record.optional_member = None;
            }
            if record.packages.is_empty() {
                state.remove_file(name)?;
                sync_dir(state)?;
            } else {
                write_record(state, name, &record)?;
            }
        }
        Ok(Retirement { id, summary })
    })
}
