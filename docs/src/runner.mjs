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
  let code
  if (mode === 'run' && instance.exports.shiki_run_poll) {
    // Attach the same virtual files and bounded streams as the CLI. Timers
    // return control to the worker instead of blocking in WASI poll_oneoff.
    wasi.initialize(instance)
    for (;;) {
      const delay = instance.exports.shiki_run_poll()
      if (delay < 0) {
        code = delay === -1 ? 0 : 1
        break
      }
      await new Promise(resolve => setTimeout(resolve, delay))
    }
  } else {
    code = wasi.start(instance)
  }
  const [stdout, stderr] = await Promise.all(output.map(parts => new Blob(parts).text()))
  return {code, stdout, stderr}
}

// One session per worker. Only the input descriptor changes between requests.
// In particular, the notebook never gets a host filesystem or shell.
export async function createNotebook(module) {
  const encoder = new TextEncoder()
  let size, output
  const stream = new ConsoleStdout(bytes => {
    size += bytes.length
    if (size > 65536) throw new Error('セルの出力の合計が 64 KiB を超えました。')
    output.push(bytes.slice())
  })
  const fds = [null, stream, stream]
  const wasi = new WASI([], [], fds, {debug: false})
  const instance = await WebAssembly.instantiate(module, {wasi_snapshot_preview1: wasi.wasiImport})
  wasi.initialize(instance)
  return async (files, approve = []) => {
    const modules = Object.create(null)
    let length = 0
    for (const [path, text] of Object.entries(files)) {
      length += encoder.encode(text).length
      if (length > 65536) throw new Error('ソースの合計は 64 KiB までです。')
      if (path !== 'main.shiki') modules[path.replace(/\.shiki$/, '').replaceAll('/', '.')] = text
    }
    const input = encoder.encode(JSON.stringify({source: files['main.shiki'], modules, approve}))
    fds[0] = new OpenFile(new File(input, {readonly: true}))
    output = []
    size = 0
    instance.exports.shiki_notebook_update()
    const response = JSON.parse(await new Blob(output).text())
    return response.error ? {code: 1, stderr: response.error} : {code: 0, cells: response.cells}
  }
}
