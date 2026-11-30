use clap::{Args, CommandFactory, Parser, Subcommand};
use msfs_downscale::build::build_aggressive;
use msfs_downscale::inventory::validate_roots;
use msfs_downscale::models::{BuildReport, Inventory, Plan, TextureAction};
use msfs_downscale::planning::{PlanError, preview_aggressive};
use msfs_downscale::validation::verify_completed_with_cancel;
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Parser)]
#[command(
    version,
    about = "Build inactive Aggressive 2K overlays from existing mip levels"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Inspect a package and print the plan ID without writing files.
    Preview(BuildPaths),
    /// Build and verify the exact preview before publishing an inactive bundle.
    Build {
        #[command(flatten)]
        paths: BuildPaths,
        /// Plan ID printed by preview.
        #[arg(long)]
        expect_plan: String,
    },
    /// Verify a completed bundle against the current source, including full hashes.
    Verify(PackagePaths),
}

#[derive(Args)]
struct PackagePaths {
    /// Selected aircraft package folder containing manifest.json and layout.json.
    #[arg(long)]
    source: PathBuf,
    /// Bundle directory outside the source (must be new for preview/build).
    #[arg(long)]
    output: PathBuf,
}

#[derive(Args)]
struct BuildPaths {
    #[command(flatten)]
    package: PackagePaths,
    /// Separate staging directory on the same local filesystem as the output.
    #[arg(long)]
    work: PathBuf,
}

struct Failure(u8, String);

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self(1, error.to_string())
    }
}

static CANCELLED: AtomicBool = AtomicBool::new(false);

fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

fn snapshot(paths: &PackagePaths) -> Result<(Plan, Inventory), Failure> {
    eprintln!("Inspecting package and planning Aggressive 2K changes…");
    preview_aggressive(std::slice::from_ref(&paths.source), 2048, cancelled).map_err(|e| {
        let detail = match e {
            PlanError::Scan(error) => error.local_detail(),
            other => other.to_string(),
        };
        Failure(3, format!("inspect {}: {detail}", paths.source.display()))
    })
}

fn show_preview(out: &mut impl Write, plan: &Plan, inventory: &Inventory) -> Result<(), Failure> {
    writeln!(
        out,
        "Aggressive | {} px | existing mips only",
        plan.max_dimension
    )?;
    writeln!(out, "Source fingerprint: {}", plan.source_fingerprint)?;
    let mut changed = 0;
    let mut blocked = 0;
    let mut overlay_bytes = 0u128;
    for (id, rows) in &plan.packages {
        let package = &inventory.packages[id];
        writeln!(
            out,
            "Package: {id} {}",
            package.package_version.escape_debug()
        )?;
        for (path, row) in rows {
            match row.action {
                TextureAction::RetainMipTail {
                    first_level,
                    target,
                } => {
                    changed += 1;
                    write!(
                        out,
                        "change {path}: retain mip {first_level} and smaller, {}x{}",
                        target.width, target.height
                    )?;
                }
                TextureAction::Keep { dimensions } => write!(
                    out,
                    "keep {path}: {}x{}",
                    dimensions.width, dimensions.height
                )?,
                TextureAction::Unsupported => write!(out, "exclude {path}")?,
                TextureAction::Blocked => {
                    blocked += 1;
                    write!(out, "blocked {path}")?;
                }
            }
            write!(out, " — {}", row.reason)?;
            if let Some(size) = &row.payload_estimate {
                write!(
                    out,
                    "; compressed payload {} -> {} bytes",
                    size.source_payload_bytes, size.result_payload_bytes
                )?;
                overlay_bytes += u128::from(size.overlay_payload_bytes);
            }
            writeln!(out)?;
        }
    }
    writeln!(
        out,
        "Replacements: {changed}; estimated overlay mip payload: {overlay_bytes} bytes (excludes metadata and sidecars)."
    )?;
    if blocked != 0 {
        return Err(Failure(
            3,
            format!("{blocked} blocking texture decision(s); see preview"),
        ));
    }
    if changed == 0 {
        return Err(Failure(3, "no textures to replace".into()));
    }
    Ok(())
}

fn show_report(report: &BuildReport, paths: &PackagePaths) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "Bundle: {}", paths.output.display())?;
    writeln!(
        out,
        "On disk: {} textures, {} texture bytes",
        report.written_textures, report.written_texture_bytes
    )?;
    writeln!(
        out,
        "Structural: {:?}; full source hashes: {:?}; native converter: {:?}; simulator: {:?}",
        report.validation.structural,
        report.validation.full_source_hashes,
        report.validation.native_converter,
        report.validation.simulator
    )?;
    writeln!(
        out,
        "See {} for manual enable and rollback with MSFS closed.",
        paths.output.join("README.txt").display()
    )
}

fn preview_or_build(paths: &BuildPaths, expected: Option<&str>) -> Result<(), Failure> {
    let package = &paths.package;
    let sources = std::slice::from_ref(&package.source);
    validate_roots(sources, &[package.output.clone(), paths.work.clone()])
        .map_err(|e| Failure(3, format!("check source/output/work paths: {e}")))?;
    if package.output.try_exists()? {
        return Err(Failure(
            3,
            format!(
                "output already exists: {}; choose a new bundle directory",
                package.output.display()
            ),
        ));
    }
    let (plan, inventory) = snapshot(package)?;
    let mut out = io::stdout().lock();
    show_preview(&mut out, &plan, &inventory)?;
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &plan).map_err(io::Error::from)?;
    let id = format!("{:x}", hash.finalize());
    if cancelled() {
        return Err(Failure(130, "cancelled".into()));
    }
    writeln!(out, "Plan ID: {id}")?;
    out.flush()?;
    drop(out);
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected != id {
        return Err(Failure(
            3,
            "plan ID differs; run preview again and review its changes".into(),
        ));
    }
    eprintln!("Building and verifying staged bundle…");
    let report = build_aggressive(sources, &plan, &package.output, &paths.work, cancelled)
        .map_err(|e| {
            let code = match e.kind() {
                io::ErrorKind::AlreadyExists | io::ErrorKind::InvalidInput => 3,
                _ => 1,
            };
            Failure(code, format!("build {}: {e}", package.output.display()))
        })?;
    show_report(&report, package)?;
    Ok(())
}

fn run(command: Command) -> Result<(), Failure> {
    ctrlc::set_handler(|| CANCELLED.store(true, Ordering::Relaxed))
        .map_err(|e| Failure(1, format!("cannot install Ctrl+C handler: {e}")))?;
    match command {
        Command::Preview(paths) => preview_or_build(&paths, None),
        Command::Build { paths, expect_plan } => preview_or_build(&paths, Some(&expect_plan)),
        Command::Verify(paths) => {
            let sources = std::slice::from_ref(&paths.source);
            validate_roots(sources, std::slice::from_ref(&paths.output))
                .map_err(|e| Failure(3, format!("check source/output paths: {e}")))?;
            let (plan, inventory) = snapshot(&paths)?;
            eprintln!("Verifying completed bundle and full source hashes…");
            let report = verify_completed_with_cancel(
                sources,
                &plan,
                &inventory,
                &paths.output,
                true,
                cancelled,
            )
            .map_err(|e| {
                let code = match e.kind() {
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => 4,
                    _ => 1,
                };
                Failure(code, format!("verify {}: {e}", paths.output.display()))
            })?;
            show_report(&report, &paths)?;
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Some(command) => run(command),
        None => Cli::command().print_help().map_err(Failure::from),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) if cancelled() => {
            eprintln!("Cancelled.");
            ExitCode::from(130)
        }
        Err(Failure(code, detail)) => {
            eprintln!("{detail}");
            ExitCode::from(code)
        }
    }
}
