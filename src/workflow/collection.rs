//! Discover add-on groups without walking into packages or following a directory twice.
use super::*;
use crate::build::local;
use crate::inventory::{self, Root};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

#[derive(Debug, PartialEq, Eq)]
pub struct Collection {
    groups: BTreeMap<PathBuf, Vec<PathBuf>>,
    pub skipped: Vec<String>,
    sources: BTreeSet<PathBuf>,
    // Bind confirmation to directory identities as well as package contents.
    identities: BTreeMap<PathBuf, DirectoryId>,
}

#[cfg(unix)]
type DirectoryId = (u64, u64);
#[cfg(windows)]
type DirectoryId = (u64, [u8; 16]);

fn directory_id(path: &Path) -> io::Result<DirectoryId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path)?;
        Ok((m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use crate::inventory::windows::{directory, identity};
        identity(&directory(path)?)
    }
}

fn has_marker(path: &Path, name: &str) -> io::Result<bool> {
    match fs::symlink_metadata(path.join(name)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn package_group(path: &Path, actual: &Path) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let linked = discover_packages(path);
    // A Community link can supply the family name and siblings even when its
    // library target has another name. An arbitrary alias uses the actual name.
    let use_link = linked.as_ref().is_ok_and(|r| r.len() > 1)
        || path.file_name() == actual.file_name() && linked.is_ok();
    let (source, roots) = if use_link {
        (path, linked.map_err(local)?)
    } else {
        (actual, discover_packages(actual).map_err(local)?)
    };
    Ok((
        source.to_owned(),
        roots
            .iter()
            .map(fs::canonicalize)
            .collect::<io::Result<_>>()?,
    ))
}

pub fn discover(library: &Path, cancelled: impl Fn() -> bool) -> io::Result<Collection> {
    let mut found = Collection {
        groups: BTreeMap::new(),
        skipped: vec![],
        sources: BTreeSet::new(),
        identities: BTreeMap::new(),
    };
    let mut pending = vec![library.to_owned()];
    let mut visited = BTreeSet::new();
    let mut candidates = Vec::new();
    let check = || {
        if cancelled() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "discovery cancelled",
            ))
        } else {
            Ok(())
        }
    };
    while let Some(path) = pending.pop() {
        check()?;
        let mut inspect = || -> io::Result<_> {
            let actual = fs::canonicalize(&path)?;
            let identity = directory_id(&actual)?;
            let manifest = has_marker(&path, "manifest.json")?;
            let layout = has_marker(&path, "layout.json")?;
            if manifest || layout {
                found.sources.insert(actual.clone());
                found.identities.insert(path.clone(), identity);
            }
            if manifest && layout {
                let (source, resolved) = package_group(&path, &actual)?;
                for root in &resolved {
                    found.identities.insert(root.clone(), directory_id(root)?);
                }
                found.sources.extend(resolved.iter().cloned());
                candidates.push((source, resolved, path.clone()));
                return Ok(());
            }
            if !visited.insert(identity) {
                return Err(io::Error::other(format!(
                    "already visited {} (duplicate or cycle)",
                    actual.display()
                )));
            }
            if manifest || layout {
                found.skipped.push(format!(
                    "{}: missing {}",
                    path.display(),
                    if layout {
                        "manifest.json"
                    } else {
                        "layout.json"
                    }
                ));
            }
            let mut dirs = Vec::new();
            for entry in fs::read_dir(&path)? {
                check()?;
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        found
                            .skipped
                            .push(format!("{}: directory entry: {error}", path.display()));
                        continue;
                    }
                };
                match fs::metadata(entry.path()) {
                    Ok(m) if m.is_dir() => dirs.push(entry.path()),
                    Ok(_) => (),
                    Err(error) => found
                        .skipped
                        .push(format!("{}: {error}", entry.path().display())),
                }
            }
            dirs.sort_unstable_by(|a, b| b.cmp(a));
            pending.extend(dirs);
            Ok(())
        };
        if let Err(error) = inspect() {
            check()?;
            if path == library {
                return Err(error);
            }
            found.skipped.push(format!("{}: {error}", path.display()));
        }
    }
    // Claim families before individual members, regardless of enumeration order.
    candidates.sort_by(|(a, ar, ap), (b, br, bp)| {
        br.len().cmp(&ar.len()).then_with(|| (a, ap).cmp(&(b, bp)))
    });
    let mut claimed: BTreeSet<PathBuf> = BTreeSet::new();
    for (source, roots, path) in candidates {
        if roots.iter().any(|r| {
            claimed
                .iter()
                .any(|other| other.starts_with(r) || r.starts_with(other))
        }) {
            found.skipped.push(format!(
                "{}: duplicate, nested, or already included by related package discovery",
                path.display()
            ));
        } else {
            claimed.extend(roots.iter().cloned());
            found.groups.insert(source, roots);
        }
    }
    found.skipped.sort();
    Ok(found)
}

impl Collection {
    pub fn selections(&self, library: &Selection) -> Vec<Selection> {
        self.groups
            .keys()
            .enumerate()
            .map(|(index, source)| {
                let name = source.file_name().unwrap_or_default().to_string_lossy();
                Selection {
                    source: source.clone(),
                    output: library
                        .output
                        .join(format!("{}-{name}-{}", index + 1, library.cap)),
                    cap: library.cap,
                }
            })
            .collect()
    }

    fn sources(&self) -> Vec<PathBuf> {
        self.sources
            .iter()
            .filter(|p| !p.ancestors().skip(1).any(|a| self.sources.contains(a)))
            .cloned()
            .collect()
    }

    pub fn guard(&self, library: &Selection) -> io::Result<Guard<'_>> {
        let logs = crate::build::log_directory()?;
        let writes = [
            library.output.clone(),
            logs.with_file_name("replacements"),
            logs,
        ];
        validate_roots(std::slice::from_ref(&library.source), &writes).map_err(local)?;
        let protected = if self.sources.is_empty() {
            vec![]
        } else {
            inventory::checked_sources(
                &self.sources(),
                &inventory::writable_roots(&writes).map_err(local)?,
            )
            .map_err(local)?
        };
        Ok(Guard {
            collection: self,
            protected,
        })
    }

    pub(crate) fn check_group(&self, selection: &Selection) -> io::Result<()> {
        let current = selection
            .sources()?
            .iter()
            .map(fs::canonicalize)
            .collect::<io::Result<Vec<_>>>()?;
        if self.groups.get(&selection.source) != Some(&current) {
            return Err(io::Error::other(
                "package links or related packages changed; preview again",
            ));
        }
        for root in current {
            if self.identities.get(&root) != Some(&directory_id(&root)?) {
                return Err(io::Error::other(
                    "package folder was replaced; preview again",
                ));
            }
        }
        Ok(())
    }
}

/// Hold resolved source directories throughout a preview or a confirmed run.
pub struct Guard<'a> {
    pub(crate) collection: &'a Collection,
    pub(crate) protected: Vec<Root>,
}

impl Guard<'_> {
    pub fn build(
        &self,
        selection: &Selection,
        reviewed: &str,
        checkpoint: impl Fn(crate::build::BuildPhase) -> bool,
    ) -> io::Result<BuildReport> {
        self.collection.check_group(selection)?;
        crate::build::build_in_collection(
            &selection.sources()?,
            &self.protected,
            (selection.cap, reviewed),
            &selection.output,
            &selection.output.with_file_name(".msfs-downscale-staging"),
            checkpoint,
        )
    }

    pub fn check_paths(&self, selection: &Selection, replace: bool) -> io::Result<()> {
        self.collection.check_group(selection)?;
        let work = selection.output.with_file_name(".msfs-downscale-staging");
        if replace {
            crate::build::replacement::check_collection_paths(&self.protected, selection)
        } else {
            inventory::check_writes(
                &self.protected,
                &inventory::writable_roots(&[selection.output.clone(), work]).map_err(local)?,
            )
            .map_err(local)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic_package::Fixture;

    #[test]
    fn a_discovered_family_claims_its_members_once_and_binds_the_preview_to_them() {
        let fixture = Fixture::new();
        let library = fixture.0.join("library");
        let base = fixture.package("library/category/fnx-aircraft-320", &[]);
        let common = fixture.package("library/category/fnx-aircraft-a32x-common", &[]);
        fixture.package("library/category/fnx-aircraft-319-321", &[]);
        fixture.package("library/category/fnx-aircraft-320/nested", &[]);
        let found = discover(&library, || false).unwrap();
        let selection = Selection {
            source: base.clone(),
            output: fixture.0.join("out"),
            cap: 2048,
        };
        assert_eq!(found.groups.len(), 1);
        assert_eq!(found.groups[&base].len(), 3);
        assert_eq!(found.skipped.len(), 2);
        found.check_group(&selection).unwrap();
        fs::rename(&common, library.join("old-common")).unwrap();
        fixture.package("library/category/fnx-aircraft-a32x-common", &[]);
        assert!(found.check_group(&selection).is_err());
        assert_eq!(
            discover(&library, || true).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
