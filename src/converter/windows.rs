use super::{PIN, digest};
use crate::inventory::{Root, check_disjoint, windows::final_path};
use cap_tempfile::cap_std::fs::Dir;
use std::{
    ffi::{CStr, CString, OsString, c_void},
    fs::{self, File},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    ptr::{addr_of, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_EXECUTE, GENERIC_READ, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, Authorization::*, DACL_SECURITY_INFORMATION, GetAce,
        GetSecurityDescriptorControl, GetTokenInformation, INHERIT_ONLY_ACE,
        OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
        SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW, VOLUME_NAME_DOS,
    },
    System::{
        Com::CoTaskMemFree,
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
        Threading::{GetCurrentProcess, OpenProcessToken},
        WindowsProgramming::DRIVE_REMOTE,
    },
    UI::Shell::{
        FOLDERID_LocalAppData, FOLDERID_Profile, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
    },
};

#[cfg(feature = "bundled-texconv")]
pub(super) const IMAGE: &[u8] = include_bytes!("../../target/directxtex-may2026/texconv.exe");

fn ok(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    ok(unsafe { ConvertSidToStringSidA(sid, &mut text) })?;
    let _free = Local(text.cast());
    // ConvertSidToStringSid returns a NUL-terminated ASCII SID.
    Ok(unsafe { CStr::from_ptr(text.cast()) }
        .to_string_lossy()
        .into_owned())
}

fn user_sid() -> io::Result<String> {
    let mut token = null_mut();
    ok(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // TOKEN_USER is followed by the referenced SID; keep the buffer pointer-aligned.
    let mut buf = [0usize;
        (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>())];
    let mut size = 0;
    ok(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut size,
        )
    })?;
    sid_text(unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe texconv directory owner or permissions",
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AclUse {
    Installation,
    Parent,
    PrivateChild,
}

// Fail closed for NULL DACLs and unfamiliar ACE kinds. Read/execute is normal
// in Program Files; the owner and anyone able to plant/replace files must be trusted.
fn check_acl(file: &File, user: &str, usage: AclUse) -> io::Result<()> {
    let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let sd = Local(sd);
    let trusted = |sid: &str| {
        sid == user
            || matches!(
                sid,
                "S-1-5-18" | "S-1-5-32-544" // SYSTEM, Administrators
        | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464" // TrustedInstaller
            )
    };
    if owner.is_null() || acl.is_null() || !trusted(&sid_text(owner)?) {
        return Err(denied());
    }
    if usage == AclUse::PrivateChild {
        let (mut control, mut rev) = (0, 0);
        ok(unsafe { GetSecurityDescriptorControl(sd.0, &mut control, &mut rev) })?;
        if control & SE_DACL_PROTECTED == 0 {
            return Err(denied());
        }
    }
    for i in 0..unsafe { (*acl).AceCount } {
        let mut ace = null_mut();
        ok(unsafe { GetAce(acl, i.into(), &mut ace) })?;
        match unsafe { (*ace.cast::<ACE_HEADER>()).AceType } as u32 {
            ACCESS_DENIED_ACE_TYPE => continue,
            ACCESS_ALLOWED_ACE_TYPE => {
                // GetSecurityInfo supplies the validated system ACL and its ACEs.
                let allow = ace.cast::<ACCESS_ALLOWED_ACE>();
                let inherit_only =
                    u32::from(unsafe { (*allow).Header.AceFlags }) & INHERIT_ONLY_ACE != 0;
                // Our protected child's ACL inherits nothing from the parent.
                if usage == AclUse::Parent && inherit_only {
                    continue;
                }
                let mask = unsafe { (*allow).Mask };
                let read =
                    FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_READ | GENERIC_EXECUTE;
                if usage != AclUse::PrivateChild && mask & !read == 0 {
                    continue;
                }
                let sid = sid_text(unsafe { addr_of!((*allow).SidStart) }.cast_mut().cast())?;
                // CREATOR OWNER is replaced by the owner on inheritance; it grants no one creation rights here.
                if usage == AclUse::Installation && inherit_only && sid == "S-1-3-0" {
                    continue;
                }
                if !trusted(&sid) {
                    return Err(denied());
                }
            }
            _ => return Err(denied()),
        }
    }
    Ok(())
}

fn directory(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if !file.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(file)
}

pub(crate) struct Executable {
    path: PathBuf,
    _lock: File,
    _installation: File,
}

impl Executable {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let exe = |p: &Path| {
            p.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe"))
                && p.file_name()
                    .is_some_and(|s| !s.encode_wide().any(|c| c == b':' as u16))
        };
        if !exe(path) {
            return Err(io::Error::other("expected a .exe file"));
        }
        let mut file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)?;
        let path = final_path(&file, VOLUME_NAME_DOS)?;
        if !exe(&path) || !file.metadata()?.is_file() {
            return Err(io::Error::other("expected an executable .exe file"));
        }
        if file.metadata()?.len() != 966_480 || digest(&mut file)? != PIN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "texconv SHA-256 mismatch; use the official DirectXTex may2026 x64 release",
            ));
        }
        let parent = directory(path.parent().ok_or_else(denied)?)?;
        check_acl(&parent, &user_sid()?, AclUse::Installation)?;
        Ok(Self {
            path,
            _lock: file,
            _installation: parent,
        })
    }

    pub(super) fn command(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new(&self.path);
        // App-local DLLs are resolved beside the actual image. No inherited PATH
        // entry, relative cwd or temp variable should point back into shared work.
        cmd.current_dir(cwd)
            .env("PATH", "")
            .env("TEMP", cwd)
            .env("TMP", cwd);
        cmd
    }
}

fn known_folder(id: &windows_sys::core::GUID, name: &str) -> io::Result<PathBuf> {
    let mut ptr = null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, null_mut(), &mut ptr) };
    if hr < 0 {
        unsafe { CoTaskMemFree(ptr.cast()) };
        return Err(io::Error::other(format!("cannot resolve {name}: {hr:#x}")));
    }
    // The shell allocates a terminated UTF-16 path, including for redirected profiles.
    let path = unsafe {
        let mut n = 0;
        while *ptr.add(n) != 0 {
            n += 1;
        }
        OsString::from_wide(std::slice::from_raw_parts(ptr, n))
    };
    unsafe { CoTaskMemFree(ptr.cast()) };
    Ok(path.into())
}

fn network_location(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                let drive = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
                unsafe { GetDriveTypeW(drive.as_ptr()) == DRIVE_REMOTE }
            }
            _ => false,
        },
        _ => false,
    }
}

struct Cleanup {
    path: PathBuf,
    armed: bool,
}
impl Cleanup {
    fn remove(&mut self) -> io::Result<()> {
        self.armed = false;
        fs::remove_dir_all(&self.path).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("remove converter workspace {}: {err}", self.path.display()),
            )
        })
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.remove();
        }
    }
}

pub(super) fn with_cleanup_error(err: io::Error, cleanup: io::Result<()>) -> io::Error {
    match cleanup {
        Ok(()) => err,
        Err(cleanup) => io::Error::new(err.kind(), format!("{err}; {cleanup}")),
    }
}

pub(crate) struct Workspace {
    pub(super) dir: Dir,
    // Order matters: close the directory handle, clean the tree, then unlock the parent.
    cleanup: Cleanup,
    _parent: File,
}

impl Workspace {
    pub(super) fn new(sources: &[Root]) -> io::Result<Self> {
        Self::from_folders(
            &known_folder(&FOLDERID_LocalAppData, "LocalAppData")?,
            || known_folder(&FOLDERID_Profile, "user profile"),
            sources,
        )
    }

    fn from_folders(
        local: &Path,
        profile: impl FnOnce() -> io::Result<PathBuf>,
        sources: &[Root],
    ) -> io::Result<Self> {
        let candidate = |path: &Path| {
            Self::try_local(path, sources).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("converter workspace parent {}: {e}", path.display()),
                )
            })
        };
        if let Some(workspace) = candidate(local)? {
            return Ok(workspace);
        }
        profile()
            .and_then(|path| {
                candidate(&path)?.ok_or_else(|| {
                    io::Error::other(format!(
                        "user profile {} is on a network volume",
                        path.display()
                    ))
                })
            })
            .map_err(|err| {
                io::Error::new(
                    err.kind(),
                    format!(
                        "LocalAppData {} is on a network volume; {err}",
                        local.display()
                    ),
                )
            })
    }

    fn try_local(parent_path: &Path, sources: &[Root]) -> io::Result<Option<Self>> {
        if network_location(parent_path) {
            return Ok(None);
        }
        let parent = directory(parent_path)?;
        let resolved = final_path(&parent, VOLUME_NAME_DOS)?;
        if network_location(&resolved) {
            return Ok(None);
        }
        let user = user_sid()?;
        check_acl(&parent, &user, AclUse::Parent)?;
        let path = resolved.join(format!("msfs-downscale-{}", uuid::Uuid::new_v4()));
        // Also verifies the resolved volume GUID and directory identities.
        let workspace = Root::open(&path, true).map_err(crate::build::local)?;
        check_disjoint(sources, &[workspace]).map_err(crate::build::local)?;

        let sddl = CString::new(format!(
            "O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        ))
        .map_err(io::Error::other)?;
        let mut sd = null_mut();
        ok(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorA(
                sddl.as_ptr().cast(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        })?;
        let sd = Local(sd);
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        ok(unsafe { CreateDirectoryW(wide.as_ptr(), &sa) })?;
        let mut cleanup = Cleanup { path, armed: true };
        let dir = directory(&cleanup.path)
            .and_then(|dir| {
                check_acl(&dir, &user, AclUse::PrivateChild)?;
                Ok(dir)
            })
            .map_err(|e| with_cleanup_error(e, cleanup.remove()))?;
        Ok(Some(Self {
            dir: Dir::from_std_file(dir),
            cleanup,
            _parent: parent,
        }))
    }

    pub(super) fn close(mut self) -> io::Result<()> {
        drop(self.dir);
        self.cleanup.remove()
    }

    #[cfg(feature = "bundled-texconv")]
    pub(super) fn path(&self) -> &Path {
        &self.cleanup.path
    }
}

#[cfg(all(test, feature = "bundled-texconv"))]
mod tests {
    use super::*;
    use crate::{
        converter::{Converter, ConverterInput},
        inventory::windows::identity,
        synthetic_package::Fixture,
    };
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_SUSPENDED, QueryFullProcessImageNameW};

    #[test]
    fn launches_the_locked_override_in_place() {
        let f = Fixture::new();
        let sources = [Root::open(&f.package("synthetic", &[]), false).unwrap()];
        let install = Workspace::new(&sources).unwrap();
        let exe = install.path().join("renamed tool.EXE");
        fs::write(&exe, IMAGE).unwrap();
        let input = ConverterInput::detect(Some(&exe)).unwrap();
        let backend = input
            .prepare(&sources, &install.dir, |_, bytes| {
                assert_eq!(bytes, 0, "no override extraction");
                Ok(())
            })
            .unwrap();
        let Converter::DirectXTex {
            ref executable,
            ref workspace,
        } = backend
        else {
            unreachable!()
        };
        let path = workspace.path().to_owned();
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        assert_eq!(
            File::options()
                .write(true)
                .open(&exe)
                .unwrap_err()
                .raw_os_error(),
            Some(32)
        );

        // Ask Windows which image it actually mapped. No test DLL or image code runs.
        let mut child = executable
            .command(&path)
            .creation_flags(CREATE_SUSPENDED)
            .spawn()
            .unwrap();
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        let result = ok(unsafe {
            QueryFullProcessImageNameW(child.as_raw_handle(), 0, buf.as_mut_ptr(), &mut n)
        });
        child.kill().unwrap();
        child.wait().unwrap();
        result.unwrap();
        let image = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
        assert_eq!(
            identity(&File::open(image).unwrap()).unwrap(),
            identity(&File::open(&exe).unwrap()).unwrap()
        );
        backend.close().unwrap();
        assert!(!path.exists());
        fs::rename(&exe, install.path().join("now unlocked.exe")).unwrap();
    }

    #[test]
    fn chooses_only_a_local_safe_parent() {
        let f = Fixture::new();
        let sources = [Root::open(&f.package("synthetic", &[]), false).unwrap()];
        let root = Workspace::new(&sources).unwrap();
        let network = Path::new(r"\\synthetic.invalid\redirected\LocalAppData");
        let profile = root.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let default =
            Workspace::from_folders(&profile, || panic!("unexpected fallback"), &sources).unwrap();
        assert_eq!(default.path().parent(), Some(profile.as_path()));
        default.close().unwrap();
        let fallback = Workspace::from_folders(network, || Ok(profile.clone()), &sources).unwrap();
        assert_eq!(fallback.path().parent(), Some(profile.as_path()));
        fallback.close().unwrap();
        let err = Workspace::from_folders(
            network,
            || Ok(profile.clone()),
            &[Root::open(&profile, false).unwrap()],
        )
        .err()
        .unwrap()
        .to_string();
        for expected in [
            network.to_str().unwrap(),
            profile.to_str().unwrap(),
            "network",
            "overlap",
        ] {
            assert!(err.contains(expected), "{err}");
        }
        assert_eq!(fs::read_dir(&profile).unwrap().count(), 0);

        let shared = root.path().join("shared");
        fs::create_dir(&shared).unwrap();
        let grant = |rights| {
            assert!(
                Command::new("icacls")
                    .arg(&shared)
                    .args(["/grant:r", rights])
                    .status()
                    .unwrap()
                    .success()
            )
        };
        grant("*S-1-3-0:(OI)(CI)(IO)F");
        let exe = shared.join("pinned.exe");
        fs::write(&exe, IMAGE).unwrap();
        drop(ConverterInput::detect(Some(&exe)).unwrap());
        grant("*S-1-1-0:(OI)(CI)(IO)M");
        let child =
            Workspace::from_folders(&shared, || panic!("unexpected fallback"), &sources).unwrap();
        child.close().unwrap();
        assert_eq!(
            ConverterInput::detect(Some(&exe)).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        grant("*S-1-1-0:(OI)(CI)M");
        assert_eq!(
            ConverterInput::detect(Some(&exe)).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        fs::remove_file(exe).unwrap();
        let err = Workspace::from_folders(network, || Ok(shared.clone()), &sources)
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_dir(&shared).unwrap().count(), 0);
    }

    #[test]
    fn rejects_alias_into_source_before_writing() {
        let f = Fixture::new();
        let sources = [Root::open(&f.package("synthetic", &[]), false).unwrap()];
        let root = Workspace::new(&sources).unwrap();
        let source = root.path().join("private-source");
        fs::create_dir(&source).unwrap();
        let alias = f.0.join("alias");
        // Give the filesystem provider a DOS junction target.
        let target = source.to_str().unwrap().strip_prefix(r"\\?\").unwrap();
        assert!(Command::new("pwsh.exe").args(["-NoProfile", "-NonInteractive", "-Command",
            "New-Item -ErrorAction Stop -ItemType Junction -Path $env:ALIAS -Target $env:SOURCE | Out-Null"])
            .env("ALIAS", &alias).env("SOURCE", target).status().unwrap().success());
        assert_eq!(
            identity(&directory(&alias).unwrap()).unwrap(),
            identity(&directory(&source).unwrap()).unwrap()
        );
        let err = Workspace::from_folders(
            &alias,
            || panic!("unexpected fallback"),
            &[Root::open(&source, false).unwrap()],
        )
        .err()
        .unwrap();
        assert!(err.to_string().contains("overlap"), "{err}");
        assert_eq!(fs::read_dir(&source).unwrap().count(), 0);
        fs::remove_dir(alias).unwrap();
    }

    #[test]
    fn reports_locked_workspace_on_close_and_on_failed_prepare() {
        let f = Fixture::new();
        let sources = [Root::open(&f.package("synthetic", &[]), false).unwrap()];
        let work = Workspace::new(&sources).unwrap();
        for fail_prepare in [false, true] {
            let mut path = PathBuf::new();
            let mut lock = None;
            let backend =
                ConverterInput::detect(None)
                    .unwrap()
                    .prepare(&sources, &work.dir, |dir, _| {
                        path = final_path(&dir.try_clone()?.into_std_file(), VOLUME_NAME_DOS)?;
                        let file = path.join("held");
                        fs::write(&file, b"synthetic")?;
                        lock = Some(
                            File::options()
                                .read(true)
                                .share_mode(FILE_SHARE_READ)
                                .open(file)?,
                        );
                        if fail_prepare {
                            Err(io::Error::other("synthetic preflight failure"))
                        } else {
                            Ok(())
                        }
                    });
            let err = if fail_prepare {
                let err = backend.err().unwrap();
                assert!(err.to_string().contains("synthetic preflight failure"));
                err
            } else {
                backend.unwrap().close().unwrap_err()
            };
            assert!(err.to_string().contains(path.to_str().unwrap()), "{err}");
            drop(lock);
            fs::remove_dir_all(path).unwrap();
        }
    }
}
