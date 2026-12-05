//! Read-only preview worker and synthetic input for the issue #66 toolkit comparison.
use clap::{Parser, Subcommand};
use msfs_downscale::models::{Dimensions, TextureAction};
use msfs_downscale::workflow::Selection;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[path = "../tests/support/ktx2.rs"]
mod ktx2;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a new synthetic scenery package for both UIs.
    Fixture { directory: PathBuf },
    /// Inspect at 2K; write phase text to stderr and a single review to stdout.
    Preview { directory: PathBuf },
}

fn fixture(root: &Path) -> io::Result<()> {
    fs::create_dir(root)?;
    let dir = "scenery/texture";
    fs::create_dir_all(root.join(dir))?;
    let small = ktx2::texture(142, 16, 8, 1, &[]);
    let large = ktx2::texture(142, 4096, 8, 3, &[]);
    let mut entries = Vec::new();
    for i in 0..256 {
        let path = format!("{dir}/tile-{i:03}.ktx2");
        let texture = if i % 2 == 0 { &large } else { &small };
        let sidecar = if i % 2 == 0 {
            br#"{"Flags":["FL_BITMAP_MIPMAP"]}"#.as_slice()
        } else {
            br#"{"Flags":[]}"#.as_slice()
        };
        for (path, data) in [
            (format!("{path}.json"), sidecar),
            (path, texture.as_slice()),
        ] {
            fs::write(root.join(&path), data)?;
            entries.push(json!({"path": path, "size": data.len()}));
        }
    }
    fs::write(
        root.join("manifest.json"),
        br#"{"title":"Toolkit comparison","package_version":"1","content_type":"SCENERY","package_order_hint":"CUSTOM_LOCAL_SCENERY"}"#,
    )?;
    fs::write(
        root.join("layout.json"),
        json!({"content":entries}).to_string(),
    )
}

fn dimensions(size: Option<Dimensions>) -> String {
    size.map_or_else(
        || "unknown".into(),
        |d| format!("{} × {}", d.width, d.height),
    )
}

fn preview(source: PathBuf) -> io::Result<serde_json::Value> {
    let scratch = std::env::temp_dir();
    let selection = Selection {
        source,
        output: scratch.join("ui-probe-overlay"),
        cap: 2048,
    };
    eprintln!("Inspecting packages and planning texture changes at 2K…");
    let preview = selection.preview(&scratch.join("ui-probe-staging"), || false)?;
    let blocker = preview.build_blocker();
    let mut packages = BTreeMap::new();
    for (id, entries) in preview.plan.packages {
        let inventory = &preview.inventory.packages[&id];
        let mut rows = Vec::new();
        for (path, decision) in entries {
            let original = match decision.action {
                TextureAction::Keep { dimensions } => Some(dimensions),
                _ => inventory.textures.get(&path).map(|t| t.dimensions),
            };
            let (action, target) = match decision.action {
                TextureAction::Keep { dimensions } => ("Unchanged", Some(dimensions)),
                TextureAction::RetainMipTail { target, .. } => ("Trim", Some(target)),
                TextureAction::Resize { target, .. } => ("Resize", Some(target)),
                TextureAction::Unsupported => ("Excluded", None),
                TextureAction::Blocked => ("Blocked", None),
            };
            rows.push(format!(
                "{path}\n{action}   ·   {} → {}   ·   {}",
                dimensions(original),
                dimensions(target),
                decision.reason
            ));
        }
        packages.insert(id, rows);
    }
    Ok(json!({ "packages": packages, "blocker": blocker }))
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/support/package.rs"]
mod package;

#[test]
fn preview_reports_the_mixed_fixture_at_2k() -> io::Result<()> {
    let temp = package::Fixture::new();
    let source = temp.0.join("comparison");
    fixture(&source)?;
    assert_eq!(
        fixture(&source).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    let review = preview(source)?;
    let rows = review["packages"]["comparison"].as_array().unwrap();
    assert!(review["blocker"].is_null());
    assert_eq!(rows.len(), 256);
    assert!(rows[0].as_str().unwrap().contains("4096 × 8 → 2048 × 4"));
    assert!(rows[1].as_str().unwrap().contains("Unchanged"));
    Ok(())
}

fn main() -> io::Result<()> {
    match Args::parse().command {
        Command::Fixture { directory } => fixture(&directory),
        Command::Preview { directory } => {
            serde_json::to_writer(io::stdout().lock(), &preview(directory)?)?;
            Ok(())
        }
    }
}
