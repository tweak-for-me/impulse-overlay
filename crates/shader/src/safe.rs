//! WGSL functions from a package. The host supplies all entry points and bindings.

mod marks;

use std::{error::Error, ffi::CStr};

use naga::{
    AddressSpace, Arena, BinaryOperator, Block, Expression, GlobalVariable, Handle, Literal, Module, Scalar, Span, Statement, Type,
    TypeInner,
    back::hlsl,
    front::wgsl,
    valid::{Capabilities, ModuleInfo, ValidationError, ValidationFlags, Validator},
};

use super::Result;
pub use marks::compile as marks;

pub const MAX_TEXT: usize = 64 << 10;
const STEPS: u32 = 1024;
const EXPANDED: usize = 4096;

/// Check before sending text to the worker as well as before parsing it.
pub fn check_size(text: &str) -> Result<()> {
    if text.len() > MAX_TEXT {
        let line = 1 + text.as_bytes()[..MAX_TEXT].iter().filter(|&&b| b == b'\n').count();
        return Err(format!("line {line}: shader text exceeds 64 KB"));
    }
    Ok(())
}

/// Append trusted WGSL, meter the IR and emit SM5 HLSL. Run in a time and memory limited worker.
pub fn translate(text: &str, host: &str) -> Result<String> {
    let (module, info) = checked(text, host, false)?;
    hlsl(&module, &info, false)
}

fn checked(text: &str, host: &str, marks: bool) -> Result<(Module, ModuleInfo)> {
    check_size(text)?;
    functions_only(text)?;
    let mut source = [text, "\n", host].concat();
    let author = |span: Span| span.to_range().is_some_and(|range| range.start < text.len());
    let line = |span: Span| if author(span) { span.location(text).line_number } else { 1 };
    let mut parsed = wgsl::parse_str(&source);
    if marks && parsed.as_ref().is_err_and(|error| error.message().contains("`tint`")) {
        source.push_str(marks::TINT);
        parsed = wgsl::parse_str(&source);
    }
    let mut module = parsed.map_err(|error| {
        let declaration = || {
            let (span, _) = error.labels().next()?;
            let call = source.lines().nth(span.location(&source).line_number as usize - 1)?;
            text.lines().enumerate().find_map(|(row, declaration)| {
                let name = declaration.trim_start().strip_prefix("fn")?.trim_start().split_once('(')?.0.trim();
                call.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == name).then_some(row as u32 + 1)
            })
        };
        let at = error.labels().find(|(span, _)| author(*span)).map(|(span, _)| line(span)).or_else(declaration).unwrap_or(1);
        format!("line {at}: {}", error.message())
    })?;
    for (handle, var) in module.global_variables.iter() {
        let span = module.global_variables.get_span(handle);
        if author(span) || !marks && !matches!(var.space, AddressSpace::Uniform | AddressSpace::Immediate) {
            return Err(format!("line {}: only the host may declare globals", line(span)));
        }
    }
    for (handle, ty) in module.types.iter() {
        let why = match ty.inner {
            TypeInner::Image { .. } | TypeInner::Sampler { .. } => "no textures or samplers in a shader",
            TypeInner::Array { .. } if ty.inner.size(module.to_ctx()) > 256 => "an array may use at most 256 bytes",
            _ => continue,
        };
        // Anonymous types need the span of the declaration that uses them.
        let used = module.functions.iter().filter(|(id, _)| author(module.functions.get_span(*id))).find_map(|(id, fun)| {
            if fun.arguments.iter().any(|a| a.ty == handle) || fun.result.as_ref().is_some_and(|r| r.ty == handle) {
                return Some(module.functions.get_span(id));
            }
            fun.local_variables.iter().find(|(_, v)| v.ty == handle).map(|(id, _)| fun.local_variables.get_span(id))
        });
        if marks && used.is_none() {
            continue;
        }
        return Err(format!("line {}: {why}", line(used.unwrap_or(module.types.get_span(handle)))));
    }
    let sizes: Vec<_> = module.types.iter().map(|(_, ty)| ty.inner.size(module.to_ctx())).collect();
    let fuel = budget(&mut module, if marks { marks::STEPS } else { STEPS });
    let names: Vec<_> = module.functions.iter().map(|(id, f)| (author(module.functions.get_span(id)), f.name.clone())).collect();
    let mut costs = Vec::new();
    for (_, function, span) in module.functions.iter_mut_span() {
        let at = line(*span);
        if author(*span) {
            if marks {
                marks::check(function, &names, &sizes, at, line)?;
            }
            let name = function.name.as_deref().unwrap_or_default();
            if host.split(|ch: char| !ch.is_alphanumeric() && ch != '_').any(|word| word == name)
                && !(if marks { matches!(name, "body" | "tint") } else { matches!(name, "paint" | "place" | "body") })
            {
                return Err(format!("line {at}: {name} is reserved by the host"));
            }
            for (handle, expr) in function.expressions.iter() {
                if matches!(
                    expr,
                    Expression::Derivative { .. }
                        | Expression::ImageSample { .. }
                        | Expression::ImageLoad { .. }
                        | Expression::ImageQuery { .. }
                ) {
                    return Err(format!("line {}: no textures or derivatives in a shader", line(function.expressions.get_span(handle))));
                }
            }
        }
        if marks && !author(*span) {
            costs.push(Cost { expanded: 1, depth: 1 });
            continue;
        }
        let locals: u64 = function.local_variables.iter().map(|(_, local)| u64::from(sizes[local.ty.index()])).sum();
        if locals > 1024 {
            return Err(format!("line {at}: local variables exceed 1024 bytes"));
        }
        let mut cost = Cost { expanded: function.expressions.len(), depth: 1 };
        meter(&mut function.body, &mut function.expressions, fuel, &costs, &mut cost);
        if cost.expanded > (if marks { marks::EXPANDED } else { EXPANDED }) || cost.depth > 24 {
            return Err(format!("line {at}: too much work after expanding function calls"));
        }
        costs.push(cost);
    }
    let info = Validator::new(ValidationFlags::all(), Capabilities::IMMEDIATES).validate(&module).map_err(|error| {
        // A hook with the wrong signature fails at the host's call, not at the author's declaration.
        let hook = || {
            let ValidationError::EntryPoint { name, .. } = error.as_inner() else { return None };
            let entry = module.entry_points.iter().find(|entry| entry.name == *name)?;
            entry.function.expressions.iter().find_map(|(_, expr)| {
                let Expression::CallResult(callee) = expr else { return None };
                let span = module.functions.get_span(*callee);
                author(span).then_some(span)
            })
        };
        let at = error.spans().map(|(span, _)| *span).filter(|span| author(*span)).last().or_else(hook).map_or(1, line);
        let mut why: &dyn Error = &error;
        while let Some(cause) = why.source() {
            why = cause;
        }
        format!("line {at}: {why}")
    })?;
    Ok((module, info))
}

fn hlsl(module: &Module, info: &ModuleInfo, marks: bool) -> Result<String> {
    let mut options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_0,
        fake_missing_bindings: false,
        restrict_indexing: true,
        force_loop_bounding: false,
        ..Default::default()
    };
    for (_, var) in module.global_variables.iter() {
        if let Some(binding) = var.binding {
            options.binding_map.insert(
                binding,
                hlsl::BindTarget {
                    register: if marks { binding.group } else { binding.binding },
                    restrict_indexing: true,
                    ..Default::default()
                },
            );
        }
    }
    let mut output = String::new();
    let generated = hlsl::Writer::new(&mut output, &options, &hlsl::PipelineOptions::default())
        .write(module, info, None)
        .map_err(|e| format!("line 1: {e}"))?;
    for name in generated.entry_point_names {
        name.map_err(|e| format!("line 1: {e:?}"))?;
    }
    Ok(output.replace("while(true)", "[loop] while(true)"))
}

/// Only functions cross the join. In particular no attributes, directives or aliases can change the host's code.
fn functions_only(text: &str) -> Result<()> {
    let (mut braces, mut comment, mut header) = (0u32, 0u32, false);
    for (number, line) in text.split('\n').enumerate() {
        let mut rest = line;
        while !rest.is_empty() {
            if rest.starts_with("/*") {
                comment += 1;
                rest = &rest[2..];
            } else if comment != 0 && rest.starts_with("*/") {
                comment -= 1;
                rest = &rest[2..];
            } else if comment != 0 {
                rest = &rest[rest.chars().next().unwrap_or_default().len_utf8()..];
            } else if rest.starts_with("//") {
                // WGSL ends a comment at any line terminator. Naga's diagnostic line count advances only on LF.
                let Some(end) = rest.find(['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}']) else { break };
                rest = &rest[end..];
            } else if braces == 0 && !header && rest.starts_with("fn") {
                header = true;
                rest = &rest[2..];
            } else {
                let ch = rest.chars().next().unwrap_or_default();
                if ch == '@' || (braces == 0 && !header && !ch.is_whitespace()) {
                    return Err(format!("line {}: write functions only, without attributes or entry points", number + 1));
                }
                match ch {
                    '{' => {
                        braces += 1;
                        header = false;
                    }
                    '}' => braces = braces.saturating_sub(1),
                    _ => (),
                }
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    if comment != 0 || braces != 0 || header {
        return Err(format!("line {}: unfinished comment or function", text.lines().count()));
    }
    Ok(())
}

fn budget(module: &mut Module, steps: u32) -> Handle<GlobalVariable> {
    let ty = module.types.insert(Type { name: None, inner: TypeInner::Scalar(Scalar::U32) }, Span::UNDEFINED);
    let init = module.global_expressions.append(Expression::Literal(Literal::U32(steps)), Span::UNDEFINED);
    module.global_variables.append(
        GlobalVariable {
            name: Some("steps_left".into()),
            space: AddressSpace::Private,
            binding: None,
            ty,
            init: Some(init),
            memory_decorations: Default::default(),
        },
        Span::UNDEFINED,
    )
}

struct Cost {
    expanded: usize,
    depth: usize,
}

// Naga orders callees before callers and rejects recursion. Charge each call site, not just each function.
fn meter(block: &mut Block, expressions: &mut Arena<Expression>, fuel: Handle<GlobalVariable>, calls: &[Cost], cost: &mut Cost) -> usize {
    let mut work = block.len();
    cost.expanded += work;
    for (stmt, _) in block.span_iter_mut() {
        match stmt {
            Statement::Emit(range) => work += range.index_range().len(),
            Statement::Block(child) => work += meter(child, expressions, fuel, calls, cost),
            Statement::If { accept, reject, .. } => {
                work += meter(accept, expressions, fuel, calls, cost) + meter(reject, expressions, fuel, calls, cost);
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    work += meter(&mut case.body, expressions, fuel, calls, cost);
                }
            }
            Statement::Call { function, .. } => {
                let callee = &calls[function.index()];
                cost.depth = cost.depth.max(1 + callee.depth);
                cost.expanded += callee.expanded;
                work += callee.expanded;
            }
            Statement::Loop { body, continuing, .. } => {
                let units = meter(body, expressions, fuel, calls, cost) + meter(continuing, expressions, fuel, calls, cost);
                let charge = units.div_ceil(8).max(1) as u32;
                body.splice(..0, guard(expressions, fuel, charge));
            }
            _ => (),
        }
    }
    work
}

fn guard(expr: &mut Arena<Expression>, fuel: Handle<GlobalVariable>, charge: u32) -> Block {
    let span = Span::UNDEFINED;
    let pointer = expr.append(Expression::GlobalVariable(fuel), span);
    let right = expr.append(Expression::Literal(Literal::U32(charge)), span);
    let start = expr.len();
    let left = expr.append(Expression::Load { pointer }, span);
    let condition = expr.append(Expression::Binary { op: BinaryOperator::Less, left, right }, span);
    let value = expr.append(Expression::Binary { op: BinaryOperator::Subtract, left, right }, span);
    Block::from_vec(vec![
        Statement::Emit(expr.range_from(start)),
        Statement::If { condition, accept: Block::from_vec(vec![Statement::Break]), reject: Block::new() },
        Statement::Store { pointer, value },
    ])
}

/// Keep loops rolled and finite checks intact. Only for the output of `translate`.
pub fn dxbc(source: &str, entry: &CStr, target: &CStr) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_IEEE_STRICTNESS, D3DCOMPILE_PREFER_FLOW_CONTROL};
        super::compile_d3d(source, entry, target, D3DCOMPILE_IEEE_STRICTNESS | D3DCOMPILE_PREFER_FLOW_CONTROL)
    }
    #[cfg(not(windows))]
    super::dxbc(source, entry, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "@group(0) @binding(2) var<uniform> data: vec4u;
        @fragment fn pixel() -> @location(0) vec4f { return paint(); }";

    #[test]
    fn nested_and_endless_loops_in_separate_functions_share_one_private_counter() {
        let result = translate(
            "fn wait() { loop { continue; } }
fn paint() -> vec4f {
            loop { for (var i=0; i<10; i++) { wait(); } } return vec4f(); }",
            HOST,
        );
        let code = result.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(code.matches("[loop] while(true)").count(), 3, "{code}");
        assert_eq!(code.matches("1024u").count(), 1, "{code}");
        assert!(code.matches("steps_left").count() >= 7, "{code}");
    }

    #[test]
    fn both_uniform_and_local_indices_are_restricted() {
        let code = translate("fn paint() -> vec4f { var a: array<f32,8>; a[data.x] = 1.; return vec4f(a[data[data.y]]); }", HOST)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(code.contains(", 3u)") && code.contains(", 7u)"), "{code}");
    }

    #[test]
    fn recursion_and_exponential_calls_do_not_reach_the_driver() {
        assert!(translate("fn paint() -> vec4f { return paint(); }", HOST).is_err());
        let mut source = String::from("fn f0() -> vec4f { return vec4f(); }\n");
        for n in 0..18 {
            source.push_str(&format!("fn f{}() -> vec4f {{ return f{n}()+f{n}(); }}\n", n + 1));
        }
        source.push_str("fn paint() -> vec4f { return f18(); }");
        assert!(translate(&source, HOST).is_err_and(|e| e.contains("expanding")));
    }

    #[test]
    fn the_package_boundary_uses_wgsls_comment_terminators() {
        let ok = "/* nested /* @fragment fn */ */ fn paint() -> vec4f { return vec4f(); }";
        assert!(translate(ok, HOST).is_ok());
        for end in ['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'] {
            let text = format!("{ok}\n// note{end}@fragment fn other() {{}}");
            assert!(translate(&text, HOST).is_err_and(|why| why.starts_with("line 2:")));
        }
    }

    #[test]
    fn a_bad_hook_points_at_its_declaration() {
        for bad in ["fn paint(x: vec4f) -> vec4f { return x; }", "fn paint() -> f32 { return 0.; }"] {
            let text = format!("// test\n\n{bad}\n\nfn other() {{}}");
            let why = translate(&text, HOST).unwrap_err();
            assert!(why.starts_with("line 3:"), "{why}");
        }
    }

    #[test]
    fn a_refusal_points_at_the_author() {
        for source in [
            "@fragment fn other() {}",
            "var<private> g: u32;",
            "@binding(1) var t: texture_2d<f32>;",
            "fn unused(t: texture_2d<f32>) {} fn paint() -> vec4f { return vec4f(); }",
            "fn paint() -> vec4f { return dpdx(vec4f()); }",
            "fn paint() -> vec4f { return vec4f(1e999); }",
            "fn paint() -> vec4f { var a: array<u32, 999999>; return vec4f(f32(a[data.y])); }",
        ] {
            let result = translate(&format!("// hi\n\n{source}"), HOST);
            assert!(matches!(&result, Err(e) if e.starts_with("line 3:")), "{result:?}");
        }
        assert!(translate(&" ".repeat(MAX_TEXT + 1), HOST).is_err());
    }
}
