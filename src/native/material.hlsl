// Mathematically faithful Apple Liquid Glass optical shader for Quota Watch (D3D11 SM 5.0).
// Optical physics adapted directly from MasterKPG/rust-glass v0.4.0:
//   - Continuous Apple squircle & capsule SDF (n = 2.83 / 2.18) with analytical normals
//   - Quarter-circle bevel + outer refraction ring + raised-shoulder pinch lens profile
//   - Cauchy spectral RGB chromatic dispersion with far-side flip & 8-step spectral supersampling
//   - 5-level tent-filter mipmap blur pyramid with 4-tap B-spline bicubic filtering (rim clearer than body)
//   - Vibrance & luminance range mapping, ambient light spill, directional inner shadow & caustic inner glow
//   - Thin dark inner edge, dual-profile specular rim + chromatic prism sheen, tinted drop shadow & pointer glow
//
// Works in harmony with Windows 11 HostBackdropBrush refraction (host_glass.rs) beneath this surface
// and preserves straight-alpha crisp foreground semantic ink on top.

Texture2D<float4> content : register(t0);
Texture2D<float4> ink     : register(t1);
Texture2D<float4> fills   : register(t2);

struct GlassElement {
    float4 rect;  // x, y, w, h (logical px)
    float4 shape; // corner_radius, corner_kind (0=Squircle,1=Capsule,2=Circle), material_kind (0..10), z_layer
    float4 tint;  // r, g, b, tint_strength (0..1)
    float4 state; // hover (0..1), pressed (0..1), active (0..1), bevel_scale
};

StructuredBuffer<GlassElement> elements : register(t3);
SamplerState linearClamp : register(s0);

cbuffer Frame : register(b0) {
    float4 frame;   // width_px, height_px, dpi_scale, dark (0/1)
    float4 state;   // opacity (0..1), active (0/1), selected_nav_y, hover_strength
    float4 accent;  // accent.rgb, blur (0..1)
    float4 loupe;   // loupe_x, loupe_y, loupe_radius, pinned
    float4 chrome;  // rail_w, toolbar_cx, toolbar_hw, pointer_y
    float4 options; // pointer_x, solid (0/1), status_pill_cx, status_pill_hw
    float4 optics;  // refraction (0..1), dispersion (0..1), depth (0..1), elem_count
};

cbuffer BlurParams : register(b1) {
    float4 blurInfo; // invSrcW, invSrcH, invDstW, invDstH
};

static const float PI = 3.14159265;

float4 vert(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

// Exact 5-tap tent downsample pass (MasterKPG/rust-glass blur.wgsl).
float4 downsample(float4 pos : SV_Position) : SV_Target {
    float2 uv = pos.xy * blurInfo.zw;
    float2 h = blurInfo.xy * 0.5;
    float4 c = content.SampleLevel(linearClamp, uv, 0) * 4.0
             + content.SampleLevel(linearClamp, uv + float2(-h.x, -h.y), 0)
             + content.SampleLevel(linearClamp, uv + float2( h.x, -h.y), 0)
             + content.SampleLevel(linearClamp, uv + float2(-h.x,  h.y), 0)
             + content.SampleLevel(linearClamp, uv + float2( h.x,  h.y), 0);
    return c * 0.125;
}

float gauss(float x) {
    return exp(-x * x);
}

float luma(float3 c) {
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

// Apple continuous curvature squircle / capsule / circle SDF + analytical outward normal
// (exact MasterKPG/rust-glass common.wgsl equations).
float sd_squircle(float2 p, float2 halfSize, float radius, float cornerKind, out float2 normal) {
    float halfMin = max(min(halfSize.x, halfSize.y), 1.0);
    float halfMax = max(max(halfSize.x, halfSize.y), 1.0);
    float r = halfMin;
    float n = 2.0;

    if (cornerKind > 1.5) {
        // Circle (loupe / circular thumb)
        r = halfMin;
        n = 2.0;
    } else if (cornerKind > 0.5) {
        // Apple Capsule (n = 2.18)
        float want = min(halfMin * 1.16, halfMax);
        float k = saturate((halfMax - halfMin) / max(halfMin * 0.16, 0.01));
        r = lerp(halfMin, want, k);
        n = lerp(2.0, 2.18, k);
    } else {
        // Apple Continuous Squircle (n = 2.83)
        float rc = clamp(radius, 0.5, halfMin);
        float want = rc * 1.35;
        float k = saturate((halfMin - rc) / max(want - rc, 0.01));
        r = lerp(rc, min(want, halfMin), k);
        n = lerp(2.0, 2.83, k);
    }

    float2 q = abs(p) - (halfSize - r);
    float2 sgn = float2(p.x < 0.0 ? -1.0 : 1.0, p.y < 0.0 ? -1.0 : 1.0);
    if (q.x > 0.0 && q.y > 0.0) {
        float2 u = max(q / max(r, 0.5), 1e-4);
        float l = pow(pow(u.x, n) + pow(u.y, n), 1.0 / n);
        float2 g = float2(pow(u.x, n - 1.0), pow(u.y, n - 1.0)) * pow(max(l, 1e-4), 1.0 - n) / max(r, 0.5);
        float glen = max(length(g), 1e-5);
        normal = sgn * (g / glen);
        return (l - 1.0) / glen;
    }
    normal = (q.x > q.y) ? float2(sgn.x, 0.0) : float2(0.0, sgn.y);
    return max(q.x, q.y) - r;
}

// Quarter-circle bevel profile (exact MasterKPG/rust-glass glass.wgsl).
float bevel_curve(float t) {
    float u = 1.0 - saturate(t);
    return 1.0 - sqrt(max(1.0 - u * u, 0.0));
}

// 4-tap B-spline bicubic sampling on a specific mip level (exact rust-glass bicubic).
float3 bicubic_mip(float2 uv, float mip) {
    float2 sz = max(frame.xy / exp2(mip), float2(1.0, 1.0));
    float2 tc = uv * sz - 0.5;
    float2 f = frac(tc);
    float2 f2 = f * f;
    float2 f3 = f2 * f;

    float2 w0 = f2 - 0.5 * (f3 + f);
    float2 w1 = 1.5 * f3 - 2.5 * f2 + 1.0;
    float2 w3 = 0.5 * (f3 - f2);
    float2 w2 = 1.0 - w0 - w1 - w3;

    float2 s0 = w0 + w1;
    float2 s1 = w2 + w3;
    float2 t0 = (tc - f - 0.5 + w1 / max(s0, 1e-4)) / sz;
    float2 t1 = (tc - f + 1.5 + w3 / max(s1, 1e-4)) / sz;

    float3 c00 = content.SampleLevel(linearClamp, saturate(float2(t0.x, t0.y)), mip).rgb;
    float3 c10 = content.SampleLevel(linearClamp, saturate(float2(t1.x, t0.y)), mip).rgb;
    float3 c01 = content.SampleLevel(linearClamp, saturate(float2(t0.x, t1.y)), mip).rgb;
    float3 c11 = content.SampleLevel(linearClamp, saturate(float2(t1.x, t1.y)), mip).rgb;
    return (c00 * s0.x + c10 * s1.x) * s0.y + (c01 * s0.x + c11 * s1.x) * s1.y;
}

float3 sample_bg(float2 logicalPos, float blurRadiusLogical) {
    float2 uv = saturate((logicalPos * frame.z) / frame.xy);
    float lod = clamp(log2(1.0 + max(blurRadiusLogical, 0.0) * frame.z * 0.75), 0.0, 5.0);
    float lo = floor(lod);
    float hi = min(lo + 1.0, 5.0);
    float fr = lod - lo;
    float3 a = bicubic_mip(uv, lo);
    if (fr < 0.015 || hi == lo) return a;
    float3 b = bicubic_mip(uv, hi);
    return lerp(a, b, fr);
}

struct MatParams {
    float innerAmt;
    float innerH;
    float outerAmt;
    float outerH;
    float pinchAmt;
    float pinchW;
    float sideways;
    float dispersion;
    float cornerDisp;
    float magnify;
    float blurLogical;
    float saturation;
    float innerShadow;
    float innerGlow;
    float darkEdge;
    float rimStrength;
    float rimWidth;
    float shadowAmt;
    float shadowRad;
    float bodyOpacityScale;
};

MatParams material_for(int kind, float gRefract, float gDisp, float gDepth, float gBlur, float bevelScale, float dark) {
    MatParams m;
    float dScale = (0.52 + 0.78 * gDepth) * bevelScale;
    float rScale = 0.05 + 1.15 * gRefract;
    float dispScale = gDisp;
    float baseBlur = (0.5 + 8.5 * gBlur);

    // Defaults (Card — balanced Apple REGULAR Liquid Glass)
    m.innerAmt = 17.0 * rScale;
    m.innerH = 13.0 * dScale;
    m.outerAmt = 3.0 * rScale;
    m.outerH = 3.6 * dScale;
    m.pinchAmt = 0.0;
    m.pinchW = 14.0;
    m.sideways = 0.0;
    m.dispersion = 0.16 * dispScale;
    m.cornerDisp = 0.28;
    m.magnify = 1.0 + 0.025 * gRefract;
    m.blurLogical = baseBlur * 0.55;
    m.saturation = lerp(1.10, 1.44, gDepth);
    m.innerShadow = lerp(0.10, 0.24, gDepth);
    m.innerGlow = lerp(0.10, 0.26, gDepth);
    m.darkEdge = lerp(0.18, 0.42, gDepth);
    m.rimStrength = lerp(0.46, 0.88, gDepth);
    m.rimWidth = lerp(1.0, 1.55, gDepth);
    m.shadowAmt = lerp(0.14, 0.24, gDepth);
    m.shadowRad = 12.0;
    m.bodyOpacityScale = 1.0;

    if (kind == 1) {
        // Sidebar — THICK floating Liquid Glass slab
        m.innerAmt = 24.0 * rScale;
        m.innerH = 18.0 * dScale;
        m.outerAmt = 4.0 * rScale;
        m.outerH = 4.4 * dScale;
        m.dispersion = 0.20 * dispScale;
        m.magnify = 1.0 + 0.032 * gRefract;
        m.blurLogical = baseBlur * 0.85;
        m.innerShadow = lerp(0.12, 0.26, gDepth);
        m.innerGlow = lerp(0.12, 0.28, gDepth);
        m.rimStrength = lerp(0.58, 1.02, gDepth);
        m.rimWidth = lerp(1.15, 1.75, gDepth);
        m.shadowAmt = 0.26;
        m.shadowRad = 18.0;
    } else if (kind == 2) {
        // ActiveBlob — rust-glass BLOB with raised-shoulder pinch & corner chromatic dispersion!
        m.innerAmt = 22.0 * rScale;
        m.innerH = 8.5 * dScale;
        m.outerAmt = 3.2 * rScale;
        m.outerH = 2.6 * dScale;
        m.pinchAmt = 5.2 * rScale;
        m.pinchW = 20.0 * dScale;
        m.sideways = 0.68;
        m.dispersion = 0.34 * dispScale;
        m.cornerDisp = 0.42;
        m.magnify = 1.0 + 0.045 * gRefract;
        m.blurLogical = baseBlur * 0.25;
        m.innerGlow = lerp(0.16, 0.34, gDepth);
        m.rimStrength = lerp(0.68, 1.12, gDepth);
        m.rimWidth = 1.25;
        m.shadowAmt = 0.18;
        m.shadowRad = 8.0;
        m.bodyOpacityScale = 1.25;
    } else if (kind == 3) {
        // Header Capsule — rust-glass CLEAR floating pill
        m.innerAmt = 22.0 * rScale;
        m.innerH = 14.0 * dScale;
        m.outerAmt = 3.8 * rScale;
        m.outerH = 3.6 * dScale;
        m.dispersion = 0.24 * dispScale;
        m.cornerDisp = 0.35;
        m.magnify = 1.0 + 0.038 * gRefract;
        m.blurLogical = baseBlur * 0.30;
        m.innerGlow = lerp(0.14, 0.30, gDepth);
        m.rimStrength = lerp(0.65, 1.08, gDepth);
        m.rimWidth = 1.25;
        m.shadowAmt = 0.20;
        m.shadowRad = 11.0;
    } else if (kind == 4) {
        // Secondary Button — tactile curved glass pill
        m.innerAmt = 14.0 * rScale;
        m.innerH = 8.5 * dScale;
        m.outerAmt = 2.4 * rScale;
        m.outerH = 2.5 * dScale;
        m.dispersion = 0.18 * dispScale;
        m.magnify = 1.0 + 0.030 * gRefract;
        m.blurLogical = baseBlur * 0.28;
        m.rimStrength = lerp(0.55, 0.96, gDepth);
        m.rimWidth = 1.10;
        m.shadowAmt = 0.14;
        m.shadowRad = 7.0;
    } else if (kind == 5) {
        // Primary / Danger Button — luminous jewel-tinted crystal glass
        m.innerAmt = 16.0 * rScale;
        m.innerH = 9.0 * dScale;
        m.outerAmt = 2.6 * rScale;
        m.outerH = 2.6 * dScale;
        m.dispersion = 0.22 * dispScale;
        m.magnify = 1.0 + 0.035 * gRefract;
        m.blurLogical = baseBlur * 0.20;
        m.innerGlow = lerp(0.18, 0.36, gDepth);
        m.rimStrength = lerp(0.75, 1.18, gDepth);
        m.rimWidth = 1.20;
        m.shadowAmt = 0.22;
        m.shadowRad = 9.0;
        m.bodyOpacityScale = 1.8;
    } else if (kind == 6) {
        // Segment Track — recessed subtle glass channel
        m.innerAmt = 10.0 * rScale;
        m.innerH = 7.0 * dScale;
        m.outerAmt = 1.6 * rScale;
        m.outerH = 2.0 * dScale;
        m.dispersion = 0.10 * dispScale;
        m.magnify = 1.0;
        m.blurLogical = baseBlur * 0.35;
        m.rimStrength = lerp(0.35, 0.65, gDepth);
        m.rimWidth = 0.95;
        m.shadowAmt = 0.08;
        m.shadowRad = 5.0;
    } else if (kind == 7) {
        // Input Field — refined inset glass field
        m.innerAmt = 9.0 * rScale;
        m.innerH = 6.5 * dScale;
        m.outerAmt = 1.4 * rScale;
        m.outerH = 1.8 * dScale;
        m.dispersion = 0.10 * dispScale;
        m.magnify = 1.0;
        m.blurLogical = baseBlur * 0.30;
        m.innerShadow = 0.22;
        m.rimStrength = lerp(0.42, 0.78, gDepth);
        m.rimWidth = 1.0;
        m.shadowAmt = 0.06;
        m.shadowRad = 4.0;
    } else if (kind == 8) {
        // Toggle / Slider crystal jewel
        m.innerAmt = 12.0 * rScale;
        m.innerH = 6.0 * dScale;
        m.outerAmt = 2.2 * rScale;
        m.outerH = 2.0 * dScale;
        m.dispersion = 0.26 * dispScale;
        m.magnify = 1.0 + 0.05 * gRefract;
        m.blurLogical = 0.4;
        m.rimStrength = lerp(0.72, 1.15, gDepth);
        m.rimWidth = 1.05;
        m.shadowAmt = 0.18;
        m.shadowRad = 6.0;
        m.bodyOpacityScale = 1.5;
    } else if (kind == 9) {
        // Modal Sheet — sumptuous THICK Apple Liquid Glass refracting the live dashboard behind it!
        m.innerAmt = 34.0 * rScale;
        m.innerH = 26.0 * dScale;
        m.outerAmt = 4.8 * rScale;
        m.outerH = 5.0 * dScale;
        m.dispersion = 0.30 * dispScale;
        m.cornerDisp = 0.42;
        m.magnify = 1.0 + 0.036 * gRefract;
        m.blurLogical = max(5.8, baseBlur * 1.25);
        m.innerShadow = lerp(0.14, 0.28, gDepth);
        m.innerGlow = lerp(0.14, 0.32, gDepth);
        m.darkEdge = lerp(0.24, 0.48, gDepth);
        m.rimStrength = lerp(0.76, 1.20, gDepth);
        m.rimWidth = lerp(1.35, 1.95, gDepth);
        m.shadowAmt = 0.40;
        m.shadowRad = 26.0;
    } else if (kind == 10) {
        // Interactive Chart Loupe — exact MasterKPG/rust-glass Material::LENS!
        m.innerAmt = 22.0 * (0.45 + 0.75 * gRefract);
        m.innerH = 9.4 * (0.75 + 0.50 * gDepth);
        m.outerAmt = 6.0 * (0.45 + 0.75 * gRefract);
        m.outerH = 1.8;
        m.dispersion = 0.24 * (0.30 + 0.90 * dispScale);
        m.cornerDisp = 0.20;
        m.magnify = 1.14 + 0.12 * gRefract;
        m.blurLogical = 0.0;
        m.saturation = 1.28;
        m.innerShadow = 0.18;
        m.innerGlow = 0.26;
        m.darkEdge = 0.72;
        m.rimStrength = 1.18;
        m.rimWidth = 1.35;
        m.shadowAmt = 0.30;
        m.shadowRad = 14.0;
        m.bodyOpacityScale = 2.0;
    }

    // Light theme needs slightly stronger inner edge / shadow for crisp figure-ground contrast
    if (dark < 0.5) {
        m.darkEdge *= 1.15;
        m.shadowAmt *= 0.85;
    }
    return m;
}

float lens_disp(float depth, float2 n, float w, MatParams m) {
    float side = pow(abs(n.x), 4.0);
    float wide = clamp(1.0 + 1.5 * w, 0.4, 3.0);
    float sp = sin(PI * saturate(depth / max(m.pinchW, 0.1)));
    return m.outerAmt * bevel_curve(depth / max(m.outerH, 0.1))
         - m.innerAmt * lerp(1.0, side, m.sideways) * bevel_curve(depth / max(m.innerH * wide, 0.1))
         + m.pinchAmt * (1.0 + 0.3 * w) * lerp(1.0, 1.0 - side, m.sideways) * sp * sp;
}

float3 refract_backdrop(float2 p, float2 center, float depth, float2 n, float far, MatParams m) {
    float corner = m.dispersion * 2.0 * n.x * n.y * m.cornerDisp;
    float even = lerp(1.0, -0.55, smoothstep(0.0, 0.5, far));
    float disp = (m.dispersion + corner) * even;

    // Exact rust-glass variable blur: rim stays crisper (42%) than frosted interior (100%).
    float blurPx = m.blurLogical * lerp(0.42, 1.0, smoothstep(0.0, max(m.innerH, 1.0), depth));
    float2 magOff = (abs(m.magnify - 1.0) > 1e-4) ? ((p - center) * (1.0 / m.magnify - 1.0)) : float2(0.0, 0.0);

    float dRed = lens_disp(depth, n, disp, m);
    float dMid = lens_disp(depth, n, 0.0, m);
    float dBlue = lens_disp(depth, n, -disp, m);
    float spread = abs(dRed - dBlue);

    // 8-step Cauchy spectral supersampling on clear high-dispersion rims (rust-glass glass.wgsl).
    if (blurPx < 2.6 && spread > 0.55) {
        float3 accum = float3(0.0, 0.0, 0.0);
        float3 wsum = float3(0.0, 0.0, 0.0);
        [unroll]
        for (int s = 0; s < 8; ++s) {
            float t = (float(s) + 0.5) / 8.0;
            float hue = 1.0 - 2.0 * t;
            float d = lens_disp(depth, n, disp * hue, m);
            float3 w = max(1.0 - abs(t - float3(0.0, 0.5, 1.0)) * 1.9, 0.0);
            accum += sample_bg(p + magOff + n * d, blurPx) * w;
            wsum += w;
        }
        return accum / max(wsum, 1e-4);
    }

    float r = sample_bg(p + magOff + n * dRed, blurPx).r;
    float g = sample_bg(p + magOff + n * dMid, blurPx).g;
    float b = sample_bg(p + magOff + n * dBlue, blurPx).b;
    return float3(r, g, b);
}

void apply_glass_element(
    GlassElement el,
    float2 p,
    float2 ptr,
    float2 lightDir,
    float opacity,
    float focus,
    float dark,
    float gRefract,
    float gDisp,
    float gDepth,
    float gBlur,
    inout float3 color,
    inout float alpha
) {
    float2 halfSize = el.rect.zw * 0.5;
    float2 center = el.rect.xy + halfSize;
    int kind = int(el.shape.z + 0.5);

    MatParams m = material_for(kind, gRefract, gDisp, gDepth, gBlur, el.state.w, dark);
    float pad = m.shadowRad + 4.0;
    if (p.x < el.rect.x - pad || p.x > el.rect.x + el.rect.z + pad ||
        p.y < el.rect.y - pad || p.y > el.rect.y + el.rect.w + pad) {
        return;
    }

    float2 localP = p - center;
    float2 n;
    float sd = sd_squircle(localP, halfSize, el.shape.x, el.shape.y, n);

    // 1) Outside the glass element: soft color-tinted transmitted drop shadow (rust-glass).
    if (sd > 0.0) {
        if (m.shadowAmt > 0.005) {
            float2 shN;
            float ds = sd_squircle(localP - float2(0.0, m.shadowRad * 0.22), halfSize, el.shape.x, el.shape.y, shN);
            float soft = 1.0 / (1.0 + exp(ds / max(m.shadowRad * 0.38, 0.5)));
            float shA = m.shadowAmt * soft * lerp(0.55, 1.0, smoothstep(0.0, 0.35, opacity + 0.08));
            if (shA > 0.002) {
                float3 shTint = lerp(float3(0.0, 0.0, 0.0), el.tint.rgb * 0.35, el.tint.a * 0.45);
                float outA = saturate(alpha + shA * (1.0 - alpha));
                color = (color * alpha * (1.0 - shA) + shTint * shA) / max(outA, 1e-4);
                alpha = outA;
            }
        }
        return;
    }

    // 2) Inside the glass element: full MasterKPG/rust-glass v0.4.0 optical evaluation.
    float depth = -sd;
    float aa = saturate(0.5 + depth * frame.z);

    // Pointer-deflected key light for subtle specular tracking
    float2 toPtr = ptr - p;
    float ptrDist2 = dot(toPtr, toPtr);
    float hoverAmt = el.state.x;
    float pressAmt = el.state.y;
    float activeAmt = el.state.z;
    float2 ldir = normalize(lightDir + (hoverAmt * 0.22 + pressAmt * 0.35) * toPtr / max(sqrt(ptrDist2) + 45.0, 1.0));
    float nearL = max(dot(n, ldir), 0.0);
    float farL = max(-dot(n, ldir), 0.0);

    // Optical refraction + Cauchy dispersion from 5-level bicubic mipmap pyramid
    float3 c = refract_backdrop(p, center, depth, n, farL, m);

    // Vibrance + luminance range mapping (rust-glass)
    float lum = luma(c);
    c = max(lerp(lum.xxx, c, m.saturation), 0.0);
    float rangeLo = dark > 0.5 ? 0.02 : 0.04;
    float rangeHi = dark > 0.5 ? 0.96 : 0.99;
    c = rangeLo + c * (rangeHi - rangeLo);

    // Subtle glass body tint (scales cleanly with tint strength and dark/light theme)
    float tintMix = el.tint.a;
    if (kind == 5) {
        // Primary / Danger CTA stays vivid and legible at all opacities
        c = lerp(c, el.tint.rgb, lerp(0.76, 0.94, saturate(opacity + 0.25)));
    } else if (kind == 10) {
        // Crystal clear magnifying loupe: almost zero body tint
        c = lerp(c, el.tint.rgb, 0.04);
    } else {
        float insideFade = smoothstep(0.0, max(m.innerH * 0.85, 2.0), depth);
        float bodyTint = tintMix * lerp(0.28, 0.72, insideFade) * lerp(0.65, 1.0, dark);
        c = lerp(c, el.tint.rgb, bodyTint);
    }

    // Ambient edge light spill + directional inner shadow (near) + focused caustic inner glow (far)
    float edgeBand = 1.0 - smoothstep(0.0, max(m.innerH * 1.25, 2.0), depth);
    float e2 = edgeBand * edgeBand;
    c *= 1.0 - m.innerShadow * e2 * nearL;
    float3 causticCol = lerp(float3(1.0, 1.0, 1.0), lerp(float3(1.0, 1.0, 1.0), accent.rgb, 0.25), activeAmt);
    c = lerp(c, causticCol, m.innerGlow * e2 * farL * focus);

    // Thin dark inner refraction edge line (rust-glass dark_edge)
    float darkLine = gauss(max(depth - 0.18, 0.0) / 0.46);
    c *= 1.0 - m.darkEdge * darkLine * (dark > 0.5 ? 0.42 : 0.30);

    // Dual-profile specular rim (sharp crisp highlight + soft glass shoulder)
    float rw = m.rimWidth;
    float rimLine = gauss((depth - rw * 0.55) / max(rw * 0.68, 0.32));
    float rimSoft = exp(-depth / max(rw * 3.2, 0.6));
    float rimProfile = 0.55 * rimLine + 0.45 * rimSoft * (1.0 - 0.45 * dark);
    float rimDir = 0.16 + 0.86 * nearL + 0.54 * farL;

    // Subtle Cauchy chromatic prism rim sheen (R shifted slightly outward, B slightly inward)
    float dispVis = gDisp * (0.28 + 0.72 * gRefract);
    float pR = gauss((depth - rw * (0.55 + 0.58 * dispVis)) / max(rw * 0.74, 0.36));
    float pB = gauss((depth - rw * max(0.05, 0.55 - 0.58 * dispVis)) / max(rw * 0.74, 0.36));
    float cornerBoost = 0.58 + 0.92 * abs(n.x * n.y);
    float3 prismSheen = float3(pR - rimLine, 0.0, pB - rimLine) * (0.58 * dispVis * cornerBoost * rimDir * focus);

    float3 rimColor = lerp(float3(1.0, 1.0, 1.0), lerp(float3(1.0, 1.0, 1.0), accent.rgb, 0.55), activeAmt);
    float rimIntensity = m.rimStrength * focus * (0.52 + 0.48 * rimDir) * (dark > 0.5 ? 0.52 : 0.74);
    c += rimColor * (rimProfile * rimIntensity) + prismSheen;

    // Interactive pointer hover / press luminous crystal glow (exact rust-glass glow falloff)
    if (hoverAmt > 0.01 || pressAmt > 0.01) {
        float2 qPtr = (p - ptr) / max(min(halfSize.x, halfSize.y) * 1.15, 22.0);
        float glow = exp(-dot(qPtr, qPtr) * 1.6);
        float gStr = (0.14 * hoverAmt + 0.26 * pressAmt) * focus;
        float3 glowTint = lerp(float3(1.0, 1.0, 1.0), accent.rgb, 0.28 + 0.35 * activeAmt);
        c += glowTint * (glow * gStr);
    }

    // Optical surface alpha: preserves Nyades Pulse linear Background Opacity (0% = pure crystal glass
    // with crisp refractive rim; 9-18% = silky frosted Liquid Glass; 100% = solid).
    float rimAlpha = saturate(rimLine * m.rimStrength * rimDir * 0.56 + rimSoft * m.rimStrength * 0.12 + abs(prismSheen.r - prismSheen.b) * 0.45);
    float hoverAlpha = (hoverAmt * 0.08 + pressAmt * 0.14);
    float bodyAlpha;
    if (kind == 5) {
        // Primary / Danger CTA button: always solid-readable crystal pill
        bodyAlpha = lerp(0.86, 0.98, opacity);
    } else if (kind == 10) {
        // Chart magnifying loupe: crystal-clear translucent dome where magnified curves pop brightly
        float traceVis = saturate((luma(c) - (dark > 0.5 ? 0.08 : 0.0)) * 3.2);
        bodyAlpha = saturate(lerp(0.26, 0.86, max(opacity, traceVis)) + rimAlpha * 0.85);
    } else if (kind == 9) {
        // Modal sheet: crisp clear curved refraction rim + smooth frosted readable interior
        float modalRim = 1.0 - smoothstep(0.0, m.innerH * 1.15, depth);
        float interiorStep = smoothstep(m.innerH * 0.4, m.innerH * 1.6, depth);
        float baseSheet = lerp(0.42, 0.94, smoothstep(0.0, 0.45, opacity)) + interiorStep * 0.14 * (1.0 - opacity);
        bodyAlpha = saturate(max(baseSheet, modalRim * 0.80));
    } else if (kind == 2) {
        // Liquid active pill / selected nav blob
        bodyAlpha = saturate(lerp(0.24, 0.78, smoothstep(0.0, 0.38, opacity)) + activeAmt * 0.14);
    } else if (kind == 8) {
        // Toggle / crystal thumb
        bodyAlpha = lerp(0.74, 0.96, opacity);
    } else if (kind == 1) {
        // Floating sidebar rail
        bodyAlpha = saturate(opacity * 1.15 + smoothstep(0.02, 0.25, opacity) * lerp(0.10, 0.16, dark));
    } else if (kind == 3) {
        // Floating header capsules
        bodyAlpha = saturate(opacity * 1.12 + smoothstep(0.02, 0.25, opacity) * 0.15);
    } else {
        // Cards, buttons, segments, inputs
        bodyAlpha = saturate(opacity * 1.08 + smoothstep(0.02, 0.30, opacity) * lerp(0.10, 0.18, dark) + activeAmt * 0.12);
    }

    float elemA = saturate(max(bodyAlpha + hoverAlpha, rimAlpha));

    // For elevated sheets (Modal / Loupe), replace underneath color cleanly; for cards/widgets blend smoothly
    if (kind == 9 || kind == 10) {
        color = lerp(color, c, aa);
        alpha = lerp(alpha, elemA, aa);
    } else {
        float mixW = aa * saturate(0.45 + 0.55 * elemA + rimAlpha * 0.65);
        color = lerp(color, c, mixW);
        alpha = lerp(alpha, max(alpha, elemA), aa);
    }
}

float4 frag(float4 pos : SV_Position) : SV_Target {
    float2 p = pos.xy / frame.z;
    float2 logical = frame.xy / frame.z;
    int3 texel = int3(int2(pos.xy), 0);

    float4 letters = ink.Load(texel);
    float3 base = content.Load(texel).rgb;
    float4 fill = fills.Load(texel);
    float dark = frame.w;
    float opacity = saturate(state.x);
    bool solid = (options.y > 0.5) || (opacity >= 0.999);

    float3 color = lerp(base, fill.rgb, fill.a);
    float a = 1.0;

    if (!solid) {
        float focus = lerp(0.50, 1.0, state.y);
        float gRefract = saturate(optics.x);
        float gDisp = saturate(optics.y);
        float gDepth = saturate(optics.z);
        float gBlur = saturate(accent.w);
        float2 ptr = float2(options.x, chrome.w);
        float2 lightDir = normalize(float2(-0.50, -0.866));

        // Base window linear opacity (exact Nyades Pulse 0%..100% transparency curve)
        float matteStep = fill.a * lerp(0.0, 0.18, smoothstep(0.02, 0.35, opacity));
        a = saturate(opacity + matteStep * (1.0 - opacity));

        // ── 1) Main Window Curved Liquid Glass Perimeter Bevel & Chromatic Frame ──
        // Matches Windows 11 DWMWCP_ROUND (8 logical px) and marries with DWM HostRefraction prism rings.
        if (gRefract > 0.01 || gDisp > 0.01 || gDepth > 0.01) {
            float2 winHalf = logical * 0.5;
            float2 wn;
            float wsd = sd_squircle(p - winHalf, winHalf, 8.0, 0.0, wn);
            float wdepth = max(-wsd, 0.0);
            float winBevel = lerp(10.0, 24.0, gDepth) * (0.35 + 0.65 * gRefract);
            if (wdepth < winBevel + 4.0) {
                float wNear = max(dot(wn, lightDir), 0.0);
                float wFar = max(-dot(wn, lightDir), 0.0);
                float wEdge = 1.0 - smoothstep(0.0, winBevel, wdepth);
                float wE2 = wEdge * wEdge;

                // Subtle internal refraction along window border
                if (gRefract > 0.02) {
                    float bShift = (4.0 + 14.0 * gRefract * gDepth) * bevel_curve(wdepth / max(winBevel, 1.0));
                    float bDisp = (0.12 + 0.34 * gDisp) * bShift;
                    float bBlur = (0.5 + 3.0 * gBlur) * lerp(0.35, 1.0, smoothstep(0.0, winBevel, wdepth));
                    float3 refrWin;
                    refrWin.r = sample_bg(p - wn * (bShift + bDisp), bBlur).r;
                    refrWin.g = sample_bg(p - wn * bShift, bBlur).g;
                    refrWin.b = sample_bg(p - wn * max(bShift - bDisp, 0.0), bBlur).b;
                    color = lerp(color, refrWin, wEdge * 0.65);
                }

                // Directional inner shadow + focused far-side caustic + crisp specular & Cauchy prism rim
                color *= 1.0 - lerp(0.08, 0.22, gDepth) * wE2 * wNear;
                color = lerp(color, float3(1.0, 1.0, 1.0), lerp(0.08, 0.22, gDepth) * wE2 * wFar * focus);

                float rw = lerp(1.1, 1.75, gDepth);
                float wLine = gauss((wdepth - rw * 0.58) / max(rw * 0.72, 0.35));
                float wSoft = exp(-wdepth / max(rw * 3.8, 0.8));
                float wDir = 0.22 + 0.85 * wNear + 0.55 * wFar;
                float dispVis = gDisp * (0.35 + 0.65 * gRefract);
                float wR = gauss((wdepth - rw * (0.58 + 0.62 * dispVis)) / max(rw * 0.78, 0.38));
                float wB = gauss((wdepth - rw * max(0.05, 0.58 - 0.62 * dispVis)) / max(rw * 0.78, 0.38));
                float wCorner = 0.60 + 0.90 * abs(wn.x * wn.y);
                float3 wPrism = float3(wR - wLine, 0.0, wB - wLine) * (0.62 * dispVis * wCorner * wDir * focus);

                float wRimStr = lerp(0.38, 0.82, gDepth) * focus * (0.50 + 0.50 * wDir);
                color += (0.60 * wLine + 0.40 * wSoft * (1.0 - 0.45 * dark)) * wRimStr + wPrism;

                float winRimA = saturate(wLine * wDir * lerp(0.35, 0.74, gDepth) + wSoft * 0.14 + abs(wPrism.r - wPrism.b) * 0.55);
                a = max(a, winRimA);
            }
        }

        // ── 2) Universal MasterKPG/rust-glass Optical Pass Over ALL UI Elements ──
        uint count = min(uint(optics.w + 0.5), 128u);
        [loop]
        for (uint i = 0u; i < count; ++i) {
            apply_glass_element(
                elements[i], p, ptr, lightDir,
                opacity, focus, dark, gRefract, gDisp, gDepth, gBlur,
                color, a
            );
        }
    }

    // ── 3) Composite Crisp Straight-Alpha Foreground Semantic Ink on Top (Premultiplied DXGI) ──
    float outA = a * (1.0 - letters.a) + letters.a;
    float3 outRgb = saturate(color) * a * (1.0 - letters.a) + letters.rgb * letters.a;
    return float4(outRgb, outA);
}
