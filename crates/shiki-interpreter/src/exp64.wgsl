// GLSL.std.450 Exp and Tanh are not available for doubles. Reduce x to
// n*ln(2)+r with |r| <= ln(2)/2. Splitting ln(2) keeps the subtraction
// accurate even for large n. exp(r)-1 is also needed for tanh near zero.
fn expm1_small(r: f64) -> f64 {
    var poly: f64 = 1.0;
    for (var k = 17; k > 1; k--) {
        poly = 1.0 + (r * poly) / f64(k);
    }
    return r * poly;
}
fn tensor_exp(x: f64) -> f64 {
    if (x < -745.1332191019412) { return 0.0; }
    if (x > 709.782712893384) { return x * 1.0e308; }
    let n = round(x * 1.4426950408889634);
    let r = (x - n * 0.6931471803691238) - n * 1.9082149292705877e-10;
    return ldexp(1.0 + expm1_small(r), i32(n));
}
fn tensor_tanh(x: f64) -> f64 {
    if (abs(x) < 0.25) {
        let t = expm1_small(2.0*x);
        return t / (2.0 + t);
    }
    let t = tensor_exp(-2.0 * abs(x));
    let y = (1.0-t)/(1.0+t);
    return select(y, -y, x < 0.0);
}
