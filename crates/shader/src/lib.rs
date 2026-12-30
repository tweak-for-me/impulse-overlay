//! Makes a `Shader` out of the app's WGSL, in its build or as it runs: `marks.wgsl` says what that text is given and gives.
//! The DLL's own shaders are compiled with it too.

use std::{env, ffi::CStr, fs, path::Path, slice};

use naga::{
    ResourceBinding,
    back::{hlsl, spv},
    front::wgsl,
    valid::{Capabilities, ModuleInfo, ValidationFlags, Validator},
};
use types::{Shader, Shape};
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
const MARKS: &str = include_str!("marks.wgsl");

/// For a build script: the `Shader` of a WGSL file goes to `OUT_DIR` as `<its name>.shader`, for `Shader::built(include_bytes!(..))`.
pub fn build(path: &str) -> Result<()> {
    println!("cargo:rerun-if-changed={path}");
    let failed = |error| format!("{path}: {error}");
    let shader = compile(&fs::read_to_string(path).map_err(|error| failed(error.to_string()))?).map_err(failed)?;
    let out = env::var_os("OUT_DIR").ok_or("this is for a build script")?;
    let name = Path::new(path).with_extension("shader");
    fs::write(Path::new(&out).join(name.file_name().ok_or("no file")?), shader.bytes()).map_err(|error| failed(error.to_string()))
}

pub fn compile(text: &str) -> Result<Shader> {
    let source = [OUTPUT, MARKS, text].concat();
    let (module, info) = parse(&source)?;
    let numbers = module.types.iter().find(|(_, of)| of.name.as_deref() == Some("Numbers"));
    let size = numbers.map_or(0, |(_, of)| of.inner.size(module.to_ctx()) as usize);
    if size > size_of::<[f32; Shape::NUMBERS]>() {
        return Err(format!("Numbers takes {size} bytes, a Shape has {} numbers", Shape::NUMBERS));
    }
    let text = translated(&module, &info)?;
    let [vertex, pixel] = [c"vertex", c"pixel"];
    Ok(Shader::pack([
        &dxbc(&text, vertex, c"vs_4_0")?,
        &dxbc(&text, pixel, c"ps_4_0")?,
        &dxbc(&text, vertex, c"vs_5_0")?,
        &dxbc(&text, pixel, c"ps_5_0")?,
        &words(&module, &info)?,
    ]))
}

/// For any Vulkan.
pub fn spirv(source: &str) -> Result<Vec<u8>> {
    let (module, info) = parse(source)?;
    words(&module, &info)
}

pub fn dxbc(source: &str, entry: &CStr, target: &CStr) -> Result<Vec<u8>> {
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
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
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
