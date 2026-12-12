export function calibrationFiles(source, delta) {
  if (!Number.isInteger(delta) || Math.abs(delta) > 400) {
    throw new Error('電圧の変化量は −400〜400 mV の整数で指定してください。')
  }
  return {
    'fit.shiki': source,
    'main.shiki': `import fit
fn main() effects { Console } {
  match fit.json(${(delta / 1000).toFixed(3)}) {
    Ok(json) => println(json),
    Err(e) => println(e),
  }
}`,
  }
}
