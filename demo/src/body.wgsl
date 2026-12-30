// The least a body can be: a disc to the camera, with the mark's sprite in its middle.
struct Numbers {
    // How high its middle is, then half of it and half of the sprite, where the shape's unit is 1.
    middle: f32,
    disc: f32,
    icon: f32,
}

struct Corner {
    @builtin(position) position: vec4f,
    @location(0) way: vec2f,
    @location(1) @interpolate(flat) sprite: vec4f,
    @location(2) @interpolate(flat) colour: vec4f,
}

@vertex
fn vertex(mark: Mark, @builtin(vertex_index) id: u32) -> Corner {
    let way = vec2f(f32(id & 1u), f32(id >> 1u)) * 2. - 1.;
    let aside = (normalize(stage.right.xyz) * way.x + normalize(stage.up.xyz) * way.y) * stage.numbers.disc;
    let at = mark.at.xyz + (stage.upward.xyz * stage.numbers.middle + aside) * mark.at.w;
    return Corner(clip(at), way * vec2f(1., -1.) * stage.numbers.disc / stage.numbers.icon, mark.sprite, vec4f(mark.own.rgb, mark.place.w));
}

@fragment
fn pixel(corner: Corner) -> @location(0) vec4f {
    let far = length(corner.way) * stage.numbers.icon / stage.numbers.disc;
    var colour = vec4f(corner.colour.rgb, 1.) * step(far, 1.);
    let part = corner.way * .5 + .5;
    if all(part > vec2f(0.)) && all(part < vec2f(1.)) {
        let texel = (corner.sprite.xy + part * corner.sprite.zw) * vec2f(textureDimensions(picture));
        let icon = textureLoad(picture, vec2i(texel), 0);
        colour = colour * (1. - icon.a) + icon;
    }
    return seen(colour, corner.colour.a);
}
