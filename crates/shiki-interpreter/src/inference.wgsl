// Two row-major matrices. The first seven words of params are vocab,
// width, context length, projection start (words), two F32 scales and
// a packing flag. Token IDs immediately follow the header.
@group(0) @binding(0) var<storage, read> weights: array<u32>;
@group(0) @binding(1) var<storage, read> params: array<u32>;
@group(0) @binding(2) var<storage, read_write> logits: array<f32>;

var<workgroup> scores: array<f32, 128>;
var<workgroup> hidden: array<f32, 256>;

fn weight(base: u32, i: u32, scale: f32) -> f32 {
    if (params[6] == 0u) {
        return bitcast<f32>(weights[base + i]);
    }
    let word = weights[base + i / 4u];
    let quantized = extractBits(bitcast<i32>(word), 8u * (i % 4u), 8u);
    return f32(quantized) * scale;
}

// One workgroup covers the bounded context. No score or hidden vector
// leaves the device between attention, normalization and projection.
@compute @workgroup_size(128)
fn kernel(@builtin(local_invocation_index) lane: u32) {
    let vocab = params[0];
    let width = params[1];
    let rows = params[2];
    let split = params[3];
    let embedding_scale = bitcast<f32>(params[4]);
    let projection_scale = bitcast<f32>(params[5]);
    if (lane < rows) {
        let query = params[7u + rows - 1u] * width;
        let key = params[7u + lane] * width;
        var dot = 0.0;
        for (var d = 0u; d < width; d++) {
            dot += weight(0u, query + d, embedding_scale) * weight(0u, key + d, embedding_scale);
        }
        scores[lane] = dot / sqrt(f32(width));
    }
    workgroupBarrier();

    // Use a single, deterministic reduction order for this short row.
    if (lane == 0u) {
        var peak = scores[0];
        for (var j = 1u; j < rows; j++) {
            peak = max(peak, scores[j]);
        }
        var total = 0.0;
        for (var j = 0u; j < rows; j++) {
            scores[j] = exp(scores[j] - peak);
            total += scores[j];
        }
        for (var j = 0u; j < rows; j++) {
            scores[j] /= total;
        }
    }
    workgroupBarrier();

    for (var d = lane; d < width; d += 128u) {
        var state = 0.0;
        for (var j = 0u; j < rows; j++) {
            let index = params[7u + j] * width + d;
            state += scores[j] * weight(0u, index, embedding_scale);
        }
        hidden[d] = state;
    }
    workgroupBarrier();

    for (var token = lane; token < vocab; token += 128u) {
        var score = 0.0;
        for (var d = 0u; d < width; d++) {
            score += hidden[d] * weight(split, d * vocab + token, projection_scale);
        }
        logits[token] = score;
    }
}
