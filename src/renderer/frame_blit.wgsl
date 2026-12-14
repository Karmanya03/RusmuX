struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var frame_texture: texture_2d<f32>;
@group(0) @binding(1) var frame_sampler: sampler;

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var output: VertexOutput;
    switch vertex_index {
        case 0u: {
            output.position = vec4<f32>(-1.0, -1.0, 0.0, 1.0);
            output.uv = vec2<f32>(0.0, 1.0);
        }
        case 1u: {
            output.position = vec4<f32>(3.0, -1.0, 0.0, 1.0);
            output.uv = vec2<f32>(2.0, 1.0);
        }
        default: {
            output.position = vec4<f32>(-1.0, 3.0, 0.0, 1.0);
            output.uv = vec2<f32>(0.0, -1.0);
        }
    }
    return output;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let packed = textureSample(frame_texture, frame_sampler, input.uv);
    return vec4<f32>(packed.b, packed.g, packed.r, 1.0);
}
