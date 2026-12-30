Texture2D<float> scene : register(t0);
Texture2DMS<float> scene_samples : register(t0);
RWTexture2D<float> sample_depth : register(u0);
cbuffer Net : register(b0) {
    uint2 middle;
    uint2 corner;
    uint apart;
    uint4 points[64];
};

static const uint SIDE = 64;

// The row below the net has the click's own texel, those below it have its points.
uint2 texel(uint2 at) {
    if (at.y < SIDE) return corner + at * apart;
    if (at.y == SIDE) return middle;
    uint number = (at.y - SIDE - 1) * SIDE + at.x;
    uint4 pair = points[number / 2];
    return number % 2 ? pair.zw : pair.xy;
}

[numthreads(SIDE, 1, 1)]
void pick(uint3 at : SV_DispatchThreadID) {
    sample_depth[at.xy] = scene.Load(int3(texel(at.xy), 0));
}

[numthreads(SIDE, 1, 1)]
void pick_sample(uint3 at : SV_DispatchThreadID) {
    sample_depth[at.xy] = scene_samples.Load(texel(at.xy), 0);
}
