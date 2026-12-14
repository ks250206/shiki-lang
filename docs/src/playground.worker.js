import { createNotebook, execute } from './runner.mjs'

let notebook
self.onmessage = async ({data: {module, files, mode, target, approve, notebookMode}}) => {
  try {
    if (mode === 'notebook') {
      notebook ??= await createNotebook(module)
      self.postMessage(await notebook(files, approve))
    } else {
      self.postMessage(await execute(module, files, mode, target, notebookMode))
    }
  } catch (e) {
    // Discard the worker on traps. A failed check in contrast is a normal
    // notebook response, leaving the previous successful cache intact.
    self.postMessage({code: 1, fatal: true, stderr: e instanceof WebAssembly.RuntimeError
      ? '実行を停止しました。再帰の深さやメモリ使用量を確認してください。'
      : e.message})
  }
}
