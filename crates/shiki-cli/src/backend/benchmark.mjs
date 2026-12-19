// Keep JS and WasmGC in one process, outside module loading and instantiation.
const benchBatch = async n => {
  const start = process.hrtime.bigint();
  if (benchAsync) {
    for (let i = 0; i < n; ++i) await benchCall();
  } else {
    for (let i = 0; i < n; ++i) benchCall();
  }
  return Math.max(1, Number(process.hrtime.bigint() - start));
};
for (let i = 0; i < benchWarmup; ++i) await benchCall();
let benchN = benchFixed || 1;
while (!benchFixed && benchN < 1000000) {
  const ns = await benchBatch(benchN);
  if (ns >= 500000) break;
  benchN = Math.min(1000000, benchN * Math.min(16, Math.max(2, Math.floor(1000000 / ns))));
}
const benchTimes = [];
for (let i = 0; i < 10; ++i) benchTimes.push(await benchBatch(benchN));
console.log(JSON.stringify([benchN, benchTimes]));
