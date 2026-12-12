import Worker from './playground.worker.js?worker&inline'

let compilation

// Share compiled code, never guest state, between runs of a guide example.
export async function runReport(files) {
  compilation ??= fetch(import.meta.env.BASE_URL+'shiki.wasm').then(async r => {
    if (!r.ok) throw new Error('Shiki を読み込めませんでした。')
    return WebAssembly.compile(await r.arrayBuffer())
  }).catch(e => { compilation = null; throw e })
  const module = await compilation
  const worker = new Worker()
  let timer
  try {
    const result = await new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(new Error('解析時間が上限を超えました。')), 5000)
      worker.onmessage = e => resolve(e.data)
      worker.onerror = () => reject(new Error('解析処理を開始できませんでした。'))
      worker.postMessage({module, files, mode:'run'})
    })
    if (result.code || !result.stdout.startsWith('{')) throw new Error(result.stderr || result.stdout)
    return JSON.parse(result.stdout)
  } finally {
    clearTimeout(timer)
    worker.terminate()
  }
}
