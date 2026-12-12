//! Last-state inference for the original single head and full-sequence attention for projected heads.
//! The CPU and GPU paths share input checks, layout and signed quantization.
use super::{Data, int, result};
use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span, TUPLE};

fn values(v: &V) -> &[V] {
    let V::Array(xs, _) = v else {
        unreachable!("checked array")
    };
    xs
}

fn finite(v: &V) -> Data<f64> {
    match v {
        V::Lit(L::Float(x)) if x.is_finite() => Ok(*x),
        V::Tracked(..) => Err("inference does not support automatic differentiation".into()),
        _ => Err("non-finite model weight".into()),
    }
}

fn float(x: f64) -> V {
    V::Lit(L::Float(x))
}

fn array(xs: Vec<V>) -> Data<V> {
    V::array(xs, Span::default()).map_err(|d| d.message)
}

fn quantize(xs: &[V]) -> Data<V> {
    if !(1..=65_536).contains(&xs.len()) {
        return Err("expected 1..65536 weights".into());
    }
    let mut peak = 0.0_f64;
    for v in xs {
        peak = peak.max(finite(v)?.abs());
    }
    let scale = if peak == 0.0 { 1.0 } else { peak / 127.0 };
    if scale == 0.0 || !(scale * 127.0).is_finite() {
        return Err("weight range cannot be represented by an INT8 scale".into());
    }
    let mut words = Vec::with_capacity(xs.len().div_ceil(4));
    for chunk in xs.chunks(4) {
        let mut octets = [0; 4];
        for (byte, v) in octets.iter_mut().zip(chunk) {
            let q = (finite(v)? / scale).round().clamp(-127.0, 127.0);
            *byte = q as i8 as u8;
        }
        words.push(int(u32::from_le_bytes(octets).into()));
    }
    V::variant(TUPLE, vec![array(words)?, float(scale)], Span::default()).map_err(|d| d.message)
}

enum Matrix<'a> {
    Dense(&'a [V]),
    Packed(&'a [V], f64),
}

impl<'a> Matrix<'a> {
    fn read(data: &'a V, len: usize, scale: Option<&V>) -> Data<Self> {
        let xs = values(data);
        let Some(scale) = scale else {
            if xs.len() != len {
                return Err("model weight count mismatch".into());
            }
            for v in xs {
                finite(v)?;
            }
            return Ok(Self::Dense(xs));
        };
        let scale = finite(scale)?;
        if scale <= 0.0 || !(scale * 127.0).is_finite() || xs.len() != len.div_ceil(4) {
            return Err("invalid INT8 scale or word count".into());
        }
        for (i, word) in xs.iter().enumerate() {
            let word = u32::try_from(word.integer()).map_err(|_| "invalid packed INT8 word")?;
            for (lane, b) in word.to_le_bytes().into_iter().enumerate() {
                if b == 0x80 || (4 * i + lane >= len && b != 0) {
                    return Err("invalid INT8 weight or padding".into());
                }
            }
        }
        Ok(Self::Packed(xs, scale))
    }

    fn at(&self, index: usize) -> f64 {
        match self {
            Self::Dense(xs) => xs[index].float().unwrap(),
            Self::Packed(words, scale) => {
                let byte = words[index / 4].integer() >> (8 * (index % 4));
                (byte as i8) as f64 * scale
            }
        }
    }

    // Retain packed weights for transfer. Each matrix starts at a word
    // boundary even if its last word contains only one useful byte.
    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
    fn upload(&self, buffer: &mut Vec<u8>) -> Data<(f32, f64)> {
        match self {
            Self::Dense(xs) => {
                let mut peak = 0.0_f64;
                for v in *xs {
                    let x = v.float().unwrap() as f32;
                    if !x.is_finite() {
                        return Err("weight outside GPU F32 range".into());
                    }
                    peak = peak.max(f64::from(x.abs()));
                    buffer.extend(x.to_le_bytes());
                }
                Ok((1.0, peak))
            }
            Self::Packed(words, scale) => {
                let scale = *scale as f32;
                if !scale.is_normal() || !(scale * 127.0).is_finite() {
                    return Err("scale outside GPU F32 range".into());
                }
                for v in *words {
                    buffer.extend((v.integer() as u32).to_le_bytes());
                }
                Ok((scale, f64::from(scale) * 127.0))
            }
        }
    }
}

struct Input<'a> {
    embedding: Matrix<'a>,
    projection: Matrix<'a>,
    ids: Vec<usize>,
    width: usize,
    vocab: usize,
}

impl<'a> Input<'a> {
    fn read(args: &'a [V]) -> Data<Self> {
        let (vocab, width) = (args[2].integer(), args[3].integer());
        if !(1..=1024).contains(&vocab) || !(1..=256).contains(&width) || vocab * width > 65_536 {
            return Err("invalid model dimensions".into());
        }
        let tokens = values(&args[4]);
        if !(1..=128).contains(&tokens.len()) {
            return Err("expected 1..128 input tokens".into());
        }
        let mut ids = Vec::with_capacity(tokens.len());
        for token in tokens {
            let id = token.integer();
            if !(0..vocab).contains(&id) {
                return Err("token ID out of bounds".into());
            }
            ids.push(id as usize);
        }
        let len = (vocab * width) as usize;
        Ok(Self {
            embedding: Matrix::read(&args[0], len, args.get(5))?,
            projection: Matrix::read(&args[1], len, args.get(6))?,
            ids,
            width: width as usize,
            vocab: vocab as usize,
        })
    }

    fn cpu(&self) -> Data<Vec<f64>> {
        let w = self.width;
        let query = self.ids.last().unwrap() * w;
        let mut scores = Vec::with_capacity(self.ids.len());
        let mut peak = f64::NEG_INFINITY;
        for id in &self.ids {
            let dot = (0..w).fold(0.0, |sum, d| {
                sum + self.embedding.at(query + d) * self.embedding.at(id * w + d)
            });
            let score = dot / (w as f64).sqrt();
            if !score.is_finite() {
                return Err("non-finite attention score".into());
            }
            peak = peak.max(score);
            scores.push(score);
        }
        let mut total = 0.0;
        for x in &mut scores {
            *x = (*x - peak).exp();
            total += *x;
        }
        let mut hidden = vec![0.0; w];
        for (id, score) in self.ids.iter().zip(scores) {
            for (d, value) in hidden.iter_mut().enumerate() {
                *value += (score / total) * self.embedding.at(id * w + d);
            }
        }
        if hidden.iter().any(|x| !x.is_finite()) {
            return Err("non-finite attention output".into());
        }
        Ok((0..self.vocab)
            .map(|i| {
                hidden.iter().enumerate().fold(0.0, |sum, (d, v)| {
                    sum + v * self.projection.at(d * self.vocab + i)
                })
            })
            .collect())
    }

    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
    fn gpu(&self) -> Data<Vec<f64>> {
        let mut weights = Vec::new();
        let (es, e) = self.embedding.upload(&mut weights)?;
        let split = (weights.len() / 4) as u32;
        let (ps, p) = self.projection.upload(&mut weights)?;
        // Leave room for softmax's subtraction and rounding. WGSL cannot
        // portably detect every non-finite intermediate after it occurs.
        if e * e.max(p) * self.width as f64 > f64::from(f32::MAX) / 4.0 {
            return Err("attention or projection may exceed GPU F32 range".into());
        }
        let header = [
            self.vocab as u32,
            self.width as u32,
            self.ids.len() as u32,
            split,
            es.to_bits(),
            ps.to_bits(),
            u32::from(matches!(self.embedding, Matrix::Packed(..))),
        ];
        let params = header
            .into_iter()
            .chain(self.ids.iter().map(|&id| id as u32))
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        crate::gpu::inference(&weights, &params, self.vocab)
    }

    fn logits(&self) -> Data<Vec<f64>> {
        #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
        if crate::gpu::active() {
            return self.gpu();
        }
        self.cpu()
    }
}

fn predict(args: &[V]) -> Data<V> {
    let logits = Input::read(args)?.logits()?;
    if logits.iter().any(|x| !x.is_finite()) {
        return Err("non-finite logit".into());
    }
    array(logits.into_iter().map(float).collect())
}

pub fn call(name: &str, args: &[V], span: Span) -> Fallible<V> {
    let value = match name {
        "Ai.multi_head" => multi_head(args),
        "Ai.quantize_i8" => quantize(values(&args[0])),
        "Ai.logits" | "Ai.logits_i8" => predict(args),
        _ => unreachable!("checked inference operation"),
    };
    result(value, span)
}

fn multi_head(args: &[V]) -> Data<V> {
    let (rows, width, heads) = (args[3].integer(), args[4].integer(), args[5].integer());
    if !(1..=128).contains(&rows)
        || !(1..=256).contains(&width)
        || !(1..=width).contains(&heads)
        || width % heads != 0
    {
        return Err("invalid attention dimensions".into());
    }
    let (rows, width, heads) = (rows as usize, width as usize, heads as usize);
    let causal = args[6].truth();
    let len = rows * width;
    let q = Matrix::read(&args[0], len, None)?;
    let k = Matrix::read(&args[1], len, None)?;
    let v = Matrix::read(&args[2], len, None)?;
    let size = width / heads;
    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
    if crate::gpu::active() {
        let mut weights = Vec::new();
        let (_, a) = q.upload(&mut weights)?;
        let (_, b) = k.upload(&mut weights)?;
        let (_, c) = v.upload(&mut weights)?;
        if (a * b * size as f64).max(c) > f64::from(f32::MAX) / 4.0 {
            return Err("projected attention may exceed GPU F32 range".into());
        }
        let params = [rows as u32, width as u32, heads as u32, u32::from(causal)]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let values = crate::gpu::attention(&weights, &params, len, (rows * heads) as u32)?;
        return array(values.into_iter().map(float).collect());
    }
    let mut out = vec![0.0; len];
    for row in 0..rows {
        let count = if causal { row + 1 } else { rows };
        for head in 0..heads {
            let base = head * size;
            let mut scores = Vec::with_capacity(count);
            let mut high = f64::NEG_INFINITY;
            for j in 0..count {
                let x = (base..base + size)
                    .map(|i| q.at(row * width + i) * k.at(j * width + i))
                    .sum::<f64>()
                    / (size as f64).sqrt();
                if !x.is_finite() {
                    return Err("non-finite attention score".into());
                }
                scores.push(x);
                high = high.max(x);
            }
            let mut total = 0.;
            for score in &mut scores {
                *score = (*score - high).exp();
                total += *score;
            }
            for (j, score) in scores.iter().enumerate() {
                for i in base..base + size {
                    out[row * width + i] += score / total * v.at(j * width + i);
                }
            }
        }
    }
    if out.iter().any(|v| !v.is_finite()) {
        return Err("non-finite attention output".into());
    }
    array(out.into_iter().map(float).collect())
}
