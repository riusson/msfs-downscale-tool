use clap::{Args, CommandFactory, Parser, Subcommand};
use msfs_downscale::build::{build_with_texconv, plan_id, preflight_build};
use msfs_downscale::inventory::{discover_packages, validate_roots};
use msfs_downscale::models::{BuildReport, Inventory, Plan, TextureAction};
use msfs_downscale::planning::{PlanError, preview_aggressive};
use msfs_downscale::validation::verify_completed_with_cancel;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Parser)]
#[command(version, about = "Build inactive Aggressive 2K overlays")]
#[cfg_attr(all(windows, feature = "bundled-texconv"), command(after_long_help = concat!("Bundled Microsoft DirectXTex (may2026):\n", include_str!("../target/directxtex-may2026/LICENSE"))))]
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
        /// Override the packaged Windows x64 texconv.exe (resize rows only).
        #[arg(long)]
        texconv: Option<PathBuf>,
    },
    /// Verify a completed bundle against the current source, including full hashes.
    Verify(PackagePaths),
}

#[derive(Args)]
struct PackagePaths {
    /// Aircraft package folder. Selecting the Fenix A320 also selects its installed family.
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

impl PackagePaths {
    fn sources(&self) -> Result<Vec<PathBuf>, Failure> {
        discover_packages(&self.source).map_err(|e| Failure(3, e.local_detail()))
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self(1, error.to_string())
    }
}

static CANCELLED: AtomicBool = AtomicBool::new(false);

fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

fn snapshot(paths: &PackagePaths, sources: &[PathBuf]) -> Result<(Plan, Inventory), Failure> {
    eprintln!("Inspecting package and planning Aggressive 2K changes…");
    preview_aggressive(sources, 2048, cancelled).map_err(|e| {
        let detail = match e {
            PlanError::Scan(error) => error.local_detail(),
            other => other.to_string(),
        };
        Failure(3, format!("inspect {}: {detail}", paths.source.display()))
    })
}

fn show_preview(out: &mut impl Write, plan: &Plan, inventory: &Inventory) -> Result<(), Failure> {
    writeln!(out, "Aggressive | {} px", plan.max_dimension)?;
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
                TextureAction::Resize {
                    target, mip_count, ..
                } => {
                    changed += 1;
                    let build_hint = if cfg!(not(windows)) {
                        "building this resize requires Windows"
                    } else if cfg!(feature = "bundled-texconv") {
                        "build uses bundled texconv"
                    } else {
                        "pass --texconv PATH to build"
                    };
                    write!(
                        out,
                        "change {path}: resize to {}x{}, {mip_count} mip(s); {build_hint}",
                        target.width, target.height
                    )?;
                }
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

fn preview(paths: &BuildPaths) -> Result<(), Failure> {
    let package = &paths.package;
    let sources = package.sources()?;
    preflight_build(&sources, &package.output, &paths.work)
        .map_err(|e| Failure(3, format!("check source/output/work paths: {e}")))?;
    let (plan, inventory) = snapshot(package, &sources)?;
    let mut out = io::stdout().lock();
    show_preview(&mut out, &plan, &inventory)?;
    let id = plan_id(&plan)?;
    if cancelled() {
        return Err(Failure(130, "cancelled".into()));
    }
    writeln!(out, "Plan ID: {id}")?;
    out.flush()?;
    Ok(())
}

fn build(
    paths: &BuildPaths,
    expected: &str,
    texconv: Option<&std::path::Path>,
) -> Result<(), Failure> {
    let package = &paths.package;
    eprintln!("Building and verifying staged bundle…");
    let report = build_with_texconv(
        &package.sources()?,
        2048,
        expected,
        &package.output,
        &paths.work,
        texconv,
        cancelled,
    )
    .map_err(|e| {
        let code = match e.kind() {
            io::ErrorKind::AlreadyExists
            | io::ErrorKind::InvalidInput
            | io::ErrorKind::CrossesDevices => 3,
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
        Command::Preview(paths) => preview(&paths),
        Command::Build {
            paths,
            expect_plan,
            texconv,
        } => build(&paths, &expect_plan, texconv.as_deref()),
        Command::Verify(paths) => {
            let sources = paths.sources()?;
            validate_roots(&sources, std::slice::from_ref(&paths.output))
                .map_err(|e| Failure(3, format!("check source/output paths: {e}")))?;
            let (plan, inventory) = snapshot(&paths, &sources)?;
            eprintln!("Verifying completed bundle and full source hashes…");
            let report = verify_completed_with_cancel(
                &sources,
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
        Err(Failure(code, detail)) => {
            eprintln!("{detail}");
            ExitCode::from(if cancelled() { 130 } else { code })
        }
    }
}
