// CPU implementation of the bounded std.ai primitives. Inputs have already
// passed the Shiki type checker. Dimensions and numerical ranges are dynamic.
function localInference(op, args, span, device = null) {
  const ok = value => variant("Ok", [value], span);
  const err = message => variant("Err", [message], span);
  if (op === "Ai.quantize_i8") {
    const xs = args[0];
    if (!xs.length || xs.length > 65536) return err("expected 1..65536 weights");
    let peak = 0;
    for (const x of xs) {
      if (!Number.isFinite(x)) return err("non-finite model weight");
      peak = Math.max(peak, Math.abs(x));
    }
    const scale = peak === 0 ? 1 : peak / 127;
    if (!scale || !Number.isFinite(scale * 127))
      return err("weight range cannot be represented by an INT8 scale");
    const words = [];
    for (let i = 0; i < xs.length; i += 4) {
      let word = 0;
      for (let j = 0; j < 4 && i + j < xs.length; ++j) {
        const x = xs[i + j];
        const q = Math.sign(x) * Math.min(127, Math.round(Math.abs(x) / scale));
        word |= (q & 255) << (8 * j);
      }
      words.push(BigInt(word >>> 0));
    }
    return ok(variant("@tuple", [array(words, span), scale], span));
  }

  const n = Number(args[2]), width = Number(args[3]), size = n * width;
  if (n < 1 || n > 1024 || width < 1 || width > 256 || size > 65536)
    return err("invalid model dimensions");
  if (!args[4].length || args[4].length > 128) return err("expected 1..128 input tokens");
  const ids = args[4].map(Number);
  if (ids.some(id => id < 0 || id >= n)) return err("token ID out of bounds");

  const matrices = [];
  for (let m = 0; m < 2; ++m) {
    const xs = args[m];
    if (op === "Ai.logits") {
      if (xs.length !== size) return err("model weight count mismatch");
      if (!xs.every(Number.isFinite)) return err("non-finite model weight");
      matrices.push(xs);
    } else {
      const scale = args[5 + m];
      if (!Number.isFinite(scale)) return err("non-finite model weight");
      if (scale <= 0 || !Number.isFinite(scale * 127) || xs.length !== Math.ceil(size / 4))
        return err("invalid INT8 scale or word count");
      const values = [];
      let index = 0;
      for (const word of xs) {
        if (word < 0n || word > 0xffffffffn) return err("invalid packed INT8 word");
        for (let j = 0; j < 4; ++j) {
          const q = (Number(word) << (24 - 8 * j)) >> 24;
          if (q === -128 || (index >= size && q !== 0))
            return err("invalid INT8 weight or padding");
          if (index++ < size && !device) values.push(q * scale);
        }
      }
      matrices.push(values);
    }
  }

  // Keep signed INT8 words packed all the way to inference.wgsl.
  if (device) return device(op, args, ids, ok, err, span);
  const [embedding, projection] = matrices;
  const last = ids.at(-1) * width;
  const scores = ids.map(id => {
    let dot = 0;
    for (let d = 0; d < width; ++d) dot += embedding[last + d] * embedding[id * width + d];
    return dot / Math.sqrt(width);
  });
  if (!scores.every(Number.isFinite)) return err("non-finite attention score");
  const peak = Math.max(...scores);
  const weights = scores.map(x => fmExp(x - peak));
  const total = weights.reduce((a, b) => a + b, 0);
  const hidden = Array(width).fill(0);
  for (let j = 0; j < ids.length; ++j) {
    for (let d = 0; d < width; ++d)
      hidden[d] += (weights[j] / total) * embedding[ids[j] * width + d];
  }
  if (!hidden.every(Number.isFinite)) return err("non-finite attention output");
  const logits = Array(n).fill(0);
  for (let d = 0; d < width; ++d) {
    for (let i = 0; i < n; ++i) logits[i] += hidden[d] * projection[d * n + i];
  }
  if (!logits.every(Number.isFinite)) return err("non-finite logit");
  return ok(array(logits, span));
}
