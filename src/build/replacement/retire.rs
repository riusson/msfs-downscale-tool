use super::*;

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
    with_active(source, state_path, |roots, state, name, mut record| {
        let swap = format!("{name}.swap");
        let pending: Option<serde_json::Value> = match state.open(&swap) {
            Ok(file) => Some(serde_json::from_reader(file)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let mut stale = Vec::new();
        let mut identities = BTreeMap::new();
        let mut summary = format!("Backup kept at {}.", record.backup.display());
        for (id, pkg) in &record.packages {
            check()?;
            let root = roots
                .iter()
                .find(|r| r.existing == pkg.root && r.spelling.file_name() == Some(id.as_ref()))
                .ok_or_else(|| {
                    invalid(format!("select the original package set, including {id}"))
                })?;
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
        serde_json::to_writer(&mut hash, &(name, &archive, identities))?;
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
            // Archive first. After a crash either the original or the reduced
            // active record remains, and no interrupted swap metadata is lost.
            write_record(state, &format!("{id}.retired"), &archive)?;
            if archive_swap {
                state.remove_file(swap)?;
                sync_dir(state)?;
            }
            record.packages.retain(|id, _| !stale.contains(id));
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
