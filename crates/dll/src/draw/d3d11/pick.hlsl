Texture2D<float> scene : register(t0);
Texture2DMS<float> scene_samples : register(t0);
RWTexture2D<float> sample_depth : register(u0);
cbuffer Net : register(b0) {
    uint2 middle;
    uint2 corner;
    uint apart;
};

static const uint SIDE = 64;

// The row below the net has the click's own texel.
uint2 texel(uint2 at) {
    return at.y < SIDE ? corner + at * apart : middle;
}

[numthreads(SIDE, 1, 1)]
void pick(uint3 at : SV_DispatchThreadID) {
    sample_depth[at.xy] = scene.Load(int3(texel(at.xy), 0));
}

[numthreads(SIDE, 1, 1)]
void pick_sample(uint3 at : SV_DispatchThreadID) {
    sample_depth[at.xy] = scene_samples.Load(texel(at.xy), 0);
}
