// The value shapes that the modules shared with the JavaScript target expect
// from its runtime, for the compute domains of `wasm-gc` (ADR 0357).
const variant = (tag, fields) => ({ tag, fields });
const array = values => values;
const record = (name, fields) => ({ name, fields });
const fail = (_span, code, message) => { throw new Error(code + " " + message); };
const textSize = s => new TextEncoder().encode(s).length;
const floatBits = x => new BigUint64Array(new Float64Array([x]).buffer)[0];

export { array, fail, floatBits, record, textSize, variant };
