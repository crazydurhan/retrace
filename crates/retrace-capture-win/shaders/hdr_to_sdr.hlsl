// Retrace HDR (scRGB FP16) -> SDR (8-bit sRGB) Compute Shader (D3D11 cs_5_0).
//
// Reads Windows DWM scRGB FP16 desktop frames (where 1.0 == 80 nits), normalizes by
// the Windows SDR white level (sdr_white_scale = 80.0 / nits), preserves SDR tones
// 1:1 below the highlight shoulder knee, smoothly compresses HDR highlights (> knee)
// using an asymptote-normalized ACES Filmic curve into [0, 1], and encodes to sRGB
// ready for D3D11 VideoProcessor NV12 conversion.

cbuffer ToneMapParams : register(b0)
{
    float sdr_white_scale;
    uint  width;
    uint  height;
    uint  _pad;
};

Texture2D<float4>         src_scrgb : register(t0);
RWTexture2D<unorm float4> dst_sdr   : register(u0);

float3 aces_filmic(float3 x)
{
    const float a = 2.51;
    const float b = 0.03;
    const float c = 2.43;
    const float d = 0.59;
    const float e = 0.14;
    // Normalize by the horizontal asymptote (a / c) so arbitrarily bright HDR
    // highlights approach 1.0 asymptotically without premature hard clipping.
    const float inv_asymptote = c / a;
    return saturate(((x * (a * x + b)) / (x * (c * x + d) + e)) * inv_asymptote);
}

float3 tonemap_hdr_shoulder(float3 linear_rgb)
{
    // Exact continuity knee = aces_filmic(1.0) = ((2.51 + 0.03) / (2.43 + 0.59 + 0.14)) * (2.43 / 2.51)
    const float knee = 0.7781822;
    float3 compressed = aces_filmic(max(linear_rgb - knee + 1.0, 1.0));
    return (linear_rgb <= knee) ? linear_rgb : compressed;
}

float3 linear_to_srgb(float3 c)
{
    c = saturate(c);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(max(c, 1e-6), 1.0 / 2.4) - 0.055;
    return lerp(lo, hi, step(0.0031308, c));
}

[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID)
{
    if (tid.x >= width || tid.y >= height)
    {
        return;
    }

    float4 src = src_scrgb.Load(int3(tid.xy, 0));
    float3 scaled = src.rgb * sdr_white_scale;
    float3 normalized = min(max(isnan(scaled) ? 0.0 : scaled, 0.0), 65504.0);
    float3 mapped = tonemap_hdr_shoulder(normalized);
    float3 srgb = linear_to_srgb(mapped);
    dst_sdr[tid.xy] = float4(srgb, 1.0);
}
