// Build in this directory with
// shiki build readings.shiki --target js --bindings typescript -o readings
import { adjust, calibrate, energy } from "./readings/index.js";

const offset = n => adjust(n, 2n);
console.log(calibrate({ tag: "Some", value: 40n }, offset));
console.log(calibrate(null, offset));
console.log(await energy(Promise.resolve(3n), 4n));
