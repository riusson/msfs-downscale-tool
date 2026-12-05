use crate::formats::{
    dds::{Dds, Surface},
    ktx2::Ktx2,
};
use crate::models::{Dimensions, TextureAction};
use cap_tempfile::{TempDir, cap_std::fs::Dir};
use std::{fs::File, io, path::Path};

#[cfg(all(target_os = "linux", feature = "linux-encoder"))]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::private_temp_dir;

pub(crate) const PIN: &str = "dcfdec10244e02cf5037fba089c55fb7e1326b1c8181742d77d15fa5cb5eef06";
pub(crate) const LINUX_ID: &str = "linux-directxtex-rs-1.3.0/worker-0.1.0";

pub(crate) enum ConverterInput {
    #[cfg(all(target_os = "linux", feature = "linux-encoder"))]
    Linux,
    #[cfg(windows)]
    Installed(File),
    #[cfg(all(windows, feature = "bundled-texconv"))]
    Bundled,
    #[cfg(test)]
    Fake(fn(&Dir, Surface) -> io::Result<()>),
}

pub(crate) enum ResizeSource {
    Ktx2(Ktx2<File>),
    Dds(Dds<File>),
}

impl ResizeSource {
    pub fn surface(&self, size: Dimensions, count: u32) -> io::Result<Surface> {
        match self {
            Self::Ktx2(src) => src.surface(size, count),
            Self::Dds(src) => src.resize_surface(size, count),
        }
    }

    pub fn write_dds_input(&mut self, level: u32, out: impl io::Write) -> io::Result<()> {
        match self {
            Self::Ktx2(src) => src.write_dds_input(level, out),
            Self::Dds(src) => src.write_dds_input(level, out),
        }
    }
}

pub(crate) enum Converter {
    #[cfg(all(target_os = "linux", feature = "linux-encoder"))]
    Linux(File),
    #[cfg(windows)]
    DirectXTex {
        executable: windows::Executable,
        // Drop the executable lock before cleaning the private directory.
        workspace: windows::Workspace,
    },
    #[cfg(test)]
    Fake(fn(&Dir, Surface) -> io::Result<()>),
}

impl ConverterInput {
    pub fn detect(path: Option<&Path>) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            if path.is_some() {
                return Err(io::Error::other(
                    "--texconv is a Windows override; omit it and use the Linux encoder build (scripts/build-linux.sh)",
                ));
            }
            #[cfg(feature = "linux-encoder")]
            return Ok(Self::Linux);
            #[cfg(not(feature = "linux-encoder"))]
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this build has no Linux CPU encoder; build the CLI and GUI with scripts/build-linux.sh",
            ));
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = path;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "resizing requires Windows and the pinned DirectXTex texconv.exe; build this plan on Windows",
            ))
        }
        #[cfg(windows)]
        {
            match path {
                Some(path) => windows::open_override(path)
                    .map(Self::Installed)
                    .map_err(|e| {
                        io::Error::new(e.kind(), format!("open texconv {}: {e}", path.display()))
                    }),
                #[cfg(feature = "bundled-texconv")]
                None if digest(windows::IMAGE)? == PIN => Ok(Self::Bundled),
                #[cfg(feature = "bundled-texconv")]
                None => Err(io::Error::other("bundled texconv SHA-256 mismatch")),
                #[cfg(not(feature = "bundled-texconv"))]
                None => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "this development build needs --texconv PATH; the packaged Windows app includes texconv.exe",
                )),
            }
        }
    }

    pub fn prepare(
        self,
        _sources: &[crate::inventory::Root],
        _work: &Dir,
        _space: impl FnOnce(&Dir, u64) -> io::Result<()>,
    ) -> io::Result<Converter> {
        match self {
            #[cfg(all(target_os = "linux", feature = "linux-encoder"))]
            Self::Linux => {
                _space(_work, 0)?;
                linux::prepare().map(Converter::Linux)
            }
            #[cfg(test)]
            Self::Fake(fake) => {
                _space(_work, 0)?;
                Ok(Converter::Fake(fake))
            }
            #[cfg(windows)]
            Self::Installed(file) => Converter::prepare_native(_sources, |workspace| {
                _space(&workspace.dir, file.metadata()?.len())?;
                workspace.install(file)
            }),
            #[cfg(all(windows, feature = "bundled-texconv"))]
            Self::Bundled => Converter::prepare_native(_sources, |workspace| {
                _space(&workspace.dir, windows::IMAGE.len() as u64)?;
                workspace.install(windows::IMAGE)
            }),
        }
    }
}

impl Converter {
    #[cfg(windows)]
    fn prepare_native(
        sources: &[crate::inventory::Root],
        open: impl FnOnce(&windows::Workspace) -> io::Result<windows::Executable>,
    ) -> io::Result<Self> {
        let workspace = windows::Workspace::new(sources)?;
        match open(&workspace) {
            Ok(executable) => Ok(Self::DirectXTex {
                executable,
                workspace,
            }),
            Err(err) => Err(windows::with_cleanup_error(err, workspace.close())),
        }
    }

    pub(crate) fn close(self) -> io::Result<()> {
        match self {
            #[cfg(all(target_os = "linux", feature = "linux-encoder"))]
            Self::Linux(_) => Ok(()),
            #[cfg(test)]
            Self::Fake(_) => Ok(()),
            #[cfg(windows)]
            Self::DirectXTex {
                executable,
                workspace,
            } => {
                drop(executable);
                workspace.close()
            }
        }
    }

    pub fn id(&self) -> &'static str {
        match *self {
            #[cfg(all(target_os = "linux", feature = "linux-encoder"))]
            Self::Linux(_) => LINUX_ID,
            #[cfg(test)]
            Self::Fake(_) => "synthetic-test-backend",
            #[cfg(windows)]
            Self::DirectXTex { .. } => PIN,
        }
    }

    pub fn resize(
        &self,
        mut source: ResizeSource,
        action: &TextureAction,
        _stage: &Dir,
        out: &mut File,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<String> {
        let TextureAction::Resize {
            source_level,
            target,
            mip_count,
            retain_top,
        } = *action
        else {
            return Err(io::Error::other("expected a conversion plan"));
        };
        let surface = source.surface(target, mip_count)?;
        #[cfg(not(windows))]
        let parent = _stage;
        #[cfg(windows)]
        let parent: &Dir = match *self {
            Self::DirectXTex { ref workspace, .. } => &workspace.dir,
            #[cfg(test)]
            Self::Fake(_) => _stage,
        };
        let scratch = TempDir::new_in(parent)?;
        source.write_dds_input(
            source_level,
            scratch.open_with(
                "source.dds",
                cap_tempfile::cap_std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true),
            )?,
        )?;
        check()?;
        self.run(&scratch, surface, check)?;
        check()?;
        // Record the bytes produced by conversion. The independent verifier
        // later reads the staged file and compares it with this digest.
        use sha2::{Digest, Sha256};
        struct HashedOutput<'a>(&'a mut File, Sha256);
        impl io::Write for HashedOutput<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let n = self.0.write(buf)?;
                self.1.update(&buf[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0.flush()
            }
        }
        let mut writer = HashedOutput(out, Sha256::new());
        let mut converted = scratch.open_with(
            "source_resized.dds",
            cap_tempfile::cap_std::fs::OpenOptions::new()
                .read(true)
                .write(retain_top),
        )?;
        if retain_top {
            use std::io::{Seek, SeekFrom};
            // Validate before substituting the original top: never repair truncated output.
            let lengths = surface.validate(&mut converted)?;
            let mut input = scratch.open("source.dds")?;
            input.seek(SeekFrom::Start(crate::formats::dds::HEADER_BYTES as u64))?;
            if input.metadata()?.len() != crate::formats::dds::HEADER_BYTES as u64 + lengths[0]
                || io::copy(&mut input, &mut converted)? != lengths[0]
            {
                return Err(io::Error::other("retained top mip length differs"));
            }
        }
        match source {
            ResizeSource::Ktx2(src) => src.write_resized(surface, &mut converted, &mut writer)?,
            ResizeSource::Dds(src) => src.write_resized(surface, &mut converted, &mut writer)?,
        }
        Ok(format!("{:x}", writer.1.finalize()))
    }

    fn run(
        &self,
        dir: &Dir,
        surface: Surface,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let _ = (dir, surface.name, check);
        match *self {
            #[cfg(all(target_os = "linux", feature = "linux-encoder"))]
            Self::Linux(ref image) => linux::run(image, dir, surface, check),
            #[cfg(test)]
            Self::Fake(fake) => fake(dir, surface),
            #[cfg(windows)]
            Self::DirectXTex { ref executable, .. } => {
                use std::os::windows::process::CommandExt;
                use windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_DOS;
                let cwd = crate::inventory::windows::final_path(
                    &dir.try_clone()?.into_std_file(),
                    VOLUME_NAME_DOS,
                )?;
                let mut cmd = executable.command(&cwd);
                cmd.creation_flags(0x08000000) // CREATE_NO_WINDOW
                    .args([
                        "-nologo",
                        "--to-lowercase",
                        "-dx10",
                        "-nogpu",
                        "--single-proc",
                        "-if",
                        "TRIANGLE",
                        "-sepalpha",
                        "-w",
                        &surface.size.width.to_string(),
                        "-h",
                        &surface.size.height.to_string(),
                        "-m",
                        &surface.count.to_string(),
                        "-f",
                        surface.name,
                        "-sx",
                        "_resized",
                        "source.dds",
                    ]);
                run_command(cmd, std::time::Duration::from_secs(600), check)
            }
        }
    }
}

#[cfg(all(test, unix))]
mod process_tests {
    use super::*;
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    #[test]
    fn converter_failure_log_timeout_and_cancellation() {
        let mut failure = Command::new("ls");
        failure.arg("/nonexistent-synthetic-texconv-input");
        let err = run_command(failure, Duration::from_secs(5), &|| Ok(())).unwrap_err();
        assert!(
            err.to_string()
                .contains("nonexistent-synthetic-texconv-input")
        );
        for cancel in [false, true] {
            let mut child = Command::new("sleep");
            child.arg("20");
            let start = Instant::now();
            let err = run_command(child, Duration::from_millis(150), &|| {
                if cancel && start.elapsed() >= Duration::from_millis(25) {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert_eq!(
                err.kind(),
                if cancel {
                    io::ErrorKind::Interrupted
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            assert!(start.elapsed() < Duration::from_secs(5));
        }
    }
}

pub(crate) fn digest(mut input: impl io::Read) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(any(windows, test, all(target_os = "linux", feature = "linux-encoder")))]
fn run_command(
    mut cmd: std::process::Command,
    timeout: std::time::Duration,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    use std::{
        io::Read,
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };
    fn log(mut pipe: impl Read) -> io::Result<String> {
        let mut bytes = Vec::new();
        (&mut pipe).take(8192).read_to_end(&mut bytes)?;
        io::copy(&mut pipe, &mut io::sink())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    check()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    thread::scope(|s| {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("missing stderr pipe"))?;
        let out = s.spawn(|| log(stdout));
        let err = s.spawn(|| log(stderr));
        let result = loop {
            if let Err(e) = check() {
                break Err(e);
            }
            if start.elapsed() >= timeout {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "converter timed out",
                ));
            }
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(e) => break Err(e),
            }
        };
        if result.is_err() {
            let _ = child.kill();
            child.wait()?;
        }
        let stdout = out
            .join()
            .map_err(|_| io::Error::other("stdout reader failed"))??;
        let stderr = err
            .join()
            .map_err(|_| io::Error::other("stderr reader failed"))??;
        let status = result?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "converter {status}: {stdout} {stderr}"
            )));
        }
        Ok(())
    })
}
