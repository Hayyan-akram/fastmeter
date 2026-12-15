// fastmeter-shader-v2
cbuffer Params : register(b0) {
    float2 uResolution;
    float2 uMouse;
    float uTime;
    float uCpu;
    float uPlaying;
    float uAspect;
};

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float2 p = (uv - 0.5) * float2(uAspect, 1.0);
    float horizon = 0.08;
    float3 col = lerp(float3(0.03, 0.03, 0.08), float3(0.11, 0.05, 0.22), smoothstep(-0.1, 0.5, -p.y));

    if (p.y > horizon) {
        float2 gp = float2(p.x / (p.y - horizon + 0.04), 1.0 / (p.y - horizon + 0.04));
        gp.y += uTime * 0.9;
        gp.x += (uMouse.x - 0.5) * 0.8;

        float2 grid = abs(frac(gp * 0.85 - 0.5) - 0.5) / (fwidth(gp * 0.85) + 0.001);
        float lineVal = 1.0 - min(min(grid.x, grid.y), 1.0);
        float fade = exp(-(p.y - horizon) * 2.2);
        col += float3(0.18, 0.72, 0.98) * lineVal * (0.35 + fade * 0.65);
    } else {
        float2 sunP = p - float2((uMouse.x - 0.5) * 0.15, horizon - 0.14);
        float sun = smoothstep(0.19, 0.182, length(sunP));
        float stripes = smoothstep(0.2, 0.6, frac(sunP.y * 28.0));
        float3 sunCol = lerp(float3(0.98, 0.35, 0.48), float3(0.98, 0.75, 0.28), saturate((-sunP.y + 0.18) * 3.0));
        col += sunCol * sun * lerp(1.0, stripes, smoothstep(-0.08, 0.16, sunP.y));
    }

    float hGlow = exp(-abs(p.y - horizon) * 22.0);
    col += float3(0.35, 0.78, 1.0) * hGlow * (0.75 + uCpu * 0.35 + uPlaying * 0.2);
    return float4(saturate(col), 1.0);
}
