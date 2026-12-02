use crate::formats::{dds::Surface, ktx2::Ktx2};
use cap_tempfile::{TempDir, cap_std::fs::Dir};
use std::{fs::File, io, path::Path};

pub(crate) const PIN: &str = "dcfdec10244e02cf5037fba089c55fb7e1326b1c8181742d77d15fa5cb5eef06";

pub(crate) enum Converter {
    #[cfg(windows)]
    DirectXTex {
        executable: std::path::PathBuf,
        // Deny writes/deletion for as long as this verified executable is in use.
        _lock: File,
    },
    #[cfg(test)]
    Fake(fn(&Dir, Surface) -> io::Result<()>),
}

impl Converter {
    pub fn detect(path: Option<&Path>) -> io::Result<Self> {
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "resizing requires Windows and the pinned DirectXTex texconv.exe; build this plan on Windows",
            ))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, VOLUME_NAME_DOS};
            let path = path.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput,
                "resizing requires --texconv PATH to the Microsoft DirectXTex may2026 x64 texconv.exe"))?;
            let mut file = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(path)
                .map_err(|e| {
                    io::Error::new(e.kind(), format!("open texconv {}: {e}", path.display()))
                })?;
            if digest(&mut file)? != PIN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "texconv SHA-256 mismatch; use the official DirectXTex may2026 x64 release",
                ));
            }
            let executable = crate::inventory::windows::final_path(&file, VOLUME_NAME_DOS)?;
            Ok(Self::DirectXTex {
                executable,
                _lock: file,
            })
        }
    }

    pub fn id(&self) -> &'static str {
        match *self {
            #[cfg(test)]
            Self::Fake(_) => "synthetic-test-backend",
            #[cfg(windows)]
            Self::DirectXTex { .. } => PIN,
        }
    }

    pub fn resize(
        &self,
        mut source: Ktx2<File>,
        level: u32,
        surface: Surface,
        stage: &Dir,
        out: &mut File,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<String> {
        let scratch = TempDir::new_in(stage)?;
        source.write_dds_input(
            level,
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
        source.write_resized(
            surface,
            &mut scratch.open("source_resized.dds")?,
            &mut writer,
        )?;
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
                let mut cmd = std::process::Command::new(executable);
                cmd.current_dir(cwd)
                    .creation_flags(0x08000000) // CREATE_NO_WINDOW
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

#[cfg(any(windows, test))]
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
                break Err(io::Error::new(io::ErrorKind::TimedOut, "texconv timed out"));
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
                "texconv {status}: {stdout} {stderr}"
            )));
        }
        Ok(())
    })
}
