var<immediate> params: vec4u;

@vertex
fn vertex(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    let at = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return vec4f(at * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.);
}

@fragment
fn pixel(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let at = position.xy / vec2f(params.yz);
    var v = at.x * 3.1 + at.y * 1.7;
    var w = at.y * 2.9 - at.x * 0.7;
    for (var i = 0u; i < params.x; i++) {
        v = sin(w * 1.3 + v * 0.9) * 0.7 + cos(v * 2.1 - w) * 0.3;
        w = w * 0.5 + sqrt(abs(v) + 0.1);
    }
    let shade = vec3f(0.5 + 0.5 * v, 0.5 + 0.5 * sin(w * 3.), 0.5 + 0.5 * cos(v + w));
    return vec4f(vec3f(0.03, 0.04, 0.06) + 0.18 * shade, 1.);
}
