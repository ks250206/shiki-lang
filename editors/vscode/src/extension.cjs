const vscode = require('vscode')
const { spawn, execFile } = require('node:child_process')
const { registerTools } = require('./tools.cjs')
const path = require('node:path')
const {
  LanguageClient,
  TransportKind,
  ErrorAction,
  CloseAction,
} = require('vscode-languageclient/node')

const RELEASES_URL = 'https://github.com/ks250206/shiki-lang/releases'
const ACTION_INSTALL_RELEASES = 'Install Shiki (Releases)'
const ACTION_CONFIGURE_PATH = 'Configure shiki.executablePath'
const MAX_LSP_RESTART_COUNT = 4
const LSP_RESTART_WINDOW_MS = 3 * 60 * 1000
const LSP_DOCUMENT_SELECTOR = Object.freeze([
  Object.freeze({ language: 'shiki', scheme: 'file' }),
  Object.freeze({ language: 'shiki', scheme: 'untitled' }),
])
const NON_MISSING_SPAWN_CODES = new Set(['EACCES', 'EPERM', 'ENOEXEC', 'EISDIR', 'ENOTDIR', 'E2BIG'])

let client
// One `shiki notebook serve` process per file and mode (ADR 0101).
const servers = new Map()

function errorText(error) {
  if (typeof error === 'string') return error
  if (error && typeof error.message === 'string') return error.message
  return String(error ?? '')
}

function isMissingCliError(error) {
  if (!error) return false
  if (typeof error === 'object') {
    if (error.code === 'ENOENT' || error.errno === -2) return true
    if (typeof error.code === 'string' && NON_MISSING_SPAWN_CODES.has(error.code)) return false
    if (error.cause && isMissingCliError(error.cause)) return true
  }
  const message = errorText(error)
  if (/\b(?:EACCES|EPERM|ENOEXEC|EISDIR|ENOTDIR|E2BIG)\b/.test(message)) return false
  return (
    /\bENOENT\b/.test(message) ||
    /is not recognized as an internal or external command/i.test(message) ||
    /cannot find the file/i.test(message) ||
    /command not found/i.test(message)
  )
}

function isCliSpawnError(error) {
  if (typeof error?.code !== 'string') return false
  if (isMissingCliError(error)) return true
  if (typeof error === 'object') {
    if (typeof error.code === 'string' && NON_MISSING_SPAWN_CODES.has(error.code)) return true
    if (error.cause && isCliSpawnError(error.cause)) return true
  }
  return /\b(?:EACCES|EPERM|ENOEXEC|EISDIR|ENOTDIR|E2BIG)\b|exec format error/i.test(errorText(error))
}

function formatMissingCliMessage(command, error) {
  if (isMissingCliError(error)) {
    return (
      `Shiki CLI ("${command}") was not found. ` +
      'Install Shiki via install.sh / install.ps1 or GitHub Releases, ' +
      'or configure shiki.executablePath and reload the window.'
    )
  }
  const detail = errorText(error).trim()
  const suffix = detail ? `: ${detail}` : '.'
  return (
    `Failed to start the Shiki CLI ("${command}")${suffix} ` +
    'Check executable permissions, binary format, or shiki.executablePath and reload the window.'
  )
}

function showCliErrorPrompt(command, error) {
  const message = formatMissingCliMessage(command, error)
  const actions = isMissingCliError(error)
    ? [ACTION_INSTALL_RELEASES, ACTION_CONFIGURE_PATH]
    : [ACTION_CONFIGURE_PATH]
  const choice = vscode.window.showErrorMessage(message, ...actions)
  if (choice && typeof choice.then === 'function') {
    return choice.then(selected => {
      if (selected === ACTION_INSTALL_RELEASES) {
        return vscode.env.openExternal(vscode.Uri.parse(RELEASES_URL))
      }
      if (selected === ACTION_CONFIGURE_PATH) {
        return vscode.commands.executeCommand('workbench.action.openSettings', 'shiki.executablePath')
      }
      return undefined
    }, () => undefined)
  }
  return Promise.resolve(undefined)
}

function resolveExecutablePath() {
  return vscode.workspace.getConfiguration('shiki').get('executablePath', 'shiki')
}

function createBoundedErrorHandler(
  getCommand,
  maxRestartCount = MAX_LSP_RESTART_COUNT,
  windowMs = LSP_RESTART_WINDOW_MS,
  now = Date.now,
) {
  const restarts = []
  return {
    error(err, _message, count) {
      if (count && count <= 3) {
        return { action: ErrorAction.Continue }
      }
      showCliErrorPrompt(getCommand(), err)
      return { action: ErrorAction.Shutdown, handled: true }
    },
    closed() {
      restarts.push(now())
      if (restarts.length <= maxRestartCount) {
        return { action: CloseAction.Restart }
      }
      const diff = restarts[restarts.length - 1] - restarts[0]
      if (diff <= windowMs) {
        const message = `The Shiki language server crashed ${maxRestartCount + 1} times in the last 3 minutes and will not be restarted.`
        showCliErrorPrompt(getCommand(), new Error(message))
        return { action: CloseAction.DoNotRestart, message, handled: true }
      }
      restarts.shift()
      return { action: CloseAction.Restart }
    },
  }
}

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
      reject(new Error(err.trim() || 'shiki notebook serve exited with code ' + code))
    })
  })
  servers.set(key, { child, url })
  url.catch(() => servers.delete(key))
  return url
}

async function openNotebook(command, uri, app) {
  if (vscode.workspace.isTrusted === false) {
    vscode.window.showErrorMessage(
      'Shiki Notebooks require a trusted workspace. Trust this workspace before running notebook code.',
    )
    return undefined
  }
  const target = uri instanceof vscode.Uri ? uri : vscode.window.activeTextEditor?.document.uri
  if (!target || target.scheme !== 'file' || !target.fsPath.endsWith('.shiki')) {
    vscode.window.showErrorMessage('Save or open a local .shiki file before opening a Shiki Notebook.')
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
    if (isCliSpawnError(error)) {
      showCliErrorPrompt(command, error)
    } else {
      vscode.window.showErrorMessage('Failed to start Shiki Notebook: ' + errorText(error))
    }
    return undefined
  }
}

async function runTool(args, cwd, token) {
  const budget = args[0] === 'bench'
  /** @type {import('vscode').Disposable | undefined} */
  let cancellation
  try {
    return await new Promise((resolve, reject) => {
      const child = execFile(resolveExecutablePath(), args, {
        cwd, windowsHide: true, encoding: 'utf8',
        timeout: budget ? 120_000 : 0, killSignal: 'SIGKILL',
      }, (error, stdout, stderr) => {
        if (error?.killed && !error.code) {
          reject(new Error('Budget check timed out after 120 seconds.'))
        } else if (error && !(budget && error.code === 1 && stdout.trim())) {
          // Keep spawn error codes for the install/configuration prompt.
          reject(isCliSpawnError(error) ? error : new Error(stderr.trim() || error.message))
        } else {
          // ADR 0429 reports exceeded limits on stdout and exits with 1.
          resolve({ stdout, failed: Boolean(error), stderr })
        }
      })
      cancellation = token?.onCancellationRequested(() => child.kill('SIGKILL'))
    })
  } finally {
    cancellation?.dispose()
  }
}

exports.activate = async function (context) {
  if (vscode.workspace.isTrusted === false) {
    return
  }
  const command = resolveExecutablePath()
  const cowCodeLens = vscode.workspace.getConfiguration('shiki').get('cowCodeLens', false)
  registerTools(vscode, context, LSP_DOCUMENT_SELECTOR, runTool, error => {
    if (isCliSpawnError(error)) showCliErrorPrompt(resolveExecutablePath(), error)
    else vscode.window.showErrorMessage('Shiki: ' + errorText(error))
  })
  context.subscriptions.push(
    vscode.commands.registerCommand('shiki.openNotebook', uri => openNotebook(resolveExecutablePath(), uri, false)),
    vscode.commands.registerCommand('shiki.openNotebookApp', uri => openNotebook(resolveExecutablePath(), uri, true)),
    vscode.commands.registerCommand('shiki.stopNotebooks', () => stopServers()),
    { dispose: stopServers },
  )

  let activated = false
  let promptedForCurrentStart = false
  client = new LanguageClient('shiki', 'Shiki', {
    command, args: ['lsp'], transport: TransportKind.stdio,
  }, {
    initializationOptions: { cowCodeLens },
    documentSelector: LSP_DOCUMENT_SELECTOR.map(entry => ({ ...entry })),
    errorHandler: createBoundedErrorHandler(resolveExecutablePath),
    initializationFailedHandler(error) {
      if (!promptedForCurrentStart) {
        promptedForCurrentStart = true
        showCliErrorPrompt(resolveExecutablePath(), error)
      }
      return false
    },
  })

  const rawStart = client.start.bind(client)
  client.start = async function (...args) {
    promptedForCurrentStart = false
    try {
      return await rawStart(...args)
    } catch (error) {
      if (activated && !promptedForCurrentStart) {
        promptedForCurrentStart = true
        showCliErrorPrompt(resolveExecutablePath(), error)
      }
      throw error
    }
  }

  try {
    await client.start()
    activated = true
    context.subscriptions.push(vscode.workspace.registerTextDocumentContentProvider('shiki-source', {
      async provideTextDocumentContent(uri) {
        const text = await client.sendRequest('shiki/source', { uri: uri.toString() })
        if (typeof text !== 'string') {
          throw new Error('Could not load verified dependency source. Check the open Shiki project and lockfile.')
        }
        return text
      },
    }))
  } catch (error) {
    client = undefined
    if (!promptedForCurrentStart) {
      promptedForCurrentStart = true
      showCliErrorPrompt(command, error)
    }
    throw error
  }
}

function stopServers() {
  for (const { child } of servers.values()) child.kill()
  servers.clear()
}

exports.deactivate = () => {
  stopServers()
  const activeClient = client
  client = undefined
  return activeClient?.stop()
}

exports._testing = {
  RELEASES_URL,
  ACTION_INSTALL_RELEASES,
  ACTION_CONFIGURE_PATH,
  MAX_LSP_RESTART_COUNT,
  LSP_DOCUMENT_SELECTOR,
  isMissingCliError,
  isCliSpawnError,
  formatMissingCliMessage,
  showCliErrorPrompt,
  createBoundedErrorHandler,
  openNotebook,
  stopServers,
}
