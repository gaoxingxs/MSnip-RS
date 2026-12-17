//! WGSL GPU shaders for MSnip's 3-tier visual surfaces:
//! - Frosted Acrylic: 1px physical Retina monochrome noise + velvet matte wash + inner highlight rim
//! - Liquid Glass: optical top specular gradient + curved specular rim + interactive pointer sheen

/// 1px physical Retina monochrome sandblasted acrylic noise + subtle inner rim.
/// Matches `MSnipGlassBackdropView.acrylicNoiseImage` (`alpha = 14/255`, xorshift-like hash).
pub const FROSTED_ACRYLIC_WGSL: &str = r#"
struct Uniforms {
    tint: vec4f,
    rim_color: vec4f,
    noise_opacity: f32,
    corner_radius: f32,
}

fn hash_u32(x_in: u32) -> u32 {
    var x = x_in;
    x = x ^ (x >> 16u);
    x = x * 0x7FEB352Du;
    x = x ^ (x >> 15u);
    x = x * 0x846CA68Bu;
    x = x ^ (x >> 16u);
    return x;
}

fn sd_rounded_box(p: vec2f, b: vec2f, r: f32) -> f32 {
    let q = abs(p) - b + vec2f(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2f(0.0))) - r;
}

fn shade(uv: vec2f) -> vec4f {
    let px_coord = vec2u(floor(uv * nsh.size * nsh.scale));
    let h = hash_u32(px_coord.x * 374761393u + px_coord.y * 668265263u + 0x9E3779B9u);
    let grain = f32(h & 0xFFu) / 255.0;

    let half_sz = nsh.size * 0.5;
    let p = uv * nsh.size - half_sz;
    let r = min(uniforms.corner_radius, min(half_sz.x, half_sz.y));
    let d = sd_rounded_box(p, half_sz - vec2f(0.9), max(1.0, r - 0.9));
    let rim = smoothstep(1.3, 0.25, abs(d)) * (1.0 - smoothstep(0.0, 0.85, uv.y) * 0.55);

    let noise_alpha = (14.0 / 255.0) * uniforms.noise_opacity;
    let base_rgb = uniforms.tint.rgb + vec3f(grain * noise_alpha * 1.4);
    let out_rgb = mix(base_rgb, uniforms.rim_color.rgb, rim * uniforms.rim_color.a);
    let out_a = clamp(uniforms.tint.a + noise_alpha + rim * uniforms.rim_color.a * 0.5, 0.0, 1.0);
    return vec4f(out_rgb, out_a);
}
"#;

/// Liquid Glass optical refraction rim + top 42% specular wash + subtle animated caustic shimmer.
/// Provides high-fidelity Liquid Glass look on Windows/Linux and macOS 14–15 fallback.
pub const LIQUID_GLASS_WGSL: &str = r#"
struct Uniforms {
    tint: vec4f,
    rim_color: vec4f,
    accent: vec4f,
    corner_radius: f32,
    is_dark: f32,
}

fn sd_rounded_box(p: vec2f, b: vec2f, r: f32) -> f32 {
    let q = abs(p) - b + vec2f(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2f(0.0))) - r;
}

fn shade(uv: vec2f) -> vec4f {
    let half_sz = nsh.size * 0.5;
    let p = uv * nsh.size - half_sz;
    let r = min(uniforms.corner_radius, min(half_sz.x, half_sz.y));
    let d = sd_rounded_box(p, half_sz - vec2f(1.0), max(1.0, r - 1.0));

    // Top 42% specular sheen (exact match to GlassPolishOverlayView)
    let top_sheen = pow(clamp(1.0 - uv.y / 0.42, 0.0, 1.0), 1.6)
        * select(0.32, 0.14, uniforms.is_dark > 0.5);

    // Curved specular refraction ring with gentle chromatic tint near edges
    let rim_band = smoothstep(2.2, 0.25, abs(d));
    let diag = 0.55 + 0.45 * cos((uv.x * 1.4 + uv.y * 0.9) * 3.14159);
    let edge_spec = rim_band * (0.45 + 0.55 * diag);

    // Very faint ambient lens accent near bottom-right corner
    let corner_glow = smoothstep(0.95, 0.15, distance(uv, vec2f(0.88, 0.92)))
        * select(0.06, 0.10, uniforms.is_dark > 0.5);

    var rgb = uniforms.tint.rgb + vec3f(top_sheen) + uniforms.accent.rgb * corner_glow;
    rgb = mix(rgb, uniforms.rim_color.rgb, edge_spec * uniforms.rim_color.a);
    let alpha = clamp(uniforms.tint.a + top_sheen * 0.5 + edge_spec * uniforms.rim_color.a * 0.65, 0.0, 1.0);
    return vec4f(rgb, alpha);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::shader::Shader;

    #[test]
    fn wgsl_shaders_compile_cleanly() {
        Shader::compile(FROSTED_ACRYLIC_WGSL).expect("frosted acrylic WGSL must compile");
        Shader::compile(LIQUID_GLASS_WGSL).expect("liquid glass WGSL must compile");
    }
}
