// What the WGSL of the bodies may use. Its own are `struct Numbers`, those of a `Shape` and no more than that holds, the entry
// `vertex(mark: Mark, @builtin(vertex_index) id: u32)` for the four corners of a strip, and the entry `pixel`, which gives back `seen`.
struct Mark {
    // From the camera, and what one is there in the game's units.
    @location(0) at: vec4f,
    // As the app put it, and its light.
    @location(1) place: vec4f,
    // Its sprite: the corner and the size, in parts of `picture`.
    @location(2) sprite: vec4f,
    // Its own bytes, each from 0 to 1.
    @location(3) own: vec4f,
}

struct Stage {
    // The screen's right and up by the lens, then where the camera looks.
    right: vec4f,
    up: vec4f,
    forward: vec4f,
    // The world's.
    upward: vec4f,
    // In pixels, then the time in seconds.
    frame: vec4f,
    transfer: u32,
    white: f32,
    @align(16) numbers: Numbers,
}

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(1) @binding(0) var<uniform> stage: Stage;

// Where a place, from the camera, is on the screen.
fn clip(at: vec3f) -> vec4f {
    return vec4f(dot(stage.right.xyz, at), dot(stage.up.xyz, at), 0., dot(stage.forward.xyz, at));
}

// A premultiplied sRGB colour as this game's picture takes it. `light`: of the mark.
fn seen(colour: vec4f, light: f32) -> vec4f { return shown(colour, stage.transfer, stage.white) * light; }

