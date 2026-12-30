use std::{env, error::Error, fs, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let raster = "src/game/load/raster.wgsl";
    println!("cargo:rerun-if-changed={raster}");
    fs::write(Path::new(&env::var("OUT_DIR")?).join("raster.spv"), overlay_shader::spirv(&fs::read_to_string(raster)?)?)?;
    Ok(overlay_shader::build("src/body.wgsl")?)
}
