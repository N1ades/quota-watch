// Straight-alpha sRGB app rasters only. No desktop texture or capture.
// HostBackdropBrush belongs to DWM; it provides real desktop blur beneath this surface.
// Matches Nyades Pulse compose_glass.hlsl linear opacity semantics so Background Opacity
// (0..100%) and adaptive host Tone never double-darken or block Windows 11 backdrop blur.
Texture2D<float4> content:register(t0);
Texture2D<float4> ink:register(t1);
Texture2D<float4> fills:register(t2);
SamplerState linearClamp:register(s0);

cbuffer Frame:register(b0){
    float4 frame;   // width_px, height_px, dpi_scale, dark (0/1)
    float4 state;   // opacity (0..1), active (0/1), selected_nav_y, hover_strength
    float4 accent;  // accent.rgb, blur (0..1)
    float4 loupe;   // loupe_x, loupe_y, loupe_radius, pinned
    float4 chrome;  // rail_w, toolbar_cx, toolbar_hw, pointer_y
    float4 options; // pointer_x, solid (0/1), status_pill_cx, status_pill_hw
};

float4 vert(uint id:SV_VertexID):SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float sd(float2 p, float2 bounds, float radius) {
    float2 q = abs(p) - bounds + radius;
    return min(max(q.x, q.y), 0) + length(max(q, 0)) - radius;
}

float2 outward(float2 p, float2 bounds, float radius) {
    float2 q = abs(p) - bounds + radius;
    float2 normal = max(q, 0);
    if (dot(normal, normal) < 0.0001) normal = q.x > q.y ? float2(1, 0) : float2(0, 1);
    return sign(p) * normalize(normal);
}

float3 decode(float3 c) {
    return lerp(c / 12.92, pow(max((c + 0.055) / 1.055, 0.0), 2.4), step(0.04045, c));
}

float3 encode(float3 l) {
    l = saturate(l);
    return lerp(l * 12.92, 1.055 * pow(l, 1.0 / 2.4) - 0.055, step(0.0031308, l));
}

float3 radiance(float2 p) {
    int2 maxxy = int2(frame.xy) - 1;
    float2 s = clamp(p * frame.z - 0.5, 0.0, float2(maxxy));
    int2 i = int2(s), j = min(i + 1, maxxy);
    float2 f = frac(s);
    float3 c00 = decode(content.Load(int3(i, 0)).rgb);
    float3 c10 = decode(content.Load(int3(j.x, i.y, 0)).rgb);
    float3 c01 = decode(content.Load(int3(i.x, j.y, 0)).rgb);
    float3 c11 = decode(content.Load(int3(j, 0)).rgb);
    return lerp(lerp(c00, c10, f.x), lerp(c01, c11, f.x), f.y);
}

float reflectance(float n1, float n2, float ci, float ct) {
    float2 a = float2(n1, n2) * ci, b = float2(n2, n1) * ct;
    float2 r = (a - b) / max(a + b, 1.e-6);
    return saturate(0.5 * dot(r, r));
}

struct Trace { float2 shift; float fresnel; };

Trace transmit(float depth, float2 inward, float w, float index) {
    float t = saturate(depth / w);
    float height = w * (0.20 + 0.44 * t * t * (3.0 - 2.0 * t));
    float3 N = normalize(float3(-2.64 * t * (1.0 - t) * inward, 1.0));
    float3 T = refract(float3(0, 0, -1), N, 1.0 / index);
    float3 E = refract(T, float3(0, 0, 1), index);
    Trace ray;
    if (T.z >= -1.e-6 || E.z >= -1.e-6) { ray.shift = 0.0; ray.fresnel = 1.0; return ray; }
    float f1 = reflectance(1.0, index, N.z, saturate(-dot(T, N)));
    float f2 = reflectance(index, 1.0, saturate(-T.z), saturate(-E.z));
    ray.shift = height * T.xy / (-T.z) + (0.20 * w) * E.xy / (-E.z);
    ray.fresnel = 1.0 - (1.0 - f1) * (1.0 - f2);
    return ray;
}

float aa(float d) { return saturate(0.5 + d * frame.z); }
float bell(float u) { return exp(-u * u); }

float3 transmitRGB(float2 p, float depth, float2 inward, float w, float3 environment, float3 base) {
    float3 index = float3(1.49, 1.50, 1.51);
    Trace r = transmit(depth, inward, w, index.x);
    Trace g = transmit(depth, inward, w, index.y);
    Trace b = transmit(depth, inward, w, index.z);
    float3 lit = decode(base);
    if (depth < w) {
        lit.r = radiance(p + r.shift).r;
        lit.g = radiance(p + g.shift).g;
        lit.b = radiance(p + b.shift).b;
    }
    return lerp(lit, environment, float3(r.fresnel, g.fresnel, b.fresnel));
}

float4 frag(float4 pos:SV_Position):SV_Target {
    float2 p = pos.xy / frame.z;
    float2 logical = frame.xy / frame.z;
    int3 texel = int3(int2(pos.xy), 0);
    float4 letters = ink.Load(texel);
    float3 base = content.Load(texel).rgb;
    float4 fill = fills.Load(texel);
    float dark = frame.w;
    float opacity = saturate(state.x);
    bool solid = (options.y > 0.5) || (opacity >= 0.999);

    // Exact Nyades Pulse base surface composition: matte cards/modals/controls live on `fills`,
    // and the whole window surface is modulated directly by `opacity` (zero double-darkening floor).
    float3 color = lerp(base, fill.rgb, fill.a);

    float railW = chrome.x;
    float2 panelCenter = float2(railW * 0.5 - 10.0, logical.y * 0.5);
    float2 panelHalf = float2(railW * 0.5 + 10.0, logical.y * 0.5);
    float2 panelQ = p - panelCenter;
    float d = -sd(panelQ, panelHalf, 20.0);
    float2 g = -outward(panelQ, panelHalf, 20.0);
    float panel = aa(d);

    float2 itemQ = p - float2(railW * 0.5, state.z);
    float item = -sd(itemQ, float2(railW * 0.5 - 14.0, 17.0), 10.0);
    float chosen = aa(item);

    float2 toolsQ = p - float2(chrome.y, 32.0);
    float tl = -sd(toolsQ, float2(chrome.z, 18.0), 18.0);
    float tools = aa(tl);

    float2 pillQ = p - float2(options.z, 32.0);
    float pl = options.w > 1.0 ? -sd(pillQ, float2(options.w, 18.0), 18.0) : -100.0;
    float pill = aa(pl);

    float3 dye = lerp(float3(0.955, 0.962, 0.985), float3(0.100, 0.106, 0.125), dark);
    float3 active = lerp(dye, accent.rgb, lerp(0.18, 0.26, dark));
    float3 toolDye = lerp(float3(0.945, 0.955, 0.980), float3(0.130, 0.138, 0.162), dark);

    float a;
    if (solid) {
        color = lerp(color, lerp(dye, active, chosen), panel * (1.0 - fill.a));
        color = lerp(color, toolDye, tools * (1.0 - fill.a));
        if (options.w > 1.0) color = lerp(color, toolDye, pill * (1.0 - fill.a));
        a = 1.0;
    } else {
        float focus = lerp(0.45, 1.0, state.y);
        // Nyades Pulse pure linear opacity: 0% = zero-fill pure blur, 9% = silky frosted glass, 100% = solid.
        // Matte fills (cards/modals) only gently step up when opacity > 0 so 0% stays truly crystal clear.
        float cardStep = fill.a * lerp(0.0, 0.22, smoothstep(0.02, 0.35, opacity));
        a = saturate(opacity + cardStep * (1.0 - opacity));

        float2 toward = float2(options.x, chrome.w) - p;
        float cursor = state.w * exp(-dot(toward, toward) / 8800.0);
        float2 axis = normalize(float2(-0.49, -0.87) + cursor * toward * 0.004);
        float modalCover = fill.a;

        // Floating Liquid Glass sidebar rail (specular edge + gentle translucent tint scaled by opacity)
        if (d > -0.8 / frame.z && modalCover < 0.5) {
            float key = dot(-g, axis);
            float slope = saturate(d / 15.0);
            float edge = 4.0 * slope * (1.0 - slope);
            float farSide = max(-key, 0.0);
            float studio = saturate(0.04 + max(0.0, key) * 0.85 + farSide * 0.35 + cursor * 0.78);
            float glint = bell((d - 0.72) / 0.58);
            float rim = bell((d - 1.65) / 0.80);
            float3 env = lerp(float3(0.42, 0.48, 0.60), float3(0.022, 0.026, 0.036), dark);
            env += focus * ((5.8 + 3.0 * cursor) * studio * glint + 0.26 * rim * studio + 0.10 * edge * cursor);
            env += 0.032 * decode(accent.rgb) * edge;

            float2 gn = -outward(itemQ, float2(railW * 0.5 - 14.0, 17.0), 10.0);
            bool overItem = item > 0.0 && d >= 14.0;
            float depth = overItem ? item : d;
            float2 grad = overItem ? gn * smoothstep(14.0, 26.0, d) : g;
            float3 light = transmitRGB(p, depth, grad, overItem ? 7.0 : 15.0, env, base);
            float3 glass = encode(light);
            float inside = smoothstep(6.0, 22.0, d);
            glass = lerp(glass, dye, lerp(0.32, 0.44, dark) * inside);
            glass = lerp(glass, active, chosen * 0.86);
            glass += 0.045 * rim * max(key, 0.0);
            color = lerp(color, glass, panel);

            // Body follows opacity cleanly (0% opacity -> clear glass with crisp specular rim + active pill)
            float railBody = saturate(opacity * 1.15 + smoothstep(0.02, 0.25, opacity) * lerp(0.10, 0.16, dark));
            float rimAlpha = saturate(glint * studio * 0.62 + rim * studio * 0.14);
            float activeAlpha = chosen * lerp(0.24, 0.72, smoothstep(0.0, 0.35, opacity));
            float cov = max(max(railBody, rimAlpha), activeAlpha);
            a = lerp(a, max(cov, a), panel);
        }

        // Subtle cast shadow beside sidebar
        float shadow = sd(panelQ - float2(1.8, 3.2), panelHalf, 20.0);
        float shade = (1.0 - panel) * (1.0 - modalCover) * smoothstep(0.0, 0.15, opacity + 0.06)
            * (0.07 * exp(-abs(shadow) * 0.34) + 0.05 * exp(-abs(shadow) * 0.09));

        // Top-right Liquid Glass toolbar capsule (Options | Appearance)
        if (tl > -20.0 && modalCover < 0.5) {
            float2 gtool = -outward(toolsQ, float2(chrome.z, 18.0), 18.0);
            float k = dot(-gtool, axis);
            float lamp = max(k, 0.0) + 0.42 * max(-k, 0.0);
            float3 e = lerp(float3(0.68, 0.72, 0.80), float3(0.06, 0.07, 0.09), dark)
                + focus * lamp * (4.4 * bell((tl - 0.65) / 0.58) + 0.38 * bell((tl - 2.8) / 1.9));
            float3 tool = encode(transmitRGB(p, tl, gtool, 13.0, e, base));
            tool = lerp(tool, toolDye, lerp(0.24, 0.34, dark));
            color = lerp(color, tool, tools);
            float capBody = saturate(opacity * 1.12 + smoothstep(0.02, 0.25, opacity) * 0.16);
            float capRim = saturate(bell((tl - 0.65) / 0.58) * lamp * 0.55);
            a = lerp(a, max(max(capBody, capRim), a), tools);
            shade += (1.0 - tools) * (0.05 * exp(-abs(tl) * 0.60));
        }

        // Optional status capsule left of toolbar
        if (options.w > 1.0 && pl > -18.0 && modalCover < 0.5) {
            float2 gpill = -outward(pillQ, float2(options.w, 18.0), 18.0);
            float k = dot(-gpill, axis);
            float lamp = max(k, 0.0) + 0.40 * max(-k, 0.0);
            float3 e = lerp(float3(0.65, 0.70, 0.78), float3(0.055, 0.065, 0.085), dark)
                + focus * lamp * (4.0 * bell((pl - 0.65) / 0.58) + 0.34 * bell((pl - 2.6) / 1.8));
            float3 pcol = encode(transmitRGB(p, pl, gpill, 12.0, e, base));
            pcol = lerp(pcol, toolDye, lerp(0.22, 0.32, dark));
            color = lerp(color, pcol, pill);
            float capBody = saturate(opacity * 1.10 + smoothstep(0.02, 0.25, opacity) * 0.14);
            float capRim = saturate(bell((pl - 0.65) / 0.58) * lamp * 0.50);
            a = lerp(a, max(max(capBody, capRim), a), pill);
            shade += (1.0 - pill) * (0.045 * exp(-abs(pl) * 0.60));
        }

        // Interactive Liquid Glass magnifying inspection loupe over charts
        if (loupe.z > 0.0) {
            float2 v = p - loupe.xy;
            float l = length(v);
            float depth = loupe.z - l;
            float mask = aa(depth);
            if (depth > -0.8 / frame.z) {
                float2 inward = -v / max(l, 0.001);
                float key = dot(-inward, float2(-0.56, -0.828));
                float3 env = 0.05 + focus * (0.18 + 0.82 * key * key)
                    * (5.2 * bell((depth - 0.80) / 0.70) + 0.72 * bell((depth - 4.5) / 2.4));
                float3 glass = encode(transmitRGB(p, depth, inward, min(14.0, 0.75 * loupe.z), env, base));
                color = lerp(color, glass, mask);
                a = lerp(a, 0.94, mask);
            }
            shade += 0.16 * exp(-abs(length(v - float2(0.3, 2.0)) - loupe.z) * 0.34) * (1.0 - mask);
        }

        float shadowAlpha = saturate(a + shade * (1.0 - a));
        color *= a * (1.0 - shade) / max(shadowAlpha, 1.e-5);
        a = shadowAlpha;
    }

    // Composite crisp foreground ink on top in premultiplied DXGI space (exact compose_glass rule).
    float outA = a * (1.0 - letters.a) + letters.a;
    float3 outRgb = saturate(color) * a * (1.0 - letters.a) + letters.rgb * letters.a;
    return float4(outRgb, outA);
}
