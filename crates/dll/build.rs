//! Compiles the shaders, so that no game loads a compiler for us: `quad.hlsl` for Direct3D, `quad.wgsl` for Vulkan. Puts the version
//! info in: antiviruses distrust a library that says nothing of itself.
#![allow(clippy::expect_used, reason = "a build that fails says why")]

use std::{env, fs, path::Path};

use windows::{
    Win32::Graphics::Direct3D::{
        D3D_SHADER_MACRO,
        Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
    },
    core::{PCSTR, s},
};

fn main() {
    let out = env::var("OUT_DIR").expect("OUT_DIR");
    let out = Path::new(&out);
    direct3d(out);
    vulkan(out);
    version();
}

fn version() {
    println!("cargo:rerun-if-changed=src/version.rc");
    let number = [env!("CARGO_PKG_VERSION_MAJOR"), env!("CARGO_PKG_VERSION_MINOR"), env!("CARGO_PKG_VERSION_PATCH")];
    let suffix = if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86") { "32" } else { "" };
    let macros = [
        format!("VERSION={},0", number.join(",")),
        format!("VERSION_TEXT=\"{}\"", env!("CARGO_PKG_VERSION")),
        format!("NAME=\"impulse_overlay{suffix}.dll\""),
    ];
    embed_resource::compile_for_cdylib("src/version.rc", macros).manifest_required().expect("version.rc");
}

fn shader(name: &str) -> Vec<u8> {
    let path = format!("src/draw/{name}");
    println!("cargo:rerun-if-changed={path}");
    fs::read(&path).expect(name)
}

fn vulkan(out: &Path) {
    use naga::{back::spv, front::wgsl, valid};
    let source = String::from_utf8(shader("quad.wgsl")).expect("text");
    let module = wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
    let mut validator = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::IMMEDIATES);
    let info = validator.validate(&module).expect("a valid quad.wgsl");
    let words = spv::write_vec(&module, &info, &spv::Options { lang_version: (1, 0), ..Default::default() }, None).expect("SPIR-V");
    fs::write(out.join("quad.spv"), words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<_>>()).expect("write");
}

fn direct3d(out: &Path) {
    // A root signature is for Direct3D 12 and its shader model alone.
    let rooted = [D3D_SHADER_MACRO { Name: s!("ROOTED"), Definition: s!("1") }, D3D_SHADER_MACRO::default()];
    let plain = [D3D_SHADER_MACRO::default()];
    for (name, file, entry, target, macros) in [
        ("vs_5_0", "quad.hlsl", c"vertex", c"vs_5_0", &rooted[..]),
        ("ps_5_0", "quad.hlsl", c"pixel", c"ps_5_0", &plain),
        ("vs_4_0", "quad.hlsl", c"vertex", c"vs_4_0", &plain),
        ("ps_4_0", "quad.hlsl", c"pixel", c"ps_4_0", &plain),
        #[cfg(feature = "depth")]
        ("pick", "d3d11/pick.hlsl", c"pick", c"cs_5_0", &plain),
        #[cfg(feature = "depth")]
        ("pick_sample", "d3d11/pick.hlsl", c"pick_sample", c"cs_5_0", &plain),
    ] {
        let source = shader(file);
        let (mut code, mut errors) = (None, None);
        // SAFETY: the pointers are to live data for the length of the call.
        let result = unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                PCSTR::null(),
                Some(macros.as_ptr()),
                None,
                PCSTR(entry.as_ptr().cast()),
                PCSTR(target.as_ptr().cast()),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        // SAFETY: a blob's pointer and size describe its own memory.
        let bytes = |blob: &windows::Win32::Graphics::Direct3D::ID3DBlob| unsafe {
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()).to_vec()
        };
        if result.is_err() {
            panic!("{file}: {}", errors.as_ref().map(|blob| String::from_utf8_lossy(&bytes(blob)).into_owned()).unwrap_or_default());
        }
        fs::write(out.join(format!("{name}.dxbc")), bytes(code.as_ref().expect("code"))).expect("write");
    }
}
