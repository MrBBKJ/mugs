//! Files on Windows, for the `vault` crate (which forbids `unsafe`): which file an open handle
//! is, and a DACL for this user only.
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAceEx, CONTAINER_INHERIT_ACE,
    CreateWellKnownSid, DACL_SECURITY_INFORMATION, GetLengthSid, GetSecurityDescriptorControl,
    GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, OBJECT_INHERIT_ACE,
    PROTECTED_DACL_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR, SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TOKEN_QUERY,
    TOKEN_USER, TokenUser, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL,
    FILE_GENERIC_WRITE, FILE_REMOTE_PROTOCOL_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileRemoteProtocolInfo, GetDriveTypeW, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, GetVolumePathNameW, READ_CONTROL,
    ReOpenFile, WRITE_DAC,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub struct Info {
    /// Volume serial number and file index: the same for every handle and name of one file.
    pub volume: u32,
    pub index: u64,
    /// Names (hard links) of the file.
    pub links: u32,
    /// `FILE_ATTRIBUTE_*`.
    pub attributes: u32,
}

pub fn info(file: &File) -> io::Result<Info> {
    // SAFETY: an open handle and an out struct of the type asked for.
    let i = unsafe {
        let mut i: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(file.as_raw_handle(), &mut i) == 0 {
            return Err(io::Error::last_os_error());
        }
        i
    };
    Ok(Info {
        volume: i.dwVolumeSerialNumber,
        index: u64::from(i.nFileIndexHigh) << 32 | u64::from(i.nFileIndexLow),
        links: i.nNumberOfLinks,
        attributes: i.dwFileAttributes,
    })
}

/// A file on a share: its server may not know this computer's accounts.
fn remote(handle: HANDLE) -> bool {
    // SAFETY: the buffer is of the size given. The call fails for local files.
    unsafe {
        let mut i: FILE_REMOTE_PROTOCOL_INFO = std::mem::zeroed();
        GetFileInformationByHandleEx(
            handle,
            FileRemoteProtocolInfo,
            (&raw mut i).cast(),
            size_of::<FILE_REMOTE_PROTOCOL_INFO>() as u32,
        ) != 0
    }
}

/// On a removable drive (a stick, a card): it goes to other computers, where this one's
/// account means nothing. shortcut: an external disk that calls itself fixed is not seen.
fn removable(handle: HANDLE) -> bool {
    const DRIVE_REMOVABLE: u32 = 2;
    let (mut path, mut root) = (vec![0u16; 32_768], vec![0u16; 32_768]);
    // SAFETY: both buffers are passed with their length; the first is NUL-terminated by a
    // successful call, which leaves room for it.
    unsafe {
        let len = GetFinalPathNameByHandleW(handle, path.as_mut_ptr(), path.len() as u32, 0);
        len != 0
            && (len as usize) < path.len()
            && GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
            && GetDriveTypeW(root.as_ptr()) == DRIVE_REMOVABLE
    }
}

/// An ACL with full control for this process's user and for SYSTEM (backup, search; what
/// root is to a 0600 file), inherited by what is made in a folder. In `u32`s for alignment.
fn wanted(folder: bool) -> Option<Vec<u32>> {
    // SAFETY: every buffer is aligned and passed with its length; the SIDs outlive the calls.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut user = [0u64; 32];
        let mut len = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of_val(&user) as u32,
            &mut len,
        ) == 0
        {
            return None;
        }
        let user: PSID = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut system = [0u32; 17];
        let mut len = size_of_val(&system) as u32;
        let system: PSID = system.as_mut_ptr().cast();
        if CreateWellKnownSid(WinLocalSystemSid, null_mut(), system, &mut len) == 0 {
            return None;
        }
        let mut acl = vec![0u32; 64];
        let p: *mut ACL = acl.as_mut_ptr().cast();
        let inherit = if folder {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        };
        // Exactly as long as its two entries (an entry ends in its SID), so that what is read
        // back compares equal.
        let entry = |sid| (size_of::<ACCESS_ALLOWED_ACE>() - 4) as u32 + GetLengthSid(sid);
        let size = size_of::<ACL>() as u32 + entry(user) + entry(system);
        if size as usize > acl.len() * 4
            || InitializeAcl(p, size, ACL_REVISION) == 0
            || AddAccessAllowedAceEx(p, ACL_REVISION, inherit, FILE_ALL_ACCESS, user) == 0
            || AddAccessAllowedAceEx(p, ACL_REVISION, inherit, FILE_ALL_ACCESS, system) == 0
        {
            return None;
        }
        Some(acl)
    }
}

/// Whether the DACL on `handle` is `acl` already, protected: setting it again on a folder would
/// walk everything in it.
fn has(handle: HANDLE, acl: &[u32]) -> bool {
    // SAFETY: `dacl` points into `sd`, freed only after the comparison; `AclSize` bytes of an
    // ACL are readable, and ours is in a larger buffer (compared only when the sizes agree).
    unsafe {
        let (mut dacl, mut sd) = (null_mut::<ACL>(), null_mut());
        if GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        ) != 0
        {
            return false;
        }
        let (mut control, mut revision) = (0, 0);
        let ours: *const ACL = acl.as_ptr().cast();
        let same = !dacl.is_null()
            && GetSecurityDescriptorControl(sd, &mut control, &mut revision) != 0
            && control & SE_DACL_PROTECTED != 0
            && (*dacl).AclSize == (*ours).AclSize
            && std::slice::from_raw_parts(dacl.cast::<u8>(), usize::from((*ours).AclSize))
                == std::slice::from_raw_parts(ours.cast::<u8>(), usize::from((*ours).AclSize));
        LocalFree(sd);
        same
    }
}

/// Bytes this user may still write on the disk of `dir`; `None` when Windows cannot say.
pub fn free_space(dir: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: a NUL-terminated path and two numbers to fill.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, null_mut()) };
    (ok != 0 && total > 0).then_some(free)
}

/// Lets only this user (and SYSTEM) at an open file or folder, inherited rights removed.
/// Best effort: a volume without ACLs (FAT) keeps the file as it is, and so do a share and a
/// removable drive, where an account of this computer could lock the user and others out.
///
/// A folder's handle is used as it is, so it has to be opened with `READ_CONTROL | WRITE_DAC`:
/// `ReOpenFile` refuses folders (error 5 on Windows 11).
pub fn only_this_user(file: &File) {
    let Ok(folder) = file.metadata().map(|m| m.is_dir()) else {
        return;
    };
    // shortcut: set after the file is made, not with it (std takes no security descriptor);
    // a program opening it in that moment keeps its access. `recreate_private` where it matters.
    let own = if folder {
        let Ok(same) = file.try_clone() else {
            return;
        };
        OwnedHandle::from(same)
    } else {
        // SAFETY: an open handle; the new one is owned at once.
        unsafe {
            let h = ReOpenFile(
                file.as_raw_handle(),
                READ_CONTROL | WRITE_DAC,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                0,
            );
            if h == INVALID_HANDLE_VALUE {
                return;
            }
            OwnedHandle::from_raw_handle(h)
        }
    };
    let handle = own.as_raw_handle();
    if remote(handle) || removable(handle) {
        return;
    }
    let Some(acl) = wanted(folder) else {
        return;
    };
    if has(handle, &acl) {
        return;
    }
    // SAFETY: `acl` is a whole ACL made above.
    unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl.as_ptr().cast(),
            null(),
        );
    }
}

/// Makes the empty file at `path` (open as `file`) again with the narrow DACL given at its
/// creation: handles others opened before stay on the old file, which gets nothing written.
/// A share, a removable drive: `file` as it is (see [`only_this_user`]).
pub fn recreate_private(path: &Path, file: File) -> io::Result<File> {
    let handle = file.as_raw_handle();
    if remote(handle) || removable(handle) {
        return Ok(file);
    }
    let Some(acl) = wanted(false) else {
        return Ok(file);
    };
    // Canonical for the `\\?\` form long paths need, the parent only: no link in the last
    // component is followed.
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name: Vec<u16> = parent
        .canonicalize()?
        .join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?)
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    drop(file);
    std::fs::remove_file(path)?;
    // SAFETY: `sd` and `acl` outlive the call that reads them, `name` is NUL-terminated, and
    // the handle is owned at once.
    unsafe {
        let mut sd: SECURITY_DESCRIPTOR = std::mem::zeroed();
        let p = (&raw mut sd).cast();
        // 1: SECURITY_DESCRIPTOR_REVISION.
        if InitializeSecurityDescriptor(p, 1) == 0
            || SetSecurityDescriptorDacl(p, 1, acl.as_ptr().cast(), 0) == 0
            || SetSecurityDescriptorControl(p, SE_DACL_PROTECTED, SE_DACL_PROTECTED) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: p,
            bInheritHandle: 0,
        };
        let h = CreateFileW(
            name.as_ptr(),
            FILE_GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::core::{s, w};
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    /// The call reports nothing, so the DACL is read back.
    #[test]
    fn a_file_and_a_folder_end_up_with_the_narrow_dacl() {
        let dir = std::env::temp_dir().join(format!("mugs-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        // Wine keeps Unix modes, not the DACL: only a real Windows can read it back.
        // SAFETY: a module always loaded, and a NUL-terminated name.
        let wine = unsafe {
            let ntdll = GetModuleHandleW(w!("ntdll.dll")).unwrap();
            GetProcAddress(ntdll, s!("wine_get_version")).is_some()
        };
        for (path, folder) in [(&file, false), (&dir, true)] {
            let query = || {
                std::fs::OpenOptions::new()
                    .access_mode(READ_CONTROL | if folder { WRITE_DAC } else { 0 })
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                    .open(path)
                    .unwrap()
            };
            let acl = wanted(folder).expect("an ACL");
            assert!(!has(query().as_raw_handle(), &acl), "inherited before");
            only_this_user(&query());
            assert!(
                wine || has(query().as_raw_handle(), &acl),
                "folder: {folder}"
            );
        }
        let open = std::fs::File::open(&file).unwrap();
        assert!(!removable(open.as_raw_handle()), "the system drive");
        drop(open);
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
        // Not under Wine: a deleted file keeps its name there while a reader has it open.
        if !wine {
            let early = std::fs::File::open(&file).unwrap();
            let old = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
            let mut new = recreate_private(&file, old).unwrap();
            new.write_all(b"secret").unwrap();
            drop(new);
            let mut seen = String::new();
            (&early).read_to_string(&mut seen).unwrap();
            assert_eq!(seen, "x", "a handle from before");
            let acl = wanted(false).expect("an ACL");
            let query = std::fs::OpenOptions::new()
                .access_mode(READ_CONTROL)
                .open(&file)
                .unwrap();
            assert!(has(query.as_raw_handle(), &acl));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
