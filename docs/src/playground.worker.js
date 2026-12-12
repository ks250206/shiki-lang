import { execute } from './runner.mjs'

self.onmessage = async ({data: {module, files, mode, target}}) => {
  try {
    self.postMessage(await execute(module, files, mode, target))
  } catch (e) {
    self.postMessage({code: 1, stderr: e instanceof WebAssembly.RuntimeError
      ? '実行を停止しました。再帰の深さやメモリ使用量を確認してください。'
      : e.message})
  }
}
