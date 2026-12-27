Texture2D<float> scene : register(t0);
Texture2DMS<float> scene_samples : register(t0);
RWTexture2D<float> sample_depth : register(u0);
cbuffer Cursor : register(b0) {
    uint2 texel;
};

[numthreads(1, 1, 1)]
void pick() {
    sample_depth[uint2(0, 0)] = scene.Load(int3(texel, 0));
}

[numthreads(1, 1, 1)]
void pick_sample() {
    sample_depth[uint2(0, 0)] = scene_samples.Load(texel, 0);
}
