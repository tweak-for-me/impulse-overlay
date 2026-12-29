//! A DLL into a running process, by `LoadLibraryW` there. An app with a loader of its own does without.

mod exports;
mod wine;

use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::ffi::OsStrExt,
    path::{self, Path, PathBuf},
    process,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{ERROR_PARTIAL_COPY, HANDLE, HMODULE},
        System::{
            Diagnostics::{
                Debug::WriteProcessMemory,
                ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
            },
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx},
            ProcessStatus::{K32EnumProcessModulesEx, K32GetModuleBaseNameW, LIST_MODULES_ALL},
            SystemInformation::GetSystemWow64DirectoryW,
            Threading::{
                CreateRemoteThread, GetExitCodeThread, IsWow64Process, OpenProcess, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, WaitForSingleObject,
            },
        },
    },
    core::{BOOL, HSTRING, Owned, PCSTR},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// By the executable's name. Refuses one two processes have.
pub fn pid_of(exe: &str) -> Result<u32> {
    let mut found = Vec::new();
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: a plain Toolhelp walk.
    unsafe {
        let snapshot = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
        let mut more = Process32FirstW(*snapshot, &mut entry);
        while more.is_ok() {
            if text(&entry.szExeFile).eq_ignore_ascii_case(exe) {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(*snapshot, &mut entry);
        }
    }
    match found[..] {
        [pid] => Ok(pid),
        _ => Err(format!("{} processes named {exe}", found.len()).into()),
    }
}

pub fn has_module(pid: u32, dll: &str) -> Result<bool> {
    Ok(module(pid, dll)?.is_some())
}

/// Where `dll` lies in the process.
fn module(pid: u32, dll: &str) -> Result<Option<usize>> {
    let (mut modules, mut name) = ([HMODULE::default(); 1024], [0; 260]);
    // SAFETY: the sizes are the arrays'; a module that goes meanwhile only has no name.
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid)?);
        let count = modules_of(&process, &mut modules)?;
        for module in &modules[..count] {
            let length = K32GetModuleBaseNameW(*process, Some(*module), &mut name) as usize;
            if text(&name[..length]).eq_ignore_ascii_case(dll) {
                return Ok(Some(module.0 as usize));
            }
        }
    }
    Ok(None)
}

/// Not by Toolhelp: Wine's does not see the modules of a 32-bit process.
fn modules_of(process: &HANDLE, modules: &mut [HMODULE]) -> Result<usize> {
    let (mut size, mut tries) = (0, 0);
    loop {
        // SAFETY: the size is the array's.
        let listed = unsafe {
            K32EnumProcessModulesEx(*process, modules.as_mut_ptr(), size_of_val(modules) as u32, &mut size, LIST_MODULES_ALL.0).ok()
        };
        match listed {
            // Its list changes right now.
            Err(error) if error.code() == ERROR_PARTIAL_COPY.to_hresult() && tries < 200 => tries += 1,
            listed => return Ok(listed.map(|()| (size as usize / size_of::<HMODULE>()).min(modules.len()))?),
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// `false`: a 32-bit process on a 64-bit Windows, which takes 32-bit DLLs only.
pub fn is_x64(pid: u32) -> Result<bool> {
    let mut x86 = BOOL(0);
    // SAFETY: a local output; the handle is ours.
    unsafe { IsWow64Process(*Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?), &mut x86)? };
    Ok(!x86.as_bool())
}

/// A copy in the folder `injected` beside `dll`, under its contents' hash: a game keeps the file, a build must not.
pub fn copy(dll: &Path) -> Result<PathBuf> {
    let bytes = fs::read(dll).map_err(|error| format!("{}: {error}", dll.display()))?;
    let mut hash = DefaultHasher::new();
    bytes.hash(&mut hash);
    let name = dll.file_stem().ok_or("no file name")?.to_string_lossy();
    let copy = dll.with_file_name("injected").join(format!("{name}-{:016x}.dll", hash.finish()));
    if !copy.exists() {
        fs::create_dir_all(copy.with_file_name(""))?;
        // There whole or not at all: another one may load it now.
        static PART: AtomicU32 = AtomicU32::new(0);
        let part = copy.with_extension(format!("{}-{}", process::id(), PART.fetch_add(1, Relaxed)));
        fs::write(&part, bytes)?;
        if let Err(error) = fs::rename(&part, &copy) {
            let _ = fs::remove_file(&part);
            if !copy.exists() {
                return Err(error.into());
            }
        }
    }
    Ok(copy)
}

/// `dll`: built for what the process is, see `is_x64`.
pub fn load(pid: u32, dll: &Path) -> Result<()> {
    // The game has a current folder of its own.
    let path: Vec<u16> = path::absolute(dll)?.as_os_str().encode_wide().chain([0]).collect();
    let bytes = size_of_val(&path[..]);
    let access = PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE;
    let x64 = is_x64(pid)?;
    let [load] = places(pid, x64, "kernel32.dll", ["LoadLibraryW"])?;
    let load = load.ok_or("no LoadLibraryW")?;
    // SAFETY: `load` is `LoadLibraryW` there, and takes the path we wrote.
    unsafe {
        let process = Owned::new(OpenProcess(access, false, pid)?);
        let remote = VirtualAllocEx(*process, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        WriteProcessMemory(*process, remote, path.as_ptr().cast(), bytes, None)?;
        let start = std::mem::transmute::<usize, unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>(load);
        let held = wine::hold(pid, x64);
        let thread = CreateRemoteThread(*process, None, 0, Some(start), Some(remote), 0, None);
        drop(held);
        let thread = Owned::new(thread?);
        if WaitForSingleObject(*thread, 10_000).0 != 0 {
            // The thread may still read the path: it stays.
            return Err("the game did not load the DLL in 10 s".into());
        }
        let mut loaded = 0;
        GetExitCodeThread(*thread, &mut loaded)?;
        VirtualFreeEx(*process, remote, 0, MEM_RELEASE)?;
        if loaded == 0 { Err("the game refused the DLL".into()) } else { Ok(()) }
    }
}

/// Where functions of a DLL of the system's lie in the process.
fn places<const N: usize>(pid: u32, x64: bool, dll: &str, functions: [&str; N]) -> Result<[Option<usize>; N]> {
    if x64 {
        // SAFETY: a plain call. The DLL lies at one address in every process of a kind.
        let ours = unsafe { GetModuleHandleW(&HSTRING::from(dll))? };
        // SAFETY: the name ends with a zero.
        let place = |name: &str| unsafe { GetProcAddress(ours, PCSTR(format!("{name}\0").as_ptr())) };
        return Ok(functions.map(|name| place(name).map(|function| function as usize)));
    }
    let base = module(pid, dll)?.ok_or_else(|| format!("the game has no {dll} yet"))?;
    let mut folder = [0; 260];
    // SAFETY: the length goes with the buffer.
    unsafe { GetSystemWow64DirectoryW(Some(&mut folder)) };
    let file = fs::read(Path::new(&text(&folder)).join(dll))?;
    Ok(functions.map(|name| exports::place_of(&file, name).map(|place| base + place)))
}

fn text(name: &[u16]) -> String {
    String::from_utf16_lossy(name.split(|&unit| unit == 0).next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::{
        env,
        io::Read,
        process::{Command, Stdio},
    };

    use super::*;

    /// A DLL of Windows that no console program has, into one of either kind that waits for a line from us.
    #[test]
    fn a_dll_goes_into_processes_of_both_kinds() -> Result<()> {
        for (folder, x64) in [("System32", true), ("SysWOW64", false)] {
            let mut old = Command::new(format!(r"C:\Windows\{folder}\cmd.exe")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
            // It greets: its own modules are there.
            old.stdout.as_mut().ok_or("no output")?.read_exact(&mut [0])?;
            let pid = old.id();
            let went = (|| {
                let refused = load(pid, Path::new("none.dll")).is_err();
                let before = has_module(pid, "avrt.dll")?;
                load(pid, &Path::new(r"C:\Windows").join(folder).join("avrt.dll"))?;
                Ok::<_, Box<dyn std::error::Error>>((is_x64(pid)?, refused, before, has_module(pid, "avrt.dll")?))
            })();
            let lives = old.try_wait()?.is_none();
            old.kill()?;
            assert_eq!((went?, lives), ((x64, true, false, true), true), "{folder}");
        }
        Ok(())
    }

    #[test]
    fn a_copy_is_named_by_what_is_in_it() -> Result<()> {
        let folder = env::temp_dir().join(format!("overlay-inject-{}", process::id()));
        fs::create_dir_all(&folder)?;
        let dll = folder.join("some.dll");
        let of = |contents: &str| -> Result<PathBuf> {
            fs::write(&dll, contents)?;
            thread::scope(|scope| {
                let copies: Vec<_> = (0..4).map(|_| scope.spawn(|| copy(&dll).ok())).collect();
                let mut copies: Vec<_> = copies.into_iter().filter_map(|copy| copy.join().ok()?).collect();
                assert!(copies.len() == 4 && copies.iter().all(|copy| *copy == copies[0]));
                Ok(copies.remove(0))
            })
        };
        let (first, second) = (of("first")?, of("second")?);
        assert_eq!([fs::read_to_string(&first)?, fs::read_to_string(&second)?], ["first", "second"]);
        assert_eq!(fs::read_dir(folder.join("injected"))?.count(), 2, "no parts are left");
        Ok(fs::remove_dir_all(folder)?)
    }
}
