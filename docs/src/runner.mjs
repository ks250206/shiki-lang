import { ConsoleStdout, Directory, File, OpenFile, PreopenDirectory, WASI } from '@bjorn3/browser_wasi_shim'

// The CLI sees only the in-memory files for this run.
export async function execute(module, files, mode, target = 'main.shiki') {
  const root = new Directory([])
  const encoder = new TextEncoder()
  let inputSize = 0
  for (const [path, source] of Object.entries(files)) {
    const bytes = encoder.encode(source)
    inputSize += bytes.length
    if (inputSize > 65536) throw new Error('ソースの合計は 64 KiB までです。')
    const parts = path.split('/')
    const name = parts.pop()
    let dir = root
    for (const part of parts) {
      if (!dir.contents.has(part)) dir.contents.set(part, new Directory([]))
      dir = dir.contents.get(part)
    }
    dir.contents.set(name, new File(bytes, {readonly: true}))
  }
  const output = [[], []]
  let size = 0
  const stream = (i) => new ConsoleStdout(bytes => {
    size += bytes.length
    if (size > 65536) throw new Error('出力が 64 KiB を超えたため停止しました。')
    output[i].push(bytes.slice())
  })
  const args = mode === 'fmt' ? ['shiki', 'fmt', '--stdout', target] : ['shiki', mode, 'main.shiki']
  const wasi = new WASI(args, [], [
    new OpenFile(new File([])), stream(0), stream(1), new PreopenDirectory('.', root.contents),
  ], {debug: false})
  const instance = await WebAssembly.instantiate(module, {wasi_snapshot_preview1: wasi.wasiImport})
  const code = wasi.start(instance)
  const [stdout, stderr] = await Promise.all(output.map(parts => new Blob(parts).text()))
  return {code, stdout, stderr}
}
