//! What cargo built: beside this program, and for 32 bits with `--target i686-pc-windows-msvc`.

use std::{env, path::PathBuf, process::Command};

use crate::Result;

pub const DLL: &str = "impulse_overlay.dll";

pub fn file(name: &str, x86: bool) -> Result<PathBuf> {
    let beside = env::current_exe()?.with_file_name(name);
    let file = if x86 {
        let profile = beside.parent().ok_or("no folder")?;
        let target = profile.parent().ok_or("no target folder")?.join("i686-pc-windows-msvc");
        target.join(profile.file_name().ok_or("no profile")?).join(name)
    } else {
        beside
    };
    if file.is_file() { Ok(file) } else { Err(format!("no {}, cargo build first", file.display()).into()) }
}

/// Of the game, a 32-bit one with `IMPULSE_X86`.
pub fn game() -> Result<Command> {
    let x86 = env::var_os("IMPULSE_X86").is_some();
    let mut command = Command::new(file("demo.exe", x86)?);
    if x86 {
        // As for many an old game: Windows puts its own functions into the tables of Direct3D 9.
        command.env("__COMPAT_LAYER", "DWM8And16BitMitigation");
    }
    command.arg("game");
    Ok(command)
}
