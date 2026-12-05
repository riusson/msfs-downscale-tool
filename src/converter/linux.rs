use cap_tempfile::cap_std::fs::Dir;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::{
    fs::File,
    io::{self, Write},
    os::fd::AsRawFd,
    process::Command,
    time::Duration,
};

use super::{Surface, run_command};

const IMAGE: &[u8] = include_bytes!(env!(
    "MSFS_LINUX_ENCODER",
    "use scripts/build-linux.sh to build and embed the pinned CPU worker"
));

pub(super) fn prepare() -> io::Result<File> {
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
    let fd = memfd_create("msfs-linux-encoder", flags | MemfdFlags::EXEC)
        .or_else(|e| {
            if e == rustix::io::Errno::INVAL {
                // MFD_EXEC is implicit on kernels before 6.3.
                memfd_create("msfs-linux-encoder", flags)
            } else {
                Err(e)
            }
        })
        .map_err(|e| io::Error::other(format!("create executable memfd for Linux encoder: {e}")))?;
    let mut image = File::from(fd);
    image.write_all(IMAGE)?;
    fcntl_add_seals(
        &image,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )?;
    Ok(image)
}

pub(super) fn run(
    image: &File,
    dir: &Dir,
    surface: Surface,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    // Both names refer to held descriptors; don't resolve an executable from PATH or staging.
    let mut cmd = Command::new(format!("/proc/self/fd/{}", image.as_raw_fd()));
    cmd.env_clear()
        .current_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))
        .args([
            surface.size.width.to_string(),
            surface.size.height.to_string(),
            surface.count.to_string(),
        ]);
    run_command(cmd, Duration::from_secs(600), check).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "Linux DirectXTex CPU encoder (requires executable memfd, /proc and libstdc++): {e}"
            ),
        )
    })
}
