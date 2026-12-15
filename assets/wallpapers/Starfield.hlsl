// fastmeter-shader-v2
cbuffer Params : register(b0) {
    float2 uResolution;
    float2 uMouse;
    float uTime;
    float uCpu;
    float uPlaying;
    float uAspect;
};

float hash21(float2 p) {
    p = frac(p * float2(234.34, 435.345));
    p += dot(p, p + 34.23);
    return frac(p.x * p.y);
}

float starLayer(float2 uv, float scale, float t) {
    float2 gv = frac(uv * scale) - 0.5;
    float2 id = floor(uv * scale);
    float col = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            float2 offs = float2(x, y);
            float n = hash21(id + offs);
            float2 pos = offs + float2(n, frac(n * 34.0)) - 0.5;
            float d = length(gv - pos);
            float size = frac(n * 345.32);
            float twinkle = 0.65 + 0.35 * sin(t * 2.5 + n * 6.28);
            float m = smoothstep(0.055 * size + 0.008, 0.0, d) * twinkle;
            col += m;
        }
    }
    return col;
}

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float2 p = (uv - 0.5) * float2(uAspect, 1.0);
    float2 m = (uMouse - 0.5) * 0.18;
    float t = uTime * 0.22;

    float3 col = lerp(float3(0.018, 0.024, 0.05), float3(0.035, 0.055, 0.11), 1.0 - uv.y);
    float s1 = starLayer(p + m * 0.4 + float2(t * 0.015, 0.0), 8.0, uTime);
    float s2 = starLayer(p + m * 0.8 + float2(t * 0.03, 0.01), 15.0, uTime + 1.7);
    float s3 = starLayer(p + m * 1.2 + float2(t * 0.05, -0.01), 26.0, uTime + 3.1);

    col += float3(0.65, 0.82, 1.0) * s1 * 0.9;
    col += float3(0.85, 0.92, 1.0) * s2 * 0.65;
    col += float3(0.55, 0.72, 0.95) * s3 * 0.45;
    return float4(saturate(col), 1.0);
}
