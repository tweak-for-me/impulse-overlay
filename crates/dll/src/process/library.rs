//! The libraries in the game: found, never brought in, as a game must not load an API it does not use because of us.

use std::{ffi::CStr, fs::File, os::windows::io::AsRawHandle, path::Path, sync::OnceLock};

use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE, MAX_PATH},
        System::{
            LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                GetModuleFileNameW, GetModuleHandleExW, GetProcAddress,
            },
            Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, SEC_IMAGE_NO_EXECUTE, UnmapViewOfFile},
            SystemInformation::GetSystemDirectoryW,
        },
    },
    core::{HSTRING, Owned, PCSTR, PCWSTR},
};

use super::memory::{bytes, read, read_u32};
use crate::error::{Error, Result};

/// Pin a loaded system runtime, not a game-local DLL of the same name.
pub fn loaded(name: &str) -> Option<HMODULE> {
    let mut path = [0; MAX_PATH as usize];
    // SAFETY: both paths live until the calls return.
    unsafe {
        let len = GetSystemDirectoryW(Some(&mut path)) as usize;
        let directory = String::from_utf16(path.get(..len)?).ok()?;
        let mut module = HMODULE::default();
        GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN, &HSTRING::from(format!("{directory}\\{name}")), &mut module).ok()?;
        Some(module)
    }
}

/// The game runs under Wine, as in Proton.
pub fn wine() -> bool {
    static WINE: OnceLock<bool> = OnceLock::new();
    *WINE.get_or_init(|| function("ntdll.dll", c"wine_get_version").is_ok())
}

pub fn function(dll: &str, name: &CStr) -> Result<unsafe extern "system" fn() -> isize> {
    // SAFETY: plain calls with live strings. The library stays loaded.
    unsafe {
        let module = loaded(dll).ok_or_else(Error::from_thread)?;
        GetProcAddress(module, PCSTR(name.as_ptr().cast())).ok_or_else(Error::from_thread)
    }
}

/// Keeps the module whose code or data lies at `address` loaded for good.
pub fn pin(address: usize) {
    let mut module = HMODULE::default();
    // SAFETY: as in `module_at`.
    let _ = unsafe {
        let flags = GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS;
        GetModuleHandleExW(flags, PCWSTR(address as *const u16), &mut module)
    };
}

/// The file name of the module whose code or data lies at `address`, in lower case.
pub fn module_at(address: usize) -> Option<String> {
    module_of(address).map(file_name)
}

/// Another's wrapper of a function is not the function.
pub fn lies_in(dll: &str, address: usize) -> Result<()> {
    match module_at(address).unwrap_or_default() {
        module if module == dll => Ok(()),
        module => Err(Error::new(format!("a function of {dll} lies in {module}"))),
    }
}

/// Where the code of a COM object lies.
pub fn class_module(object: usize) -> Option<String> {
    read(object).and_then(module_at)
}

fn module_of(address: usize) -> Option<HMODULE> {
    let mut module = HMODULE::default();
    // SAFETY: with FROM_ADDRESS the name is an address, which is only looked up.
    unsafe {
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        GetModuleHandleExW(flags, PCWSTR(address as *const u16), &mut module).ok()?;
    }
    Some(module)
}

/// What the module's file has at `address`: the code in memory may be changed.
pub fn on_disk(address: usize, dst: &mut [u8]) -> Option<()> {
    let module = module_of(address)?;
    let file = File::open(path(module)).ok()?;
    // `LoadLibraryExW` would give the loaded module itself.
    // SAFETY: a view of our own, laid out as the module is and never run, gone after the read.
    unsafe {
        let section = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY | SEC_IMAGE_NO_EXECUTE, 0, 0, None).ok()?;
        let view = MapViewOfFile(*Owned::new(section), FILE_MAP_READ, 0, 0, 0);
        let read = (!view.Value.is_null()).then(|| bytes(address - module.0 as usize + view.Value as usize, dst))?;
        let _ = UnmapViewOfFile(view);
        read
    }
}

/// The address the module's file has at `address`, as `on_disk`.
pub fn pointer_on_disk(address: usize) -> Option<usize> {
    let base = module_of(address)?.0 as usize;
    // `ImageBase`: the view is laid out for the module's usual place, the module may have found that one taken.
    let usual = base + read_u32(base + 0x3c)? as usize + 24 + if cfg!(target_pointer_width = "64") { 24 } else { 28 };
    let [pointer, usual] = [address, usual].map(|place| {
        let mut bytes = [0; size_of::<usize>()];
        on_disk(place, &mut bytes).map(|()| usize::from_ne_bytes(bytes))
    });
    Some(pointer?.wrapping_sub(usual?).wrapping_add(base))
}

pub fn file_name(module: HMODULE) -> String {
    let path = path(module).to_lowercase();
    Path::new(&path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

fn path(module: HMODULE) -> String {
    let mut path = [0; MAX_PATH as usize];
    // SAFETY: the buffer's length goes with it.
    let len = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
    String::from_utf16_lossy(&path[..len])
}
