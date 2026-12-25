//! WGSL GPU shaders for MSnip's Frosted Acrylic and Liquid Glass surfaces.
//!
//! Both families sample the live picture behind the view (`sample_backdrop`) so
//! they blur/refract real background pixels rather than painting a flat gradient.
//!
//! Deliberately no `struct Uniforms` block: parameters are baked per variant
//! (light/dark x frosted/liquid) so `@binding(1)` is never emitted. That avoids
//! wgpu's GLES 3.30 multi-UBO `SHADER_BINDING_LAYOUT` driver bug on NVIDIA Linux.

use msnip_core::SurfaceStyle;

const FROSTED_BODY: &str = r#"
fn hash_u32(x_in: u32) -> u32 {
    var x = x_in;
    x = x ^ (x >> 16u);
    x = x * 0x7FEB352Du;
    x = x ^ (x >> 15u);
    x = x * 0x846CA68Bu;
    x = x ^ (x >> 16u);
    return x;
}

fn sample_pt(pt: vec2f) -> vec4f {
    return sample_backdrop(pt / max(nsh.size, vec2f(1.0)));
}

fn shade(uv: vec2f) -> vec4f {
    let size = max(nsh.size, vec2f(1.0));
    let center = uv * size;
    // Creamy Vogel golden-angle disk blur (~20pt radius) over live backdrop pixels.
    let radius = 20.0;
    let n = 32u;
    var premul = vec3f(0.0);
    var alpha_sum = 0.0;
    for (var i = 0u; i < n; i = i + 1u) {
        let fi = f32(i) + 0.5;
        let r = radius * sqrt(fi / f32(n));
        let theta = fi * 2.39996323;
        let offset = vec2f(cos(theta), sin(theta)) * r;
        let c = sample_pt(center + offset);
        premul = premul + c.rgb * c.a;
        alpha_sum = alpha_sum + c.a;
    }
    var col = select(vec3f(0.93, 0.95, 0.99), vec3f(0.13, 0.15, 0.20), IS_DARK > 0.5);
    if (alpha_sum > 0.001) {
        col = premul / alpha_sum;
    }

    // Velvet matte wash: milky veil + gentle desaturation (acrylic, not clear glass).
    let wash = select(vec4f(0.965, 0.975, 1.0, 0.38), vec4f(0.13, 0.155, 0.20, 0.48), IS_DARK > 0.5);
    col = mix(col, wash.rgb, wash.a);
    let lum = dot(col, vec3f(0.2126, 0.7152, 0.0722));
    col = mix(vec3f(lum), col, 0.85);

    // Fine sandblasted micro-grain (subtle ~1.8% contrast, not harsh static).
    let ip = vec2u(max(floor(center), vec2f(0.0)));
    let h = hash_u32(ip.x * 374761393u + ip.y * 668265263u + 0x9E3779B9u);
    let grain = (f32(h & 0xFFu) / 255.0 - 0.5) * 0.036;
    col = col + vec3f(grain);

    // Satin inner bevel highlight (matte, zero lens refraction).
    let edge_d = min(min(uv.x, 1.0 - uv.x) * size.x, min(uv.y, 1.0 - uv.y) * size.y);
    let rim = smoothstep(2.0, 0.5, edge_d) * (0.72 + 0.28 * (1.0 - uv.y));
    let rim_a = rim * select(0.38, 0.15, IS_DARK > 0.5);
    col = mix(col, vec3f(1.0), rim_a);

    let base_a = select(0.82, 0.86, IS_DARK > 0.5);
    let out_a = clamp(base_a + rim * 0.05, 0.0, 0.97);
    return vec4f(clamp(col, vec3f(0.0), vec3f(1.0)), out_a);
}
"#;

const LIQUID_BODY: &str = r#"
fn sample_pt(pt: vec2f) -> vec4f {
    return sample_backdrop(pt / max(nsh.size, vec2f(1.0)));
}

fn shade(uv: vec2f) -> vec4f {
    let size = max(nsh.size, vec2f(1.0));
    let pt = uv * size;
    // Smooth quadratic bevel curve (zero slope at inner boundary -> no banding line).
    let bevel_w = 16.0;
    let bx_l = 1.0 - smoothstep(0.0, bevel_w, pt.x);
    let bx_r = 1.0 - smoothstep(0.0, bevel_w, size.x - pt.x);
    let by_t = 1.0 - smoothstep(0.0, bevel_w, pt.y);
    let by_b = 1.0 - smoothstep(0.0, bevel_w, size.y - pt.y);
    let lens_pull = vec2f(
        (bx_l * bx_l - bx_r * bx_r) * 8.0,
        (by_t * by_t - by_b * by_b) * 8.0,
    );
    let base = pt + lens_pull;

    // Crystal-clear optical body: gentle 3pt anti-alias blur only.
    let n = 12u;
    var premul = vec3f(0.0);
    var alpha_sum = 0.0;
    for (var i = 0u; i < n; i = i + 1u) {
        let fi = f32(i) + 0.5;
        let r = 3.0 * sqrt(fi / f32(n));
        let th = fi * 2.39996323;
        let off = vec2f(cos(th), sin(th)) * r;
        let c = sample_pt(base + off);
        premul = premul + c.rgb * c.a;
        alpha_sum = alpha_sum + c.a;
    }
    var col = select(vec3f(0.95, 0.97, 1.0), vec3f(0.10, 0.12, 0.16), IS_DARK > 0.5);
    if (alpha_sum > 0.001) {
        col = premul / alpha_sum;
    }

    // Pure optical tint: colorless in light, light smoked veil in dark.
    let wash = select(vec4f(1.0, 1.0, 1.0, 0.06), vec4f(0.06, 0.08, 0.12, 0.22), IS_DARK > 0.5);
    col = mix(col, wash.rgb, wash.a);
    let lum = dot(col, vec3f(0.2126, 0.7152, 0.0722));
    col = mix(vec3f(lum), col, 1.12);

    // Soft top specular reflection band (subtle, not milky).
    let sheen = pow(clamp(1.0 - uv.y / 0.32, 0.0, 1.0), 1.8);
    let sheen_a = sheen * select(0.20, 0.08, IS_DARK > 0.5);
    col = mix(col, vec3f(1.0), sheen_a);

    // Jewel-bright curved specular inner ring.
    let edge_d = min(min(uv.x, 1.0 - uv.x) * size.x, min(uv.y, 1.0 - uv.y) * size.y);
    let ring = smoothstep(2.2, 0.8, edge_d);
    let diag = 0.65 + 0.35 * cos((uv.x * 1.2 - uv.y * 0.8) * 3.14159);
    let ring_a = ring * diag * select(0.90, 0.40, IS_DARK > 0.5);
    col = mix(col, vec3f(1.0), ring_a);

    let base_a = select(0.52, 0.62, IS_DARK > 0.5);
    let out_a = clamp(base_a + sheen_a * 0.12 + ring * 0.30, 0.0, 0.96);
    return vec4f(clamp(col, vec3f(0.0), vec3f(1.0)), out_a);
}
"#;

/// Returns the WGSL source for `(style, dark)` (falls back to Frosted for Classic).
pub fn glass_shader_source(style: SurfaceStyle, dark: bool) -> String {
    let body = match style {
        SurfaceStyle::LiquidGlass => LIQUID_BODY,
        SurfaceStyle::Classic | SurfaceStyle::Frosted => FROSTED_BODY,
    };
    format!("const IS_DARK: f32 = {}.0;\n{body}", if dark { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::shader::{Shader, ShaderInput};

    #[test]
    fn glass_shaders_compile_and_sample_live_backdrop() {
        for style in [SurfaceStyle::Frosted, SurfaceStyle::LiquidGlass] {
            for dark in [false, true] {
                let src = glass_shader_source(style, dark);
                let s = Shader::compile(&src)
                    .unwrap_or_else(|e| panic!("glass shader {style:?} dark={dark} failed: {e}"));
                assert!(
                    s.inputs().contains(ShaderInput::Backdrop),
                    "{style:?} dark={dark} must read sample_backdrop"
                );
                assert_eq!(s.uniform_size(), 0, "shaders must use zero custom UBOs");
            }
        }
    }
}
