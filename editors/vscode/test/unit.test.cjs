const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { EventEmitter } = require('node:events')

const EXT_ROOT = path.resolve(__dirname, '..')
const EXT_ENTRY = path.join(EXT_ROOT, 'src', 'extension.cjs')

function loadExtensionWithMocks(options = {}) {
  const {
    isTrusted = true,
    executablePath = 'shiki',
    openInBrowser = false,
    startBehavior = async () => {},
    sendRequestBehavior = async () => 'pub fn ok() {}',
    errorMessageChoice = undefined,
    activeUri = undefined,
    textDocuments = [],
    spawnImpl = () => {
      throw new Error('unexpected spawn call')
    },
  } = options

  class MockUri {
    constructor(scheme, fsPath, raw) {
      this.scheme = scheme
      this.fsPath = fsPath
      this._raw = raw || `${scheme}:${fsPath}`
    }
    toString() {
      return this._raw
    }
    static file(p) {
      return new MockUri('file', p, `file://${p}`)
    }
    static parse(raw) {
      const idx = raw.indexOf(':')
      const scheme = idx >= 0 ? raw.slice(0, idx) : 'file'
      const rest = idx >= 0 ? raw.slice(idx + 1) : raw
      return new MockUri(scheme, rest, raw)
    }
  }

  const state = {
    registeredCommands: new Map(),
    contentProviders: new Map(),
    errorMessages: [],
    executedCommands: [],
    openedExternal: [],
    languageClients: [],
    spawnCalls: [],
  }

  const mockVscode = {
    Uri: MockUri,
    workspace: {
      isTrusted,
      textDocuments,
      getConfiguration(section) {
        assert.equal(section, 'shiki')
        return {
          get(key, fallback) {
            if (key === 'executablePath') return executablePath
            if (key === 'notebook.openInBrowser') return openInBrowser
            return fallback
          },
        }
      },
      registerTextDocumentContentProvider(scheme, provider) {
        state.contentProviders.set(scheme, provider)
        return { dispose() {} }
      },
    },
    window: {
      activeTextEditor: activeUri ? { document: { uri: activeUri } } : undefined,
      showErrorMessage(message, ...items) {
        state.errorMessages.push({ message, items })
        return Promise.resolve(
          typeof errorMessageChoice === 'function'
            ? errorMessageChoice(message, items)
            : errorMessageChoice,
        )
      },
    },
    commands: {
      registerCommand(id, handler) {
        state.registeredCommands.set(id, handler)
        return { dispose() {} }
      },
      async executeCommand(id, ...args) {
        state.executedCommands.push({ id, args })
        return undefined
      },
    },
    env: {
      async openExternal(uri) {
        state.openedExternal.push(uri.toString())
        return true
      },
    },
  }

  class MockLanguageClient {
    constructor(id, name, serverOptions, clientOptions) {
      this.id = id
      this.name = name
      this.serverOptions = serverOptions
      this.clientOptions = clientOptions
      this.started = false
      this.stopped = false
      state.languageClients.push(this)
    }
    async start() {
      await startBehavior(this)
      this.started = true
    }
    async stop() {
      this.stopped = true
    }
    async sendRequest(method, params) {
      return sendRequestBehavior(method, params)
    }
  }

  const mockLanguageClientModule = {
    LanguageClient: MockLanguageClient,
    TransportKind: { stdio: 'stdio' },
  }

  const mockChildProcess = {
    spawn(cmd, args, opts) {
      state.spawnCalls.push({ cmd, args, opts })
      return spawnImpl(cmd, args, opts)
    },
  }

  const originalLoad = Module._load
  delete require.cache[EXT_ENTRY]
  Module._load = function (request, parent, isMain) {
    if (request === 'vscode') return mockVscode
    if (request === 'vscode-languageclient/node') return mockLanguageClientModule
    if (request === 'node:child_process') return mockChildProcess
    return originalLoad.call(this, request, parent, isMain)
  }

  let ext
  try {
    ext = require(EXT_ENTRY)
  } finally {
    Module._load = originalLoad
  }

  return { ext, state, MockUri }
}

test('package.json is ready for Marketplace and Open VSX publication and preserves Workspace Trust', () => {
  const pkg = JSON.parse(fs.readFileSync(path.join(EXT_ROOT, 'package.json'), 'utf8'))

  assert.notEqual(pkg.private, true, 'package.json must not set private: true')
  assert.equal(pkg.name, 'shiki-lang')
  assert.equal(pkg.publisher, 'ks250206')
  assert.equal(pkg.license, 'MIT')
  assert.ok(pkg.engines?.vscode, 'engines.vscode must be specified')
  assert.equal(pkg.repository?.type, 'git')
  assert.match(pkg.repository?.url || '', /^https:\/\/github\.com\/ks250206\/shiki-lang(?:\.git)?$/)
  assert.equal(pkg.repository?.directory, 'editors/vscode')
  assert.match(pkg.homepage || '', /^https:\/\//)
  assert.match(pkg.bugs?.url || '', /^https:\/\/github\.com\/ks250206\/shiki-lang\/issues$/)
  assert.ok(Array.isArray(pkg.categories) && pkg.categories.includes('Programming Languages'))
  assert.ok(Array.isArray(pkg.keywords) && pkg.keywords.length > 0 && pkg.keywords.length <= 5,
    'keywords must be non-empty and within the 5-keyword Marketplace limit')
  assert.ok(pkg.galleryBanner?.color && pkg.galleryBanner?.theme)

  // Workspace Trust must remain strictly disabled for untrusted workspaces.
  assert.deepEqual(pkg.capabilities?.untrustedWorkspaces, { supported: false })

  // Notebook menu entries must be gated to saved file: documents.
  const editorTitle = pkg.contributes?.menus?.['editor/title'] || []
  const openNotebookTitle = editorTitle.find(entry => entry.command === 'shiki.openNotebook')
  assert.ok(openNotebookTitle, 'editor/title must expose shiki.openNotebook')
  assert.match(openNotebookTitle.when, /resourceScheme == file/)

  const palette = pkg.contributes?.menus?.commandPalette || []
  for (const cmd of ['shiki.openNotebook', 'shiki.openNotebookApp']) {
    const entry = palette.find(item => item.command === cmd)
    assert.ok(entry, `commandPalette must include ${cmd}`)
    assert.match(entry.when, /resourceScheme == file/)
  }

  // .vscodeignore must exclude dev/test/source files so they never leak into the VSIX.
  const vscodeignore = fs.readFileSync(path.join(EXT_ROOT, '.vscodeignore'), 'utf8')
  for (const required of ['.vscode-test/**', 'node_modules/**', 'src/**', 'test/**', 'scripts.mjs', 'package-lock.json', '*.vsix']) {
    assert.ok(vscodeignore.split(/\r?\n/).includes(required), `.vscodeignore missing ${required}`)
  }

  // README must document Marketplace/Open VSX publication secrets.
  const readme = fs.readFileSync(path.join(EXT_ROOT, 'README.md'), 'utf8')
  assert.match(readme, /VSCE_PAT/)
  assert.match(readme, /OVSX_PAT/)
})

test('extension.cjs contains no hardcoded Japanese user-facing strings', () => {
  const source = fs.readFileSync(EXT_ENTRY, 'utf8')
  const japanese = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff]/
  assert.equal(japanese.test(source), false, 'src/extension.cjs must not contain hardcoded Japanese text')
})

test('activate configures LSP for both file and untitled buffers while preserving shiki-source provider', async () => {
  const { ext, state } = loadExtensionWithMocks({
    sendRequestBehavior: async () => null,
  })
  const context = { subscriptions: [] }
  await ext.activate(context)

  assert.equal(state.languageClients.length, 1)
  const lc = state.languageClients[0]
  assert.equal(lc.started, true)
  assert.deepEqual(lc.serverOptions, {
    command: 'shiki',
    args: ['lsp'],
    transport: 'stdio',
  })
  assert.deepEqual(lc.clientOptions.documentSelector, [
    { language: 'shiki', scheme: 'file' },
    { language: 'shiki', scheme: 'untitled' },
  ])

  const provider = state.contentProviders.get('shiki-source')
  assert.ok(provider, 'shiki-source content provider must be registered')
  await assert.rejects(
    () => provider.provideTextDocumentContent({ toString: () => 'shiki-source:/missing.shiki' }),
    /Could not load verified dependency source/i,
  )

  await ext.deactivate()
  assert.equal(lc.stopped, true)
})

test('Workspace Trust: untrusted workspace refuses LSP spawn and Notebook execution', async () => {
  const { ext, state, MockUri } = loadExtensionWithMocks({
    isTrusted: false,
  })
  const context = { subscriptions: [] }
  await ext.activate(context)

  assert.equal(state.languageClients.length, 0, 'untrusted workspace must not start LanguageClient')
  assert.equal(state.registeredCommands.size, 0, 'untrusted workspace must not register execution commands')

  const result = await ext._testing.openNotebook('shiki', MockUri.file('/tmp/example.shiki'), false)
  assert.equal(result, undefined)
  assert.equal(state.spawnCalls.length, 0, 'untrusted workspace must never spawn shiki notebook serve')
  assert.equal(state.errorMessages.length, 1)
  assert.match(state.errorMessages[0].message, /trusted workspace/i)
})

test('Notebook commands remain strictly file-only and reject untitled buffers', async () => {
  const { ext, state, MockUri } = loadExtensionWithMocks()
  const context = { subscriptions: [] }
  await ext.activate(context)

  const openNotebook = state.registeredCommands.get('shiki.openNotebook')
  const openNotebookApp = state.registeredCommands.get('shiki.openNotebookApp')
  assert.ok(openNotebook && openNotebookApp)

  const untitledUri = MockUri.parse('untitled:Untitled-1')
  assert.equal(await openNotebook(untitledUri), undefined)
  assert.equal(await openNotebookApp(untitledUri), undefined)
  assert.equal(await openNotebook(MockUri.file('/tmp/notes.txt')), undefined)

  assert.equal(state.spawnCalls.length, 0, 'untitled and non-.shiki URIs must never spawn notebook server')
  assert.equal(state.errorMessages.length, 3)
  for (const { message } of state.errorMessages) {
    assert.match(message, /local \.shiki file/i)
  }

  await ext.deactivate()
})

test('missing shiki CLI during LSP activation shows English guidance with Releases and Settings buttons', async () => {
  // 1. Clicking "Install Shiki (Releases)" opens GitHub Releases.
  {
    const { ext, state } = loadExtensionWithMocks({
      executablePath: '/missing/shiki',
      startBehavior: async () => {
        const err = new Error('spawn /missing/shiki ENOENT')
        err.code = 'ENOENT'
        throw err
      },
      errorMessageChoice: 'Install Shiki (Releases)',
    })
    await assert.rejects(() => ext.activate({ subscriptions: [] }), /ENOENT/)
    // Allow .then() on showErrorMessage promise to settle.
    await new Promise(resolve => setImmediate(resolve))

    assert.equal(state.errorMessages.length, 1)
    const { message, items } = state.errorMessages[0]
    assert.match(message, /Shiki CLI.*was not found/i)
    assert.match(message, /install\.sh/)
    assert.match(message, /install\.ps1/)
    assert.match(message, /GitHub Releases/)
    assert.match(message, /shiki\.executablePath/)
    assert.deepEqual(items, ['Install Shiki (Releases)', 'Configure shiki.executablePath'])
    assert.deepEqual(state.openedExternal, ['https://github.com/ks250206/shiki-lang/releases'])
    assert.equal(state.executedCommands.length, 0)
    await ext.deactivate()
  }

  // 2. Clicking "Configure shiki.executablePath" opens Settings for shiki.executablePath,
  //    including when vscode-languageclient rejects with its string start-failure message.
  {
    const { ext, state } = loadExtensionWithMocks({
      executablePath: 'shiki',
      startBehavior: async () => {
        throw 'Launching server using command shiki failed.'
      },
      errorMessageChoice: 'Configure shiki.executablePath',
    })
    await assert.rejects(() => ext.activate({ subscriptions: [] }), /Launching server/)
    await new Promise(resolve => setImmediate(resolve))

    assert.equal(state.errorMessages.length, 1)
    assert.match(state.errorMessages[0].message, /Shiki CLI.*was not found/i)
    assert.deepEqual(state.executedCommands, [
      { id: 'workbench.action.openSettings', args: ['shiki.executablePath'] },
    ])
    assert.equal(state.openedExternal.length, 0)
    await ext.deactivate()
  }
})

test('missing shiki CLI during Notebook launch shows English guidance with actionable buttons', async () => {
  const { ext, state, MockUri } = loadExtensionWithMocks({
    executablePath: 'shiki',
    errorMessageChoice: 'Configure shiki.executablePath',
    spawnImpl() {
      const child = new EventEmitter()
      child.stdout = new EventEmitter()
      child.stdout.setEncoding = () => {}
      child.stderr = new EventEmitter()
      child.stderr.setEncoding = () => {}
      child.kill = () => {}
      setImmediate(() => {
        const err = new Error('spawn shiki ENOENT')
        err.code = 'ENOENT'
        child.emit('error', err)
      })
      return child
    },
  })

  await ext.activate({ subscriptions: [] })
  const openNotebook = state.registeredCommands.get('shiki.openNotebook')
  const url = await openNotebook(MockUri.file('/tmp/demo.shiki'))
  await new Promise(resolve => setImmediate(resolve))

  assert.equal(url, undefined)
  assert.equal(state.spawnCalls.length, 1)
  assert.equal(state.errorMessages.length, 1)
  assert.match(state.errorMessages[0].message, /Shiki CLI.*was not found/i)
  assert.deepEqual(state.errorMessages[0].items, [
    'Install Shiki (Releases)',
    'Configure shiki.executablePath',
  ])
  assert.deepEqual(state.executedCommands, [
    { id: 'workbench.action.openSettings', args: ['shiki.executablePath'] },
  ])
  await ext.deactivate()
})
