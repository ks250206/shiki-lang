import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { execute } from '../src/runner.mjs'

const module = await WebAssembly.compile(readFileSync('public/shiki.wasm'))
const source = path => readFileSync('../examples/' + path + '.shiki', 'utf8')
const main = 'main.shiki'
const geometry = 'math/geometry.shiki'

test('CLI in Wasm runs the same programs as the host', async () => {
  for (const [files, stdout] of [
    [{[main]: source('battery')}, '[0.25, 0.5]\n[1, 1.9375]\n'],
    [{[main]: source('cycles')}, 'Ok(["A", "B"])\nOk(["A", "B", "C", "D"])\nOk([])\nErr("graph index out of range")\n'],
    [{[main]: source('precision')}, 'None\n255\n[2, 4]\n'],
    [{[main]: source('standard')}, 'Ok("01890f3e-a1f8-752f-8195-42b1706c3478 6b433a68964b470c4897f6f6c22139bf0c1ed3a8a7e9758b984972d616cb6b4a")\n'],
    [{[main]: source('exact')}, 'Ok("340282366920938463463374607431768211456 0.333333 6.65")\n'],
    [{[main]: source('bigfloat')}, 'Ok("0")\nOk("1")\n'],
    [{[main]: source('timeseries')}, '[Some(0), Some(1), None, Some(4)]\n[Some(-1), None, None, Some(1)]\n'],
    [{[main]: source('generator')}, '[1, 4, 9, 16, 25]\nSome(1)\ndone\n'],
    [{[main]: source('comptime')}, '40\n12\n9\n'],
    [{[main]: source('effects')}, 'step 40\nstep 41\n42\n'],
    [{[main]: source('price')}, 'Ok(750)\nErr("売り切れ tea")\n'],
    [{[main]: source('http')}, '404\nOk("{\\"error\\":\\"missing\\"}")\n'],
    [{[main]: source('sampling')}, 'Ok([104, 102])\nOk([104, 102, 101, 103])\nOk([5, 0, 9, 4])\n'],
    [{[main]: source('type_system')}, '[7, 16]\n[2, 1]\n'],
    [{[main]: source('ndarray')}, '[-1, 3]\n[3, 2]\n[13, 26, 12, 25, 11, 24]\n'],
    [{[main]: source('dataframe')}, '[Some("海"), Some("山")]\n[Some(15), None]\n'],
    [{[main]: source('power')}, '10 Watt\n'],
    [{[main]: source('exchange')}, '[{"name":"A","power_w":7.0},{"name":"B","power_w":6.0}]\n'],
    [{[main]: source('readings')}, '(0, "x", Some(30))\n(2, "z", Some(20))\n(10, 30)\n'],
    [{[main]: source('complex')}, '1000 Hertz\n5 Ohm\n5 Ohm\n'],
    [{[main]: source('science')}, '7.4 Watt\n[14, 32, 32, 77]\n3.5\n2,4\n6,8\n'],
    [{[main]: source('equality')}, '42\n'],
    [{[main]: source('neutrality')}, 'true\n(10, 1, 2, 12)\nErr("Composition invariant failed")\n'],
    [{[main]: source('bounds')}, '13\n'],
    [{[main]: source('typestate/main'), 'device.shiki': source('typestate/device')}, 'Ok(70)\nErr("invalid device id")\n'],
    [{[main]: source('iterators')}, '[12, 18, 24]\nSome(18)\nSome(54)\nErr("invalid reading: missing")\n'],
    [{[main]: source('fft/main'), 'signal.shiki': source('fft/signal')}, '8 Hz  1.00 V\n24 Hz  0.50 V\n'],
    [{[main]: source('calibration/main'), 'fit.shiki': source('calibration/fit')}, '2 points  50.00 Ohm  0.120 V  RMS 25.82 mV\n6 points  50.00 Ohm  0.100 V  RMS 16.33 mV\n'],
    [{[main]: source('autodiff/main'), 'train.shiki': source('autodiff/train')}, 'Ok((38, [37, 24]))\n50.00 Ohm\n0.100 V\n'],
    [{[main]: source('tensor_grad')}, '112.75\n[2.5, 3.5, 9.5, 5.5, 8, 21.5]\nOk([8, 12, 8, 12])\n'],
    [{[main]: source('neural/main'), 'xor.shiki': source('neural/xor')}, 'Ok("1.30915 -> 0.00002")\n'],
    [{[main]: source('numerics')}, 'Ok("0.367879")\n'],
    [{[main]: source('classification')}, 'Ok((1, 1))\n'],
    [{[main]: source('curvature')}, 'Ok(12)\nOk([2, 2])\nOk(Tensor[F64, 1, 2] [2.0, -2.0])\n'],
    [{[main]: source('multivariate')}, 'Ok((2, [0, 1, 2]))\n'],
    [{[main]: source('portable')}, 'Ok("2026年01月01日 09:00:00+09:00")\n'],
    [{[main]: source('formats')}, 'Ok("A 1.25 V")\n'],
    [{[main]: source('daylight')}, 'Ok(3600000)\n'],
    [{[main]: source('localization')}, 'Ok("2024年02月29日 12:00:00+09:00  2件  1,234.50 V")\nOk("02/29/2024 12:00:00 PM +09:00  2 readings  1,234.50 V")\n'],
    [{[main]: source('images')}, 'Ok([1, 0, 0, 0, 1, 0, 0, 0, 1, 1, 1, 1])\n'],
    [{[main]: source('verified')}, '42\n'],
    [{[main]: source('hello')}, 'Hello, Shiki!\n'],
    [{[main]: source('collections')}, 'Some(2)\n2\n15\n'],
    [{[main]: source('traits')}, '42\n'],
    [{[main]: source('map')}, '[2, 4, 6]\n[false, true, true]\n45\n'],
    [{[main]: source('modules/main'), [geometry]: source('modules/math/geometry')}, '25\n'],
    [{[main]: 'fn main() effects { Console } { println("式") }'}, '式\n'],
    // Locks on the Playground's scheduler (ADR 0186).
    [{[main]: `async fn main() -> Result[Unit, String] effects { Async, Console } {
  let total: Mutex[Int] = (await Mutex.new(10))?
  println(await Mutex.with(total, fn(n: Int) { (n + 5, n) }))
  let gate = (await Semaphore.new(1))?
  let count = (await Atomic.new(0))?
  println(await Task.join(Semaphore.with(gate, Atomic.fetch_add(count, 2)), Semaphore.with(gate, Atomic.fetch_add(count, 3))))
  println(await Atomic.load(count))
  Ok(())
}`}, 'Ok(10)\n[Ok(Ok(0)), Ok(Ok(2))]\nOk(5)\n'],
  ]) {
    assert.deepEqual(await execute(module, files, 'run'), {code:0, stdout, stderr:''})
  }
})

test('async waits return control to the event loop and resume without replaying output', async () => {
  let turns = 0
  const timer = setInterval(() => ++turns, 1)
  try {
    const result = await execute(module, {[main]:source('portable_async')}, 'run')
    assert.deepEqual(result, {code:0, stdout:'4\n5\n[16, 25]\nErr("timeout")\n', stderr:''})
    assert.ok(turns > 0, 'the event loop must be free while the guest sleeps')
  } finally {
    clearInterval(timer)
  }
})

test('async recursion, short-circuit evaluation, cancellation and generator scopes', async () => {
  const result = await execute(module, {
    'calc.shiki': `module calc
pub async fn fact(n: Int) -> Int effects { Async } {
  if n == 0 { return 1 }
  n * await fact(n - 1)
}`,
    [main]: `import calc
generator fn values() -> Iterator[Int] { yield 1; yield 2; assert false }
async fn worker() effects { Async, Clock, Console } {
  defer { let _ = await Task.sleep(1); println("closed") }
  while true {}
}
async fn main() effects { Async, Clock, Console } {
  let result = await Task.select(Task.sleep(1000), Task.sleep(1))
  println(result)
  println(await Task.timeout(30, worker()))
  let mut total = 0
  for n in values().take(2) {
    defer { println(await calc.fact(n)) }
    total += await calc.fact(n + 1)
  }
  println(total)
  assert true || (await calc.fact(-1)) == 0
}`,
  }, 'run')
  assert.deepEqual(result, {code:0, stdout:'(1, Ok(()))\nclosed\nErr("timeout")\n1\n2\n8\n', stderr:''})
})

test('async main failures and privileged operations retain source locations', async () => {
  const failed = await execute(module, {[main]: `async fn main() -> Result[Unit, String] effects { Async, Console } {
  defer { println("closed") }
  Err("portable failure")
}`}, 'run')
  assert.equal(failed.code, 1)
  assert.equal(failed.stdout, 'closed\n')
  assert.match(failed.stderr, /main.shiki:1:10:.*SHK-R011.*portable failure/)
  const unsupported = await execute(module, {[main]: `async fn main() effects { Async, Random } {
  let _ = await Random.bytes(1)
}`}, 'run')
  assert.equal(unsupported.code, 1)
  assert.match(unsupported.stderr, /main.shiki:2:17:.*SHK-B001.*Random.bytes/)
})

test('Array take/skip and Array/Iterator diagnostics match the host', async () => {
  const fixture = '../tests/conformance/array-iterator-parity'
  assert.deepEqual(await execute(module, {[main]: readFileSync(fixture + '.shiki', 'utf8')}, 'run'),
    {code:0, stdout:readFileSync(fixture + '.stdout', 'utf8'), stderr:''})
  // An async main runs on the suspending browser evaluator.
  const trapped = await execute(module, {[main]: `async fn main() effects { Async, Console } {
  let xs = [1, 2, 3]
  println((xs.take(2), xs.skip(2), xs.take(Int.MAX), xs.skip(Int.MAX)))
  let _ = xs.skip(-1)
}`}, 'run')
  assert.equal(trapped.code, 1)
  assert.equal(trapped.stdout, '([1, 2], [3], [1, 2, 3], [])\n')
  assert.match(trapped.stderr, /main.shiki:4:11:.*SHK-R007.*invalid skip count/)
  const wrong = await execute(module, {[main]: 'fn main() { let _ = [1].iter().len() }'}, 'check')
  assert.equal(wrong.code, 1)
  assert.match(wrong.stderr, /SHK-T001.*\.count\(\).*\.collect\(\)/)
})

test('matrix theorem and strict contracts can be checked without running a main', async () => {
  const files = {[main]: source('strict')}
  assert.deepEqual(await execute(module, files, 'check'), {code:0, stdout:'', stderr:''})
})

test('Playground refuses the two native environment and entropy operations', async () => {
  const result = await execute(module, {[main]: source('environment')}, 'run')
  assert.equal(result.code, 1)
  assert.equal(result.stdout, '')
  assert.match(result.stderr, /SHK-B001/)
})

test('check only, file-specific diagnostics and isolated filesystems', async () => {
  const files = {[main]:source('modules/main'), [geometry]:source('modules/math/geometry')}
  assert.deepEqual(await execute(module, files, 'check'), {code:0, stdout:'', stderr:''})
  files[geometry] = files[geometry].replace('n * n', 'true')
  const result = await execute(module, files, 'check')
  assert.equal(result.code, 1)
  assert.match(result.stderr, /math\/geometry.shiki:4:.*SHK-T001/)
  delete files[geometry]
  assert.match((await execute(module, files, 'run')).stderr, /SHK-I002/)
})

test('bounded input and output', async () => {
  await assert.rejects(execute(module, {[main]: ' '.repeat(65537)}, 'check'), /64 KiB/)
  await assert.rejects(execute(module, {[main]: 'fn main() effects { Console } { while true { println("0123456789") } }'}, 'run'), /64 KiB/)
})

test('the 64 KiB output budget also bounds a suspended task before its join', async () => {
  const program = `async fn loud() effects { Async, Console } {
  let text = "${'a'.repeat(40000)}"
  println(text)
  println(text)
}
async fn main() effects { Async, Console } { let _ = await Task.join(loud(), loud()) }`
  const result = await execute(module, {[main]:program}, 'run')
  assert.equal(result.code, 1)
  assert.equal(result.stdout.length, 40001)
  assert.match(result.stderr, /SHK-R006.*64 KiB/)
})

test('format only the selected file, even if the entry point has a syntax error', async () => {
  const files = {[main]: 'fn main(', [geometry]: 'fn double(n:Int)->Int{n*2}'}
  assert.deepEqual(await execute(module, files, 'fmt', geometry), {
    code: 0, stdout: 'fn double(n: Int) -> Int { n * 2 }\n', stderr: '',
  })
  const failure = await execute(module, files, 'fmt')
  assert.equal(failure.code, 1)
  assert.equal(failure.stdout, '')
  assert.match(failure.stderr, /main\.shiki:1:.*SHK-P001/)
})

test('the Wasm checker rejects an unfinished expression and a false theorem', async () => {
  for (const [src, pattern] of [
    ['fn f()->Bool { !?condition }', /SHK-H001.*expects Bool/],
    ['theorem bad: 0 == 1 by { simp }', /SHK-K001/],
  ]) {
    const result = await execute(module, {[main]:src}, 'check')
    assert.equal(result.code, 1)
    assert.match(result.stderr, pattern)
  }
})

test('the EIS guide uses the shipped module with escaped CSV input', async () => {
  const {spectrumFiles} = await import('../src/spectrum.mjs')
  const spectrum = source('eis/spectrum')
  const csv = readFileSync('../examples/eis/spectrum.csv', 'utf8')
  const run = text => execute(module, spectrumFiles(spectrum, text, true), 'run')
  const result = await run(csv)
  assert.equal(result.code, 0, result.stderr)
  const {points, fit} = JSON.parse(result.stdout)
  assert.equal(points.length, 13)
  assert.ok(Math.abs(fit.series_ohm - 2) < 1e-10 && fit.rms_ohm < 1e-10)
  const invalid = await run(csv.replace('frequency_hz', '"frequency_khz"'))
  assert.match(invalid.stdout, /unknown CSV header/)
  assert.throws(() => spectrumFiles(spectrum, '\x00', true))
})

test('FFT guide runs Shiki with a periodic Hann window and calibrated amplitudes', async () => {
  const {signalFiles} = await import('../src/fft.mjs')
  const signal = source('fft/signal')
  const report = async (hz, hann) => {
    const result = await execute(module, signalFiles(signal, hz, 0.5, hann), 'run')
    assert.equal(result.code, 0, result.stderr)
    const data = JSON.parse(result.stdout)
    assert.equal(data.bins.length, 65)
    assert.ok(data.max_error_v < 1e-12)
    return data
  }
  for (const hann of [false,true]) {
    const {bins} = await report(24,hann)
    assert.equal(bins[8].frequency_hz, 8)
    assert.ok(Math.abs(bins[8].amplitude_v-1) < 1e-12)
    assert.ok(Math.abs(bins[24].amplitude_v-0.5) < 1e-12)
  }
  const raw = await report(24.5,false)
  const windowed = await report(24.5,true)
  assert.ok(raw.bins[32].amplitude_v > 10 * windowed.bins[32].amplitude_v)
  assert.throws(() => signalFiles(signal, Infinity, 1, true))
  assert.throws(() => signalFiles(signal, '24', 1, true))
})

test('the calibration chart uses the Shiki fits and all six residuals', async () => {
  const {calibrationFiles} = await import('../src/calibration.mjs')
  const fit = source('calibration/fit')
  for (const delta of [-400, 0, 300, 400]) {
    const result = await execute(module, calibrationFiles(fit, delta), 'run')
    assert.equal(result.code, 0, result.stderr)
    const {endpoints, fitted, current_ma, voltage_v} = JSON.parse(result.stdout)
    assert.equal(current_ma.length, 6)
    assert.ok(Math.abs(voltage_v[5] - (2.62 + delta / 1000)) < 1e-12)
    assert.ok(Math.abs(endpoints.resistance_ohm - (50 + delta / 50)) < 1e-10)
    assert.ok(Math.abs(fitted.resistance_ohm - (50 + delta / 70)) < 1e-10)
    assert.ok(fitted.rms_mv <= endpoints.rms_mv)
    for (const line of [endpoints, fitted]) {
      const residuals = voltage_v.map((v,i) => (v - line.offset_v) * 1000 - line.resistance_ohm * current_ma[i])
      assert.equal(line.residual_mv.length, 6)
      assert.ok(residuals.every((r,i) => Math.abs(r - line.residual_mv[i]) < 1e-10))
      assert.ok(Math.abs(line.rms_mv - Math.hypot(...residuals) / Math.sqrt(6)) < 1e-10)
    }
  }
  for (const bad of [401, -401, NaN, 0.3, '0']) assert.throws(() => calibrationFiles(fit, bad))
})

test('reverse mode learns a calibration line and exposes unstable rates', async () => {
  const {trainingFiles} = await import('../src/training.mjs')
  const train = source('autodiff/train')
  for (const rate of [0.05, 0.3, 1.05]) {
    const result = await execute(module, trainingFiles(train, rate), 'run')
    assert.equal(result.code, 0, result.stderr)
    const {steps, target_ohm, target_v, target_mse} = JSON.parse(result.stdout)
    assert.equal(steps.length, 61)
    assert.ok(Math.abs(target_ohm - 50) < 1e-10 && Math.abs(target_v - 0.1) < 1e-10)
    let slope = 0, bias = 0
    for (const s of steps) {
      assert.ok(Math.abs(s.resistance_ohm - slope / 0.025) < 1e-8)
      assert.ok(Math.abs(s.offset_v - (bias - slope)) < 1e-8)
      assert.ok(Math.abs(s.slope_gradient - 2 * (slope - 1.25) * 7 / 15) < 1e-8)
      assert.ok(Math.abs(s.bias_gradient - 2 * (bias - 1.35)) < 1e-8)
      slope -= rate * s.slope_gradient
      bias -= rate * s.bias_gradient
    }
    if (rate === 0.3) assert.ok(Math.abs(steps[60].mse - target_mse) < 1e-12)
    if (rate === 1.05) assert.ok(steps[60].mse > steps[0].mse)
  }
  for (const bad of [NaN, '0.3', 0, 1.5]) assert.throws(() => trainingFiles(train, bad))
})

test('one plot definition carries measured points, residuals and units', async () => {
  const {readPlot} = await import('../../crates/shiki-cli/src/plot.mjs')
  const run = await execute(module, {[main]:source('plot/main'), 'chart.shiki':source('plot/chart')}, 'run')
  assert.equal(run.code, 0, run.stderr)
  const figure = readPlot(run.stdout)
  const [top,bottom] = figure.panels
  assert.equal(top.x.label, '電流 (Ampere)')
  assert.equal(bottom.y.label, '残差 (Volt)')
  assert.deepEqual(top.series[1].y, [0.12,0.58,1.1,1.6,2.08,2.62])
  for (const [i,value] of bottom.series[0].y.entries()) {
    assert.ok(Math.abs(value - (top.series[1].y[i]-top.series[0].y[i])) < 1e-12)
  }
  assert.equal(readPlot('<svg>'),null)
  top.series[1].y_unit='Second'
  assert.equal(readPlot(JSON.stringify(figure)),null)
  top.series[1].y_unit='Volt'
  top.series[1].x.pop()
  assert.equal(readPlot(JSON.stringify(figure)),null)
})

test('histograms preserve outer edges even when there is only one bin', async () => {
  const {readPlot} = await import('../../crates/shiki-cli/src/plot.mjs')
  const src = source('plot/notebook').replace('data.coordinates(), 4','data.coordinates(), 1')
    .replace('high: 6.0','high: 12.0').replace('low: 1.0, high: 5.0','low: 0.0, high: 6.0')
  const result = await execute(module, {[main]:src+'\nfn main() effects { Console } { println(counts()) }'}, 'run')
  assert.equal(result.code,0,result.stderr)
  const f = readPlot(result.stdout)
  assert.deepEqual(f.panels[0].series[0].edges,[1,5])
  f.panels[0].series[0].edges = [5,1]
  assert.equal(readPlot(JSON.stringify(f)),null)
})

test('the first guide example rejects addition across dimensions', async () => {
  const text = source('power').replace('voltage * current', 'voltage + current')
  const result = await execute(module, {[main]: text}, 'check')
  assert.equal(result.code, 1)
  assert.match(result.stderr, /Volt|Ampere|dimension/)
})

test('Why Shiki distinguishes dimension errors from a failing precondition', async () => {
  const text = source('resistance')
  const run = (input, command) => execute(module, {[main]: input}, command)
  assert.deepEqual(await run(text, 'run'), {code: 0, stdout: '2.5 Ohm\n', stderr: ''})
  const swapped = text.replace('resistance(v, i)', 'resistance(i, v)')
  assert.match((await run(swapped, 'check')).stderr, /SHK-T001.*Volt.*Ampere/)
  const zero = text.replace('Ampere](2.0)', 'Ampere](0.0)')
  assert.equal((await run(zero, 'check')).code, 0)
  assert.match((await run(zero, 'run')).stderr, /SHK-R004/)
})

test('Notebook reuses pure cells, propagates edits and scopes approval to one update', async () => {
  const {createNotebook} = await import('../src/runner.mjs')
  const update = await createNotebook(module)
  const book = {[main]: source('notebook') + '\nfn next() effects { Console } { show() }'}
  const run = async (...names) => {
    const response = await update(book, names)
    assert.equal(response.code, 0, response.stderr)
    return Object.fromEntries(response.cells.map(c => [c.name,c]))
  }
  const first = await run()
  assert.equal(first.answer.value, '42')
  assert.deepEqual(first.answer.dependencies, ['base'])
  assert.equal(first.show.status, 'approval_required')
  assert.equal(first.next.status, 'blocked')
  assert.equal(first.next.requiresApproval, true)
  const approved = await run('show', 'next')
  assert.equal(approved.answer.status, 'cached')
  assert.equal(approved.show.stdout, '42\n')
  assert.equal(approved.next.status, 'computed')
  book[main] = book[main].replace('20','21')
  const edited = await run()
  assert.equal(edited.answer.status, 'computed')
  assert.equal(edited.answer.value, '44')
  assert.equal(edited.unrelated.status, 'cached')
  assert.equal(edited.show.status, 'approval_required')
  assert.equal(edited.show.stdout, '')
  assert.match((await update({[main]:'fn x() -> Int { x() }'})).stderr, /cyclic/)
  assert.equal((await run()).answer.status, 'cached')
  assert.equal((await (await createNotebook(module))(book)).cells[0].status, 'computed')
  await assert.rejects(update({[main]:'あ'.repeat(175000)}), /512 KiB/)
})

test('Notebook accepts fallible mains and caches structured dependencies', async () => {
  const {createNotebook} = await import('../src/runner.mjs')
  const update = await createNotebook(module)
  const files = {[main]: source('ndarray')}
  const pending = await update(files)
  assert.equal(pending.code, 0, pending.stderr)
  assert.equal(pending.cells[0].status, 'approval_required')
  assert.equal(pending.cells[0].stdout, '')
  const approved = await update(files, ['main'])
  assert.equal(approved.cells[0].stdout, '[-1, 3]\n[3, 2]\n[13, 26, 12, 25, 11, 24]\n')
  assert.equal((await update(files)).cells[0].status, 'approval_required')

  const code = `fn values() -> Result[Array[Option[Int]], String] { Ok([Some(42), None]) }
fn first() -> Result[(Int, Int), String] { Ok((values()?[0].unwrap(), 7)) }`
  const first = async text => (await update({[main]: text})).cells.find(c => c.name === 'first')
  assert.equal((await first(code)).value, 'Ok((42, 7))')
  assert.equal((await first(code)).status, 'cached')
  assert.equal((await first(code.replace('Ok([Some(42), None])', 'Err("bad")'))).value, 'Err("bad")')
})

test('long notebooks support check, format and more than 1024 cells', async () => {
  const {createNotebook} = await import('../src/runner.mjs')
  const update = await createNotebook(module)
  const text = '// 日本語のコメント\n'.repeat(3000) +
    Array.from({length: 1100}, (_, i) => `fn c${i}() -> Int { ${i} }`).join('\n')
  const files = {[main]: text}
  assert.ok(new TextEncoder().encode(text).length > 65536)
  const run = await update(files)
  assert.equal(run.code, 0, run.stderr)
  assert.equal(run.cells.length, 1100)
  for (const mode of ['check', 'fmt']) {
    const result = await execute(module, files, mode, main, true)
    assert.equal(result.code, 0, result.stderr)
  }
  await assert.rejects(execute(module, files, 'check'), /64 KiB/)
})

test('Notebook tracks module edits and supports interactive figures', async () => {
  const {createNotebook} = await import('../src/runner.mjs')
  const {readPlot} = await import('../../crates/shiki-cli/src/plot.mjs')
  const update = await createNotebook(module)
  const files = {[main]:'import math.values as m\nfn x() -> Int { m.value() }',
    'math/values.shiki':'pub fn value() -> Int { 4 }'}
  assert.equal((await update(files)).cells[0].value, '4')
  assert.equal((await update(files)).cells[0].status, 'cached')
  files['math/values.shiki'] = 'pub fn value() -> Int { 8 }'
  assert.equal((await update(files)).cells[0].value, '8')
  const plot = await update({[main]: source('plot/notebook')})
  assert.equal(readPlot(plot.cells[0].value).title, '測定値の分布')
})

test('Notebook includes compile-time definitions in the cache key', async () => {
  const {createNotebook} = await import('../src/runner.mjs')
  const update = await createNotebook(module)
  const text = 'macro value(n: Int) -> Int { n + 3 }\nfn x() -> Int { comptime { value!(2) } }'
  assert.equal((await update({[main]: text})).cells[0].value, '5')
  assert.equal((await update({[main]: text.replace('+ 3', '+ 8')})).cells[0].value, '10')
})

test('compiler streams Wasm and accepts a generic static file response without refetching', async () => {
  const {compileResponse} = await import('../src/compiler.mjs')
  const bytes = Uint8Array.of(0,97,115,109,1,0,0,0)
  for (const type of ['application/wasm', 'application/octet-stream']) {
    const response = new Response(bytes, {headers:{'Content-Type':type}})
    if (type === 'application/wasm') response.arrayBuffer = () => assert.fail('expected streaming')
    assert.ok(await compileResponse(response) instanceof WebAssembly.Module)
    assert.ok(response.bodyUsed)
  }
  await assert.rejects(compileResponse(new Response(null, {status:503})), /読み込めません/)
})
