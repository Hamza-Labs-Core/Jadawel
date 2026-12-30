// SPDX-License-Identifier: MPL-2.0
//! Only the system installer layout is trusted. Per-user builds and
//! sandboxes without a verifiable Hub identity stay unavailable.

#[cfg(any(target_os = "linux", target_os = "macos"))]
unsafe extern "C" {
    fn getppid() -> i32;
    fn geteuid() -> u32;
}

#[cfg(target_os = "linux")]
pub fn authenticated() -> bool {
    use std::{fs, os::unix::fs::MetadataExt, path::Path};
    const HUB: &str = "/opt/maktab/maktab-desktop-hub/bin/maktab-desktop-hub";
    // SAFETY: getppid and geteuid have no preconditions.
    let (pid, uid) = unsafe { (getppid(), geteuid()) };
    let parent = format!("/proc/{pid}");
    if pid <= 1
        || !fs::metadata(&parent).is_ok_and(|m| m.uid() == uid)
        || !fs::read_link(format!("{parent}/exe")).is_ok_and(|path| path == Path::new(HUB))
        || !fs::metadata(HUB).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
    {
        return false;
    }
    // SAFETY: getppid has no preconditions. Reject reparenting.
    unsafe { getppid() == pid }
}

#[cfg(target_os = "macos")]
pub fn authenticated() -> bool {
    use std::ffi::c_void;
    const PROC_PIDTBSDINFO: i32 = 3;
    // XNU sys/proc_info.h, struct proc_bsdinfo. Only the effective UID
    // is read. Preserve the alignment and size of both trailing time fields.
    #[repr(C)]
    struct ProcBsdInfo {
        _flags_status_xstatus_pid_ppid: [u32; 5],
        uid: u32,
        _gid_ruid_rgid_svuid_svgid_reserved: [u32; 6],
        _comm: [u8; 16],
        _name: [u8; 32],
        _nfiles_pgid_pjobc_tdev_tpgid: [u32; 5],
        _nice: i32,
        _start: [u64; 2],
    }
    const _: () = assert!(size_of::<ProcBsdInfo>() == 136);
    const _: () = assert!(std::mem::offset_of!(ProcBsdInfo, uid) == 20);
    unsafe extern "C" {
        fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
        fn proc_pidpath(pid: i32, buffer: *mut c_void, size: u32) -> i32;
    }
    use std::{fs, mem::MaybeUninit, os::unix::fs::MetadataExt};
    const HUB: &str = "/Applications/maktab-desktop-hub.app/Contents/MacOS/maktab-desktop-hub";
    let mut path = [0u8; 4096];
    let mut info = MaybeUninit::<ProcBsdInfo>::uninit();
    let size = size_of::<ProcBsdInfo>() as i32;
    // SAFETY: both buffers have exactly the advertised capacity. Inspect
    // BSD info only on a complete read, and check the parent again.
    unsafe {
        let pid = getppid();
        pid > 1
            && proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) == size
            && info.assume_init().uid == geteuid()
            && proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) > 0
            && std::ffi::CStr::from_bytes_until_nul(&path)
                .is_ok_and(|p| p.to_bytes() == HUB.as_bytes())
            && fs::metadata(HUB).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
            && getppid() == pid
    }
}

#[cfg(windows)]
mod windows {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        Security::{EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER},
        System::{Diagnostics::ToolHelp::*, Pipes::GetNamedPipeServerProcessId, Threading::*},
    };

    fn parent_id() -> Option<u32> {
        // SAFETY: own the snapshot until enumeration ends; PROCESSENTRY32W
        // carries its exact size and is initialized before each API read.
        unsafe {
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if raw == INVALID_HANDLE_VALUE {
                return None;
            }
            let snapshot = OwnedHandle::from_raw_handle(raw);
            let mut item = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut ok = Process32FirstW(snapshot.as_raw_handle(), &mut item);
            while ok != 0 {
                if item.th32ProcessID == std::process::id() {
                    return Some(item.th32ParentProcessID);
                }
                ok = Process32NextW(snapshot.as_raw_handle(), &mut item);
            }
            None
        }
    }

    fn user(process: HANDLE, buffer: &mut [usize; 64]) -> Option<*mut std::ffi::c_void> {
        // SAFETY: the live process handle is queried read-only. The aligned
        // storage outlives the returned SID and a short buffer fails closed.
        unsafe {
            let mut raw = std::ptr::null_mut();
            if OpenProcessToken(process, TOKEN_QUERY, &mut raw) == 0 {
                return None;
            }
            let token = OwnedHandle::from_raw_handle(raw);
            let mut size = 0;
            if GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer) as u32,
                &mut size,
            ) == 0
            {
                return None;
            }
            Some((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        }
    }

    pub(super) fn verify() -> Option<bool> {
        const HUB: &str = r"C:\Program Files\Maktab\maktab-desktop-hub\maktab-desktop-hub.exe";
        let pid = parent_id()?;
        let mut path = [0u16; 512];
        let mut len = path.len() as u32;
        let mut ours = [0; 64];
        let mut theirs = [0; 64];
        // SAFETY: use live owned handles and bounded buffers, and keep both
        // TOKEN_USER allocations in scope through the EqualSid comparison.
        unsafe {
            for pipe in [
                std::io::stdin().as_raw_handle(),
                std::io::stdout().as_raw_handle(),
            ] {
                let mut server = 0;
                if GetNamedPipeServerProcessId(pipe, &mut server) == 0 || server != pid {
                    return None;
                }
            }
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if raw.is_null() {
                return None;
            }
            let parent = OwnedHandle::from_raw_handle(raw);
            if QueryFullProcessImageNameW(parent.as_raw_handle(), 0, path.as_mut_ptr(), &mut len)
                == 0
                || !String::from_utf16(&path[..len as usize])
                    .ok()?
                    .eq_ignore_ascii_case(HUB)
            {
                return None;
            }
            Some(
                EqualSid(
                    user(GetCurrentProcess(), &mut ours)?,
                    user(parent.as_raw_handle(), &mut theirs)?,
                ) != 0,
            )
        }
    }
}

#[cfg(windows)]
pub fn authenticated() -> bool {
    windows::verify() == Some(true)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn authenticated() -> bool {
    false
}
