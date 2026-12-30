const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const { EventEmitter } = require('node:events')

const EXT_ROOT = path.resolve(__dirname, '..')
const REPO_ROOT = path.resolve(EXT_ROOT, '..', '..')
const EXT_ENTRY = path.join(EXT_ROOT, 'src', 'extension.cjs')

const ErrorAction = { Continue: 1, Shutdown: 2 }
const CloseAction = { DoNotRestart: 1, Restart: 2 }

function loadExtensionWithMocks(options = {}) {
  const {
    isTrusted = true,
    executablePath = 'shiki',
    guideLanguage = 'auto',
    execFileImpl = () => { throw new Error('unexpected CLI execution') },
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
    output: [],
    runs: [],
  }

  const mockVscode = {
    Uri: MockUri,
    ProgressLocation: { Notification: 15 },
    CodeActionKind: { QuickFix: 'quickfix' },
    CodeAction: class {},
    Range: class {},
    CodeLens: class {
      constructor(range, command) { Object.assign(this, { range, command }) }
    },
    languages: {
      registerCodeActionsProvider(selector, provider) { state.actions = provider; return {} },
      registerCompletionItemProvider(selector, provider) { state.completions = provider; return {} },
      registerCodeLensProvider(selector, provider) { state.lenses = provider; return {} },
    },
    workspace: {
      isTrusted,
      textDocuments,
      getConfiguration(section) {
        assert.equal(section, 'shiki')
        return {
          get(key, fallback) {
            if (key === 'cowCodeLens') return options.cowCodeLens ?? fallback
            if (key === 'executablePath') return executablePath
            if (key === 'guide.language') return guideLanguage
            if (key === 'notebook.openInBrowser') return openInBrowser
            return fallback
          },
        }
      },
      registerTextDocumentContentProvider(scheme, provider) {
        state.contentProviders.set(scheme, provider)
        return { dispose() {} }
      },
      openTextDocument(uri) {
        return state.contentProviders.get(uri.scheme).provideTextDocumentContent({ path: uri.fsPath })
      },
    },
    window: {
      withProgress(options, task) {
        assert.equal(options.location, 15)
        assert.equal(options.cancellable, true)
        const token = {
          isCancellationRequested: false,
          onCancellationRequested(listener) {
            state.cancel = () => { token.isCancellationRequested = true; listener() }
            return { dispose() { state.cancel = undefined } }
          },
        }
        return task({}, token)
      },
      createOutputChannel() {
        return { show() {}, appendLine(text) { state.output.push(text) }, dispose() {} }
      },
      showTextDocument(text) { return text },
      showQuickPick(items) { return items[0] },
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
      language: 'en',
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
      this.startCount = 0
      state.languageClients.push(this)
    }
    async start() {
      this.startCount += 1
      await startBehavior(this, this.startCount)
      this.started = true
    }
    async stop() {
      this.stopped = true
    }
    async sendRequest(method, params) {
      return sendRequestBehavior(method, params)
    }
    // Mirrors vscode-languageclient BaseLanguageClient.handleConnectionClosed().
    async simulateConnectionClosed() {
      const result = await this.clientOptions.errorHandler.closed()
      if (result.action === CloseAction.Restart) {
        try {
          await this.start()
        } catch {
          // vscode-languageclient logs and transitions to StartFailed.
        }
      }
      return result
    }
  }

  const mockLanguageClientModule = {
    LanguageClient: MockLanguageClient,
    TransportKind: { stdio: 'stdio' },
    ErrorAction,
    CloseAction,
  }

  const mockChildProcess = {
    execFile(cmd, args, opts, callback) {
      state.runs.push({ cmd, args, opts })
      return execFileImpl(args, callback)
    },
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

test('guide lists localized CLI topics and follows SHK quick fixes', async () => {
  const { ext, state } = loadExtensionWithMocks({
    guideLanguage: 'ja',
    execFileImpl(args, done) {
      done(null, args[1] === 'list' ? 'Header\r\n\r\n  effects      Async calls\r\n' : args[1], '')
    },
  })
  await ext.activate({ subscriptions: [] })
  const guide = state.registeredCommands.get('shiki.guide')
  assert.equal(await guide(), 'effects')
  assert.deepEqual(state.runs.map(r => r.args), [
    ['guide', 'list', '--lang', 'ja'], ['guide', 'effects', '--lang', 'ja'],
  ])
  const diagnostics = [{ code: { value: 'SHK-T014' } }, { code: 'SHK-T007' }, { code: 'other' }]
  const actions = state.actions.provideCodeActions({}, {}, { diagnostics })
  assert.deepEqual(actions.map(a => a.command.arguments[0]), ['performance', 'traits'])
  assert.equal(actions[0].command.command, 'shiki.guide')
  assert.equal(await guide(...actions[0].command.arguments), 'performance')
  for (const code of ['SHK-T001', 'SHK-T002', 'SHK-T004']) {
    const [browse] = state.actions.provideCodeActions({}, {}, { diagnostics: [{ code }] })
    assert.match(browse.command.title, /Browse topics/)
    assert.equal(await guide(...browse.command.arguments), 'effects')
    assert.equal(state.runs.at(-2).args[1], 'list')
  }
})

test('guide preserves missing executable guidance', async () => {
  const { ext, state } = loadExtensionWithMocks({
    execFileImpl(_args, done) { done({ code: 'ENOENT', message: 'missing' }, '', '') },
  })
  await ext.activate({ subscriptions: [] })
  await state.registeredCommands.get('shiki.guide')()
  assert.match(state.errorMessages[0].message, /Install Shiki/)
  assert.deepEqual(state.errorMessages[0].items, ['Install Shiki (Releases)', 'Configure shiki.executablePath'])
})

test('guide shows CLI stderr even when a diagnostic sounds like a missing executable', async () => {
  for (const stderr of ['cannot find the file: guide.txt', 'command not found: example']) {
    const { ext, state } = loadExtensionWithMocks({
      execFileImpl(_args, done) {
        done({ code: 1, message: 'Command failed: shiki guide list\n' + stderr }, '', stderr)
      },
    })
    await ext.activate({ subscriptions: [] })
    await state.registeredCommands.get('shiki.guide')()
    assert.deepEqual(state.errorMessages, [{ message: 'Shiki: ' + stderr, items: [] }])
  }
})

test('manual checks are single-flight, cancellable, bounded and retain CLI diagnostics', async () => {
  const documents = []
  let calls = 0
  let killed = false
  const { ext, state, MockUri } = loadExtensionWithMocks({
    textDocuments: documents,
    execFileImpl(_args, done) {
      calls++
      if (calls === 1) return {
        kill() { killed = true; done({ killed: true, code: null }, '', '') },
      }
      if (calls === 2) done({ killed: true, code: null }, '', '')
      else done({ code: 1 }, 'building...', 'Native toolchain unavailable')
    },
  })
  await ext.activate({ subscriptions: [] })
  const doc = { uri: MockUri.file('bench.shiki'), version: 1, languageId: 'shiki',
    getText: () => '@bench fn sum() {}', positionAt: i => i }
  documents.push(doc)
  const [lens] = state.lenses.provideCodeLenses(doc)
  const click = () => state.registeredCommands.get(lens.command.command)(...lens.command.arguments)
  const pending = click()
  await click()
  assert.equal(calls, 1)
  assert.equal(state.runs[0].opts.timeout, 120_000)
  state.cancel()
  await pending
  assert.ok(killed)
  assert.equal(state.cancel, undefined)
  assert.match(state.output.at(-1), /cancelled/)
  assert.equal(state.errorMessages.length, 0)
  await click()
  assert.match(state.errorMessages.at(-1).message, /timed out/)
  await click()
  assert.equal(state.errorMessages.at(-1).message, 'Shiki: Native toolchain unavailable')
})

test('budget snippets respect both keys, order and multiline attributes', () => {
  const { budgetCompletions, benchmarks } = require('../src/tools.cjs')
  assert.match(budgetCompletions('@bu')[0][1], /^budget\(allocs = .*copy_bytes = /)
  assert.equal(budgetCompletions('@bench @')[0][0], 'budget')
  assert.deepEqual(budgetCompletions('@budget(').map(([k]) => k), ['allocs', 'copy_bytes'])
  assert.deepEqual(budgetCompletions('@budget(\ncopy_bytes = 1,\n al').map(([k]) => k), ['allocs'])
  assert.deepEqual(budgetCompletions('@budget(allocs = 0, copy_bytes = 0, '), [])
  assert.deepEqual(budgetCompletions('fn main() {}'), [])
  const code = '// @bench fn hidden() {}\n@budget(\n allocs = 1,\n)\n@no_alloc @bench pub fn α() {}\n@bench fn b() {}'
  assert.deepEqual(benchmarks(code).map(b => b.name), ['α', 'b'])
})

test('lenses are inert until clicked and show CLI exit 1 as measured overrun', async () => {
  const documents = []
  const { ext, state, MockUri } = loadExtensionWithMocks({
    textDocuments: documents, executablePath: 'custom-shiki',
    execFileImpl(_args, done) {
      done({ code: 1 }, '{"schemaVersion":1,"benchmarks":[{"name":"sum","budget":' +
        '{"allocs":{"observed":1,"limit":0,"passed":false},' +
        '"copy_bytes":{"observed":3,"limit":9223372036854775807,"passed":true}}},{"name":"sum2"}]}', '')
    },
  })
  await ext.activate({ subscriptions: [] })
  const doc = { uri: MockUri.file(path.join(EXT_ROOT, 'with spaces.shiki')), version: 1,
    languageId: 'shiki', getText: () => '@bench\n@budget(allocs = 0)\nfn sum() {}', positionAt: i => i }
  documents.push(doc)
  const [lens] = state.lenses.provideCodeLenses(doc)
  assert.equal(state.runs.length, 0)
  const click = () => state.registeredCommands.get(lens.command.command)(...lens.command.arguments)
  doc.isDirty = true
  await click()
  doc.isDirty = false
  doc.version++
  await click()
  assert.equal(state.runs.length, 0)
  doc.version--
  await click()
  assert.equal(state.runs.length, 1)
  assert.equal(state.runs[0].cmd, 'custom-shiki')
  assert.deepEqual(state.runs[0].args, ['bench', doc.uri.fsPath, '--target', 'native', '--filter',
    'sum', '--check-budget', '--json'])
  assert.match(state.output.at(-1), /FAIL allocs observed 1 \/ limit 0/)
  assert.match(state.output.at(-1), /PASS copy_bytes observed 3 \/ limit 9223372036854775807/)
  assert.match(state.output.at(-1), /sum2 — no @budget/)
  const { budgetReport } = require('../src/tools.cjs')
  assert.throws(() => budgetReport({ stdout: '{}', failed: true, stderr: 'unavailable' }), /unavailable/)
})

test('package.json is ready for Marketplace and Open VSX publication and preserves Workspace Trust', () => {
  const pkg = JSON.parse(fs.readFileSync(path.join(EXT_ROOT, 'package.json'), 'utf8'))
  const capabilities = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'capabilities.json'), 'utf8'))

  assert.notEqual(pkg.private, true, 'package.json must not set private: true')
  assert.equal(pkg.name, 'shiki-lang')
  assert.equal(pkg.version, capabilities.version, 'extension version must stay synced with workspace version')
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
  assert.ok(pkg.devDependencies?.['@vscode/vsce'], 'vsce must be declared in devDependencies')
  assert.ok(pkg.devDependencies?.ovsx, 'ovsx must be declared in devDependencies and locked in package-lock.json')

  // Workspace Trust must remain strictly disabled for untrusted workspaces with a clear description.
  assert.equal(pkg.capabilities?.untrustedWorkspaces?.supported, false)
  assert.equal(typeof pkg.capabilities?.untrustedWorkspaces?.description, 'string')
  assert.match(pkg.capabilities.untrustedWorkspaces.description, /trusted workspace/i)
  assert.match(pkg.capabilities.untrustedWorkspaces.description, /shiki/i)

  // Notebook menu entries must be gated to saved file: documents across editor/title, explorer/context, and commandPalette.
  const editorTitle = pkg.contributes?.menus?.['editor/title'] || []
  const openNotebookTitle = editorTitle.find(entry => entry.command === 'shiki.openNotebook')
  assert.ok(openNotebookTitle, 'editor/title must expose shiki.openNotebook')
  assert.match(openNotebookTitle.when, /resourceScheme == file/)

  const explorerContext = pkg.contributes?.menus?.['explorer/context'] || []
  const openNotebookExplorer = explorerContext.find(entry => entry.command === 'shiki.openNotebook')
  assert.ok(openNotebookExplorer, 'explorer/context must expose shiki.openNotebook')
  assert.match(openNotebookExplorer.when, /resourceExtname == \.shiki/)
  assert.match(openNotebookExplorer.when, /resourceScheme == file/)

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
  assert.deepEqual(lc.clientOptions.initializationOptions, { cowCodeLens: false })
  assert.deepEqual(lc.clientOptions.documentSelector, [
    { language: 'shiki', scheme: 'file' },
    { language: 'shiki', scheme: 'untitled' },
  ])
  assert.equal(typeof lc.clientOptions.errorHandler?.closed, 'function')
  assert.equal(typeof lc.clientOptions.errorHandler?.error, 'function')
  assert.equal(typeof lc.clientOptions.initializationFailedHandler, 'function')

  const provider = state.contentProviders.get('shiki-source')
  assert.ok(provider, 'shiki-source content provider must be registered')
  await assert.rejects(
    () => provider.provideTextDocumentContent({ toString: () => 'shiki-source:/missing.shiki' }),
    /Could not load verified dependency source/i,
  )

  await ext.deactivate()
  assert.equal(lc.stopped, true)
})

test('shiki.cowCodeLens is opt-in and forwarded at initialization', async () => {
  const pkg = JSON.parse(fs.readFileSync(path.join(EXT_ROOT, 'package.json'), 'utf8'))
  const setting = pkg.contributes.configuration.properties['shiki.cowCodeLens']
  assert.equal(setting.type, 'boolean')
  assert.equal(setting.default, false)
  const { ext, state } = loadExtensionWithMocks({ cowCodeLens: true })
  await ext.activate({ subscriptions: [] })
  assert.deepEqual(state.languageClients[0].clientOptions.initializationOptions, { cowCodeLens: true })
  await ext.deactivate()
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

test('missing shiki CLI during LSP activation (POSIX & Windows shiki.exe) shows English guidance with Releases and Settings buttons', async () => {
  // 1. POSIX ENOENT clicking "Install Shiki (Releases)" opens GitHub Releases.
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

  // 2. Windows shiki.exe missing-CLI string from vscode-languageclient clicking "Configure shiki.executablePath".
  {
    const { ext, state } = loadExtensionWithMocks({
      executablePath: 'shiki.exe',
      startBehavior: async () => {
        throw 'Launching server using command shiki.exe failed. Error: spawn shiki.exe ENOENT'
      },
      errorMessageChoice: 'Configure shiki.executablePath',
    })
    await assert.rejects(() => ext.activate({ subscriptions: [] }), /ENOENT/)
    await new Promise(resolve => setImmediate(resolve))

    assert.equal(state.errorMessages.length, 1)
    assert.match(state.errorMessages[0].message, /Shiki CLI \("shiki\.exe"\) was not found/)
    assert.deepEqual(state.errorMessages[0].items, ['Install Shiki (Releases)', 'Configure shiki.executablePath'])
    assert.deepEqual(state.executedCommands, [
      { id: 'workbench.action.openSettings', args: ['shiki.executablePath'] },
    ])
    assert.equal(state.openedExternal.length, 0)
    await ext.deactivate()
  }

  // 3. Windows shell missing-CLI messages ("not recognized" / "cannot find the file").
  {
    const { ext } = loadExtensionWithMocks()
    assert.equal(
      ext._testing.isMissingCliError(new Error("'shiki.exe' is not recognized as an internal or external command")),
      true,
    )
    assert.equal(
      ext._testing.isMissingCliError(new Error('The system cannot find the file specified.')),
      true,
    )
  }
})

test('non-ENOENT CLI errors (EACCES, EPERM, ENOEXEC) preserve error details and are not misclassified as missing', async () => {
  const cases = [
    {
      label: 'EACCES',
      error: Object.assign(new Error('spawn /opt/shiki EACCES'), { code: 'EACCES' }),
      pattern: /EACCES/,
    },
    {
      label: 'EPERM',
      error: Object.assign(new Error('spawn /opt/shiki EPERM'), { code: 'EPERM' }),
      pattern: /EPERM/,
    },
    {
      label: 'ENOEXEC',
      error: Object.assign(new Error('spawn /opt/shiki ENOEXEC'), { code: 'ENOEXEC' }),
      pattern: /ENOEXEC/,
    },
    {
      label: 'vscode-languageclient string EACCES',
      error: 'Launching server using command /opt/shiki failed. Error: spawn /opt/shiki EACCES',
      pattern: /EACCES/,
    },
    {
      label: 'invalid executable format',
      error: new Error('Exec format error'),
      pattern: /Exec format error/,
    },
  ]

  for (const { label, error, pattern } of cases) {
    const { ext, state } = loadExtensionWithMocks({
      executablePath: '/opt/shiki',
      startBehavior: async () => {
        throw error
      },
      errorMessageChoice: 'Configure shiki.executablePath',
    })
    assert.equal(ext._testing.isMissingCliError(error), false, `${label} must not be classified as missing CLI`)
    await assert.rejects(() => ext.activate({ subscriptions: [] }))
    await new Promise(resolve => setImmediate(resolve))

    assert.equal(state.errorMessages.length, 1, label)
    const { message, items } = state.errorMessages[0]
    assert.doesNotMatch(message, /was not found/i, `${label} must not falsely claim binary was not found`)
    assert.match(message, pattern, `${label} must preserve underlying error details`)
    assert.deepEqual(items, ['Configure shiki.executablePath'], `${label} should offer Configure shiki.executablePath`)
    assert.deepEqual(state.executedCommands, [
      { id: 'workbench.action.openSettings', args: ['shiki.executablePath'] },
    ])
    await ext.deactivate()
  }
})

test('automatic LSP restart failure after successful activation surfaces actionable guidance and stays bounded', async () => {
  const { ext, state } = loadExtensionWithMocks({
    executablePath: 'shiki',
    startBehavior: async (_lc, attempt) => {
      if (attempt === 1) return
      const err = new Error('spawn shiki ENOENT')
      err.code = 'ENOENT'
      throw err
    },
    errorMessageChoice: 'Install Shiki (Releases)',
  })

  await ext.activate({ subscriptions: [] })
  assert.equal(state.errorMessages.length, 0, 'initial activation succeeded without errors')

  const lc = state.languageClients[0]
  const closeResult = await lc.simulateConnectionClosed()
  await new Promise(resolve => setImmediate(resolve))

  assert.equal(closeResult.action, CloseAction.Restart)
  assert.equal(lc.startCount, 2)
  assert.equal(state.errorMessages.length, 1, 'failed automatic restart must surface actionable prompt')
  assert.match(state.errorMessages[0].message, /Shiki CLI.*was not found/i)
  assert.deepEqual(state.errorMessages[0].items, ['Install Shiki (Releases)', 'Configure shiki.executablePath'])
  assert.deepEqual(state.openedExternal, ['https://github.com/ks250206/shiki-lang/releases'])

  // initializationFailedHandler must return false (never infinite re-initialization) and surface prompt.
  const retry = lc.clientOptions.initializationFailedHandler(new Error('initialize failed: EACCES'))
  assert.equal(retry, false)
  assert.equal(state.errorMessages.length, 1, 'same start cycle must not emit duplicate prompt')

  // Repeated crashes within 3 minutes must stop restarting after MAX_LSP_RESTART_COUNT.
  let now = 1_000
  const bounded = ext._testing.createBoundedErrorHandler(() => 'shiki', 2, 180_000, () => (now += 1_000))
  assert.equal(bounded.closed().action, CloseAction.Restart)
  assert.equal(bounded.closed().action, CloseAction.Restart)
  const stopped = bounded.closed()
  assert.equal(stopped.action, CloseAction.DoNotRestart)
  assert.equal(stopped.handled, true)
  assert.equal(state.errorMessages.length, 2)
  assert.match(state.errorMessages[1].message, /crashed 3 times/i)

  await ext.deactivate()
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

test('grammar highlights prefix and postfix await as keywords', () => {
  const grammar = require('../syntaxes/shiki.tmLanguage.json')
  // The first rule that matches at a position wins, as in TextMate.
  const scope = (line, at) => grammar.patterns.find(rule => {
    if (!rule.match) return false
    const found = new RegExp(rule.match, 'y')
    found.lastIndex = at
    return found.test(line)
  })?.name
  for (const line of ['fetch(1).await?.go()', '  .await', 'await fetch(1)?', 'items().await[0]']) {
    assert.equal(scope(line, line.indexOf('await')), 'keyword.control', line)
  }
  assert.notEqual(scope('x.awaited', 2), 'keyword.control')
})
