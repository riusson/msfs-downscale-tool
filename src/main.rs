use clap::{Args, CommandFactory, Parser, Subcommand};
use msfs_downscale::models::{BuildReport, TextureAction};
use msfs_downscale::workflow::{CAPS, Preview, Selection};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(all(windows, feature = "bundled-texconv"))]
const LICENCES: &str = concat!(
    include_str!("../LICENSE"),
    "\nBundled Microsoft DirectXTex (may2026):\n",
    include_str!("../target/directxtex-may2026/LICENSE")
);
#[cfg(not(all(windows, feature = "bundled-texconv")))]
const LICENCES: &str = include_str!("../LICENSE");

#[derive(Parser)]
#[command(
    version,
    after_long_help = LICENCES,
    about = "Build inactive MSFS package texture overlays with a resolution cap"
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
        /// Override the packaged Windows x64 converter (resize rows only).
        #[arg(long)]
        texconv: Option<PathBuf>,
    },
    /// Verify a completed bundle against the current source, including full hashes.
    Verify(PackagePaths),
}

#[derive(Args)]
struct PackagePaths {
    /// Add-on package folder. Selecting the Fenix A320 also selects its installed family.
    #[arg(long)]
    source: PathBuf,
    /// Output package directory outside the source (must be new for preview/build).
    #[arg(long)]
    output: PathBuf,
    /// Resolution cap in pixels: 512, 1024, 2048 or 4096.
    #[arg(long, default_value = "2048", value_parser = parse_cap)]
    cap: u32,
}

fn parse_cap(value: &str) -> Result<u32, String> {
    match value.parse::<u32>() {
        Ok(cap) if CAPS.contains(&cap) => Ok(cap),
        _ => Err("expected 512, 1024, 2048 or 4096 pixels".into()),
    }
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
    fn selection(&self) -> Selection {
        Selection {
            source: self.source.clone(),
            output: self.output.clone(),
            cap: self.cap,
        }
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

fn show_preview(out: &mut impl Write, preview: &Preview) -> Result<(), Failure> {
    let plan = &preview.plan;
    writeln!(out, "Resolution cap: {} px", plan.max_dimension)?;
    writeln!(out, "Source fingerprint: {}", plan.source_fingerprint)?;
    for (id, rows) in &plan.packages {
        let package = &preview.inventory.packages[id];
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
                    target,
                    mip_count,
                    retain_top,
                    source_level,
                } => {
                    let build_hint = if cfg!(all(target_os = "linux", feature = "linux-encoder")) {
                        "build uses the Linux CPU encoder"
                    } else if cfg!(target_os = "linux") {
                        "build the Linux CPU encoder with scripts/build-linux.sh"
                    } else if cfg!(not(windows)) {
                        "building this resize requires Windows"
                    } else if cfg!(feature = "bundled-texconv") {
                        "build uses bundled texconv"
                    } else {
                        "pass --texconv PATH to build"
                    };
                    if retain_top {
                        write!(
                            out,
                            "change {path}: retain mip {source_level} at {}x{}, generate {} smaller mip(s); {build_hint}",
                            target.width,
                            target.height,
                            mip_count - 1
                        )?;
                    } else {
                        write!(
                            out,
                            "change {path}: resize to {}x{}, {mip_count} mip(s); {build_hint}",
                            target.width, target.height
                        )?;
                    }
                }
                TextureAction::Unsupported => write!(out, "exclude {path}")?,
                TextureAction::Blocked => {
                    write!(out, "blocked {path}")?;
                }
            }
            write!(out, " — {}", row.display_reason())?;
            if let Some(size) = &row.payload_estimate {
                write!(
                    out,
                    "; compressed payload {} -> {} bytes",
                    size.source_payload_bytes, size.result_payload_bytes
                )?;
            }
            writeln!(out)?;
        }
    }
    writeln!(
        out,
        "Replacements: {}; estimated overlay mip payload: {} bytes (excludes metadata and sidecars).",
        preview.changed, preview.overlay_bytes
    )?;
    if let Some(reason) = preview.build_blocker() {
        return Err(Failure(3, reason));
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
    if let Some(summary) = report.resize_summary() {
        writeln!(out, "{summary}")?;
    }
    writeln!(
        out,
        "With MSFS closed, enable only the overlay folder containing manifest.json. Disable the overlay to roll back."
    )
}

fn preview(paths: &BuildPaths) -> Result<(), Failure> {
    let package = &paths.package;
    eprintln!(
        "Inspecting package with a {} px resolution cap…",
        package.cap
    );
    let preview = package
        .selection()
        .preview(&paths.work, cancelled)
        .map_err(|e| Failure(3, e.to_string()))?;
    let mut out = io::stdout().lock();
    show_preview(&mut out, &preview)?;
    if cancelled() {
        return Err(Failure(130, "cancelled".into()));
    }
    writeln!(out, "Plan ID: {}", preview.id)?;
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
    let report = package
        .selection()
        .build(&paths.work, expected, texconv, |_| cancelled())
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
    println!(
        "Build logs: {}",
        msfs_downscale::build::log_directory()?.display()
    );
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
            eprintln!("Verifying completed bundle and full source hashes…");
            let report = paths.selection().verify(cancelled).map_err(|e| {
                let code = match e.kind() {
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => 4,
                    io::ErrorKind::InvalidInput => 3,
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
