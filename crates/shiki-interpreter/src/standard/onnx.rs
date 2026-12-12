//! Read a single sequential ONNX inference graph. This deliberately small
//! protobuf reader only descends into the fixed Model/Graph/Node structure.
//! No external tensor data, custom operators, branches or executable hooks.
use super::{Data, cnn::output_shape};
use std::collections::{BTreeMap, BTreeSet};

const INVALID: &str = "invalid or unsupported ONNX model";

fn take<'a>(input: &mut &'a [u8], n: usize) -> Data<&'a [u8]> {
    let (data, tail) = input.split_at_checked(n).ok_or(INVALID)?;
    *input = tail;
    Ok(data)
}
fn varint(input: &mut &[u8]) -> Data<u64> {
    let mut out = 0;
    for shift in (0..64).step_by(7) {
        let b = take(input, 1)?[0];
        if shift == 63 && b > 1 {
            return Err(INVALID.into());
        }
        out |= u64::from(b & 127) << shift;
        if b < 128 {
            return Ok(out);
        }
    }
    Err(INVALID.into())
}

#[derive(Clone, Copy)]
enum Wire<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    Fixed(&'a [u8]),
}
impl<'a> Wire<'a> {
    fn bytes(self) -> Data<&'a [u8]> {
        match self {
            Self::Bytes(s) => Ok(s),
            _ => Err(INVALID.into()),
        }
    }
    fn text(self) -> Data<&'a str> {
        std::str::from_utf8(self.bytes()?).map_err(|_| INVALID.into())
    }
    fn integer(self) -> Data<u64> {
        match self {
            Self::Int(i) => Ok(i),
            _ => Err(INVALID.into()),
        }
    }
}
struct Message<'a>(Vec<(u64, Wire<'a>)>);
impl<'a> Message<'a> {
    fn parse(mut b: &'a [u8]) -> Data<Self> {
        let mut items = vec![];
        while !b.is_empty() {
            let tag = varint(&mut b)?;
            if tag < 8 || tag > u32::MAX as u64 || items.len() >= 65_536 {
                return Err(INVALID.into());
            }
            let x = match tag & 7 {
                0 => Wire::Int(varint(&mut b)?),
                1 => Wire::Fixed(take(&mut b, 8)?),
                2 => {
                    let n = usize::try_from(varint(&mut b)?).map_err(|_| INVALID)?;
                    Wire::Bytes(take(&mut b, n)?)
                }
                5 => Wire::Fixed(take(&mut b, 4)?),
                _ => return Err(INVALID.into()),
            };
            items.push((tag >> 3, x));
        }
        Ok(Self(items))
    }
    fn all(&self, key: u64) -> impl Iterator<Item = Wire<'a>> + '_ {
        self.0
            .iter()
            .filter(move |(k, _)| *k == key)
            .map(|(_, x)| *x)
    }
    fn get(&self, key: u64) -> Data<Option<Wire<'a>>> {
        let mut found = self.all(key);
        let x = found.next();
        if found.next().is_some() {
            return Err(INVALID.into());
        }
        Ok(x)
    }
    fn one(&self, key: u64) -> Data<Wire<'a>> {
        self.get(key)?.ok_or_else(|| INVALID.into())
    }
    fn msg(&self, key: u64) -> Data<Message<'a>> {
        Self::parse(self.one(key)?.bytes()?)
    }
    fn name(&self, key: u64) -> Data<&'a str> {
        let s = self.one(key)?.text()?;
        if s.is_empty() || s.len() > 1024 {
            return Err(INVALID.into());
        }
        Ok(s)
    }
    fn ints(&self, key: u64) -> Data<Vec<usize>> {
        let mut numbers = vec![];
        for field in self.all(key) {
            if let Wire::Bytes(mut bytes) = field {
                while !bytes.is_empty() {
                    numbers.push(usize::try_from(varint(&mut bytes)?).map_err(|_| INVALID)?);
                    if numbers.len() > 4 {
                        return Err(INVALID.into());
                    }
                }
            } else {
                numbers.push(usize::try_from(field.integer()?).map_err(|_| INVALID)?);
            }
            if numbers.len() > 4 {
                return Err(INVALID.into());
            }
        }
        Ok(numbers)
    }
    fn allow(&self, keys: &[u64]) -> Data<()> {
        if self.0.iter().any(|(n, _)| !keys.contains(n)) {
            return Err(INVALID.into());
        }
        Ok(())
    }
    fn check_domain(&self, key: u64) -> Data<()> {
        if let Some(domain) = self.get(key)?
            && !domain.text()?.is_empty()
        {
            return Err("expected default ONNX operator domain".into());
        }
        Ok(())
    }
}

struct Tensor {
    shape: Vec<usize>,
    data: Vec<f64>,
}
fn tensor(src: &[u8], limit: usize) -> Data<(&str, Tensor)> {
    let t = Message::parse(src)?;
    t.allow(&[1, 2, 4, 8, 9, 12])?;
    if t.one(2)?.integer()? != 1 {
        return Err("expected ONNX FLOAT weights".into());
    }
    let shape = t.ints(1)?;
    let n = shape.iter().try_fold(1usize, |a, &d| {
        a.checked_mul(d)
            .filter(|&v| v > 0 && v <= limit)
            .ok_or(INVALID)
    })?;
    if t.get(9)?.is_some() && t.all(4).next().is_some() {
        return Err(INVALID.into());
    }
    let mut data = vec![];
    for (key, wire) in &t.0 {
        if *key != 4 && *key != 9 {
            continue;
        }
        let bytes = match wire {
            Wire::Fixed(s) if *key == 4 && s.len() == 4 => *s,
            other => other.bytes()?,
        };
        if !bytes.len().is_multiple_of(4) {
            return Err(INVALID.into());
        }
        for &v in bytes.as_chunks::<4>().0 {
            let x = f32::from_le_bytes(v);
            if !x.is_finite() {
                return Err("non-finite ONNX weight".into());
            }
            data.push(f64::from(x));
        }
    }
    if data.len() != n {
        return Err("ONNX weight size mismatch".into());
    }
    Ok((t.name(8)?, Tensor { shape, data }))
}

fn signature(info: Message<'_>) -> Data<(&str, usize, Vec<usize>)> {
    let ty = info.msg(2)?;
    ty.allow(&[1, 6])?;
    let tensor = ty.msg(1)?;
    if tensor.one(1)?.integer()? != 1 {
        return Err("expected ONNX FLOAT input/output".into());
    }
    let mut dims = vec![];
    for d in tensor.msg(2)?.all(1) {
        let dim = Message::parse(d.bytes()?)?;
        let n = match dim.get(1)? {
            Some(value) => {
                let size = usize::try_from(value.integer()?).map_err(|_| INVALID)?;
                if size == 0 || dim.get(2)?.is_some() {
                    return Err(INVALID.into());
                }
                size
            }
            None if dims.is_empty() => 0,
            _ => return Err("only the ONNX batch dimension can be dynamic".into()),
        };
        if n > 1_048_576 {
            return Err(INVALID.into());
        }
        dims.push(n);
    }
    if !matches!(dims.len(), 2 | 4) {
        return Err(INVALID.into());
    }
    Ok((info.name(1)?, dims[0], dims[1..].to_vec()))
}

struct Attributes<'a>(BTreeMap<&'a str, Message<'a>>);
impl Attributes<'_> {
    fn scalar(&mut self, key: &str, default: u64) -> Data<u64> {
        let Some(a) = self.0.remove(key) else {
            return Ok(default);
        };
        if a.one(20)?.integer()? != 2 {
            return Err(INVALID.into());
        }
        a.one(3)?.integer()
    }
    fn square(&mut self, key: &str, n: usize, default: usize) -> Data<usize> {
        let Some(a) = self.0.remove(key) else {
            return Ok(default);
        };
        let values = a.ints(8)?;
        if a.one(20)?.integer()? != 7 || values.len() != n || values.iter().any(|&x| x != values[0])
        {
            return Err("expected equal ONNX spatial parameters".into());
        }
        Ok(values[0])
    }
    fn unit(&mut self, key: &str) -> Data<()> {
        if let Some(a) = self.0.remove(key) {
            let Wire::Fixed(v) = a.one(2)? else {
                return Err(INVALID.into());
            };
            if a.one(20)?.integer()? != 1 || v != 1f32.to_le_bytes() {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }
}

pub(super) struct Network {
    pub batch: usize,
    pub input: Vec<usize>,
    pub codes: Vec<usize>,
    pub weights: Vec<f64>,
}
pub(super) fn read(src: &[u8], limit: usize) -> Data<Network> {
    let model = Message::parse(src)?;
    model.allow(&[1, 2, 3, 4, 5, 6, 7, 8, 14])?;
    if !(3..=10).contains(&model.one(1)?.integer()?) {
        return Err("unsupported ONNX IR version".into());
    }
    let ops = model.msg(8)?;
    ops.check_domain(1)?;
    if !(13..=21).contains(&ops.one(2)?.integer()?) {
        return Err("expected ONNX opset 13..21".into());
    }
    let graph = model.msg(7)?;
    graph.allow(&[1, 2, 5, 10, 11, 12, 13, 16])?;
    let (mut current, batch, input) = signature(graph.msg(11)?)?;
    let (target, target_batch, expected) = signature(graph.msg(12)?)?;
    let mut names = BTreeSet::from([current]);
    let mut tensors = BTreeMap::new();
    for entry in graph.all(5) {
        let (name, w) = tensor(entry.bytes()?, limit)?;
        if !names.insert(name) || tensors.len() >= 128 {
            return Err(INVALID.into());
        }
        tensors.insert(name, w);
    }
    let mut shape = input.clone();
    let mut codes = vec![];
    let mut weights = vec![];
    for raw in graph.all(1) {
        let node = Message::parse(raw.bytes()?)?;
        node.allow(&[1, 2, 3, 4, 5, 6, 7, 8, 9])?;
        node.check_domain(7)?;
        let op = node.name(4)?;
        let mut attrs = Attributes(BTreeMap::new());
        for item in node.all(5) {
            let attr = Message::parse(item.bytes()?)?;
            // A scalar or integer list must not hide a graph, tensor or
            // second payload in a different protobuf field.
            let field = match attr.one(20)?.integer()? {
                1 => 2,
                2 => 3,
                7 => 8,
                _ => return Err(INVALID.into()),
            };
            attr.allow(&[1, field, 13, 20])?;
            if attrs.0.insert(attr.name(1)?, attr).is_some() {
                return Err(INVALID.into());
            }
        }
        let mut inputs = node.all(1);
        if inputs.next().ok_or(INVALID)?.text()? != current {
            return Err("expected a sequential ONNX graph".into());
        }
        current = node.name(2)?;
        if !names.insert(current) {
            return Err(INVALID.into());
        }
        let mut parameter = || -> Data<&Tensor> {
            let key = inputs.next().ok_or(INVALID)?.text()?;
            tensors
                .get(key)
                .ok_or_else(|| "missing ONNX initializer".into())
        };
        let code = match op {
            "Conv" | "Gemm" => {
                let w = parameter()?;
                let (code, out) = if op == "Conv" {
                    let &[out, c, h, k] = w.shape.as_slice() else {
                        return Err(INVALID.into());
                    };
                    if h != k
                        || c != shape[0]
                        || attrs.square("kernel_shape", 2, k)? != k
                        || attrs.square("dilations", 2, 1)? != 1
                        || attrs.scalar("group", 1)? != 1
                    {
                        return Err(INVALID.into());
                    }
                    weights.extend(&w.data);
                    (
                        [
                            0,
                            out,
                            k,
                            attrs.square("strides", 2, 1)?,
                            attrs.square("pads", 4, 0)?,
                        ],
                        out,
                    )
                } else {
                    attrs.unit("alpha")?;
                    attrs.unit("beta")?;
                    if attrs.scalar("transA", 0)? != 0 {
                        return Err(INVALID.into());
                    }
                    let &[a, b] = w.shape.as_slice() else {
                        return Err(INVALID.into());
                    };
                    let out = match attrs.scalar("transB", 0)? {
                        0 if a == shape[0] => {
                            weights.extend(crate::science::transpose(&w.data, a, b));
                            b
                        }
                        1 if b == shape[0] => {
                            weights.extend(&w.data);
                            a
                        }
                        _ => return Err("Gemm shape mismatch".into()),
                    };
                    ([4, out, 0, 0, 0], out)
                };
                if weights.len() + out > limit {
                    return Err("ONNX model exceeds element limit".into());
                }
                if let Some(key) = inputs.next() {
                    let bias = tensors.get(key.text()?).ok_or(INVALID)?;
                    if bias.shape != [out] && (op == "Conv" || bias.shape != [1, out]) {
                        return Err("ONNX bias shape mismatch".into());
                    }
                    weights.extend(&bias.data);
                } else {
                    weights.resize(weights.len() + out, 0.);
                }
                code
            }
            "MaxPool" | "AveragePool" => {
                if attrs.square("pads", 4, 0)? != 0
                    || attrs.scalar("ceil_mode", 0)? != 0
                    || attrs.square("dilations", 2, 1)? != 1
                {
                    return Err("unsupported ONNX pooling mode".into());
                }
                [
                    if op == "MaxPool" { 1 } else { 2 },
                    0,
                    attrs.square("kernel_shape", 2, 0)?,
                    attrs.square("strides", 2, 1)?,
                    0,
                ]
            }
            "Flatten" if attrs.scalar("axis", 1)? == 1 => [3, 0, 0, 0, 0],
            "Relu" => [5, 0, 0, 0, 0],
            "Tanh" => [6, 0, 0, 0, 0],
            "Sigmoid" => [7, 0, 0, 0, 0],
            "Softmax" if matches!(attrs.scalar("axis", u64::MAX)?, 1 | u64::MAX) => [8, 0, 0, 0, 0],
            _ => return Err(format!("unsupported ONNX operation {op}")),
        };
        if inputs.next().is_some() || !attrs.0.is_empty() {
            return Err(format!("unsupported ONNX inputs or attributes for {op}"));
        }
        codes.extend(code);
        shape = output_shape(&input, &codes, limit)?;
    }
    if codes.is_empty() || current != target || expected != shape || target_batch != batch {
        return Err("ONNX output mismatch".into());
    }
    Ok(Network {
        batch,
        input,
        codes,
        weights,
    })
}
