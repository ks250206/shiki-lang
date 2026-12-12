export function trainingFiles(source, eta) {
  if (!Number.isFinite(eta) || eta < 0.05 || eta > 1.05) throw new Error('学習率が範囲外です。')
  return {
    'train.shiki': source,
    'main.shiki': `import train
fn main() effects { Console } {
  match train.json(${eta.toFixed(2)}) {
    Ok(json) => println(json),
    Err(e) => println(e),
  }
}`,
  }
}
