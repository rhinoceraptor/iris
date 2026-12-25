// Background blur's first passes: shrink the frame to a quarter of its size,
// then blur that across and down with a 9-tap Gaussian.

struct BlurParams {
    // One step between samples, in the source texture's coordinates.
    step: vec2<f32>,
    padding: vec2<f32>,
};

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> params: BlurParams;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) view: vec2<f32>,
};

// One triangle that covers the whole output, as in shader.wgsl.
@vertex
fn vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: VertexOutput;
    out.position = vec4<f32>(corner * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.view = corner;
    return out;
}

// Averages the 4×4 source texels under each output texel, with four
// bilinear samples of 2×2 each. `step` is one source texel.
@fragment
fn downscale(in: VertexOutput) -> @location(0) vec4<f32> {
    let s = params.step;
    let sum = textureSample(source, source_sampler, in.view + vec2<f32>(-s.x, -s.y))
        + textureSample(source, source_sampler, in.view + vec2<f32>(s.x, -s.y))
        + textureSample(source, source_sampler, in.view + vec2<f32>(-s.x, s.y))
        + textureSample(source, source_sampler, in.view + vec2<f32>(s.x, s.y));
    return sum * 0.25;
}

@fragment
fn blur(in: VertexOutput) -> @location(0) vec4<f32> {
    let weights = array<f32, 5>(0.227027, 0.1945946, 0.1216216, 0.054054, 0.016216);
    var sum = textureSample(source, source_sampler, in.view) * weights[0];
    for (var i = 1; i < 5; i++) {
        let offset = params.step * f32(i);
        sum += textureSample(source, source_sampler, in.view + offset) * weights[i];
        sum += textureSample(source, source_sampler, in.view - offset) * weights[i];
    }
    return sum;
}
