// Retrace mouse cursor overlay (D3D11 vs_5_0 / ps_5_0).
//
// Draws the cursor over a copy of the desktop. The viewport covers exactly the cursor, so only
// its pixels are touched. Mirrors `blend_cursor_pixel` in `src/cursor.rs`.

cbuffer CursorParams : register(b0)
{
    int2 origin;
    uint xor_mode;
    uint _pad;
};

Texture2D<float4> desktop : register(t0);
Texture2D<float4> cursor  : register(t1);

float4 vs_main(uint id : SV_VertexID) : SV_Position
{
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float4 ps_main(float4 pos : SV_Position) : SV_Target
{
    int2 p = int2(pos.xy);
    float3 bg = desktop.Load(int3(p, 0)).rgb;
    float4 c = cursor.Load(int3(p - origin, 0));

    if (xor_mode == 0)
    {
        return float4(lerp(bg, c.rgb, c.a), 1.0);
    }
    if (c.a < 0.5)
    {
        return float4(c.rgb, 1.0);
    }
    uint3 inverted = uint3(round(bg * 255.0)) ^ uint3(round(c.rgb * 255.0));
    return float4(float3(inverted) / 255.0, 1.0);
}
