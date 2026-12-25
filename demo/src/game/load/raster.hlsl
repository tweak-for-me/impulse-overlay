// A stand-in for a game's pixel work: a fullscreen triangle and a long dependent chain of float math.
#define ROOT "RootFlags(0), RootConstants(num32BitConstants = 4, b0, visibility = SHADER_VISIBILITY_PIXEL)"

cbuffer Load : register(b0) {
    uint iterations;
    uint width;
    uint height;
    uint spare;
};

[RootSignature(ROOT)]
float4 vertex(uint id : SV_VertexID) : SV_Position {
    float2 at = float2((id << 1) & 2, id & 2);
    return float4(at * float2(2, -2) + float2(-1, 1), 0, 1);
}

// Every step needs the one before, and the values stay within a few units: no NaN, no overflow, no change with time.
float4 pixel(float4 position : SV_Position) : SV_Target {
    float2 at = position.xy / float2(width, height);
    float v = at.x * 3.1 + at.y * 1.7;
    float w = at.y * 2.9 - at.x * 0.7;
    [loop] for (uint i = 0; i < iterations; i++) {
        v = sin(w * 1.3 + v * 0.9) * 0.7 + cos(v * 2.1 - w) * 0.3;
        w = w * 0.5 + sqrt(abs(v) + 0.1);
    }
    float3 shade = float3(0.5 + 0.5 * v, 0.5 + 0.5 * sin(w * 3), 0.5 + 0.5 * cos(v + w));
    return float4(float3(0.03, 0.04, 0.06) + 0.18 * shade, 1);
}
