//! Makes a `Shader` out of the app's WGSL, in its build or as it runs: `marks.wgsl` says what that text is given and gives.
//! The DLL's own shaders are compiled with it too.

pub mod safe;

#[cfg(windows)]
use std::slice;
use std::{env, ffi::CStr, fs, path::Path};

use naga::{
    ResourceBinding,
    back::{hlsl, spv},
    front::wgsl,
    valid::{Capabilities, ModuleInfo, ValidationFlags, Validator},
};
use types::{Shader, Shape};
#[cfg(windows)]
use windows::{
    Win32::Graphics::Direct3D::{
        Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
        ID3DBlob,
    },
    core::PCSTR,
};

pub type Result<T> = std::result::Result<T, String>;

/// How the game's picture takes a colour.
pub const OUTPUT: &str = include_str!("output.wgsl");
pub const MARKS: &str = include_str!("marks.wgsl");

/// For a build script: the `Shader` of a WGSL file goes to `OUT_DIR` as `<its name>.shader`, for `Shader::built(include_bytes!(..))`.
/// Only Windows has the compiler: a build elsewhere takes the file a build there left in `OVERLAY_SHADERS_DIR`.
pub fn build(path: &str) -> Result<()> {
    build_with(path, &[])
}

/// Append trusted WGSL files to the entry points in `path`.
pub fn build_with(path: &str, more: &[&str]) -> Result<()> {
    for file in std::iter::once(&path).chain(more) {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-env-changed=OVERLAY_SHADERS_DIR");
    let failed = |error| format!("{path}: {error}");
    let name = Path::new(path).with_extension("shader");
    let name = name.file_name().ok_or("no file")?;
    let bytes = match env::var_os("OVERLAY_SHADERS_DIR") {
        Some(made) => fs::read(Path::new(&made).join(name)).map_err(|error| failed(error.to_string()))?,
        None => {
            let mut text = String::new();
            for file in std::iter::once(&path).chain(more) {
                text.push_str(&fs::read_to_string(file).map_err(|error| failed(error.to_string()))?);
                text.push('\n');
            }
            compile(&text).map_err(failed)?.bytes().to_vec()
        }
    };
    let out = env::var_os("OUT_DIR").ok_or("this is for a build script")?;
    fs::write(Path::new(&out).join(name), bytes).map_err(|error| failed(error.to_string()))
}

pub fn compile(text: &str) -> Result<Shader> {
    let source = [OUTPUT, MARKS, text].concat();
    let (module, info) = parse(&source)?;
    check_numbers(&module)?;
    pack(&translated(&module, &info)?, &words(&module, &info)?, dxbc)
}

fn check_numbers(module: &naga::Module) -> Result<()> {
    let numbers = module.types.iter().find(|(_, of)| of.name.as_deref() == Some("Numbers"));
    let size = numbers.map_or(0, |(_, of)| of.inner.size(module.to_ctx()) as usize);
    if size > size_of::<[f32; Shape::NUMBERS]>() {
        return Err(format!("Numbers takes {size} bytes, a Shape has {} numbers", Shape::NUMBERS));
    }
    Ok(())
}

fn pack(text: &str, spirv: &[u8], compile: fn(&str, &CStr, &CStr) -> Result<Vec<u8>>) -> Result<Shader> {
    let [vertex, pixel] = [c"vertex", c"pixel"];
    Ok(Shader::pack([
        &compile(text, vertex, c"vs_4_0")?,
        &compile(text, pixel, c"ps_4_0")?,
        &compile(text, vertex, c"vs_5_0")?,
        &compile(text, pixel, c"ps_5_0")?,
        spirv,
    ]))
}

/// For any Vulkan.
pub fn spirv(source: &str) -> Result<Vec<u8>> {
    let (module, info) = parse(source)?;
    words(&module, &info)
}

#[cfg(not(windows))]
pub fn dxbc(_: &str, _: &CStr, _: &CStr) -> Result<Vec<u8>> {
    Err("only Windows compiles a shader for D3D: set OVERLAY_SHADERS_DIR".into())
}

#[cfg(windows)]
pub fn dxbc(source: &str, entry: &CStr, target: &CStr) -> Result<Vec<u8>> {
    compile_d3d(source, entry, target, D3DCOMPILE_OPTIMIZATION_LEVEL3)
}

#[cfg(windows)]
fn compile_d3d(source: &str, entry: &CStr, target: &CStr, flags: u32) -> Result<Vec<u8>> {
    let (mut code, mut errors) = (None, None);
    // SAFETY: the pointers are to live data for the length of the call.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr().cast()),
            PCSTR(target.as_ptr().cast()),
            flags,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    // SAFETY: a blob's pointer and size describe its own memory.
    let bytes = |blob: ID3DBlob| unsafe { slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()).to_vec() };
    match (result, code) {
        (Ok(()), Some(code)) => Ok(bytes(code)),
        (result, _) => Err(errors.map_or_else(|| format!("{result:?}"), |errors| String::from_utf8_lossy(&bytes(errors)).into_owned())),
    }
}

fn parse(source: &str) -> Result<(naga::Module, ModuleInfo)> {
    let module = wgsl::parse_str(source).map_err(|error| error.emit_to_string(source))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::IMMEDIATES).validate(&module);
    Ok((module, info.map_err(|error| error.emit_to_string(source))?))
}

fn words(module: &naga::Module, info: &ModuleInfo) -> Result<Vec<u8>> {
    let options = spv::Options { lang_version: (1, 0), ..Default::default() };
    let words = spv::write_vec(module, info, &options, None).map_err(|error| error.to_string())?;
    Ok(words.into_iter().flat_map(u32::to_le_bytes).collect())
}

/// In HLSL: the picture is at t0, `stage` at b1, for b0 is the rectangles'.
fn translated(module: &naga::Module, info: &ModuleInfo) -> Result<String> {
    let bind = |group, register| (ResourceBinding { group, binding: 0 }, hlsl::BindTarget { register, ..Default::default() });
    let options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_0,
        binding_map: [bind(0, 0), bind(1, 1)].into_iter().collect(),
        fake_missing_bindings: false,
        // Both cost a third of the time: the app limits its own loops and indices.
        force_loop_bounding: false,
        restrict_indexing: false,
        ..Default::default()
    };
    let mut text = String::new();
    let every = hlsl::PipelineOptions::default();
    hlsl::Writer::new(&mut text, &options, &every).write(module, info, None).map_err(|error| error.to_string())?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use types::Code;

    use super::*;

    const FLAT: &str = "
        @vertex fn vertex(mark: Mark, @builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
            return clip(mark.at.xyz + vec3f(f32(id & 1u), f32(id >> 1u), 0.) * mark.at.w);
        }
        @fragment fn pixel() -> @location(0) vec4f { return seen(stage.numbers.colour, 1.); }";

    fn with(numbers: &str) -> Result<Shader> {
        compile(&format!("struct Numbers {{ colour: vec4f, {numbers} }}\n{FLAT}"))
    }

    #[test]
    fn a_shader_has_code_for_every_driver() {
        let shader = with("").unwrap_or_else(|error| panic!("{error}"));
        for code in [Code::Vertex4, Code::Pixel4, Code::Vertex5, Code::Pixel5, Code::SpirV] {
            assert!(shader.code(code).is_some(), "{code:?}");
        }
    }

    #[test]
    fn what_is_wrong_with_it_is_said() {
        let error = |shader: Result<Shader>| shader.err().unwrap_or_default();
        assert!(with("more: array<vec4f, 31>").is_ok());
        assert!(error(with("more: array<vec4f, 32>")).contains("528 bytes"));
        assert!(error(with("more: nothing")).contains("nothing"));
        assert!(error(compile("struct Numbers { one: f32 }")).contains("vertex"));
    }
}
