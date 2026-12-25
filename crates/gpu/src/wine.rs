use windows::{
    Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    core::{s, w},
};

/// This process runs under Wine, as in Proton.
pub fn wine() -> bool {
    // SAFETY: ntdll is in every process.
    unsafe { GetModuleHandleW(w!("ntdll.dll")).is_ok_and(|ntdll| GetProcAddress(ntdll, s!("wine_get_version")).is_some()) }
}
