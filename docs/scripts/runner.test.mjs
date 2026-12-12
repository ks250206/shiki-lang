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
    [{[main]: source('exchange')}, '[{"name":"A","power_w":7.0},{"name":"B","power_w":6.0}]\n'],
    [{[main]: source('readings')}, '(0, x, Some(30))\n(2, z, Some(20))\n(10, 30)\n'],
    [{[main]: source('complex')}, '1000 Hertz\n5 Ohm\n5 Ohm\n'],
    [{[main]: source('science')}, '7.4 Watt\n[14, 32, 32, 77]\n3.5\n2,4\n6,8\n'],
    [{[main]: source('equality')}, '42\n'],
    [{[main]: source('neutrality')}, 'true\n(10, 1, 2, 12)\nErr(Composition invariant failed)\n'],
    [{[main]: source('bounds')}, '13\n'],
    [{[main]: source('typestate/main'), 'device.shiki': source('typestate/device')}, 'Ok(70)\nErr(invalid device id)\n'],
    [{[main]: source('iterators')}, '[12, 18, 24]\nSome(18)\nSome(54)\nErr(invalid reading: missing)\n'],
    [{[main]: source('fft/main'), 'signal.shiki': source('fft/signal')}, '8 Hz  1.00 V\n24 Hz  0.50 V\n'],
    [{[main]: source('verified')}, '42\n'],
    [{[main]: source('hello')}, 'Hello, Shiki!\n'],
    [{[main]: source('collections')}, 'Some(2)\n2\n15\n'],
    [{[main]: source('traits')}, '42\n'],
    [{[main]: source('map')}, '[2, 4, 6]\n[false, true, true]\n45\n'],
    [{[main]: source('modules/main'), [geometry]: source('modules/math/geometry')}, '25\n'],
    [{[main]: 'fn main() effects { Console } { println("式") }'}, '式\n'],
  ]) {
    assert.deepEqual(await execute(module, files, 'run'), {code:0, stdout, stderr:''})
  }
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
