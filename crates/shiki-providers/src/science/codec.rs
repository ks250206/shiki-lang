//! Shared packet conversion for the standalone providers and in-process JIT.
//! The two builds supply their own value representation and checked operations.
use super::{Value, array, bytes};
use shiki_syntax::{Literal, Span, TUPLE};

pub(super) fn arguments(name: &str) -> Option<&'static str> {
    Some(match name {
        "SciFormat.tiff_decode" | "SciFormat.tiff_decode_raw" => "yi",
        "SciFormat.tiff_encode_strips" => "[(iiiiss[f]iff)]sb",
        "SciFormat.tiff_encode_raw" => "[(iiiissyiff)]sb",
        "SciFormat.parquet_decode" | "SciFormat.netcdf_decode" | "SciFormat.hdf5_inspect" => "y",
        "SciFormat.hdf5_decode" => "ys",
        "SciFormat.parquet_encode" => "[(ssb[b][i][f][s][b])]sb[(ss)]",
        "SciFormat.netcdf_encode" => "i[(sib)][(ss[f]s)][(s[i][(ss[f]s)]s[f]s)]",
        "SciFormat.unpack" => "ys",
        "SciFormat.pack" => "[f]s",
        "Digest.init" => "si",
        "Digest.update" => "yy",
        "Digest.finish" | "Digest.length" => "y",
        "Digest.hash" => "siy",
        "Digest.hmac" => "syy",
        "Digest.hmac_verify" => "syyy",
        "Digest.siphash24" | "Digest.blake3_keyed" => "yy",
        "Digest.blake3_derive_key" => "sy",
        "Digest.blake3_xof" => "yi",
        "Linear.solve" | "Linear.least_squares" => "[i][f][i][f]",
        "Linear.svd" => "ii[f]",
        "Linear.eig" => "i[f]b",
        "Linear.tridiagonal" => "[f][f][f][f]",
        "Linear.banded" => "ii[f][f]",
        "Linear.csr" | "Linear.coo" => "ii[i][i][f]",
        "Linear.spmv" => "(ii[i][i][f])[f]",
        "Linear.cg" | "Linear.mean_zero_cg" | "Linear.bicgstab" => "(ii[i][i][f])[f]fii",
        "Linear.sparse_ordering" | "Linear.sparse_cholesky" | "Linear.sparse_lu" => {
            "(ii[i][i][f])i"
        }
        "Linear.sparse_cholesky_solve" => "(ii[i][i][f])[i][f]",
        "Linear.sparse_lu_solve" => "(ii[i][i][f])(ii[i][i][f])[i][i][f]",
        "Linear.mean_zero_direct" => "(ii[i][i][f])[f]i",
        "Linear.laplacian" => "[i][f][i][f]",
        "Linear.evolve" => "(ii[i][i][f])[f][f]ffibfii",
        "Random.next_u64" | "Random.next_f64" => "i",
        "Random.uniform" | "Random.fill_uniform" => "ii",
        "Random.next_int" | "Random.sample_indices" | "Random.fill_sample_indices" => "iii",
        "Random.integers" | "Random.fill_integers" => "iiii",
        "Random.next_bernoulli" | "Random.next_exponential" | "Random.next_poisson" => "if",
        "Random.next_range" | "Random.next_normal" => "iff",
        "Random.next_weighted" => "i[f]",
        "Random.bernoulli"
        | "Random.fill_bernoulli"
        | "Random.fill_exponential"
        | "Random.fill_poisson" => "iif",
        "Random.normal" | "Random.fill_normal" => "iiff",
        "Random.fill_weighted" => "ii[f]",
        "Eis.impedance" => "[i][f]f",
        "Eis.fit" => "[i][f][f][f][f][f]",
        "Cnn.softmax_fit" => "i[[f]][i]ifi",
        "Cnn.initialize" => "i[i][i]i",
        "Cnn.validate" => "i[i][i][f]",
        "Cnn.forward" => "i[i][i][f][f]",
        "Cnn.backward" => "i[i][i][f][f][i]",
        "Cnn.backward_mse" => "i[i][i][f][f][f]",
        "Cnn.train" => "i[i][i][f][f][i][f][i][i]f",
        "Cnn.train_regression" => "i[i][i][f][f][f][f][f][i]f",
        "Cnn.cross_entropy" => "i[i][f][i]",
        "Cnn.onnx" => "iy",
        "Safetensors.save_cnn" => "s[f]",
        "Safetensors.load_cnn" => "y",
        "Safetensors.load" => "ys",
        _ => return None,
    })
}

#[allow(dead_code)] // Native archives can omit the raster provider.
pub(super) fn raster_types(op: &str) -> Option<&'static str> {
    Some(match op {
        "Raster.decode" => "y",
        "Raster.rgb" | "Raster.png" | "Raster.jpeg" | "Raster.gray" => "iiy",
        "Raster.resize" => "iiyii",
        "Raster.crop" => "iiyiiii",
        "Raster.convolve" => "iiy[f]",
        _ => return None,
    })
}

/// The first byte tells Ok (0) from Err (1), whose payload is the message.
pub(super) fn answer(
    op: &str,
    types: &str,
    args: &[&[u8]],
    call: fn(&str, &[Value], shiki_syntax::Span) -> shiki_syntax::Fallible<Value>,
) -> Option<Vec<u8>> {
    let [packet] = args else { return None };
    let args = decode(types, packet)?;
    let Value::Variant(tag, fields, _) = call(op, &args, shiki_syntax::Span::default()).ok()?
    else {
        return None;
    };
    let mut out = vec![u8::from(tag == "Err")];
    encode(&fields[0], &mut out);
    Some(out)
}

/// Append one value. Dense bytes become a counted run of octets.
fn encode(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Lit(literal) => match literal {
            Literal::Int(n) => out.extend(n.to_le_bytes()),
            Literal::Float(x) => out.extend(x.to_bits().to_le_bytes()),
            Literal::Bool(b) => out.push((*b).into()),
            Literal::Unit => {}
            Literal::String(s) => {
                out.extend((s.len() as u64).to_le_bytes());
                out.extend(s.as_bytes());
            }
            _ => unreachable!("not a codec value"),
        },
        Value::Variant(tag, fields, _) => {
            // An option starts with whether it holds a value.
            if matches!(&**tag, "Some" | "None") {
                out.push(u8::from(&**tag == "Some"));
            }
            fields.iter().for_each(|f| encode(f, out));
        }
        Value::Array(items, _) => {
            out.extend((items.len() as u64).to_le_bytes());
            match items {
                array::Buffer::Bytes(d) => out.extend(d.bytes()),
                _ => (0..items.len()).for_each(|i| encode(&items.item(i), out)),
            }
        }
        _ => unreachable!("not a codec value"),
    }
}

struct Reader<'a> {
    types: &'a [u8],
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.data.split_at_checked(n)?;
        self.data = tail;
        Some(head)
    }
    fn word(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn octets(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.word()?).ok()?;
        self.take(n)
    }
    fn words(&mut self, kind: array::Kind, n: usize) -> Option<Value> {
        let raw = self.take(n.checked_mul(8)?)?;
        let words = raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|w| u64::from_le_bytes(*w));
        Some(Value::Array(
            array::Buffer::packed(kind, words.collect()),
            1,
        ))
    }
    fn value(&mut self) -> Option<Value> {
        let (&kind, rest) = self.types.split_first()?;
        self.types = rest;
        Some(Value::Lit(match kind {
            b'i' => Literal::Int(self.word()? as i64),
            b'f' => Literal::Float(f64::from_bits(self.word()?)),
            b'b' => Literal::Bool(*self.take(1)?.first()? != 0),
            b's' => Literal::String(str::from_utf8(self.octets()?).ok()?.into()),
            b'y' => {
                // A negative length counts words instead of octets: the
                // argument has a value outside 0..=255 to report.
                let n = self.word()? as i64;
                if n < 0 {
                    return self.words(array::Kind::Int, usize::try_from(-1 - n).ok()?);
                }
                return Some(bytes::dense(self.take(usize::try_from(n).ok()?)?.to_vec()));
            }
            b'(' => {
                let mut fields = Vec::new();
                while self.types.first() != Some(&b')') {
                    fields.push(self.value()?);
                }
                self.types = &self.types[1..];
                return Value::variant(TUPLE, fields, Span::default()).ok();
            }
            b'[' => {
                let n = usize::try_from(self.word()?).ok()?;
                let body = self.types;
                let list = match body {
                    [b'i', b']', ..] => self.words(array::Kind::Int, n)?,
                    [b'f', b']', ..] => self.words(array::Kind::Float, n)?,
                    _ => {
                        // Every element takes at least one byte.
                        if n > self.data.len() {
                            return None;
                        }
                        let mut items = Vec::with_capacity(n.min(1024));
                        for _ in 0..n {
                            self.types = body;
                            items.push(self.value()?);
                        }
                        Value::array(items, Span::default()).ok()?
                    }
                };
                // Continue after the matching bracket, also for an empty list.
                let mut depth = 1;
                self.types = body;
                while depth > 0 {
                    let (&c, rest) = self.types.split_first()?;
                    depth += i32::from(c == b'[') - i32::from(c == b']');
                    self.types = rest;
                }
                return Some(list);
            }
            _ => return None,
        }))
    }
}

fn decode(types: &str, data: &[u8]) -> Option<Vec<Value>> {
    let mut reader = Reader {
        types: types.as_bytes(),
        data,
    };
    let mut out = Vec::new();
    while !reader.types.is_empty() {
        out.push(reader.value()?);
    }
    reader.data.is_empty().then_some(out)
}
