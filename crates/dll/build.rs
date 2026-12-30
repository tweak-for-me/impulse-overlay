//! Compiles the shaders of the rectangles and of the depth, so that no game loads a compiler for us. Puts the version info in:
//! antiviruses distrust a library that says nothing of itself.

use std::{env, error::Error, fs, path::Path};

use overlay_shader::{OUTPUT, dxbc, spirv};

fn main() -> Result<(), Box<dyn Error>> {
    let out = env::var("OUT_DIR")?;
    let write = |name: &str, code: Vec<u8>| fs::write(Path::new(&out).join(name), code);
    let (quad, pick) = (text("quad.hlsl")?, text("d3d11/pick.hlsl")?);
    // A root signature is for Direct3D 12 and its shader model alone.
    let rooted = format!("#define ROOTED 1\n{quad}");
    for (name, source, entry, target) in [
        ("vs_5_0", &rooted, c"vertex", c"vs_5_0"),
        ("ps_5_0", &quad, c"pixel", c"ps_5_0"),
        ("vs_4_0", &quad, c"vertex", c"vs_4_0"),
        ("ps_4_0", &quad, c"pixel", c"ps_4_0"),
        ("pick", &pick, c"pick", c"cs_5_0"),
        ("pick_sample", &pick, c"pick_sample", c"cs_5_0"),
    ] {
        write(&format!("{name}.dxbc"), dxbc(source, entry, target).map_err(|error| format!("{name}: {error}"))?)?;
    }
    write("quad.spv", spirv(&[OUTPUT, &text("quad.wgsl")?].concat())?)?;
    version()
}

fn text(name: &str) -> Result<String, Box<dyn Error>> {
    let path = format!("src/draw/{name}");
    println!("cargo:rerun-if-changed={path}");
    Ok(fs::read_to_string(path)?)
}

fn version() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=src/version.rc");
    let number = [env!("CARGO_PKG_VERSION_MAJOR"), env!("CARGO_PKG_VERSION_MINOR"), env!("CARGO_PKG_VERSION_PATCH")];
    let suffix = if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86") { "32" } else { "" };
    let macros = [
        format!("VERSION={},0", number.join(",")),
        format!("VERSION_TEXT=\"{}\"", env!("CARGO_PKG_VERSION")),
        format!("NAME=\"impulse_overlay{suffix}.dll\""),
    ];
    Ok(embed_resource::compile_for_cdylib("src/version.rc", macros).manifest_required()?)
}
