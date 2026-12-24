//! Bounded sequential classifiers and regressors. NCHW storage, OIHW cross-correlation,
//! explicit reverse-mode gradients, and the same GEMM backend as Tensor.
use super::{Data, int, result};
use crate::{
    science::{matmul, transpose},
    value::Value as V,
};
use shiki_syntax::{Dtype, Fallible, Literal as L, Span, TUPLE};
use std::ops::Range;

const MAX: usize = 1_048_576;
const MAX_LAYERS: usize = 32;

fn size(dims: &[usize], limit: usize) -> Data<usize> {
    dims.iter().try_fold(1usize, |n, &d| {
        n.checked_mul(d)
            .filter(|&a| a != 0 && a <= limit)
            .ok_or_else(|| "invalid dimensions or CNN element limit exceeded".into())
    })
}

fn finite(xs: &[f64]) -> Data<()> {
    if xs.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err("non-finite CNN result".into())
    }
}

#[derive(Clone, Copy)]
struct Shape {
    c: usize,
    h: usize,
    w: usize,
    image: bool,
}

impl Shape {
    fn new(dims: &[usize], limit: usize) -> Data<Self> {
        size(dims, limit)?;
        match *dims {
            [c, h, w] => Ok(Self {
                c,
                h,
                w,
                image: true,
            }),
            [c] => Ok(Self::vector(c)),
            _ => Err("expected CHW image or feature vector".into()),
        }
    }
    fn vector(c: usize) -> Self {
        Self {
            c,
            h: 1,
            w: 1,
            image: false,
        }
    }
    fn area(self) -> usize {
        self.h * self.w
    }
    fn len(self) -> usize {
        self.c * self.area()
    }
    fn batch(self, n: usize) -> Vec<usize> {
        if self.image {
            vec![n, self.c, self.h, self.w]
        } else {
            vec![n, self.c]
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Conv,
    Max,
    Avg,
    Flatten,
    Dense,
    Relu,
    Tanh,
    Sigmoid,
    Softmax,
    BatchNorm,
}
use Op::*;

struct Stage {
    op: Op,
    input: Shape,
    output: Shape,
    kernel: usize,
    stride: usize,
    pad: usize,
    params: Range<usize>,
}

struct Plan {
    input: Shape,
    output: Shape,
    layers: Vec<Stage>,
    count: usize,
    limit: usize,
    work: usize,
}

impl Plan {
    fn new(input: Shape, codes: &[usize], limit: usize) -> Data<Self> {
        if codes.is_empty()
            || codes.len() > 5 * MAX_LAYERS
            || !codes.len().is_multiple_of(5)
            || codes.iter().any(|&n| n > MAX)
        {
            return Err("invalid CNN layer specification".into());
        }
        let mut p = Self {
            input,
            output: input,
            layers: vec![],
            count: 0,
            limit,
            work: 0,
        };
        for &[id, c, k, s, pad] in codes.as_chunks::<5>().0 {
            let x = p.output;
            let mut y = x;
            let mut count = 0;
            let mut factor = 1;
            let op = match id {
                0..=2 if x.image && k > 0 && s > 0 && pad < k => {
                    let dim = |d: usize| {
                        (d + 2 * pad)
                            .checked_sub(k)
                            .map(|v| v / s + 1)
                            .ok_or("kernel exceeds input")
                    };
                    y.h = dim(x.h)?;
                    y.w = dim(x.w)?;
                    if id == 0 {
                        y.c = c;
                        factor = size(&[x.c, k, k], limit)?;
                        count = size(&[factor + 1, c], limit)?;
                        Conv
                    } else {
                        if c != 0 || pad != 0 {
                            return Err("unexpected pool parameters".into());
                        }
                        factor = size(&[k, k], limit)?;
                        if id == 1 { Max } else { Avg }
                    }
                }
                3 if x.image => {
                    y = Shape::vector(x.len());
                    Flatten
                }
                4 if !x.image => {
                    y = Shape::vector(c);
                    factor = x.c;
                    count = size(&[x.c + 1, c], limit)?;
                    Dense
                }
                5 => Relu,
                6 => Tanh,
                7 => Sigmoid,
                8 if !x.image => Softmax,
                9 if x.image => {
                    count = 4 * x.c;
                    BatchNorm
                }
                _ => {
                    return Err(
                        "invalid layer for input shape; flatten before dense or softmax".into(),
                    );
                }
            };
            size(&[y.c, y.h, y.w], limit)?;
            let end = p.count + count;
            if end > limit {
                return Err("CNN weights exceed element limit".into());
            }
            p.work += size(&[factor, y.len()], 1 << 28)?;
            if p.work > 1 << 28 {
                return Err("CNN work limit exceeded".into());
            }
            p.layers.push(Stage {
                op,
                input: x,
                output: y,
                kernel: k,
                stride: s,
                pad,
                params: p.count..end,
            });
            p.count = end;
            p.output = y;
        }
        Ok(p)
    }
    fn validate(&self, w: &[f64]) -> Data<()> {
        if w.len() != self.count {
            return Err("CNN weight count mismatch".into());
        }
        for layer in &self.layers {
            if layer.op == BatchNorm
                && w[layer.params.clone()][3 * layer.input.c..]
                    .iter()
                    .any(|&v| v < 0.)
            {
                return Err("negative running variance".into());
            }
        }
        finite(w)
    }
    fn initialize(&self, mut rng: Random) -> Vec<f64> {
        let mut w = vec![0.; self.count];
        for layer in &self.layers {
            let block = &mut w[layer.params.clone()];
            let c = layer.output.c;
            match layer.op {
                Conv | Dense => {
                    let fan = block.len() / c - 1;
                    let amplitude = (6.0 / (fan + c) as f64).sqrt();
                    for v in &mut block[..fan * c] {
                        *v = (2. * rng.next() as f64 / 2147483647. - 1.) * amplitude;
                    }
                }
                BatchNorm => {
                    block[..c].fill(1.);
                    block[3 * c..].fill(1.);
                }
                _ => {}
            }
        }
        w
    }

    fn run(&self, input: &[f64], w: &mut [f64], training: bool) -> Data<Vec<Vec<f64>>> {
        let n = input.len() / self.input.len();
        size(&[n, self.work], 1 << 28)?;
        let mut tape = vec![input.to_vec()];
        let mut saved = input.len();
        for layer in &self.layers {
            let len = size(&[n, layer.output.len()], self.limit)?;
            saved += len;
            if saved > 8 * MAX {
                return Err("CNN activation limit exceeded; reduce batch size".into());
            }
            let y = layer.forward(tape.last().unwrap(), &mut w[layer.params.clone()], training)?;
            finite(&y)?;
            tape.push(y);
        }
        Ok(tape)
    }
    fn classifier(&self) -> Data<()> {
        if self.output.image || self.output.c < 2 || self.layers.last().unwrap().op == Softmax {
            return Err("expected class logits before softmax".into());
        }
        Ok(())
    }
    fn regressor(&self) -> Data<()> {
        if self.output.image {
            return Err("expected a feature-vector output for regression".into());
        }
        Ok(())
    }
    fn backward(
        &self,
        input: &[f64],
        w: &mut [f64],
        labels: &[usize],
    ) -> Data<(f64, Vec<f64>, Vec<f64>)> {
        self.classifier()?;
        self.propagate(input, w, Target::Labels(labels))
    }
    fn backward_mse(
        &self,
        input: &[f64],
        w: &mut [f64],
        targets: &[f64],
    ) -> Data<(f64, Vec<f64>, Vec<f64>)> {
        self.regressor()?;
        self.propagate(input, w, Target::Values(targets))
    }
    fn propagate(
        &self,
        input: &[f64],
        w: &mut [f64],
        target: Target,
    ) -> Data<(f64, Vec<f64>, Vec<f64>)> {
        let tape = self.run(input, w, true)?;
        let (loss, mut dy) = match target {
            Target::Labels(labels) => cross_entropy(tape.last().unwrap(), labels, self.output.c)?,
            Target::Values(targets) => squared_error(tape.last().unwrap(), targets)?,
        };
        let mut dw = vec![0.; w.len()];
        for (i, layer) in self.layers.iter().enumerate().rev() {
            dy = layer.backward(
                &tape[i],
                &tape[i + 1],
                &w[layer.params.clone()],
                &dy,
                &mut dw[layer.params.clone()],
            )?;
            finite(&dy)?;
        }
        finite(&dw)?;
        Ok((loss, dw, dy))
    }
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Labels(&'a [usize]),
    Values(&'a [f64]),
}

// Accumulate nonnegative products in the original order. If the sum or
// a product overflows, divide before multiplying for the remaining terms.
// This also works across validation batches without retaining predictions.
struct LossMean {
    count: f64,
    sum: f64,
    scaled: bool,
}

impl LossMean {
    fn new(count: usize) -> Self {
        Self {
            count: count as f64,
            sum: 0.,
            scaled: false,
        }
    }

    fn add(&mut self, a: f64, b: f64) {
        if !self.scaled {
            let next = self.sum + a * b;
            if next.is_finite() {
                self.sum = next;
                return;
            }
            self.sum /= self.count;
            self.scaled = true;
        }
        self.sum += (a / self.count) * b;
    }

    fn mean(self) -> f64 {
        if self.scaled {
            self.sum
        } else {
            self.sum / self.count
        }
    }
}

// Mean squared error over every output element, as `nn.mse` defines it,
// and its gradient with respect to the outputs.
fn squared_error(y: &[f64], targets: &[f64]) -> Data<(f64, Vec<f64>)> {
    if y.is_empty() || y.len() != targets.len() {
        return Err("regression target count mismatch".into());
    }
    let inv_n = 1.0 / y.len() as f64;
    let mut gradient = Vec::with_capacity(y.len());
    let mut loss = LossMean::new(y.len());
    for (&v, &t) in y.iter().zip(targets) {
        let d = v - t;
        loss.add(d, d);
        gradient.push(2. * d * inv_n);
    }
    let loss = loss.mean();
    if !loss.is_finite() {
        return Err("non-finite squared error".into());
    }
    finite(&gradient)?;
    Ok((loss, gradient))
}

fn softmax(x: &[f64], classes: usize) -> Vec<f64> {
    let mut out = x.to_vec();
    for row in out.chunks_exact_mut(classes) {
        let high = row.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        for z in &mut *row {
            *z = (*z - high).exp();
        }
        let total = row.iter().sum::<f64>();
        for z in row {
            *z /= total;
        }
    }
    out
}

fn cross_entropy(logits: &[f64], labels: &[usize], classes: usize) -> Data<(f64, Vec<f64>)> {
    if labels.is_empty()
        || classes < 2
        || logits.len() / classes != labels.len()
        || labels.iter().any(|&t| t >= classes)
    {
        return Err("invalid labels or logits".into());
    }
    let inv_n = 1.0 / labels.len() as f64;
    let mut gradient = vec![0.; logits.len()];
    let mut loss = 0.;
    for ((row, g), &target) in logits
        .chunks_exact(classes)
        .zip(gradient.chunks_exact_mut(classes))
        .zip(labels)
    {
        let top = row.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mut sum = 0.;
        for (dst, &z) in g.iter_mut().zip(row) {
            let e = (z - top).exp();
            *dst = e;
            sum += e;
        }
        loss += (top - row[target]) + sum.ln();
        let inv_sum = 1.0 / sum;
        for v in g.iter_mut() {
            *v *= inv_sum;
        }
        g[target] -= 1.;
        for v in g.iter_mut() {
            *v *= inv_n;
        }
    }
    finite(&[loss])?;
    Ok((loss * inv_n, gradient))
}

impl Stage {
    // A column is one output location, combining batch and spatial index.
    // Tile patches so the scratch buffer stays within the GPU binding limit.
    fn patches(&self, range: Range<usize>, mut visit: impl FnMut(usize, usize)) {
        let (x, y) = (self.input, self.output);
        let (k, s, p) = (self.kernel, self.stride, self.pad);
        let cols = range.len();
        for (j, site) in range.enumerate() {
            let n = site / y.area();
            let top = (site % y.area() / y.w) * s;
            let left = site % y.w * s;
            for c in 0..x.c {
                for r in 0..k {
                    let Some(h) = (top + r).checked_sub(p).filter(|&i| i < x.h) else {
                        continue;
                    };
                    for t in 0..k {
                        let Some(w) = (left + t).checked_sub(p).filter(|&i| i < x.w) else {
                            continue;
                        };
                        let a = ((n * x.c + c) * x.h + h) * x.w + w;
                        let b = ((c * k + r) * k + t) * cols + j;
                        visit(a, b)
                    }
                }
            }
        }
    }

    // W[O,I,K,K] × im2col(X). The inverse scatter adds all overlapping
    // receptive fields. Both adjoints are matrix products on the same device.
    fn conv(&self, x: &[f64], w: &[f64], back: Option<(&[f64], &mut [f64])>) -> Data<Vec<f64>> {
        let channels = self.output.c;
        let fan = self.input.c * self.kernel * self.kernel;
        let area = self.output.area();
        let sites = x.len() / self.input.len() * area;
        let (kernel, bias) = w.split_at(channels * fan);
        let mut output = vec![
            0.;
            if back.is_some() {
                x.len()
            } else {
                sites * channels
            }
        ];
        let tile = MAX / fan.max(channels);
        let mut back = back;
        let kernel_t = back.is_some().then(|| transpose(kernel, channels, fan));
        let mut patches = Vec::new();
        let mut delta = Vec::new();
        for start in (0..sites).step_by(tile) {
            let end = (start + tile).min(sites);
            let columns = end - start;
            patches.clear();
            patches.resize(fan * columns, 0.);
            self.patches(start..end, |a, b| patches[b] = x[a]);
            let index = |c: usize, site: usize| (site / area * channels + c) * area + site % area;
            if let Some((dy, dw)) = back.as_mut() {
                delta.clear();
                delta.resize(channels * columns, 0.);
                for c in 0..channels {
                    for site in start..end {
                        let g = dy[index(c, site)];
                        delta[c * columns + site - start] = g;
                        dw[channels * fan + c] += g;
                    }
                }
                let grad = matmul(
                    Dtype::F32,
                    &delta,
                    &transpose(&patches, fan, columns),
                    [channels, columns, fan],
                )?;
                for (d, v) in dw.iter_mut().zip(grad) {
                    *d += v;
                }
                let dx = matmul(
                    Dtype::F32,
                    kernel_t.as_deref().unwrap(),
                    &delta,
                    [fan, channels, columns],
                )?;
                self.patches(start..end, |a, b| output[a] += dx[b]);
            } else {
                let out = matmul(Dtype::F32, kernel, &patches, [channels, fan, columns])?;
                for c in 0..channels {
                    for site in start..end {
                        output[index(c, site)] = out[c * columns + site - start] + bias[c];
                    }
                }
            }
        }
        Ok(output)
    }

    fn pool(&self, x: &[f64], dy: Option<&[f64]>) -> Vec<f64> {
        let (a, b) = (self.input, self.output);
        let mut out = vec![
            0.;
            if dy.is_some() {
                x.len()
            } else {
                x.len() / a.area() * b.area()
            }
        ];
        for plane in 0..x.len() / a.area() {
            for j in 0..b.area() {
                let offset = plane * a.area() + (j / b.w * a.w + j % b.w) * self.stride;
                let target = plane * b.area() + j;
                let mut best = offset;
                let fraction = 1. / (self.kernel * self.kernel) as f64;
                for r in 0..self.kernel {
                    for c in 0..self.kernel {
                        let at = offset + r * a.w + c;
                        if self.op == Max {
                            if x[at] > x[best] {
                                best = at;
                            }
                        } else if let Some(g) = dy {
                            out[at] += g[target] * fraction;
                        } else {
                            out[target] += x[at] * fraction;
                        }
                    }
                }
                if self.op == Max {
                    if let Some(g) = dy {
                        out[best] += g[target];
                    } else {
                        out[target] = x[best];
                    }
                }
            }
        }
        out
    }

    // Population moments for this mini-batch only. Store gamma, beta,
    // running mean and running variance as four contiguous channel vectors.
    fn moments(&self, x: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let c = self.input.c;
        let mut mean = vec![0.; c];
        let mut var = vec![0.; c];
        let mut count = vec![0usize; c];
        for (i, &v) in x.iter().enumerate() {
            let j = i / self.input.area() % c;
            count[j] += 1;
            let delta = v - mean[j];
            mean[j] += delta / count[j] as f64;
            var[j] += delta * (v - mean[j]);
        }
        for v in &mut var {
            *v /= (x.len() / c) as f64;
        }
        (mean, var)
    }

    fn forward(&self, x: &[f64], w: &mut [f64], training: bool) -> Data<Vec<f64>> {
        let (a, b) = (self.input.c, self.output.c);
        Ok(match self.op {
            Conv => self.conv(x, w, None)?,
            Dense => {
                let (kernel, bias) = w.split_at(a * b);
                let mut y = matmul(Dtype::F32, x, &transpose(kernel, b, a), [x.len() / a, a, b])?;
                for (i, z) in y.iter_mut().enumerate() {
                    *z += bias[i % b];
                }
                y
            }
            Avg | Max => self.pool(x, None),
            Flatten => x.to_vec(),
            Relu => x.iter().map(|v| v.max(0.)).collect(),
            Sigmoid => x.iter().map(|&v| 1. / (1. + (-v).exp())).collect(),
            Tanh => x.iter().map(|v| v.tanh()).collect(),
            Softmax => softmax(x, a),
            BatchNorm => {
                let (mean, var) = if training {
                    let (m, v) = self.moments(x);
                    for j in 0..a {
                        w[2 * a + j] = 0.9 * w[2 * a + j] + 0.1 * m[j];
                        w[3 * a + j] = 0.9 * w[3 * a + j] + 0.1 * v[j];
                    }
                    finite(w)?;
                    (m, v)
                } else {
                    (w[2 * a..3 * a].to_vec(), w[3 * a..].to_vec())
                };
                let area = self.input.area();
                let inv_std: Vec<f64> = var.iter().map(|v| (v + 1e-5).sqrt()).collect();
                let mut out = Vec::with_capacity(x.len());
                for (plane_idx, plane) in x.chunks_exact(area).enumerate() {
                    let j = plane_idx % a;
                    let m = mean[j];
                    let gamma = w[j];
                    let beta = w[a + j];
                    let denom = inv_std[j];
                    for &z in plane {
                        out.push(gamma * (z - m) / denom + beta);
                    }
                }
                out
            }
        })
    }

    fn backward(
        &self,
        x: &[f64],
        y: &[f64],
        w: &[f64],
        dy: &[f64],
        dw: &mut [f64],
    ) -> Data<Vec<f64>> {
        let (a, b) = (self.input.c, self.output.c);
        Ok(match self.op {
            Conv => self.conv(x, w, Some((dy, dw)))?,
            Dense => {
                let n = x.len() / a;
                dw[..a * b].copy_from_slice(&matmul(
                    Dtype::F32,
                    &transpose(dy, n, b),
                    x,
                    [b, n, a],
                )?);
                for (i, &g) in dy.iter().enumerate() {
                    dw[a * b + i % b] += g;
                }
                matmul(Dtype::F32, dy, &w[..a * b], [n, b, a])?
            }
            Avg | Max => self.pool(x, Some(dy)),
            Flatten => dy.to_vec(),
            Relu => x
                .iter()
                .zip(dy)
                .map(|(&v, &g)| if v > 0. { g } else { 0. })
                .collect(),
            Sigmoid => y.iter().zip(dy).map(|(v, g)| v * (1. - v) * g).collect(),
            Tanh => y.iter().zip(dy).map(|(v, g)| (1. - v * v) * g).collect(),
            Softmax => {
                let mut grad = dy.to_vec();
                for (row, g) in y.chunks_exact(a).zip(grad.chunks_exact_mut(a)) {
                    let dot = row.iter().zip(&*g).map(|(v, d)| v * d).sum::<f64>();
                    for (v, d) in row.iter().zip(g) {
                        *d = v * (*d - dot);
                    }
                }
                grad
            }
            BatchNorm => {
                let (mean, var) = self.moments(x);
                let count = (x.len() / a) as f64;
                let area = self.input.area();
                let inv: Vec<_> = var.iter().map(|v| 1. / (v + 1e-5).sqrt()).collect();
                let mut grad = x.to_vec();
                for (plane_idx, (g_plane, dy_plane)) in grad
                    .chunks_exact_mut(area)
                    .zip(dy.chunks_exact(area))
                    .enumerate()
                {
                    let j = plane_idx % a;
                    let m = mean[j];
                    let iv = inv[j];
                    let mut sum_dw = 0.;
                    let mut sum_db = 0.;
                    for (z, &g) in g_plane.iter_mut().zip(dy_plane) {
                        *z = (*z - m) * iv;
                        sum_dw += g * *z;
                        sum_db += g;
                    }
                    dw[j] += sum_dw;
                    dw[a + j] += sum_db;
                }
                for (plane_idx, (g_plane, dy_plane)) in grad
                    .chunks_exact_mut(area)
                    .zip(dy.chunks_exact(area))
                    .enumerate()
                {
                    let j = plane_idx % a;
                    let scale = w[j] * inv[j];
                    let dj = dw[j];
                    let db = dw[a + j];
                    for (z, &g) in g_plane.iter_mut().zip(dy_plane) {
                        *z = scale * (g - (db + *z * dj) / count);
                    }
                }
                grad
            }
        })
    }
}

struct Random(u64);
impl Random {
    fn new(seed: i64) -> Data<Self> {
        if !(1..2147483647).contains(&seed) {
            return Err("invalid CNN random seed".into());
        }
        Ok(Self(seed as u64))
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
    fn shuffle(&mut self, order: &mut [usize]) {
        for i in (1..order.len()).rev() {
            let j = (self.next() as usize) % (i + 1);
            order.swap(i, j);
        }
    }
}

struct Dataset {
    values: Vec<f64>,
    labels: Vec<usize>,
}
struct Regression {
    values: Vec<f64>,
    targets: Vec<f64>,
    count: usize,
}
impl Regression {
    fn read(plan: &Plan, x: &V, targets: &V) -> Data<Self> {
        let targets = floats(targets, plan.limit)?;
        let width = plan.output.c;
        if targets.is_empty() || !targets.len().is_multiple_of(width) {
            return Err("regression targets must be [N, outputs]".into());
        }
        let count = targets.len() / width;
        let len = size(&[plan.input.len(), count], plan.limit)?;
        let values = floats(x, plan.limit)?;
        if values.len() != len {
            return Err("input and target count mismatch".into());
        }
        Ok(Self {
            values,
            targets,
            count,
        })
    }
}
impl Dataset {
    fn read(plan: &Plan, x: &V, labels: &V) -> Data<Self> {
        let labels = indices(labels, plan.limit)?;
        if labels.iter().any(|&i| i >= plan.output.c) {
            return Err("class index out of range".into());
        }
        let len = size(&[plan.input.len(), labels.len()], plan.limit)?;
        let values = floats(x, plan.limit)?;
        if values.len() != len {
            return Err("image and label count mismatch".into());
        }
        Ok(Self { values, labels })
    }
}

impl Plan {
    fn train(
        &self,
        mut w: Vec<f64>,
        train: Dataset,
        test: Dataset,
        options: &[usize],
        rate: f64,
    ) -> Data<V> {
        self.classifier()?;
        let &[batch, epochs, seed] = options else {
            return Err("expected batch size, epochs and seed".into());
        };
        if batch == 0 || batch > self.limit || !(1..=10000).contains(&epochs) || rate <= 0. {
            return Err("invalid training options".into());
        }
        let mut rng = Random::new(seed as i64)?;
        let n = train.labels.len();
        let d = self.input.len();
        let work = (self.work as u64) * (n + test.labels.len()) as u64;
        if work > (1u64 << 33) / epochs as u64 {
            return Err("CNN training work limit exceeded".into());
        }
        let mut order: Vec<_> = (0..n).collect();
        let mut losses = Vec::with_capacity(epochs);
        let mut scores = Vec::with_capacity(epochs);
        let mut data = Vec::with_capacity(batch.min(n) * d);
        let mut labels = Vec::with_capacity(batch.min(n));
        for _ in 0..epochs {
            rng.shuffle(&mut order);
            let mut total = 0.;
            for rows in order.chunks(batch) {
                data.clear();
                labels.clear();
                for &i in rows {
                    data.extend_from_slice(&train.values[i * d..(i + 1) * d]);
                    labels.push(train.labels[i]);
                }
                let (loss, grad, _) = self.backward(&data, &mut w, &labels)?;
                total += loss * rows.len() as f64;
                for (weight, g) in w.iter_mut().zip(grad) {
                    *weight -= rate * g;
                }
                finite(&w)?;
            }
            let mut correct = 0;
            for (values, labels) in test
                .values
                .chunks(batch.min(test.labels.len()) * d)
                .zip(test.labels.chunks(batch))
            {
                let tape = self.run(values, &mut w, false)?;
                for (row, &label) in tape.last().unwrap().chunks_exact(self.output.c).zip(labels) {
                    let mut best = 0;
                    for i in 1..row.len() {
                        if row[i] > row[best] {
                            best = i;
                        }
                    }
                    correct += usize::from(best == label);
                }
            }
            losses.push(total / n as f64);
            scores.push(correct as f64 / test.labels.len() as f64);
        }
        finite(&losses)?;
        tuple(vec![out(w)?, out(losses)?, out(scores)?])
    }
}

impl Plan {
    // Same shuffling, batching and plain SGD as `train`, with the mean
    // squared error loss. Reports the mean training loss and the
    // validation MSE after each epoch.
    fn train_regression(
        &self,
        mut w: Vec<f64>,
        train: Regression,
        test: Regression,
        options: &[usize],
        rate: f64,
    ) -> Data<V> {
        self.regressor()?;
        let &[batch, epochs, seed] = options else {
            return Err("expected batch size, epochs and seed".into());
        };
        if batch == 0 || batch > self.limit || !(1..=10000).contains(&epochs) || rate <= 0. {
            return Err("invalid training options".into());
        }
        let mut rng = Random::new(seed as i64)?;
        let n = train.count;
        let d = self.input.len();
        let c = self.output.c;
        let work = (self.work as u64) * (n + test.count) as u64;
        if work > (1u64 << 33) / epochs as u64 {
            return Err("CNN training work limit exceeded".into());
        }
        let mut order: Vec<_> = (0..n).collect();
        let mut losses = Vec::with_capacity(epochs);
        let mut scores = Vec::with_capacity(epochs);
        let mut data = Vec::with_capacity(batch.min(n) * d);
        let mut targets = Vec::with_capacity(batch.min(n) * c);
        for _ in 0..epochs {
            rng.shuffle(&mut order);
            let mut total = LossMean::new(n);
            for rows in order.chunks(batch) {
                data.clear();
                targets.clear();
                for &i in rows {
                    data.extend_from_slice(&train.values[i * d..(i + 1) * d]);
                    targets.extend_from_slice(&train.targets[i * c..(i + 1) * c]);
                }
                let (loss, grad, _) = self.backward_mse(&data, &mut w, &targets)?;
                total.add(rows.len() as f64, loss);
                for (weight, g) in w.iter_mut().zip(grad) {
                    *weight -= rate * g;
                }
                finite(&w)?;
            }
            let rows = batch.min(test.count);
            let mut squared = LossMean::new(test.targets.len());
            for (values, expected) in test
                .values
                .chunks(rows * d)
                .zip(test.targets.chunks(rows * c))
            {
                let tape = self.run(values, &mut w, false)?;
                for (&v, &t) in tape.last().unwrap().iter().zip(expected) {
                    let e = v - t;
                    squared.add(e, e);
                }
            }
            losses.push(total.mean());
            scores.push(squared.mean());
        }
        finite(&losses)?;
        finite(&scores)?;
        tuple(vec![out(w)?, out(losses)?, out(scores)?])
    }
}

fn length(v: &V, limit: usize) -> Data<usize> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > limit {
        return Err("CNN element limit exceeded".into());
    }
    Ok(xs.len())
}
// An array of arrays, which no buffer packs.
fn values(v: &V, limit: usize) -> Data<&[V]> {
    length(v, limit)?;
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    Ok(xs)
}
fn scalar(v: &V) -> Data<f64> {
    match v {
        V::Lit(L::Float(x)) if x.is_finite() => Ok(*x),
        _ => Err("expected finite untracked data; use nn.backward for gradients".into()),
    }
}
fn floats(v: &V, limit: usize) -> Data<Vec<f64>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > limit {
        return Err("CNN element limit exceeded".into());
    }
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Float => {
            let mut res = Vec::with_capacity(p.data.len());
            for &w in &p.data {
                let x = f64::from_bits(w);
                if !x.is_finite() {
                    return Err(
                        "expected finite untracked data; use nn.backward for gradients".into(),
                    );
                }
                res.push(x);
            }
            Ok(res)
        }
        _ => xs[..].iter().map(scalar).collect(),
    }
}
fn indices(v: &V, limit: usize) -> Data<Vec<usize>> {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    if xs.len() > limit {
        return Err("CNN element limit exceeded".into());
    }
    match xs {
        crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Int => {
            let mut res = Vec::with_capacity(p.data.len());
            for &w in &p.data {
                res.push(usize::try_from(w as i64).map_err(|_| "invalid CNN index")?);
            }
            Ok(res)
        }
        _ => xs
            .iter()
            .map(|v| usize::try_from(v.integer()).map_err(|_| "invalid CNN index".into()))
            .collect(),
    }
}
fn float(v: f64) -> V {
    V::Lit(L::Float(v))
}
fn out(values: Vec<f64>) -> Data<V> {
    Ok(V::packed_floats(values))
}
fn ints(values: Vec<usize>) -> Data<V> {
    Ok(V::packed_ints(
        values.into_iter().map(|x| x as i64).collect(),
    ))
}
fn tuple(values: Vec<V>) -> Data<V> {
    V::variant(TUPLE, values, Span::default()).map_err(|e| e.message)
}

// A full-batch softmax update for an enlarged std.ml design. The last
// coordinate is the intercept. Do not allocate a scalar tape per pixel.
fn softmax_fit(args: &[V], limit: usize) -> Data<V> {
    let rows = values(&args[1], limit)?;
    let n = rows.len();
    let labels = indices(&args[2], n)?;
    let classes = usize::try_from(args[3].integer()).map_err(|_| "invalid class count")?;
    let rate = scalar(&args[4])?;
    let steps = args[5].integer();
    if n < 2
        || labels.len() != n
        || classes < 2
        || classes > n
        || rate <= 0.
        || !(1..=10000).contains(&steps)
    {
        return Err("invalid softmax settings".into());
    }
    let d = length(&rows[0], limit)?;
    if d < 2 || size(&[d, classes], 65536)? as u64 * n as u64 * steps as u64 > (1 << 33) {
        return Err("softmax training work limit exceeded".into());
    }
    size(&[n, d - 1], limit)?;
    let mut inputs = Vec::with_capacity(n * d);
    for row in rows {
        let x = floats(row, d)?;
        if x.len() != d {
            return Err("ragged classifier rows".into());
        }
        inputs.extend(x);
    }
    let chunk = MAX / d.max(classes);
    let mut w = vec![0.; d * classes];
    for _ in 0..steps {
        let mut grad = vec![0.; w.len()];
        let kernel = transpose(&w, classes, d);
        for (x, y) in inputs.chunks(chunk * d).zip(labels.chunks(chunk)) {
            let scores = matmul(Dtype::F32, x, &kernel, [y.len(), d, classes])?;
            let (_, g) = cross_entropy(&scores, y, classes)?;
            let block = matmul(
                Dtype::F32,
                &transpose(&g, y.len(), classes),
                x,
                [classes, y.len(), d],
            )?;
            for (target, delta) in grad.iter_mut().zip(block) {
                *target += delta * y.len() as f64;
            }
        }
        for (v, g) in w.iter_mut().zip(grad) {
            *v -= rate * g / n as f64;
        }
        finite(&w)?;
    }
    out(w)
}

fn run(name: &str, args: &[V]) -> Data<V> {
    let limit = usize::try_from(args[0].integer())
        .ok()
        .filter(|n| (1..=MAX).contains(n))
        .ok_or("expected CNN limit 1..1048576")?;
    if name == "Cnn.softmax_fit" {
        return softmax_fit(args, limit);
    }
    if name == "Cnn.onnx" {
        let net = super::onnx::read(&super::bytes(&args[1])?, limit)?;
        let plan = Plan::new(Shape::new(&net.input, limit)?, &net.codes, limit)?;
        plan.validate(&net.weights)?;
        return tuple(vec![
            ints(net.input)?,
            ints(net.codes)?,
            out(net.weights)?,
            int(net.batch as i64),
        ]);
    }
    let shape = indices(&args[1], 4)?;
    let count = size(&shape, limit)?;
    if name == "Cnn.batch" {
        if !matches!(shape.len(), 2 | 4) || length(&args[2], limit)? != count {
            return Err("expected [N,D] or [N,C,H,W] batch".into());
        }
        floats(&args[2], limit)?;
        return Ok(V::Lit(L::Unit));
    }
    if name == "Cnn.cross_entropy" {
        let &[n, classes] = shape.as_slice() else {
            return Err("expected rank-two logits".into());
        };
        let x = floats(&args[2], limit)?;
        let labels = indices(&args[3], n)?;
        if x.len() != count {
            return Err("logit size mismatch".into());
        }
        let (loss, g) = cross_entropy(&x, &labels, classes)?;
        return tuple(vec![float(loss), out(g)?]);
    }
    let codes = indices(&args[2], MAX_LAYERS * 5)?;
    let plan = Plan::new(Shape::new(&shape, limit)?, &codes, limit)?;
    if name == "Cnn.initialize" {
        return out(plan.initialize(Random::new(args[3].integer())?));
    }
    let mut w = floats(&args[3], limit)?;
    plan.validate(&w)?;
    if name == "Cnn.validate" {
        return Ok(V::Lit(L::Unit));
    }
    if name == "Cnn.train" {
        let train = Dataset::read(&plan, &args[4], &args[5])?;
        let test = Dataset::read(&plan, &args[6], &args[7])?;
        return plan.train(w, train, test, &indices(&args[8], 3)?, scalar(&args[9])?);
    }
    if name == "Cnn.train_regression" {
        let train = Regression::read(&plan, &args[4], &args[5])?;
        let test = Regression::read(&plan, &args[6], &args[7])?;
        return plan.train_regression(w, train, test, &indices(&args[8], 3)?, scalar(&args[9])?);
    }
    let x = floats(&args[4], limit)?;
    if x.is_empty() || !x.len().is_multiple_of(count) {
        return Err("CNN input size mismatch".into());
    }
    match name {
        "Cnn.forward" => {
            let y = plan.run(&x, &mut w, false)?.pop().unwrap();
            tuple(vec![ints(plan.output.batch(x.len() / count))?, out(y)?])
        }
        "Cnn.backward" => {
            let (loss, dw, dx) = plan.backward(&x, &mut w, &indices(&args[5], limit)?)?;
            tuple(vec![float(loss), out(dw)?, out(dx)?])
        }
        "Cnn.backward_mse" => {
            let (loss, dw, dx) = plan.backward_mse(&x, &mut w, &floats(&args[5], limit)?)?;
            tuple(vec![float(loss), out(dw)?, out(dx)?])
        }
        _ => unreachable!("checked CNN operation"),
    }
}

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    result(run(name, args), span)
}

pub(super) fn output_shape(input: &[usize], codes: &[usize], limit: usize) -> Data<Vec<usize>> {
    let p = Plan::new(Shape::new(input, limit)?, codes, limit)?;
    Ok(p.output.batch(1)[1..].to_vec())
}
