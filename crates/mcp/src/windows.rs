//! MCP discovery contains a fresh secret. Set a protected DACL at creation
//! and check the actual file handle before either writing or reading it.
use std::{
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{addr_of, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        *,
    },
    Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, SECURITY_IDENTIFICATION,
    },
    System::{
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

fn check(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// GetTokenInformation appends the SID to TOKEN_USER. Keep its storage alive
// and at the same address until the call using the SID returns.
fn with_user<T>(apply: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    #[repr(C)]
    struct User {
        info: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut user = User {
        info: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut token = null_mut();
    // SAFETY: the process pseudo-handle is valid and the new token handle is
    // owned only on success. The buffer has TOKEN_USER alignment and capacity.
    unsafe {
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let token = OwnedHandle::from_raw_handle(token);
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut user).cast(),
            size_of::<User>() as u32,
            &mut 0,
        ))?;
    }
    apply(user.info.User.Sid)
}

pub(super) fn private_tempfile(dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    with_user(|user| {
        const SIZE: usize =
            size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + SECURITY_MAX_SID_SIZE as usize;
        let mut storage = [0u32; SIZE.div_ceil(4)];
        let acl = storage.as_mut_ptr().cast();
        // SAFETY: storage is DWORD-aligned with space for a single user ACE.
        // Both ACL and SID remain live throughout CreateFileW.
        unsafe {
            check(InitializeAcl(acl, SIZE as u32, ACL_REVISION))?;
            check(AddAccessAllowedAce(
                acl,
                ACL_REVISION,
                FILE_ALL_ACCESS,
                user,
            ))?;
        }
        let mut descriptor = SECURITY_DESCRIPTOR {
            Revision: SECURITY_DESCRIPTOR_REVISION as u8,
            Control: SE_DACL_PRESENT | SE_DACL_PROTECTED,
            Owner: user,
            Dacl: acl,
            ..Default::default()
        };
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: (&raw mut descriptor).cast(),
            bInheritHandle: 0,
        };
        let temp = tempfile::Builder::new().make_in(dir, |path| {
            let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
            if name.contains(&0) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            name.push(0);
            // SAFETY: name is NUL-terminated and the descriptor is valid until
            // the call returns. Transfer the unique handle only on success.
            unsafe {
                let handle = CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_DELETE,
                    &attributes,
                    CREATE_NEW,
                    0,
                    null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    return Err(io::Error::last_os_error());
                }
                Ok(File::from_raw_handle(handle))
            }
        })?;
        verify(temp.as_file(), user)?;
        Ok(temp)
    })
}

pub(super) fn open_private(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(path)?;
    with_user(|user| verify(&file, user))?;
    Ok(file)
}

fn verify(file: &File, user: PSID) -> io::Result<()> {
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "discovery file is not private",
        )
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(denied());
    }
    let (mut owner, mut acl, mut descriptor) = (null_mut(), null_mut(), null_mut());
    // SAFETY: owner, ACL and ACE point into the system-allocated descriptor.
    // Inspect the ACE only after checking its type and size. The caller holds
    // the current token's SID live. Free the descriptor before returning.
    unsafe {
        let result = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        );
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let mut control = 0;
        let mut ace = null_mut();
        let private = GetSecurityDescriptorControl(descriptor, &mut control, &mut 0) != 0
            && control & SE_DACL_PROTECTED != 0
            && !owner.is_null()
            && EqualSid(owner, user) != 0
            && !acl.is_null()
            && IsValidAcl(acl) != 0
            && (*acl).AceCount == 1
            && GetAce(acl, 0, &mut ace) != 0
            && (*ace.cast::<ACE_HEADER>()).AceType as u32 == ACCESS_ALLOWED_ACE_TYPE
            && (*ace.cast::<ACE_HEADER>()).AceFlags == 0
            && (*ace.cast::<ACE_HEADER>()).AceSize as usize
                == std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart) + GetLengthSid(user) as usize
            && (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask == FILE_ALL_ACCESS
            && EqualSid(
                addr_of!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart)
                    .cast_mut()
                    .cast(),
                user,
            ) != 0;
        LocalFree(descriptor);
        private.then_some(()).ok_or_else(denied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_requires_an_explicit_private_acl_after_publication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        File::create(&path).unwrap();
        assert_eq!(
            open_private(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        private_tempfile(dir.path())
            .unwrap()
            .persist(&path)
            .unwrap();
        open_private(&path).unwrap();
    }
}
