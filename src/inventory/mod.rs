//! Local, read-only inventory of explicitly selected MSFS package layouts.
mod paths;

pub use paths::{open_source_file, validate_roots, validate_virtual_path};

use crate::models::{
    Dimensions, FileKind, Inventory, PackageInventory, SCHEMA_VERSION, SourceFile, Texture,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub type Result<T> = std::result::Result<T, InventoryError>;

/// Display and Debug are safe for public diagnostics. Only the local UI
/// should display the optional package identifier and relative path.
pub struct InventoryError {
    reason: &'static str,
    pub local_package: Option<String>,
    pub local_path: Option<String>,
}

impl InventoryError {
    fn new(reason: &'static str) -> Self {
        Self {
            reason,
            local_package: None,
            local_path: None,
        }
    }

    fn at(reason: &'static str, path: &str) -> Self {
        Self {
            local_path: Some(path.into()),
            ..Self::new(reason)
        }
    }

    fn in_package(mut self, id: &str) -> Self {
        self.local_package = Some(id.into());
        self
    }
}

impl fmt::Display for InventoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)
    }
}
impl fmt::Debug for InventoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
impl std::error::Error for InventoryError {}

#[derive(Deserialize)]
struct Manifest {
    package_version: String,
}
#[derive(Deserialize)]
struct Layout {
    content: Vec<LayoutEntry>,
}
#[derive(Deserialize)]
struct LayoutEntry {
    path: String,
    size: u64,
}

fn parse_metadata<T: serde::de::DeserializeOwned>(bytes: &[u8], path: &str) -> Result<T> {
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
        .map_err(|_| InventoryError::at("invalid package JSON or missing required field", path))
}

#[derive(PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: u64,
}

impl Stamp {
    fn from_metadata(meta: Metadata, path: &str) -> Result<Self> {
        if !meta.is_file() {
            return Err(InventoryError::at(
                "source entry is not a regular file",
                path,
            ));
        }
        Ok(Self {
            size: meta.len(),
            modified: meta
                .modified()
                .map_err(|_| InventoryError::at("cannot read source modification time", path))?,
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            },
            #[cfg(windows)]
            created: {
                use std::os::windows::fs::MetadataExt;
                meta.creation_time()
            },
        })
    }

    fn read(root: &Path, path: &str) -> Result<Self> {
        let file = paths::resolve_file(root, path)?;
        Self::from_metadata(
            fs::metadata(file)
                .map_err(|_| InventoryError::at("cannot inspect source file", path))?,
            path,
        )
    }
}

fn changed(path: &str) -> InventoryError {
    InventoryError::at("source file changed during inventory", path)
}

fn kind(path: &str) -> FileKind {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".ktx2.json") || lower.ends_with(".dds.json") {
        return FileKind::Sidecar;
    }
    match lower.rsplit_once('.').map(|(_, ext)| ext) {
        Some("ktx2") => FileKind::Ktx2,
        Some("dds") => FileKind::Dds,
        Some("gltf" | "glb" | "cfg" | "xml") => FileKind::Anchor,
        _ => FileKind::Other,
    }
}

const CHUNK: usize = 64 * 1024;
const METADATA_LIMIT: u64 = 64 * 1024 * 1024;

/// Hash everything; retain only the metadata bytes that the scan consumes.
fn read_file(
    root: &Path,
    path: &str,
    before: &Stamp,
    kind: FileKind,
    on_chunk: &mut impl FnMut(&str, usize),
) -> Result<(SourceFile, Vec<u8>)> {
    let capture = match kind {
        FileKind::Layout | FileKind::Manifest if before.size > METADATA_LIMIT => {
            return Err(InventoryError::at(
                "package metadata exceeds 64 MiB limit",
                path,
            ));
        }
        FileKind::Layout | FileKind::Manifest => before.size as usize,
        FileKind::Ktx2 => 80,
        _ => 0,
    };
    let opened = paths::resolve_file(root, path)?;
    let mut file =
        File::open(opened).map_err(|_| InventoryError::at("cannot open source file", path))?;
    let check = |file: &File| {
        let meta = file
            .metadata()
            .map_err(|_| InventoryError::at("cannot inspect open source file", path))?;
        if Stamp::from_metadata(meta, path)? != *before {
            return Err(changed(path));
        }
        Ok(())
    };
    check(&file)?;
    let mut bytes = Vec::new();
    let mut sha = Sha256::new();
    let mut size = 0;
    let mut buf = [0; CHUNK];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|_| InventoryError::at("cannot read source file", path))?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > before.size {
            return Err(changed(path));
        }
        bytes.extend_from_slice(&buf[..n.min(capture - bytes.len())]);
        sha.update(&buf[..n]);
        on_chunk(path, n);
    }
    if size != before.size {
        return Err(changed(path));
    }
    check(&file)?;
    Ok((
        SourceFile {
            kind,
            size,
            sha256: format!("{:x}", sha.finalize()),
            sidecar: None,
        },
        bytes,
    ))
}

fn raw_texture(header: &[u8], path: &str) -> Result<Texture> {
    let h: &[u8; 80] = header
        .try_into()
        .map_err(|_| InventoryError::at("truncated KTX2 header", path))?;
    if !h.starts_with(b"\xABKTX 20\xBB\r\n\x1A\n") {
        return Err(InventoryError::at("invalid KTX2 identifier", path));
    }
    let word = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
    Ok(Texture {
        dimensions: Dimensions {
            width: word(20),
            height: word(24),
        },
        mip_count: word(40),
        vk_format: word(12),
    })
}

struct Package {
    root: PathBuf,
    stamps: BTreeMap<String, Stamp>,
    // Preserve exact layout spelling when pairing a sidecar on any host.
    paths: BTreeMap<String, String>,
    inventory: PackageInventory,
}

impl Package {
    fn prepare(root: PathBuf, on_chunk: &mut impl FnMut(&str, usize)) -> Result<Self> {
        let mut files = BTreeMap::new();
        let mut stamps = BTreeMap::new();
        let mut metadata = |path: &str, kind| {
            let stamp = Stamp::read(&root, path)?;
            let (record, bytes) = read_file(&root, path, &stamp, kind, on_chunk)?;
            files.insert(path.to_owned(), record);
            stamps.insert(path.to_owned(), stamp);
            Ok(bytes)
        };
        let manifest: Manifest = parse_metadata(
            &metadata("manifest.json", FileKind::Manifest)?,
            "manifest.json",
        )?;
        if manifest.package_version.trim().is_empty() {
            return Err(InventoryError::at("empty package version", "manifest.json"));
        }
        let layout: Layout =
            parse_metadata(&metadata("layout.json", FileKind::Layout)?, "layout.json")?;
        let mut paths = BTreeMap::new();
        for entry in layout.content {
            validate_virtual_path(&entry.path)?;
            let key = paths::folded(&entry.path);
            if paths.contains_key(&key)
                || matches!(key.as_str(), "MANIFEST.JSON" | "LAYOUT.JSON")
                    && !files.contains_key(&entry.path)
            {
                return Err(InventoryError::at(
                    "case-insensitive layout path collision",
                    &entry.path,
                ));
            }
            let stamp = Stamp::read(&root, &entry.path)?;
            if stamp.size != entry.size {
                return Err(InventoryError::at(
                    "file size differs from layout",
                    &entry.path,
                ));
            }
            // Do not replace the original stamp if the layout lists its own metadata.
            stamps.entry(entry.path.clone()).or_insert(stamp);
            paths.insert(key, entry.path);
        }
        Ok(Self {
            root,
            stamps,
            paths,
            inventory: PackageInventory {
                package_version: manifest.package_version,
                textures: BTreeMap::new(),
                files,
            },
        })
    }

    fn hash_entries(&mut self, on_chunk: &mut impl FnMut(&str, usize)) -> Result<()> {
        for (path, stamp) in &self.stamps {
            if self.inventory.files.contains_key(path) {
                continue;
            }
            let kind = kind(path);
            let (mut record, bytes) = read_file(&self.root, path, stamp, kind, on_chunk)?;
            if matches!(kind, FileKind::Ktx2 | FileKind::Dds) {
                let companion = format!("{}.JSON", paths::folded(path));
                record.sidecar = self.paths.get(&companion).cloned();
            }
            if kind == FileKind::Ktx2 {
                let header = raw_texture(&bytes, path)?;
                self.inventory.textures.insert(path.clone(), header);
            }
            self.inventory.files.insert(path.clone(), record);
        }
        Ok(())
    }

    fn check_stamps(&self, selected: &Path) -> Result<()> {
        if fs::canonicalize(selected).ok().as_ref() != Some(&self.root) {
            return Err(InventoryError::new("selected package root changed"));
        }
        for (path, stamp) in &self.stamps {
            if Stamp::read(&self.root, path)? != *stamp {
                return Err(changed(path));
            }
        }
        Ok(())
    }
}

fn scan(sources: &[PathBuf], mut on_chunk: impl FnMut(&str, usize)) -> Result<Inventory> {
    let roots = paths::checked_sources(sources, &[])?;
    let mut identifiers = BTreeSet::new();
    let mut destinations = BTreeSet::from(["MANIFEST.JSON".into(), "LAYOUT.JSON".into()]);
    let mut selected = Vec::new();
    for (spelling, root) in roots {
        let id = spelling
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(InventoryError::new("missing package folder identifier"))?;
        validate_virtual_path(id)?;
        if !identifiers.insert(paths::folded(id)) {
            return Err(InventoryError::new("ambiguous package identifier").in_package(id));
        }
        let package = Package::prepare(root, &mut on_chunk).map_err(|e| e.in_package(id))?;
        for (key, path) in &package.paths {
            if !destinations.insert(key.clone())
                && !matches!(key.as_str(), "MANIFEST.JSON" | "LAYOUT.JSON")
            {
                return Err(InventoryError::at(
                    "ambiguous virtual destination across packages",
                    path,
                )
                .in_package(id));
            }
        }
        selected.push((id.to_owned(), spelling, package));
    }
    for (id, _, package) in &mut selected {
        for (key, path) in &package.paths {
            if key
                .match_indices('/')
                .any(|(i, _)| destinations.contains(&key[..i]))
            {
                return Err(
                    InventoryError::at("layout file also maps to a directory", path).in_package(id),
                );
            }
        }
        package
            .hash_entries(&mut on_chunk)
            .map_err(|e| e.in_package(id))?;
    }
    let mut packages = BTreeMap::new();
    for (id, source, package) in selected {
        package
            .check_stamps(&source)
            .map_err(|e| e.in_package(&id))?;
        packages.insert(id, package.inventory);
    }
    // Ordered keys and JSON framing bind package IDs, paths, sizes and hashes
    // without ambiguous string concatenation or serializing absolute roots.
    let mut sha = Sha256::new();
    serde_json::to_writer(&mut sha, &packages)
        .map_err(|_| InventoryError::new("cannot fingerprint inventory"))?;
    Ok(Inventory {
        schema_version: SCHEMA_VERSION,
        source_fingerprint: format!("{:x}", sha.finalize()),
        packages,
    })
}

/// Inventory only the selected package folders and their layout-declared files.
/// The optional I/O limit is bytes per second, applied to every hashed chunk.
pub fn scan_packages(
    sources: &[PathBuf],
    bytes_per_second: Option<NonZeroU64>,
) -> Result<Inventory> {
    scan(sources, |_, n| {
        if let Some(rate) = bytes_per_second {
            std::thread::sleep(Duration::from_secs_f64(n as f64 / rate.get() as f64));
        }
    })
}

/// Call before consuming a plan and again before publishing staged output.
/// Rehash the selected files; a saved document cannot authorize file access.
pub fn revalidate_sources(
    sources: &[PathBuf],
    expected_fingerprint: &str,
    bytes_per_second: Option<NonZeroU64>,
) -> Result<()> {
    if scan_packages(sources, bytes_per_second)?.source_fingerprint != expected_fingerprint {
        return Err(InventoryError::new(
            "source fingerprint differs from approved snapshot",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
