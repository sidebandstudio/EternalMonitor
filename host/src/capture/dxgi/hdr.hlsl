// Desktop Duplication supplies linear scRGB (1.0 = 80 nits). Keep the SDR
// desktop's reference white distinct from brighter HDR highlights. The target
// is sRGB, so the output merger applies the transfer function exactly once.
Texture2D<float4> desktop : register(t0);
cbuffer Display : register(b0) { float inverseWhite; };

float4 fullscreen(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3.0 : -1.0, id == 2 ? -3.0 : 1.0, 0, 1);
}

float4 tonemap(float4 position : SV_Position) : SV_Target {
    float3 rgb = max(0.0, desktop.Load(int3(position.xy, 0)).rgb * inverseWhite);
    float peak = max(rgb.r, max(rgb.g, rgb.b));
    // Keep sRGB 250 and darker UI detail linear. This shoulder maps desktop
    // white to 0.98 linear (~253 sRGB), leaving 254 and 255 for HDR peaks.
    // Scale all channels together to retain hue through the roll-off.
    const float knee = 0.96;
    if (peak > knee) {
        float excess = peak - knee;
        float mapped = knee + (1.0 - knee) * excess / (1.0 - knee + excess);
        rgb *= mapped / peak;
    }
    return float4(rgb, 1.0);
}
