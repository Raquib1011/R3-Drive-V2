//! Things only the Windows app does: keep the PC awake while it shares, and
//! open films in VLC.

use std::path::PathBuf;

use windows::{
    core::{w, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            Power::{PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest},
            Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ},
            Threading::{REASON_CONTEXT, REASON_CONTEXT_0},
        },
    },
};

/// While this exists, Windows doesn't put the PC to sleep on its own (the
/// screen may still turn off, and Sleep in the Start menu still works).
/// `powercfg /requests` shows it with its reason.
pub struct Awake(HANDLE);

// SAFETY: a power request handle may be used from any thread.
unsafe impl Send for Awake {}

impl Awake {
    pub fn new() -> Option<Self> {
        const SIMPLE_STRING: u32 = 1; // POWER_REQUEST_CONTEXT_SIMPLE_STRING
        let reason = w!("R3-Drive is sharing folders");
        let context = REASON_CONTEXT {
            Version: 0, // POWER_REQUEST_CONTEXT_VERSION
            Flags: windows::Win32::System::Threading::POWER_REQUEST_CONTEXT_FLAGS(SIMPLE_STRING),
            Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(reason.as_ptr() as *mut _) },
        };
        // SAFETY: the context and its text outlive the call; the handle is
        // closed once, in Drop.
        unsafe {
            let handle = PowerCreateRequest(&context).ok()?;
            let awake = Self(handle);
            PowerSetRequest(handle, PowerRequestSystemRequired).ok()?;
            Some(awake)
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        unsafe {
            let _ = PowerClearRequest(self.0, PowerRequestSystemRequired);
            let _ = CloseHandle(self.0);
        }
    }
}

/// VLC, if it is installed. Only from where its installer puts it (needs
/// administrator rights to change), not from the search path.
pub fn vlc() -> Option<PathBuf> {
    let mut places = Vec::new();
    for key in [w!("SOFTWARE\\VideoLAN\\VLC"), w!("SOFTWARE\\WOW6432Node\\VideoLAN\\VLC")] {
        let mut text = [0u16; 512];
        let mut bytes = std::mem::size_of_val(&text) as u32;
        // SAFETY: the buffer is as long as `bytes` says.
        let found = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key,
                w!("InstallDir"),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr() as *mut _),
                Some(&mut bytes),
            )
        };
        if found.is_ok() {
            let len = text.iter().position(|c| *c == 0).unwrap_or(0);
            places.push(PathBuf::from(String::from_utf16_lossy(&text[..len])));
        }
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(dir) = std::env::var_os(var) {
            places.push(PathBuf::from(dir).join("VideoLAN").join("VLC"));
        }
    }
    places.into_iter().filter(|p| p.is_absolute()).map(|p| p.join("vlc.exe")).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pc_is_asked_to_stay_awake_and_let_go_again() {
        let awake = Awake::new().expect("Windows accepts the request");
        drop(awake);
        // Installed or not, looking for VLC works.
        assert!(vlc().is_none_or(|p| p.ends_with("vlc.exe")));
    }
}
