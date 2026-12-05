//! Local, read-only inventory of explicitly selected MSFS package layouts.
mod discovery;
pub use discovery::discover_packages;
pub(crate) use discovery::{
    discover_available, is_optional_member, optional_family, secondary_fenix_member,
};
#[cfg(target_os = "linux")]
pub(crate) mod linux;
mod mapping;
mod paths;
#[cfg(windows)]
pub(crate) mod windows;

pub(crate) use mapping::overlay_mapping_blockers;
pub use mapping::validate_overlay_mapping;
#[cfg(target_os = "linux")]
pub(crate) use paths::check_retention_writes;
pub(crate) use paths::folded;
pub(crate) use paths::{
    Root, check_disjoint, check_root_pairs, check_writes, checked_sources, same_directory,
    source_roots, writable_roots,
};
pub use paths::{open_source_file, validate_roots, validate_virtual_path};

use crate::models::{
    Dimensions, FileKind, Inventory, PackageInventory, SCHEMA_VERSION, SourceFile, Texture,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{File, Metadata};
use std::io::Read;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub type Result<T> = std::result::Result<T, InventoryError>;
const SOURCE_NOT_FOUND: &str = "source file not found";

/// Display and Debug are safe for public diagnostics. Only the local UI
/// should display the optional package identifier and relative path.
pub struct InventoryError {
    reason: &'static str,
    pub local_package: Option<String>,
    pub local_path: Option<String>,
}

impl InventoryError {
    /// Include private package-relative context for local user interfaces.
    pub fn local_detail(&self) -> String {
        match (&self.local_package, &self.local_path) {
            (Some(id), Some(path)) => format!("{id}/{path}: {self}"),
            (Some(id), None) => format!("{id}: {self}"),
            (_, Some(path)) => format!("{path}: {self}"),
            _ => self.to_string(),
        }
    }

    pub(crate) fn new(reason: &'static str) -> Self {
        Self {
            reason,
            local_package: None,
            local_path: None,
        }
    }

    pub(crate) fn at(reason: &'static str, path: &str) -> Self {
        Self {
            local_path: Some(path.into()),
            ..Self::new(reason)
        }
    }

    pub(crate) fn in_package(mut self, id: &str) -> Self {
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
    content: Vec<Object<LayoutEntry>>,
}
// Serde's derived struct decoder also accepts positional arrays. Package
// metadata uses named fields (including in each layout row).
struct Object<T>(T);
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        struct Visitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Visitor<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object with named fields")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                map: M,
            ) -> std::result::Result<Self::Value, M::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        de.deserialize_map(Visitor(std::marker::PhantomData))
    }
}
#[derive(Deserialize)]
struct LayoutEntry {
    path: String,
    size: u64,
}

pub(crate) fn source_manifest_text(bytes: &[u8]) -> Result<&str> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| InventoryError::at("invalid UTF-8", "manifest.json"))?;
    if !text.trim_start().starts_with('{') {
        return Err(InventoryError::at(
            "expected a JSON object",
            "manifest.json",
        ));
    }
    Ok(text)
}

fn parse_manifest_fields<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|_| {
        InventoryError::at(
            "invalid package JSON or missing required field",
            "manifest.json",
        )
    })
}

fn parse_layout(bytes: &[u8]) -> Result<Layout> {
    serde_json::from_slice::<Object<Layout>>(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
        .map(|layout| layout.0)
        .map_err(|_| {
            InventoryError::at(
                "invalid package JSON or missing required field",
                "layout.json",
            )
        })
}

#[derive(PartialEq, Eq)]
struct Signature {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Signature {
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
        })
    }
}

struct Stamp {
    signature: Signature,
    #[cfg(windows)]
    file: File,
}

impl Stamp {
    fn read(root: &Root, path: &str) -> Result<Self> {
        let file = root.source_file(path)?;
        let meta = file.metadata();
        let meta = meta.map_err(|_| InventoryError::at("cannot inspect source file", path))?;
        Ok(Self {
            signature: Signature::from_metadata(meta, path)?,
            #[cfg(windows)]
            file,
        })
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

// Both generated metadata files occupy the package root even if unlisted.
fn has_file_ancestor<T>(key: &str, files: &BTreeMap<String, T>) -> bool {
    key.match_indices('/').any(|(end, _)| {
        let parent = &key[..end];
        matches!(parent, "MANIFEST.JSON" | "LAYOUT.JSON") || files.contains_key(parent)
    })
}

const CHUNK: usize = 64 * 1024;
pub(crate) const METADATA_LIMIT: u64 = 64 * 1024 * 1024;
const TITLE_LIMIT_CHARS: usize = 256;

fn display_title<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<Option<String>, D::Error> {
    use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};

    struct Title;
    impl<'de> Visitor<'de> for Title {
        type Value = Option<String>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a package title")
        }

        fn visit_str<E>(self, text: &str) -> std::result::Result<Self::Value, E> {
            let mut title: String = text
                .split_whitespace()
                .flat_map(|word| word.chars().chain(std::iter::once(' ')))
                .take(TITLE_LIMIT_CHARS)
                .collect();
            if title.ends_with(' ') {
                title.pop();
            }
            Ok((!title.is_empty()).then_some(title))
        }

        fn visit_map<A: MapAccess<'de>>(
            self,
            map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            IgnoredAny.visit_map(map).map(|_| None)
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            IgnoredAny.visit_seq(seq).map(|_| None)
        }
        fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
            Ok(None)
        }
    }
    de.deserialize_any(Title)
}

/// Read a display label without authorizing any texture or overlay path.
pub fn package_title(root: &Path) -> Result<Option<String>> {
    let path = "manifest.json";
    let mut bytes = Vec::new();
    open_source_file(root, path)?
        .take(METADATA_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| InventoryError::at("cannot read source file", path))?;
    if bytes.len() as u64 > METADATA_LIMIT {
        return Err(InventoryError::at(
            "package metadata exceeds 64 MiB limit",
            path,
        ));
    }
    #[derive(Deserialize)]
    struct Label {
        #[serde(default, deserialize_with = "display_title")]
        title: Option<String>,
    }
    let label: Label = parse_manifest_fields(source_manifest_text(&bytes)?)?;
    Ok(label.title)
}

/// Hash everything; retain only the metadata bytes that the scan consumes.
fn read_file(
    root: &Root,
    path: &str,
    before: &Stamp,
    kind: FileKind,
    on_chunk: &mut impl FnMut(&str, usize) -> Result<()>,
) -> Result<(SourceFile, Vec<u8>)> {
    read_observed(root, path, before, kind, on_chunk, |_| Ok(()))
}

fn read_observed(
    _root: &Root,
    path: &str,
    before: &Stamp,
    kind: FileKind,
    on_chunk: &mut impl FnMut(&str, usize) -> Result<()>,
    inspect: impl FnOnce(&File) -> Result<()>,
) -> Result<(SourceFile, Vec<u8>)> {
    let capture = match kind {
        FileKind::Layout | FileKind::Manifest if before.signature.size > METADATA_LIMIT => {
            return Err(InventoryError::at(
                "package metadata exceeds 64 MiB limit",
                path,
            ));
        }
        FileKind::Layout | FileKind::Manifest => before.signature.size as usize,
        FileKind::Ktx2 => 80,
        _ => 0,
    };
    #[cfg(not(windows))]
    let opened = _root.source_file(path)?;
    #[cfg(not(windows))]
    let file = &opened;
    #[cfg(windows)]
    let file = &before.file;
    let check = || {
        let meta = file
            .metadata()
            .map_err(|_| InventoryError::at("cannot inspect open source file", path))?;
        if Signature::from_metadata(meta, path)? != before.signature {
            return Err(changed(path));
        }
        Ok(())
    };
    check()?;
    let mut bytes = Vec::new();
    let mut sha = Sha256::new();
    let mut size = 0;
    let mut buf = [0; CHUNK];
    let mut reader = file;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|_| InventoryError::at("cannot read source file", path))?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > before.signature.size {
            return Err(changed(path));
        }
        bytes.extend_from_slice(&buf[..n.min(capture - bytes.len())]);
        sha.update(&buf[..n]);
        on_chunk(path, n)?;
    }
    if size != before.signature.size {
        return Err(changed(path));
    }
    if matches!(kind, FileKind::Ktx2 | FileKind::Dds | FileKind::Sidecar) {
        inspect(file)?;
    }
    check()?;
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

struct Package<'a> {
    root: &'a Root,
    stamps: BTreeMap<String, Stamp>,
    // Preserve exact layout spelling when pairing a sidecar on any host.
    paths: BTreeMap<String, String>,
    inventory: PackageInventory,
}

impl<'a> Package<'a> {
    fn prepare(
        root: &'a Root,
        family_member: Option<&str>,
        on_chunk: &mut impl FnMut(&str, usize) -> Result<()>,
    ) -> Result<Self> {
        let mut files = BTreeMap::new();
        let mut stamps = BTreeMap::new();
        let mut metadata = |path: &str, kind| {
            let stamp = Stamp::read(root, path)?;
            let (record, bytes) = read_file(root, path, &stamp, kind, on_chunk)?;
            files.insert(path.to_owned(), record);
            stamps.insert(path.to_owned(), stamp);
            Ok(bytes)
        };
        let manifest: Manifest = {
            let bytes = metadata("manifest.json", FileKind::Manifest)?;
            let text = source_manifest_text(&bytes)?;
            let manifest: Manifest = parse_manifest_fields(text)?;
            if let Some(id) = family_member {
                discovery::validate_manifest(id, text, &manifest.package_version)?;
            }
            manifest
        };
        if manifest.package_version.trim().is_empty() {
            return Err(InventoryError::at("empty package version", "manifest.json"));
        }
        let layout = parse_layout(&metadata("layout.json", FileKind::Layout)?)?;
        if family_member.is_some() && layout.content.is_empty() {
            return Err(InventoryError::at(
                "empty Fenix package layout",
                "layout.json",
            ));
        }
        let mut paths = BTreeMap::new();
        for Object(entry) in &layout.content {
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
            paths.insert(key, entry.path.clone());
        }
        for (key, path) in &paths {
            if has_file_ancestor(key, &paths) {
                return Err(InventoryError::at(
                    "layout file also maps to a directory",
                    path,
                ));
            }
        }
        let mut missing = BTreeSet::new();
        for Object(entry) in layout.content {
            let stamp = match Stamp::read(root, &entry.path) {
                Err(error) if error.reason == SOURCE_NOT_FOUND => {
                    if stamps.contains_key(&entry.path) {
                        return Err(changed(&entry.path));
                    }
                    missing.insert(entry.path);
                    continue;
                }
                result => result?,
            };
            if stamp.signature.size != entry.size {
                return Err(InventoryError::at(
                    "file size differs from layout",
                    &entry.path,
                ));
            }
            // Do not replace the original stamp if the layout lists its own metadata.
            stamps.entry(entry.path).or_insert(stamp);
        }
        Ok(Self {
            root,
            stamps,
            paths,
            inventory: PackageInventory {
                required_dependency: family_member.is_some(),
                package_version: manifest.package_version,
                textures: BTreeMap::new(),
                files,
                missing,
            },
        })
    }

    fn hash_entries(
        &mut self,
        on_chunk: &mut impl FnMut(&str, usize) -> Result<()>,
        mut inspect: impl FnMut(&str, FileKind, &File) -> Result<()>,
    ) -> Result<()> {
        for (path, stamp) in &self.stamps {
            if self.inventory.files.contains_key(path) {
                continue;
            }
            let kind = kind(path);
            let (mut record, bytes) =
                read_observed(self.root, path, stamp, kind, on_chunk, |file| {
                    inspect(path, kind, file)
                })?;
            if matches!(kind, FileKind::Ktx2 | FileKind::Dds) {
                let companion = format!("{path}.json");
                record.sidecar = self
                    .paths
                    .get(&paths::folded(&companion))
                    .filter(|name| name.eq_ignore_ascii_case(&companion))
                    .cloned();
            }
            if kind == FileKind::Ktx2 {
                let header = raw_texture(&bytes, path)?;
                self.inventory.textures.insert(path.clone(), header);
            }
            self.inventory.files.insert(path.clone(), record);
        }
        Ok(())
    }

    fn check_stamps(&self, cancelled: &impl Fn() -> bool) -> Result<()> {
        for path in &self.inventory.missing {
            if cancelled() {
                return Err(InventoryError::at("build cancelled", path));
            }
            match self.root.source_file(path) {
                Err(error) if error.reason == SOURCE_NOT_FOUND => (),
                Err(error) => return Err(error),
                Ok(_) => return Err(changed(path)),
            }
        }
        for (path, stamp) in &self.stamps {
            if cancelled() {
                return Err(InventoryError::at("build cancelled", path));
            }
            let current = Stamp::read(self.root, path)?;
            if current.signature != stamp.signature {
                return Err(changed(path));
            }
            #[cfg(windows)]
            {
                let id = |f: &File| {
                    windows::identity(f)
                        .map_err(|_| InventoryError::at("cannot identify source file", path))
                };
                if id(&current.file)? != id(&stamp.file)? {
                    return Err(changed(path));
                }
            }
        }
        Ok(())
    }
}

fn scan(sources: &[PathBuf], on_chunk: impl FnMut(&str, usize)) -> Result<Inventory> {
    let mut on_chunk = on_chunk;
    scan_with_inspection(
        &checked_sources(sources, &[])?,
        |path, n| {
            on_chunk(path, n);
            Ok(())
        },
        |_, _, _, _| Ok(()),
    )
}

/// Inspect hashed texture and sidecar handles before their final signature check. Discard
/// observations unless the complete inventory passes its final stamp checks.
pub(crate) fn scan_with_inspection(
    sources: &[Root],
    on_chunk: impl FnMut(&str, usize) -> Result<()>,
    inspect: impl FnMut(&str, &str, FileKind, &File) -> Result<()>,
) -> Result<Inventory> {
    let scan = scan_guarded(sources, on_chunk, inspect)?;
    scan.check_stamps(|| false)?;
    Ok(Inventory {
        schema_version: SCHEMA_VERSION,
        source_fingerprint: scan.fingerprint,
        packages: scan
            .selected
            .into_iter()
            .map(|(id, p)| (id, p.inventory))
            .collect(),
    })
}

/// Keeps package identities, stamps and Windows read handles alive through publication.
pub(crate) struct GuardedScan<'a> {
    selected: Vec<(String, Package<'a>)>,
    pub(crate) fingerprint: String,
}

impl GuardedScan<'_> {
    pub(crate) fn check_stamps(&self, cancelled: impl Fn() -> bool) -> Result<()> {
        self.check_roots()?;
        for (id, package) in &self.selected {
            package
                .check_stamps(&cancelled)
                .map_err(|e| e.in_package(id))?;
        }
        // A later package's walk can outlast a change to an earlier selection.
        self.check_roots()
    }

    pub(crate) fn check_roots(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        let mounts = linux::Mounts::read()?;
        for (id, package) in &self.selected {
            package
                .root
                .check_location()
                .map_err(|e| e.in_package(id))?;
            #[cfg(target_os = "linux")]
            mounts
                .check_source_mounts(package.root)
                .map_err(|e| e.in_package(id))?;
        }
        Ok(())
    }
}

pub(crate) fn scan_guarded(
    roots: &[Root],
    mut on_chunk: impl FnMut(&str, usize) -> Result<()>,
    mut inspect: impl FnMut(&str, &str, FileKind, &File) -> Result<()>,
) -> Result<GuardedScan<'_>> {
    let family = discovery::is_family(roots);
    let mut identifiers = BTreeSet::new();
    let mut selected = Vec::new();
    for root in roots {
        let id = root
            .spelling
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(InventoryError::new("missing package folder identifier"))?;
        validate_virtual_path(id)?;
        if !identifiers.insert(paths::folded(id)) {
            return Err(InventoryError::new("ambiguous package identifier").in_package(id));
        }
        let id = id.to_owned();
        let package = Package::prepare(root, family.then_some(&id), &mut on_chunk)
            .map_err(|e| e.in_package(&id))?;
        selected.push((id, package));
    }
    for (id, package) in &mut selected {
        package
            .hash_entries(&mut on_chunk, |path, kind, file| {
                inspect(id, path, kind, file)
            })
            .map_err(|e| e.in_package(id))?;
    }
    let packages: BTreeMap<_, _> = selected.iter().map(|(id, p)| (id, &p.inventory)).collect();
    // Ordered keys and JSON framing bind package IDs, paths, sizes and hashes
    // without ambiguous string concatenation or serializing absolute roots.
    let mut sha = Sha256::new();
    serde_json::to_writer(&mut sha, &packages)
        .map_err(|_| InventoryError::new("cannot fingerprint inventory"))?;
    Ok(GuardedScan {
        fingerprint: format!("{:x}", sha.finalize()),
        selected,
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
