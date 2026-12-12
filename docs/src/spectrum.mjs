// Pass the CSV as one escaped Shiki string. No source evaluation in JS.
export function spectrumFiles(source, text, fit) {
  if (/[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(text)) throw new Error('CSV に制御文字が含まれています。')
  const input = JSON.stringify(text)
  return {
    'spectrum.shiki': source,
    'main.shiki': `import spectrum
fn main() effects { Console } {
  match spectrum.report(${input}, ${Boolean(fit)}) {
    Ok(json) => println(json),
    Err(e) => println(e),
  }
}`,
  }
}
