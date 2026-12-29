// The shared science codec takes and returns bytes as Uint8Array. The JS
// target represents Array[Int] elements as BigInt, including at this boundary.
function parquetOp(name, args, span) {
  try {
    if (name === "SciFormat.parquet_decode") args[0] = compReadBytes(args[0]);
    const value = scienceRun(name, args);
    const result = value instanceof Uint8Array ? array(Array.from(value, BigInt), span) : value;
    return variant("Ok", [result], span);
  } catch (e) {
    if (e instanceof SciError || e instanceof CompressError) return variant("Err", [e.message], span);
    throw e;
  }
}
