use std::{env, error::Error, fs, path::PathBuf};

use naga::{back::spv, front::wgsl, valid};

fn main() -> Result<(), Box<dyn Error>> {
    let path = "src/game/load/raster.wgsl";
    println!("cargo:rerun-if-changed={path}");
    let source = fs::read_to_string(path)?;
    let module = wgsl::parse_str(&source).map_err(|err| err.emit_to_string(&source))?;
    let info = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::IMMEDIATES).validate(&module)?;
    let words = spv::write_vec(&module, &info, &spv::Options::default(), None)?;
    let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    fs::write(PathBuf::from(env::var("OUT_DIR")?).join("raster.spv"), bytes)?;
    Ok(())
}
