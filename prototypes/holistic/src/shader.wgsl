struct Frame {
    camera: mat4x4<f32>,
    // The size of the screen, in pixels.
    screen: vec2<f32>,
    // The size of a point one unit away, in pixels.
    point_size: f32,
    // Makes up for the links not drawn yet.
    link_light: f32,
}

@group(0) @binding(0) var<uniform> frame: Frame;

struct LinkVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
}

@vertex
fn link_vertex(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> LinkVertex {
    return LinkVertex(frame.camera * vec4(position, 1.0), color.rgb);
}

// Links and points add their light to the screen, so dense areas glow and nothing needs sorting.
@fragment
fn link_fragment(in: LinkVertex) -> @location(0) vec4<f32> {
    return vec4(in.color * 0.022, 0.0);
}

struct PointVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) corner: vec2<f32>,
}

@vertex
fn point_vertex(
    @builtin(vertex_index) index: u32,
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
) -> PointVertex {
    let corner = vec2(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0;
    var center = frame.camera * vec4(position, 1.0);
    let wanted = frame.point_size / max(center.w, 0.001);
    let size = clamp(wanted, 1.5, 24.0);
    // Below the minimum size a point gets dimmer instead of smaller.
    let light = clamp(wanted / size, 0.25, 1.0);
    center = vec4(center.xy + corner * size / frame.screen * center.w, center.zw);
    return PointVertex(center, color.rgb * light, corner);
}

@fragment
fn point_fragment(in: PointVertex) -> @location(0) vec4<f32> {
    let light = clamp(1.4 - 1.4 * dot(in.corner, in.corner), 0.0, 1.0);
    return vec4(in.color * light * 0.7, 0.0);
}

// The light added up, in more levels than a screen has.
@group(1) @binding(0) var links: texture_2d<f32>;
@group(1) @binding(1) var points: texture_2d<f32>;

@vertex
fn screen_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    // One triangle that covers the whole screen.
    return vec4(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

// Compresses the light on a log scale: a lone link stays visible and dense areas keep their
// detail and color.
@fragment
fn screen_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let sum = textureLoad(links, pixel, 0).rgb * frame.link_light
        + textureLoad(points, pixel, 0).rgb;
    let peak = max(max(sum.r, sum.g), max(sum.b, 0.0001));
    let shown = min(log2(1.0 + peak * 10.0) / 9.0, 1.0);
    return vec4(vec3(0.02, 0.024, 0.04) + sum / peak * shown, 1.0);
}
