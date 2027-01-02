use naga::{
    Block, Expression, Function, Span, Statement,
    back::spv,
    proc::{BoundsCheckPolicies, BoundsCheckPolicy::Restrict},
};
use types::Shader;

use crate::{MARKS, OUTPUT, Result, check_numbers, pack};

pub(super) const STEPS: u32 = 32;
pub(super) const EXPANDED: usize = 256;
pub(super) const TINT: &str = "\nfn tint(at: vec3f, time: f32) -> vec4f { return vec4f(ink(), .4); }";

/// Trusted mark entry points plus package functions. Both backends see the same guarded module.
pub fn compile(text: &str, host: &str) -> Result<Shader> {
    let (hlsl, spirv) = translate(text, host)?;
    pack(&hlsl, &spirv, super::dxbc)
}

fn translate(text: &str, host: &str) -> Result<(String, Vec<u8>)> {
    let (module, info) = super::checked(text, &[OUTPUT, MARKS, host].concat(), true)?;
    check_numbers(&module)?;
    let options = spv::Options {
        force_loop_bounding: false,
        bounds_check_policies: BoundsCheckPolicies { index: Restrict, buffer: Restrict, image_load: Restrict, binding_array: Restrict },
        ..Default::default()
    };
    let words = spv::write_vec(&module, &info, &options, None).map_err(|error| format!("line 1: {error}"))?;
    Ok((super::hlsl(&module, &info, true)?, words.into_iter().flat_map(u32::to_le_bytes).collect()))
}

type Names = [(bool, Option<String>)];

pub(super) fn check(f: &Function, names: &Names, sizes: &[u32], at: u32, line: impl Fn(Span) -> u32) -> Result<()> {
    for (id, expr) in f.expressions.iter() {
        let here = || line(f.expressions.get_span(id));
        match expr {
            Expression::GlobalVariable(_) => return Err(format!("line {}: use number, ink, tracked or aimed, not host variables", here())),
            Expression::ZeroValue(ty) | Expression::Compose { ty, .. } if sizes[ty.index()] > 256 => {
                return Err(format!("line {}: a value may use at most 256 bytes", here()));
            }
            _ => (),
        }
    }
    for (id, local) in f.local_variables.iter() {
        if sizes[local.ty.index()] > 256 {
            return Err(format!("line {}: a value may use at most 256 bytes", line(f.local_variables.get_span(id))));
        }
    }
    if f.arguments.iter().any(|v| sizes[v.ty.index()] > 256) {
        return Err(format!("line {at}: a value may use at most 256 bytes"));
    }
    if let Some(span) = forbidden(&f.body, names) {
        return Err(format!("line {}: no discard or private renderer calls in a body", line(span)));
    }
    Ok(())
}

fn forbidden(block: &Block, names: &Names) -> Option<Span> {
    block.span_iter().find_map(|(stmt, span)| match stmt {
        Statement::Block(child) => forbidden(child, names),
        Statement::If { accept, reject, .. } => forbidden(accept, names).or_else(|| forbidden(reject, names)),
        Statement::Switch { cases, .. } => cases.iter().find_map(|case| forbidden(&case.body, names)),
        Statement::Loop { body, continuing, .. } => forbidden(body, names).or_else(|| forbidden(continuing, names)),
        Statement::Call { function, .. } => {
            let (author, name) = &names[function.index()];
            (!author && !matches!(name.as_deref(), Some("number" | "ink" | "tracked" | "aimed"))).then_some(*span)
        }
        Statement::Kill => Some(*span),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "struct Numbers { values: vec4f }
        fn number(i: u32) -> f32 { return stage.numbers.values[min(i, 3u)]; }
        fn ink() -> vec3f { return vec3f(1.); }
        @vertex fn vertex(mark: Mark) -> @builtin(position) vec4f { return clip(mark.at.xyz); }
        @fragment fn pixel() -> @location(0) vec4f {
            return seen(tint(vec3f(), 0.), body(vec3f(), 0.));
        }";

    #[test]
    fn marks_share_the_loop_budget_and_bound_indices_on_both_backends() {
        let source = "fn body(at: vec3f, time: f32) -> f32 {
            var a: array<f32,8>; loop { a[u32(number(0))] += time; } return a[u32(number(1))]; }";
        let (hlsl, spv) = translate(source, HOST).unwrap_or_else(|e| panic!("{e}"));
        assert!(hlsl.contains("32u") && hlsl.contains("steps_left") && hlsl.contains(", 7u)"));
        assert!(hlsl.contains("register(b1)"));
        assert!(spv.starts_with(&0x07230203u32.to_le_bytes()));
        for text in ["discard;", "let a = stage.frame;", "let x = clip(at);", "var a: array<f32,1000>;"] {
            let source = format!("fn body(at: vec3f, time: f32) -> f32 {{\n {text}\n return 1.; }}");
            let error = translate(&source, HOST).unwrap_err();
            assert!(error.starts_with("line 2:"), "{source}: {error}");
        }
    }
}
