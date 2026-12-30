// Pictures in rectangles of the frame, one rectangle per instance. The root signature serves the bodies too: b1 is theirs.
#define ROOT "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT)," \
    "DescriptorTable(SRV(t0), visibility = SHADER_VISIBILITY_PIXEL)," \
    "RootConstants(num32BitConstants = 4, b0, visibility = SHADER_VISIBILITY_PIXEL)," \
    "CBV(b1)," \
    "StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR, addressU = TEXTURE_ADDRESS_CLAMP, addressV = TEXTURE_ADDRESS_CLAMP)"

Texture2D picture : register(t0);
SamplerState linear_clamp : register(s0);

struct Corner {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    nointerpolation float4 tint : TEXCOORD1;
};

// Both rectangles: left, top, width, height. `place` in clip space, `part` of the picture.
#ifdef ROOTED
[RootSignature(ROOT)]
#endif
Corner vertex(float4 place : LOC0, float4 part : LOC1, float4 tint : LOC2, uint id : SV_VertexID) {
    float2 at = float2(id & 1, id >> 1);
    Corner corner;
    corner.position = float4(place.xy + at * place.zw * float2(1, -1), 0, 1);
    corner.uv = part.xy + at * part.zw;
    corner.tint = tint;
    return corner;
}

cbuffer Output : register(b0) {
    uint transfer;
    float white;
};

float3 pq(float3 rgb) {
    const float3x3 to2020 = { 0.627404, 0.329283, 0.043313,
                              0.069097, 0.919540, 0.011363,
                              0.016391, 0.088013, 0.895596 };
    float3 l = pow(mul(to2020, rgb) * (white / 10000.), 2610. / 16384.);
    return pow((3424. + 2413. * 32. * l) / (4096. + 2392. * 32. * l), 2523. / 32.);
}

float4 pixel(Corner corner) : SV_Target {
    float4 colour = picture.SampleLevel(linear_clamp, corner.uv, 0);
    if (transfer == 0) return colour * corner.tint;
    float3 plain = saturate(colour.rgb / max(colour.a, 1. / 255.));
    float3 rgb = plain <= 0.04045 ? plain / 12.92 : pow((plain + 0.055) / 1.055, 2.4);
    rgb = transfer == 2 ? pq(rgb) : rgb * (white / 80.);
    return float4(rgb * colour.a, colour.a) * corner.tint;
}
