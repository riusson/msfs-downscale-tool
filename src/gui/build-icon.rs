use std::{env, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=src/gui/branding/app.rc");
    println!("cargo:rerun-if-changed=src/gui/branding/app.ico");
    if !cfg!(feature = "gui") || !env::var("TARGET")?.ends_with("windows-msvc") {
        return Ok(());
    }

    #[cfg(all(windows, feature = "gui"))]
    let compiler = find_msvc_tools::find_windows_sdk(&env::var("CARGO_CFG_TARGET_ARCH")?)
        .and_then(|sdk| {
            sdk.path()
                .map(|dir| dir.join("rc.exe"))
                .find(|p| p.is_file())
        })
        .unwrap_or_else(|| PathBuf::from("rc.exe"));
    #[cfg(not(all(windows, feature = "gui")))]
    let compiler = "llvm-rc";

    let resource = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?).join("app.res");
    let status = Command::new(compiler)
        .current_dir("src/gui/branding")
        .arg("/fo")
        .arg(&resource)
        .arg("app.rc")
        .status()?;
    if !status.success() {
        return Err("could not compile the Windows GUI icon".into());
    }
    println!(
        "cargo:rustc-link-arg-bin=msfs-downscale-gui={}",
        resource.display()
    );
    Ok(())
}
