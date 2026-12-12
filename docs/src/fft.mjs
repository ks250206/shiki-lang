export function signalFiles(source, hz, volts, hann) {
  if (!Number.isFinite(hz) || hz < 12 || hz > 48 ||
      !Number.isFinite(volts) || volts < 0 || volts > 1) {
    throw new Error('周波数または振幅が範囲外です。')
  }
  return {
    'signal.shiki': source,
    'main.shiki': `import signal
fn main() effects { Console } {
  match signal.json(${hz.toFixed(2)}, ${volts.toFixed(2)}, ${Boolean(hann)}) {
    Ok(json) => println(json),
    Err(e) => println(e),
  }
}`,
  }
}
