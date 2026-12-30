// The pixel operations of std.image, in the order of checks and arithmetic of
// standard/raster.rs. Stage 2 generates them from compiler/compute_std.shiki
// for Wasm, so the host module raster.mjs has the file formats only.
function pixelPick(w, rgb, xs, ys) {
  const out = new Uint8Array(3 * xs.length * ys.length);
  let to = 0;
  for (const y of ys) for (const x of xs) for (let c = 0; c < 3; c++) out[to++] = rgb[3 * (y * w + x) + c];
  return [BigInt(xs.length), BigInt(ys.length), out];
}
/** The source line under the centre of each line of the result, found in F32. */
function pixelNearest(from, to) {
  const ratio = Math.fround(from / to);
  return Array.from({ length: to }, (_, i) => Math.min(from - 1, Math.floor(Math.fround((i + 0.5) * ratio))));
}
/** The kernel is flipped, pixels outside the image are zero. */
function pixelConvolve(w, h, rgb, kernel) {
  if (kernel.length !== 9) rasterFail("expected a 3 by 3 kernel");
  if (!kernel.every(Number.isFinite)) rasterFail("expected finite kernel");
  const out = new Uint8Array(rgb.length);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) for (let c = 0; c < 3; c++) {
    let sum = 0;
    for (let i = 0; i < 9; i++) {
      const sx = x + 1 - i % 3, sy = y + 1 - Math.floor(i / 3);
      if (sx >= 0 && sy >= 0 && sx < w && sy < h) sum += rgb[3 * (sy * w + sx) + c] * kernel[i];
    }
    if (!Number.isFinite(sum)) rasterFail("convolution overflow");
    // Halves round up. Adding 0.5 first would round some smaller parts up too.
    const clamped = Math.min(255, Math.max(0, sum)), low = Math.floor(clamped);
    out[3 * (y * w + x) + c] = clamped - low >= 0.5 ? low + 1 : low;
  }
  return out;
}
function pixelRun(name, args) {
  const w = rasterDimension(args[0]), h = rasterDimension(args[1]);
  rasterSize(w, h);
  const rgb = rasterBytes(args[2]);
  if (rgb.length < 3 * w * h) rasterFail("incomplete RGB data");
  if (rgb.length > 3 * w * h) rasterFail("unexpected RGB length");
  switch (name) {
    case "Raster.rgb": return [args[0], args[1], rgb];
    case "Raster.crop": {
      const x = rasterDimension(args[3]), y = rasterDimension(args[4]);
      const width = rasterDimension(args[5]), height = rasterDimension(args[6]);
      rasterSize(width, height);
      if (x >= w || y >= h || width > w - x || height > h - y) rasterFail("crop outside image");
      return pixelPick(w, rgb, Array.from({ length: width }, (_, i) => x + i), Array.from({ length: height }, (_, i) => y + i));
    }
    case "Raster.resize": {
      const width = rasterDimension(args[3]), height = rasterDimension(args[4]);
      rasterSize(width, height);
      return pixelPick(w, rgb, pixelNearest(w, width), pixelNearest(h, height));
    }
    case "Raster.gray": {
      const out = new Uint8Array(rgb.length);
      for (let i = 0; i < rgb.length; i += 3)
        out.fill(Math.floor((2126 * rgb[i] + 7152 * rgb[i + 1] + 722 * rgb[i + 2] + 5000) / 10000), i, i + 3);
      return [args[0], args[1], out];
    }
    case "Raster.convolve": return [args[0], args[1], pixelConvolve(w, h, rgb, args[3])];
  }
  throw new Error("unknown image primitive " + name);
}
function pixelOp(name, args) {
  try {
    return variant("Ok", [variant("@tuple", pixelRun(name, args))]);
  } catch (e) {
    if (e instanceof RasterError) return variant("Err", [e.message]);
    throw e;
  }
}
