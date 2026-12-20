// One workgroup per row. Keep barriers out of loops and branches for
// DX12 FXC, even in padding workgroups at the end of a 2D dispatch.
var<workgroup> partial: array<Scalar,64>;
fn step(lane: u32, stride: u32, peak: bool) {
    if (lane < stride) {
        let x = partial[lane];
        let y = partial[lane+stride];
        partial[lane] = select(x+y, max(x,y), peak);
    }
    workgroupBarrier();
}
fn combine(lane: u32, value: Scalar, peak: bool) -> Scalar {
    partial[lane] = value;
    workgroupBarrier();
    step(lane, 32u, peak);
    step(lane, 16u, peak);
    step(lane, 8u, peak);
    step(lane, 4u, peak);
    step(lane, 2u, peak);
    step(lane, 1u, peak);
    let result = partial[0];
    // All lanes must finish reading before the next reduction reuses partial.
    workgroupBarrier();
    return result;
}
fn maximum(lane: u32, start: u32, valid: bool) -> Scalar {
    var value = Scalar(0.0);
    if (valid) {
        value = a[start];
        for (var j=lane; j<width; j+=64u) { value = max(value, a[start+j]); }
    }
    return combine(lane,value,true);
}
@compute @workgroup_size(64)
fn kernel(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let row = group.x + group.y * 65535u;
    let start = row * width;
    let valid = start < arrayLength(&a);
