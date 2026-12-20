// Vulkan Log is unavailable for doubles. With x = m * 2^e, center m
// around 1 so |z| < 0.172 in log(m) = 2 * atanh(z).
fn tensor_log(x: f64) -> f64 {
    if (x < 0.0) { return sqrt(x); }
    if (x == 0.0) { return -1.0 / abs(x); }
    if (x > 1.7976931348623157e308) { return x; }
    // frexp(f64) would also require SHADER_INT64 on this backend.
    var m = x;
    var e = 0;
    if (m < 2.2250738585072014e-308) {
        m *= 18014398509481984.0;
        e -= 54;
    }
    for (var step = 512; step > 0; step /= 2) {
        let scale = ldexp(f64(1.0), step);
        if (m >= scale) {
            m /= scale;
            e += step;
        } else if (m < 1.0 / scale) {
            m *= scale;
            e -= step;
        }
    }
    if (m < 0.7071067811865476) { m *= 2.0; e -= 1; }
    if (m > 1.4142135623730951) { m *= 0.5; e += 1; }
    let z = (m - 1.0) / (m + 1.0);
    var sum: f64 = 0.0;
    for (var k = 23; k > 0; k -= 2) {
        sum = 1.0 / f64(k) + z * z * sum;
    }
    return f64(e) * 0.6931471805599453 + 2.0 * z * sum;
}
