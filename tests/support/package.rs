use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Fixture(pub PathBuf);

impl Fixture {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "msfs-synthetic-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create synthetic fixture: {e}"),
            }
        }
    }

    pub fn package(&self, name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
        let root = self.0.join(name);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("manifest.json"),
            b"\xef\xbb\xbf{\"package_version\":\"9.1\",\"title\":\"not the package ID\"}",
        )
        .unwrap();
        let mut sizes = Vec::new();
        for &(path, bytes) in entries {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
            sizes.push((path, bytes.len() as u64));
        }
        layout(&root, &sizes);
        root
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

pub fn layout(root: &Path, entries: &[(&str, u64)]) {
    let content: Vec<_> = entries
        .iter()
        .map(|(path, size)| json!({"path": path, "size": size}))
        .collect();
    fs::write(
        root.join("layout.json"),
        json!({"content":content}).to_string(),
    )
    .unwrap();
}
