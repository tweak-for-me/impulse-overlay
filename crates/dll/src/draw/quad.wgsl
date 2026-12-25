// `quad.hlsl` for Vulkan.
struct Corner {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;

@vertex
fn vertex(@location(0) place: vec4f, @location(1) part: vec4f, @builtin(vertex_index) id: u32) -> Corner {
    let at = vec2f(f32(id & 1u), f32(id >> 1u));
    return Corner(vec4f(place.xy + at * place.zw * vec2f(1., -1.), 0., 1.), part.xy + at * part.zw);
}

struct Output {
    transfer: u32,
    white: f32,
}
var<immediate> output: Output;

fn pq(rgb: vec3f) -> vec3f {
    let to2020 = mat3x3f(vec3f(0.627404, 0.069097, 0.016391),
                         vec3f(0.329283, 0.919540, 0.088013),
                         vec3f(0.043313, 0.011363, 0.895596));
    let l = pow((to2020 * rgb) * (output.white / 10000.), vec3f(2610. / 16384.));
    return pow((3424. + 2413. * 32. * l) / (4096. + 2392. * 32. * l), vec3f(2523. / 32.));
}

@fragment
fn pixel(corner: Corner) -> @location(0) vec4f {
    let colour = textureSampleLevel(picture, linear_clamp, corner.uv, 0.);
    if output.transfer == 0u { return colour; }
    let plain = clamp(colour.rgb / max(colour.a, 1. / 255.), vec3f(0.), vec3f(1.));
    let linear = select(pow((plain + 0.055) / 1.055, vec3f(2.4)), plain / 12.92, plain <= vec3f(0.04045));
    var rgb = linear * (output.white / 80.);
    if output.transfer == 2u { rgb = pq(linear); }
    return vec4f(rgb * colour.a, colour.a);
}
