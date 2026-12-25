// The frame pipeline's one pass: crop and zoom, mirror, then colour.

struct Params {
    // The part of the source frame to show, in texture coordinates.
    origin: vec2<f32>,
    size: vec2<f32>,
    // 1.0 to mirror left and right, 0.0 not to.
    mirror: f32,
    brightness: f32,
    contrast: f32,
    saturation: f32,
};

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> params: Params;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    // Where in the output this is, from (0, 0) at the top left to (1, 1).
    @location(0) view: vec2<f32>,
};

// One triangle that covers the whole output.
@vertex
fn vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VertexOutput;
    out.position = vec4<f32>(corner * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.view = corner;
    return out;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    var view = in.view;
    if params.mirror > 0.5 {
        view.x = 1.0 - view.x;
    }
    let colour = textureSample(source, source_sampler, params.origin + view * params.size);
    var rgb = (colour.rgb - vec3<f32>(0.5)) * params.contrast + vec3<f32>(0.5) + vec3<f32>(params.brightness);
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, params.saturation);
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
