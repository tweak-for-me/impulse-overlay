// For the tests: a disc a unit wide around the place, in its own colour and half as dense, the higher `much` the brighter.
struct Numbers { much: f32 }

struct Corner {
    @builtin(position) position: vec4f,
    @location(0) way: vec2f,
    @location(1) @interpolate(flat) colour: vec4f,
}

@vertex
fn vertex(mark: Mark, @builtin(vertex_index) id: u32) -> Corner {
    let way = vec2f(f32(id & 1u), f32(id >> 1u)) * 2. - 1.;
    let aside = normalize(stage.right.xyz) * way.x + normalize(stage.up.xyz) * way.y;
    return Corner(clip(mark.at.xyz + aside * mark.at.w), way, vec4f(mark.own.rgb * stage.numbers.much, mark.place.w));
}

@fragment
fn pixel(corner: Corner) -> @location(0) vec4f {
    let inside = step(length(corner.way), 1.);
    return seen(vec4f(corner.colour.rgb, .5) * inside, corner.colour.a);
}
