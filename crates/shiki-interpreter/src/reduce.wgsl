// One workgroup per row. All 64 lanes reach every barrier, including on
// short rows. A second barrier after reading the result allows reuse.
var<workgroup> partial: array<Scalar,64>;
fn combine(lane: u32, value: Scalar, peak: bool) -> Scalar {
    partial[lane] = value;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (lane < stride) {
            let x = partial[lane];
            let y = partial[lane+stride];
            partial[lane] = select(x+y, max(x,y), peak);
        }
        workgroupBarrier();
    }
    let result = partial[0];
    workgroupBarrier();
    return result;
}
fn maximum(lane: u32, start: u32) -> Scalar {
    var value = a[start];
    for (var j=lane; j<width; j+=64u) { value = max(value, a[start+j]); }
    return combine(lane,value,true);
}
@compute @workgroup_size(64)
fn kernel(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let row = group.x + group.y * 65535u;
    let start = row * width;
    if (start >= arrayLength(&a)) { return; }
    // BODY
}
