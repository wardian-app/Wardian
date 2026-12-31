//! Verify only the peer of the already-read named-pipe request.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;
use tokio::net::windows::named_pipe::NamedPipeServer;
use winapi::shared::minwindef::{BOOL, DWORD, LPVOID, TRUE};
use winapi::um::processthreadsapi::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};
use winapi::um::winnt::{
    TokenUser, HANDLE, PSID, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
};

#[link(name = "advapi32")]
extern "system" {
    fn ImpersonateNamedPipeClient(pipe: HANDLE) -> BOOL;
    fn RevertToSelf() -> BOOL;
    fn GetTokenInformation(
        token: HANDLE,
        class: TOKEN_INFORMATION_CLASS,
        info: LPVOID,
        size: DWORD,
        needed: *mut DWORD,
    ) -> BOOL;
    fn EqualSid(left: PSID, right: PSID) -> BOOL;
}

/// Use the kernel's principal for bytes read from this very pipe. A dedicated
/// joined thread cannot leave a Tokio worker impersonating the client.
pub(in crate::control) fn is_owner_peer(server: &NamedPipeServer) -> bool {
    let pipe = server.as_raw_handle() as usize;
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, move || same_user(pipe as HANDLE))
            .is_ok_and(|thread| thread.join().unwrap_or(false))
    })
}

fn same_user(pipe: HANDLE) -> bool {
    let mut process = null_mut();
    // SAFETY: Process pseudo-handle and output pointer are valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut process) } == 0 {
        return false;
    }
    // SAFETY: OpenProcessToken returned an owned handle.
    let process = unsafe { OwnedHandle::from_raw_handle(process.cast()) };
    let mut peer = null_mut();
    // SAFETY: Caller keeps the connected pipe live through this scoped call.
    // No other app code runs on this dedicated thread during impersonation.
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return false;
    }
    // SAFETY: Thread pseudo-handle and output pointer are valid. TRUE opens
    // the query handle using the Desktop context, not the peer's rights.
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &mut peer) } != 0;
    let peer = opened.then(|| {
        // SAFETY: OpenThreadToken returned an owned handle.
        unsafe { OwnedHandle::from_raw_handle(peer.cast()) }
    });
    // SAFETY: Revert on the same thread before doing any further work. An
    // error refuses the command and the scoped thread immediately exits.
    if unsafe { RevertToSelf() } == 0 {
        return false;
    }
    let Some(peer) = peer else { return false };
    let (Some(owner), Some(peer)) = (token_user(&process), token_user(&peer)) else {
        return false;
    };
    // SAFETY: The checked TOKEN_USER allocations still own both valid SIDs.
    unsafe { EqualSid(sid(&owner), sid(&peer)) != 0 }
}

fn token_user(token: &OwnedHandle) -> Option<Box<[usize; 32]>> {
    // Aligned, stable space for TOKEN_USER and the maximum Windows user SID.
    let mut storage = Box::new([0_usize; 32]);
    let mut needed = 0;
    // SAFETY: The storage is aligned, writable, and exactly the declared size.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle().cast(),
            TokenUser,
            storage.as_mut_ptr().cast(),
            std::mem::size_of_val(storage.as_ref()) as DWORD,
            &mut needed,
        )
    };
    (read != 0).then_some(storage)
}

fn sid(storage: &[usize; 32]) -> PSID {
    // SAFETY: caller passes storage initialized by a successful TokenUser read.
    unsafe { (*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid }
}
