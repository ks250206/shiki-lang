// Q, K and V are concatenated matrices with adjacent heads in each row.
@group(0) @binding(0) var<storage,read> qkv: array<f32>;
@group(0) @binding(1) var<storage,read> params: array<u32>;
@group(0) @binding(2) var<storage,read_write> output: array<f32>;
var<workgroup> scores: array<f32, 128>;

@compute @workgroup_size(128)
fn kernel(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let rows = params[0];
    let width = params[1];
    let heads = params[2];
    let row = group.x / heads;
    let size = width / heads;
    let base = (group.x % heads) * size;
    let n = rows * width;
    let count = select(rows, row + 1u, params[3] == 1u);
    if (lane < count) {
        var dot = 0.0;
        for (var i = 0u; i < size; i++) {
            dot += qkv[row * width + base + i] * qkv[n + lane * width + base + i];
        }
        scores[lane] = dot / sqrt(f32(size));
    }
    workgroupBarrier();
    if (lane == 0u) {
        var peak = scores[0];
        for (var i = 1u; i < count; i++) { peak = max(peak, scores[i]); }
        var sum = 0.0;
        for (var i = 0u; i < count; i++) {
            scores[i] = exp(scores[i] - peak);
            sum += scores[i];
        }
        for (var i = 0u; i < count; i++) { scores[i] /= sum; }
    }
    workgroupBarrier();
    for (var i = lane; i < size; i += 128u) {
        var state = 0.0;
        for (var j = 0u; j < count; j++) {
            state += scores[j] * qkv[2u * n + j * width + base + i];
        }
        output[row * width + base + i] = state;
    }
}
