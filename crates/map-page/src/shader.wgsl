struct Frame {
    camera: mat4x4<f32>,
    // The size of the screen, in pixels.
    screen: vec2<f32>,
    // The radius of a point at a distance of 1, in pixels.
    point_size: f32,
    // Makes up for the links that are not drawn yet.
    link_light: f32,
    accent: vec3<f32>,
    // How much is left of what is not lit, when something is.
    dim: f32,
    // The light of one link: with more of them, each one has less.
    link_strength: f32,
    // The smallest radius of a point, in pixels.
    smallest: f32,
}

@group(0) @binding(0) var<uniform> frame: Frame;

struct LinkVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
}

// Points and links add their light, so dense places glow and nothing has to be sorted.
@vertex
fn link_vertex(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> LinkVertex {
    return LinkVertex(frame.camera * vec4(position, 1.0), color.rgb * frame.link_strength);
}

@vertex
fn lit_link_vertex(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> LinkVertex {
    return LinkVertex(frame.camera * vec4(position, 1.0), color.rgb * 0.9);
}

@fragment
fn link_fragment(in: LinkVertex) -> @location(0) vec4<f32> {
    return vec4(in.color, 0.0);
}

struct PointVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) corner: vec2<f32>,
}

fn point(index: u32, position: vec3<f32>, color: vec3<f32>) -> PointVertex {
    let corner = vec2(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0;
    var center = frame.camera * vec4(position, 1.0);
    let wanted = frame.point_size / max(center.w, 0.001);
    let size = clamp(wanted, frame.smallest, 60.0);
    // Under the smallest size, a point gets darker instead of smaller.
    let light = clamp(wanted / size, 0.25, 1.0);
    // The quad is larger than the disk: its edge is soft.
    let pixels = size + 1.0;
    center = vec4(center.xy + corner * pixels * 2.0 / frame.screen * center.w, center.zw);
    return PointVertex(center, color * light, corner * pixels / size);
}

@vertex
fn point_vertex(
    @builtin(vertex_index) index: u32,
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
) -> PointVertex {
    return point(index, position, color.rgb * frame.dim);
}

@vertex
fn lit_point_vertex(
    @builtin(vertex_index) index: u32,
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
) -> PointVertex {
    return point(index, position, color.rgb * 2.0);
}

@fragment
fn point_fragment(in: PointVertex) -> @location(0) vec4<f32> {
    let away = length(in.corner);
    let edge = fwidth(away);
    let disk = 1.0 - smoothstep(1.0 - edge, 1.0 + edge, away);
    return vec4(in.color * disk * (2.2 - 1.4 * away), 0.0);
}

// The light that was added, with more levels than a screen has.
@group(1) @binding(0) var links: texture_2d<f32>;
@group(1) @binding(1) var points: texture_2d<f32>;

@vertex
fn screen_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    // One triangle that covers the whole screen.
    return vec4(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

// The light goes on a log scale: one link alone can be seen, and dense places keep their details and their colors.
@fragment
fn screen_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let sum = textureLoad(links, pixel, 0).rgb * frame.link_light * frame.dim
        + textureLoad(points, pixel, 0).rgb;
    let peak = max(max(sum.r, sum.g), max(sum.b, 0.0001));
    let shown = min(log2(1.0 + peak * 10.0) / 5.5, 1.0);
    // A glow of the color of the project, from the top.
    let at = position.xy / frame.screen - vec2(0.5, -0.15);
    let glow = exp(-dot(at, at) * 3.0) * 0.10;
    return vec4(frame.accent * glow + sum / peak * shown, 1.0);
}

struct FloorVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) at: vec2<f32>,
}

const FLOOR: f32 = -1.05;
const FLOOR_SIZE: f32 = 4.0;
const SQUARE: f32 = 0.125;

@vertex
fn floor_vertex(@builtin(vertex_index) index: u32) -> FloorVertex {
    let at = (vec2(f32(index & 1u), f32(index >> 1u)) * 2.0 - 1.0) * FLOOR_SIZE;
    return FloorVertex(frame.camera * vec4(at.x, FLOOR, at.y, 1.0), at);
}

@fragment
fn floor_fragment(in: FloorVertex) -> @location(0) vec4<f32> {
    let cell = in.at / SQUARE;
    let width = max(fwidth(cell), vec2(0.0001));
    let from_line = abs(fract(cell - 0.5) - 0.5) / width;
    // Far away, the lines are closer than the pixels: they fade before.
    let line = (1.0 - min(from_line, vec2(1.0))) * (1.0 - smoothstep(vec2(0.2), vec2(0.6), width));
    let fade = 1.0 - smoothstep(0.4, FLOOR_SIZE * 0.9, length(in.at));
    let color = mix(vec3(0.15), frame.accent * 0.5, 0.25);
    return vec4(color * max(line.x, line.y) * fade, 0.0);
}
