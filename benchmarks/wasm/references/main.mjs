// Keep the reference independent of the Wasm host and its imports.
function tak(x, y, z) {
  if (x <= y) return z;
  return tak(tak(x - 1, y, z), tak(y - 1, z, x), tak(z - 1, x, y));
}

function mapWork() {
  const values = new Map();
  for (let i = 0; i < 1024; i++) values.set(i, i * 3);
  for (let i = 0; i < 4096; i++) {
    const key = i * 73 % 1024;
    values.set(key, values.get(key) + i % 17);
  }
  let checksum = 0;
  for (let i = 0; i < 1024; i++) checksum += (i + 1) * values.get(i);
  return checksum;
}

function bigint() {
  let value = 1n;
  for (let i = 0; i < 256; i++) value = value * 37n + BigInt(i);
  return value.toString();
}

function db() {
  const facts = Array.from({ length: 2048 }, (_, i) => [i % 64, i % 97]);
  const dim = new Map();
  for (let i = 0; i < 64; i++) dim.set(i, i % 11);
  const joined = [];
  for (const [key, value] of facts) {
    if (dim.has(key)) joined.push([dim.get(key), value]);
  }
  const sums = new Map();
  for (const [key, value] of joined) sums.set(key, (sums.get(key) ?? 0) + value);
  let checksum = 0;
  for (const [key, value] of sums) checksum += (key + 1) * value;
  return checksum;
}

const work = { tak: () => tak(18, 12, 6), map: mapWork, bigint, db }[process.argv[2]];
for (let i = 0; i < Number(process.argv[3]); i++) {
  const start = process.hrtime.bigint();
  const value = work();
  const ns = process.hrtime.bigint() - start;
  console.log(value);
  console.log(ns.toString());
}
