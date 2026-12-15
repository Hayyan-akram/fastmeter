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
    return lerp(lerp(hash(i), hash(i + float2(1, 0)), u.x),
                lerp(hash(i + float2(0, 1)), hash(i + float2(1, 1)), u.x), u.y);
}
float fbm(float2 p) {
    float s = 0.0, a = 0.5;
    for (int i = 0; i < 4; i++) { s += a * noise(p); p = p * 2.07 + 1.3; a *= 0.5; }
    return s;
}

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float2 p = (uv - 0.5) * float2(uAspect, 1.0);
    float2 m = (uMouse - 0.5) * 0.12;
    float t = uTime * 0.09;

    float q = fbm(p * 1.8 + m + float2(t * 0.2, -t * 0.15));
    float r = fbm(p * 2.4 + q * 1.3 + float2(-t * 0.18, t * 0.12));

    float3 col = float3(0.025, 0.03, 0.06);
    col = lerp(col, float3(0.10, 0.24, 0.48), smoothstep(0.25, 0.78, q));
    col = lerp(col, float3(0.45, 0.16, 0.58), smoothstep(0.45, 0.90, r) * 0.65);
    col += float3(0.15, 0.72, 0.85) * pow(saturate(q * r * 1.8), 3.0) * (0.7 + uCpu * 0.4 + uPlaying * 0.2);
    return float4(saturate(col), 1.0);
}
