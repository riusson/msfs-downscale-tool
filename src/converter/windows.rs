use super::{PIN, digest};
use crate::build::local;
use crate::inventory::{Root, check_disjoint, windows::final_path};
use crate::workflow::collection::Guard;
use cap_tempfile::cap_std::fs::{Dir, MetadataExt, OpenOptions, OpenOptionsExt as _};
#[cfg(test)]
use std::fs;
use std::{
    ffi::{CStr, CString, OsString, c_void},
    fs::File,
    io::{self, Read, Seek},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    ptr::{addr_of, null, null_mut},
};
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FILE_CREATE, FILE_DIRECTORY_FILE, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
    },
};
use windows_sys::Win32::{
    Foundation::{GENERIC_EXECUTE, GENERIC_READ, LocalFree, RtlNtStatusToDosError, UNICODE_STRING},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, Authorization::*, DACL_SECURITY_INFORMATION, GetAce,
        GetSecurityDescriptorControl, GetTokenInformation, INHERIT_ONLY_ACE,
        OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileDispositionInfo, GetDriveTypeW, SetFileInformationByHandle,
        VOLUME_NAME_DOS,
    },
    System::{
        Com::CoTaskMemFree,
        IO::IO_STATUS_BLOCK,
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

#[cfg(feature = "bundled-texconv")]
macro_rules! runtime_files {
    ($($name:literal),+) => {
        &[$(($name, include_bytes!(concat!("../../target/windows-runtime/", $name)))),+]
    };
}
#[cfg(feature = "bundled-texconv")]
const RUNTIME: &[(&str, &[u8])] = runtime_files!(
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "vcomp140.dll"
);
#[cfg(not(feature = "bundled-texconv"))]
const RUNTIME: &[(&str, &[u8])] = &[];

pub(super) fn runtime_bytes() -> u64 {
    RUNTIME.iter().map(|(_, image)| image.len() as u64).sum()
}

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
        "unsafe directory owner or permissions",
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AclUse {
    Installation,
    Parent,
    PrivateChild,
    #[cfg(test)]
    PrivateContents,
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
                if matches!(usage, AclUse::Installation | AclUse::Parent) && mask & !read == 0 {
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
    lock: File,
    _runtime_locks: Vec<File>,
}

pub(super) fn open_override(path: &Path) -> io::Result<File> {
    if !exe_name(path) {
        return Err(io::Error::other("expected a .exe file"));
    }
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    let mut executable = Executable::verify(file)?;
    let parent = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(executable.path.parent().ok_or_else(denied)?)?;
    check_acl(&parent, &user_sid()?, AclUse::Installation)?;
    executable.lock.rewind()?;
    Ok(executable.lock)
}

fn exe_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        && path
            .file_name()
            .is_some_and(|s| !s.encode_wide().any(|c| c == b':' as u16))
}

impl Executable {
    fn verify(mut file: File) -> io::Result<Self> {
        let path = final_path(&file, VOLUME_NAME_DOS)?;
        if !exe_name(&path) || !file.metadata()?.is_file() {
            return Err(io::Error::other("expected an executable .exe file"));
        }
        if file.metadata()?.len() != 966_480 || digest(&mut file)? != PIN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "texconv SHA-256 mismatch; use the official DirectXTex may2026 x64 release",
            ));
        }
        Ok(Self {
            path,
            lock: file,
            _runtime_locks: Vec::new(),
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

pub(super) fn with_cleanup_error(err: io::Error, cleanup: io::Result<()>) -> io::Error {
    match cleanup {
        Ok(()) => err,
        Err(cleanup) => io::Error::new(err.kind(), format!("{err}; {cleanup}")),
    }
}

pub(crate) struct Workspace {
    pub(super) dir: Dir,
    path: PathBuf,
    remove_on_drop: bool,
    _parent: File,
}

impl std::ops::Deref for Workspace {
    type Target = Dir;

    fn deref(&self) -> &Dir {
        &self.dir
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = self.remove();
        }
    }
}

pub(crate) fn private_temp_dir(parent: &Dir) -> io::Result<Workspace> {
    Workspace::create_in(
        parent.try_clone()?.into_std_file(),
        &user_sid()?,
        |_| Ok(()),
    )
}

impl Workspace {
    pub(super) fn new(sources: &[Root], guard: Option<&Guard<'_>>) -> io::Result<Self> {
        Self::from_folders(
            &known_folder(&FOLDERID_LocalAppData, "LocalAppData")?,
            || known_folder(&FOLDERID_Profile, "user profile"),
            sources,
            guard,
        )
    }

    fn from_folders(
        local: &Path,
        profile: impl FnOnce() -> io::Result<PathBuf>,
        sources: &[Root],
        guard: Option<&Guard<'_>>,
    ) -> io::Result<Self> {
        let candidate = |path: &Path| {
            Self::try_local(path, sources, guard).map_err(|e| {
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

    fn try_local(
        parent_path: &Path,
        sources: &[Root],
        guard: Option<&Guard<'_>>,
    ) -> io::Result<Option<Self>> {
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
        Self::create_in(parent, &user, |path| {
            let workspace = [Root::open(path, true).map_err(local)?];
            if let Some(guard) = guard {
                guard.check_external_writes(&workspace)
            } else {
                check_disjoint(sources, &workspace).map_err(local)
            }
        })
        .map(Some)
    }

    fn create_in(
        parent: File,
        user: &str,
        validate: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let name = format!("msfs-downscale-{}", uuid::Uuid::new_v4());
        let path = final_path(&parent, VOLUME_NAME_DOS)?.join(&name);
        validate(&path)?;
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
        let mut wide = name.encode_utf16().collect::<Vec<_>>();
        let len = size_of_val(wide.as_slice()) as u16; // ASCII prefix and one UUID.
        let name = UNICODE_STRING {
            Length: len,
            MaximumLength: len,
            Buffer: wide.as_mut_ptr(),
        };
        let attrs = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.as_raw_handle(),
            ObjectName: &name,
            SecurityDescriptor: sd.0.cast(),
            ..Default::default()
        };
        let mut handle = null_mut();
        // Create and lock the child in one operation: a shared parent can grant
        // DELETE_CHILD even when the new child's own DACL grants no access.
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_GENERIC_READ | DELETE,
                &attrs,
                &mut IO_STATUS_BLOCK::default(),
                null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
                null(),
                0,
            )
        };
        if status < 0 {
            return Err(io::Error::from_raw_os_error(unsafe {
                RtlNtStatusToDosError(status) as i32
            }));
        }
        let dir = unsafe { File::from_raw_handle(handle) };
        if let Err(err) = check_acl(&dir, user, AclUse::PrivateChild) {
            return Err(with_cleanup_error(err, delete_empty(dir.as_raw_handle())));
        }
        Ok(Self {
            dir: Dir::from_std_file(dir),
            path,
            remove_on_drop: true,
            _parent: parent,
        })
    }

    pub(super) fn install(&self, source: impl Read) -> io::Result<Executable> {
        if self.dir.entries()?.next().transpose()?.is_some() {
            return Err(io::Error::other("converter workspace is not empty"));
        }
        let mut executable = Executable::verify(self.install_file("texconv.exe", source)?)?;
        for &(name, image) in RUNTIME {
            let mut file = self.install_file(name, image)?;
            if digest(&mut file)? != digest(image)? {
                return Err(io::Error::other(format!("runtime DLL mismatch: {name}")));
            }
            executable._runtime_locks.push(file);
        }
        Ok(executable)
    }

    fn install_file(&self, name: &str, mut source: impl Read) -> io::Result<File> {
        let mut copy = self
            .dir
            .open_with(name, OpenOptions::new().write(true).create_new(true))?;
        io::copy(&mut source, &mut copy)?;
        drop(copy);
        let locked = self.dir.open_with(
            name,
            OpenOptions::new().read(true).share_mode(FILE_SHARE_READ),
        )?;
        Ok(locked.into_std())
    }

    fn remove(&self) -> io::Result<()> {
        for entry in self.dir.entries()? {
            let entry = entry?;
            let attributes = entry.metadata()?.file_attributes();
            if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                entry.remove_file()?;
            } else if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                entry.remove_dir()?;
            } else {
                self.dir.remove_dir_all(entry.file_name())?;
            }
        }
        delete_empty(self.dir.as_raw_handle())
    }

    pub(crate) fn persist(mut self) {
        self.remove_on_drop = false;
    }

    pub(super) fn close(mut self) -> io::Result<()> {
        self.remove_on_drop = false;
        self.remove().map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("remove converter workspace {}: {err}", self.path.display()),
            )
        })
    }

    #[cfg(all(test, feature = "bundled-texconv"))]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

fn delete_empty(handle: windows_sys::Win32::Foundation::HANDLE) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    ok(unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            size_of_val(&disposition) as u32,
        )
    })
}

#[cfg(test)]
#[test]
fn rejects_batch_scratch_in_library_categories_and_retained_backups() {
    use crate::{
        synthetic_package::Fixture,
        workflow::{Selection, collection::discover},
    };

    let f = Fixture::new();
    let parent = Dir::open_ambient_dir(&f.0, cap_tempfile::cap_std::ambient_authority()).unwrap();
    let private = private_temp_dir(&parent).unwrap();
    let library = Selection {
        source: private.path.join("library"),
        output: f.0.join("output"),
        cap: 2048,
    };
    let category = library.source.join("category");
    fs::create_dir_all(&category).unwrap();
    fs::rename(
        f.package("synthetic", &[]),
        library.source.join("synthetic"),
    )
    .unwrap();
    let backup = private.path.join("backup");
    let profile = backup.join("profile");
    fs::create_dir_all(&profile).unwrap();
    fs::write(backup.join("BACKUP-COMPLETE"), b"").unwrap();

    let collection = discover(&library.source, || false).unwrap();
    let guard = collection.guard(&library).unwrap();
    let sources = [Root::open(&library.source.join("synthetic"), false).unwrap()];
    let err = Workspace::from_folders(
        &category,
        || panic!("unexpected fallback"),
        &sources,
        Some(&guard),
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("overlap"), "{err}");
    assert_eq!(fs::read_dir(category).unwrap().count(), 0);

    let err = Workspace::from_folders(
        Path::new(r"\\synthetic.invalid\redirected\LocalAppData"),
        || Ok(profile.clone()),
        &sources,
        Some(&guard),
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("retained backup"), "{err}");
    assert_eq!(fs::read_dir(profile).unwrap().count(), 0);
}

#[cfg(test)]
#[test]
fn shared_work_permissions_do_not_reach_staged_files() {
    use crate::{build, planning::plan_aggressive, synthetic_ktx2, synthetic_package::Fixture};
    use std::cell::Cell;

    const CHILD: &str = "MSFS_TEST_SHARED_STAGE_ROOT";
    let file = |path: &Path| {
        File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    };
    let user = user_sid().unwrap();
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let f = Fixture::new();
        f.package(
            "synthetic",
            &[
                (
                    "Textures/panel.ktx2",
                    &synthetic_ktx2::texture(133, 32, 16, 4, &[]),
                ),
                ("Textures/panel.ktx2.json", b"{}"),
            ],
        );
        let state = f.0.join("LocalAppData");
        let logs = state.join("msfs-downscale/logs");
        for parent in [f.0.join("shared-work"), logs.clone()] {
            fs::create_dir_all(&parent).unwrap();
            assert!(
                Command::new("icacls")
                    .arg(&parent)
                    .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(check_acl(&file(&parent), &user, AclUse::Installation).is_err());
        }
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "converter::windows::shared_work_permissions_do_not_reach_staged_files"
                ])
                .env(CHILD, &f.0)
                .env("LOCALAPPDATA", state)
                .status()
                .unwrap()
                .success()
        );
        let mut entries = fs::read_dir(logs).unwrap();
        let records = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        check_acl(&file(&records), &user, AclUse::PrivateChild).unwrap();
        for name in ["plan.json", "build-report.json"] {
            check_acl(&file(&records.join(name)), &user, AclUse::PrivateContents).unwrap();
        }
        return;
    };
    assert_eq!(
        build::log_directory().unwrap(),
        root.join("LocalAppData/msfs-downscale/logs")
    );
    let work = root.join("shared-work");
    let sources = [root.join("synthetic")];
    let plan = plan_aggressive(&sources, 8).unwrap();
    let checked = Cell::new(false);
    build::build_with_progress(
        &sources,
        8,
        &build::plan_id(&plan).unwrap(),
        &root.join("output"),
        &work,
        None,
        |phase| {
            if phase == build::BuildPhase::BeforePublish {
                let stage = fs::read_dir(&work).unwrap().next().unwrap().unwrap().path();
                check_acl(&file(&stage), &user, AclUse::PrivateChild).unwrap();
                for name in [
                    "INCOMPLETE",
                    "package",
                    "package/Textures",
                    "package/Textures/panel.ktx2",
                    "package/Textures/panel.ktx2.json",
                    "package/layout.json",
                    "package/manifest.json",
                ] {
                    check_acl(&file(&stage.join(name)), &user, AclUse::PrivateContents).unwrap();
                }
                assert!(fs::rename(&stage, work.join("moved")).is_err());
                checked.set(true);
            }
            false
        },
    )
    .unwrap();
    assert!(checked.get());
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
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
    fn launches_only_the_verified_private_copy_of_the_locked_override() {
        let f = Fixture::new();
        let sources = [Root::open(&f.package("synthetic", &[]), false).unwrap()];
        let install = Workspace::new(&sources, None).unwrap();
        let exe = install.path().join("renamed tool.EXE");
        fs::write(&exe, IMAGE).unwrap();
        fs::write(install.path().join("neighbor.txt"), b"installation only").unwrap();
        let input = ConverterInput::detect(Some(&exe)).unwrap();
        let backend = input
            .prepare(&sources, None, &install.dir, |empty, bytes| {
                assert_eq!(empty.entries()?.count(), 0);
                assert_eq!(bytes, IMAGE.len() as u64 + runtime_bytes());
                assert_eq!(
                    File::options()
                        .write(true)
                        .open(&exe)
                        .unwrap_err()
                        .raw_os_error(),
                    Some(32)
                );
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
        assert_eq!(fs::read_dir(&path).unwrap().count(), 1 + RUNTIME.len());
        for &(name, image) in RUNTIME {
            assert_eq!(fs::read(path.join(name)).unwrap(), image);
            assert_eq!(
                File::options()
                    .write(true)
                    .open(path.join(name))
                    .unwrap_err()
                    .raw_os_error(),
                Some(32)
            );
        }
        let copy = path.join("texconv.exe");
        let copy_id = identity(&File::open(&copy).unwrap()).unwrap();
        assert_ne!(copy_id, identity(&File::open(&exe).unwrap()).unwrap());
        assert_eq!(digest(File::open(&copy).unwrap()).unwrap(), PIN);
        drop(File::options().write(true).open(&exe).unwrap());
        assert_eq!(
            File::options()
                .write(true)
                .open(&copy)
                .unwrap_err()
                .raw_os_error(),
            Some(32)
        );

        // Ask Windows which image it actually mapped. No test DLL or image code runs.
        let cwd = path.join("scratch");
        fs::create_dir(&cwd).unwrap();
        let mut child = executable
            .command(&cwd)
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
        assert_eq!(identity(&File::open(image).unwrap()).unwrap(), copy_id);
        backend.close().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn chooses_only_a_local_safe_parent() {
        let f = Fixture::new();
        let sources = [Root::open(&f.package("synthetic", &[]), false).unwrap()];
        let root = Workspace::new(&sources, None).unwrap();
        let network = Path::new(r"\\synthetic.invalid\redirected\LocalAppData");
        let profile = root.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let default =
            Workspace::from_folders(&profile, || panic!("unexpected fallback"), &sources, None)
                .unwrap();
        assert_eq!(default.path().parent(), Some(profile.as_path()));
        default.close().unwrap();
        let fallback =
            Workspace::from_folders(network, || Ok(profile.clone()), &sources, None).unwrap();
        assert_eq!(fallback.path().parent(), Some(profile.as_path()));
        fallback.close().unwrap();
        let err = Workspace::from_folders(
            network,
            || Ok(profile.clone()),
            &[Root::open(&profile, false).unwrap()],
            None,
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
            Workspace::from_folders(&shared, || panic!("unexpected fallback"), &sources, None)
                .unwrap();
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
        let err = Workspace::from_folders(network, || Ok(shared.clone()), &sources, None)
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_dir(&shared).unwrap().count(), 0);
    }

    #[test]
    fn rejects_alias_into_source_before_writing() {
        let f = Fixture::new();
        let sources = [Root::open(&f.package("synthetic", &[]), false).unwrap()];
        let root = Workspace::new(&sources, None).unwrap();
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
            None,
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
        let work = Workspace::new(&sources, None).unwrap();
        for fail_prepare in [false, true] {
            let mut path = PathBuf::new();
            let mut lock = None;
            let hold = |path: &Path| {
                File::options()
                    .write(true)
                    .create_new(true)
                    .share_mode(FILE_SHARE_READ)
                    .open(path.join("held"))
            };
            let backend = ConverterInput::detect(None).unwrap().prepare(
                &sources,
                None,
                &work.dir,
                |dir, _| {
                    path = final_path(&dir.try_clone()?.into_std_file(), VOLUME_NAME_DOS)?;
                    if fail_prepare {
                        lock = Some(hold(&path)?);
                    }
                    Ok(())
                },
            );
            let err = if fail_prepare {
                let err = backend.err().unwrap();
                assert!(err.to_string().contains("workspace is not empty"));
                err
            } else {
                lock = Some(hold(&path).unwrap());
                backend.unwrap().close().unwrap_err()
            };
            assert!(err.to_string().contains(path.to_str().unwrap()), "{err}");
            drop(lock);
            fs::remove_dir_all(path).unwrap();
        }
    }
}
