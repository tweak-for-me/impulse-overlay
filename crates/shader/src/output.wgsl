// Before every other WGSL text: a premultiplied sRGB colour as the game's picture takes it.
fn pq(rgb: vec3f, white: f32) -> vec3f {
    let to2020 = mat3x3f(vec3f(0.627404, 0.069097, 0.016391),
                         vec3f(0.329283, 0.919540, 0.088013),
                         vec3f(0.043313, 0.011363, 0.895596));
    let l = pow((to2020 * rgb) * (white / 10000.), vec3f(2610. / 16384.));
    return pow((3424. + 2413. * 32. * l) / (4096. + 2392. * 32. * l), vec3f(2523. / 32.));
}

fn shown(colour: vec4f, transfer: u32, white: f32) -> vec4f {
    if transfer == 0u { return colour; }
    // Light that is added has less alpha than colour.
    let much = max(max(colour.a, 1. / 255.), max(colour.r, max(colour.g, colour.b)));
    let plain = clamp(colour.rgb / much, vec3f(0.), vec3f(1.));
    let linear = select(pow((plain + 0.055) / 1.055, vec3f(2.4)), plain / 12.92, plain <= vec3f(0.04045));
    var rgb = linear * (white / 80.);
    if transfer == 2u { rgb = pq(linear, white); }
    return vec4f(rgb * much, colour.a);
}
