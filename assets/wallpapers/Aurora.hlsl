// fastmeter-shader-v2
cbuffer Params : register(b0) {
    float2 uResolution;
    float2 uMouse;
    float uTime;
    float uCpu;
    float uPlaying;
    float uAspect;
};

float hash(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float noise(float2 p) {
    float2 i = floor(p);
    float2 f = frac(p);
    float2 u = f * f * (3.0 - 2.0 * f);
    return lerp(
        lerp(hash(i + float2(0.0, 0.0)), hash(i + float2(1.0, 0.0)), u.x),
        lerp(hash(i + float2(0.0, 1.0)), hash(i + float2(1.0, 1.0)), u.x),
        u.y
    );
}

float fbm(float2 p) {
    float v = 0.0;
    float a = 0.5;
    for (int i = 0; i < 3; i++) {
        v += a * noise(p);
        p *= 2.03;
        a *= 0.5;
    }
    return v;
}

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float2 p = (uv - 0.5) * float2(uAspect, 1.0);
    float2 m = (uMouse - 0.5) * float2(uAspect, 1.0);
    float t = uTime * 0.16;

    float3 col = lerp(float3(0.03, 0.04, 0.08), float3(0.06, 0.08, 0.15), 1.0 - uv.y);

    float n1 = fbm(float2(p.x * 2.1 + t * 0.4, p.y * 1.4 - t * 0.25));
    float n2 = fbm(float2(p.x * 3.2 - t * 0.3, p.y * 2.0 + n1 * 1.2));
    float band1 = exp(-abs(p.y + 0.05 - (n1 - 0.5) * 0.45) * 5.2);
    float band2 = exp(-abs(p.y - 0.18 - (n2 - 0.5) * 0.50) * 6.0);

    float boost = 1.0 + uPlaying * 0.12 + uCpu * 0.18;
    col += float3(0.08, 0.72, 0.65) * band1 * 0.62 * boost;
    col += float3(0.28, 0.46, 0.96) * band2 * 0.52 * boost;
    col += float3(0.55, 0.28, 0.88) * band1 * band2 * 0.65;

    float cursorGlow = exp(-length(p - m) * 3.6);
    col += float3(0.18, 0.58, 0.85) * cursorGlow * 0.18;

    float vig = 1.0 - dot(p * 0.58, p * 0.58);
    return float4(saturate(col * saturate(vig + 0.35)), 1.0);
}
