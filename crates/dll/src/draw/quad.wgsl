// `quad.hlsl` for Vulkan.
struct Corner {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) tint: vec4f,
}

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;

@vertex
fn vertex(@location(0) place: vec4f, @location(1) part: vec4f, @location(2) tint: vec4f, @builtin(vertex_index) id: u32) -> Corner {
    let at = vec2f(f32(id & 1u), f32(id >> 1u));
    return Corner(vec4f(place.xy + at * place.zw * vec2f(1., -1.), 0., 1.), part.xy + at * part.zw, tint);
}

struct Output {
    transfer: u32,
    white: f32,
}
var<immediate> output: Output;

@fragment
fn pixel(corner: Corner) -> @location(0) vec4f {
    return shown(textureSampleLevel(picture, linear_clamp, corner.uv, 0.), output.transfer, output.white) * corner.tint;
}
