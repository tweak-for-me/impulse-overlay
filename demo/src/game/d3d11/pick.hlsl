cbuffer Camera : register(b0) {
    row_major float4x4 clip;
    float3 centre;
};

float4 vertex(uint id : SV_VertexID) : SV_Position {
    const float2 offsets[3] = { float2(-2, -2), float2(0, 2), float2(2, -2) };
    // A neighbouring texel has a different depth even inside the triangle.
    float2 offset = offsets[id];
    return mul(float4(centre + float3(dot(offset, float2(0.25, 0.125)), offset), 1), clip);
}
