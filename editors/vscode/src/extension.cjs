const vscode = require('vscode')
const { spawn } = require('node:child_process')
const path = require('node:path')
const { LanguageClient, TransportKind } = require('vscode-languageclient/node')

let client
// One `shiki notebook serve` process per file and mode (ADR 0101).
const servers = new Map()

function serve(command, file, app) {
  const key = file + (app ? '\0app' : '')
  const running = servers.get(key)
  if (running) return running.url
  const args = ['notebook', 'serve', file]
  if (app) args.push('--app')
  const child = spawn(command, args, { cwd: path.dirname(file), stdio: ['ignore', 'pipe', 'pipe'] })
  const url = new Promise((resolve, reject) => {
    let out = ''
    let err = ''
    child.stdout.setEncoding('utf8')
    child.stderr.setEncoding('utf8')
    child.stdout.on('data', chunk => {
      out += chunk
      const line = out.split(/\r?\n/)[0]
      if (out.includes('\n') && /^http:\/\/127\.0\.0\.1:\d+\/\?token=[0-9a-f]{64}$/.test(line)) resolve(line)
    })
    child.stderr.on('data', chunk => { err += chunk })
    child.on('error', reject)
    child.on('exit', code => {
      servers.delete(key)
      reject(new Error(err.trim() || 'shiki notebook serve exited with ' + code))
    })
  })
  servers.set(key, { child, url })
  url.catch(() => servers.delete(key))
  return url
}

async function openNotebook(command, uri, app) {
  const target = uri instanceof vscode.Uri ? uri : vscode.window.activeTextEditor?.document.uri
  if (!target || target.scheme !== 'file' || !target.fsPath.endsWith('.shiki')) {
    vscode.window.showErrorMessage('Shiki のファイルを開いてから実行してください。')
    return undefined
  }
  const doc = vscode.workspace.textDocuments.find(d => d.uri.toString() === target.toString())
  if (doc?.isDirty) await doc.save()
  try {
    const url = await serve(command, target.fsPath, app)
    const external = vscode.workspace.getConfiguration('shiki').get('notebook.openInBrowser', false)
    if (external) await vscode.env.openExternal(vscode.Uri.parse(url))
    else {
      try { await vscode.commands.executeCommand('simpleBrowser.show', url) }
      catch { await vscode.env.openExternal(vscode.Uri.parse(url)) }
    }
    return url
  } catch (error) {
    vscode.window.showErrorMessage('Notebook を起動できません: ' + error.message)
    return undefined
  }
}

exports.activate = async function (context) {
  const command = vscode.workspace.getConfiguration('shiki').get('executablePath', 'shiki')
  context.subscriptions.push(
    vscode.commands.registerCommand('shiki.openNotebook', uri => openNotebook(command, uri, false)),
    vscode.commands.registerCommand('shiki.openNotebookApp', uri => openNotebook(command, uri, true)),
    vscode.commands.registerCommand('shiki.stopNotebooks', () => stopServers()),
    { dispose: stopServers },
  )
  client = new LanguageClient('shiki', 'Shiki', {
    command, args: ['lsp'], transport: TransportKind.stdio,
  }, { documentSelector: [{language: 'shiki', scheme: 'file'}] })
  try {
    await client.start()
    context.subscriptions.push(vscode.workspace.registerTextDocumentContentProvider('shiki-source', {
      async provideTextDocumentContent(uri) {
        const text = await client.sendRequest('shiki/source', { uri: uri.toString() })
        if (typeof text !== 'string') throw new Error('依存を開いているプロジェクトとロックを確認してください。')
        return text
      },
    }))
  } catch (error) {
    vscode.window.showErrorMessage('Shiki を起動できません。CLI のインストールと shiki.executablePath を確認してください。')
    throw error
  }
}

function stopServers() {
  for (const { child } of servers.values()) child.kill()
  servers.clear()
}

exports.deactivate = () => {
  stopServers()
  return client?.stop()
}
