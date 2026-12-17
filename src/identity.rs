//! The local installation has one owner. Neither environment variables nor
//! experiment fields are a source of caller authority.
use anyhow::Result;

pub struct Caller(String);
impl Caller {
    pub fn current() -> Result<Self> {
        Ok(Self(wire::hash(&principal()?)))
    }
    pub fn id(&self) -> &str {
        &self.0
    }
}

#[cfg(unix)]
fn principal() -> Result<Vec<u8>> {
    // SAFETY: geteuid takes no pointers and has no error return.
    Ok(format!("uid/{}", unsafe { libc::geteuid() }).into_bytes())
}

#[cfg(windows)]
fn principal() -> Result<Vec<u8>> {
    // SAFETY: the pseudo-handle is valid for this process.
    principal_for(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() })
}

#[cfg(windows)]
pub fn same_owner(pid: u32) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    // SAFETY: query-only handle, closed on both success and error.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    anyhow::ensure!(!process.is_null(), "unknown pipe peer");
    let peer = principal_for(process);
    unsafe {
        CloseHandle(process);
    }
    anyhow::ensure!(peer? == principal()?, "foreign pipe peer");
    Ok(())
}

#[cfg(windows)]
fn principal_for(process: windows_sys::Win32::Foundation::HANDLE) -> Result<Vec<u8>> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{
            GetLengthSid, GetTokenInformation, IsValidSid, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::Threading::OpenProcessToken,
    };
    let mut token = std::ptr::null_mut();
    let mut buffer = [0usize; 128];
    let mut size = 0;
    // SAFETY: the OS fills the aligned caller-owned TOKEN_USER buffer with a
    // SID valid until that buffer expires. Copy it before returning.
    unsafe {
        anyhow::ensure!(
            OpenProcessToken(process, TOKEN_QUERY, &mut token) != 0,
            "caller unavailable"
        );
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            &mut size,
        );
        CloseHandle(token);
        anyhow::ensure!(ok != 0, "caller unavailable");
        let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        anyhow::ensure!(
            !sid.is_null() && IsValidSid(sid) != 0,
            "invalid local identity"
        );
        Ok(std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize).to_vec())
    }
}
