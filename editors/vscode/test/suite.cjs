const vscode = require('vscode')
const assert = require('node:assert/strict')
const fs = require('node:fs/promises')
const path = require('node:path')
const os = require('node:os')
const { setTimeout: wait } = require('node:timers/promises')

exports.run = async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'shiki test-'))
  const file = path.join(dir, 'main.shiki')
  try {
    // The test host uses a dedicated profile and can inherit a GUI-only PATH.
    const binary = process.platform === 'win32' ? 'shiki.exe' : 'shiki'
    const cli = path.resolve(__dirname, '../../../target/debug', binary)
    await fs.access(cli)
    await vscode.workspace.getConfiguration('shiki').update('executablePath', cli, vscode.ConfigurationTarget.Global)
    await vscode.workspace.getConfiguration('shiki').update('cowCodeLens', true, vscode.ConfigurationTarget.Global)
    await fs.writeFile(file, [
      'fn double(n:Int)->Int{n*2}',
      'fn main(){let x=double(21)',
      ' let xs = [x]',
      ' let ys = xs.push(',
      '   2',
      ' )',
      ' assert xs.len() + ys.len() == 3',
      '}',
      '',
    ].join('\n'))
    const doc = await vscode.workspace.openTextDocument(file)
    assert.equal(doc.languageId, 'shiki')
    const editor = await vscode.window.showTextDocument(doc)
    await vscode.extensions.getExtension('ks250206.shiki-lang').activate()
    const query = (method, pos) => vscode.commands.executeCommand('vscode.execute' + method + 'Provider', doc.uri, pos)
    const call = new vscode.Position(1, 19)
    const definitions = await query('Definition', call)
    assert.equal(definitions[0].range.start.line, 0)
    const hover = await query('Hover', call)
    assert.match(hover[0].contents[0].value, /Int/)
    const completions = await query('CompletionItem', new vscode.Position(1, 10))
    assert.ok(completions.items.some(item => item.label === 'double'))
    const lenses = await vscode.commands.executeCommand('vscode.executeCodeLensProvider', doc.uri)
    const copy = lenses.find(lens => lens.command?.title.includes('SHK-B005'))
    assert.ok(copy)
    assert.equal(copy.range.start.line, 3)
    assert.equal(copy.range.end.line, 3)
    const idx = doc.getText().indexOf('21')
    await editor.edit(e => e.replace(new vscode.Range(doc.positionAt(idx), doc.positionAt(idx + 2)), 'false'))
    for (let i = 0; i < 60 && !vscode.languages.getDiagnostics(doc.uri).length; i++) await wait(100)
    assert.equal(vscode.languages.getDiagnostics(doc.uri)[0]?.code, 'SHK-T001')
    await editor.edit(e => e.replace(new vscode.Range(doc.positionAt(idx), doc.positionAt(idx + 5)), '20'))
    for (let i = 0; i < 60 && vscode.languages.getDiagnostics(doc.uri).length; i++) await wait(100)
    assert.equal(vscode.languages.getDiagnostics(doc.uri).length, 0)
    assert.equal(vscode.workspace.getConfiguration('editor', doc).get('formatOnSave'), true)
    // The workbench registers save participants after extension host startup.
    await wait(4000)
    assert.ok(await doc.save())
    assert.match(await fs.readFile(file, 'utf8'), /let x = double\(20\)/)
    const run = (...args) => require('node:child_process').execFileSync(cli, args, { cwd: dir })
    run('new', 'math', '--lib')
    run('publish', 'math', '--registry', 'store')
    run('new', 'app')
    await fs.appendFile(path.join(dir, 'app', 'shiki.toml'), 'math = "0.1"\n')
    run('lock', 'app', '--registry', 'store')
    const app = path.join(dir, 'app', 'src', 'main.shiki')
    await fs.writeFile(app, 'import math\nfn main() { let x = math.double(21) }')
    const pkg = await vscode.workspace.openTextDocument(app)
    await vscode.window.showTextDocument(pkg)
    const pos = pkg.positionAt(pkg.getText().indexOf('double'))
    const [def] = await vscode.commands.executeCommand('vscode.executeDefinitionProvider', pkg.uri, pos)
    assert.equal(def.uri.scheme, 'shiki-source')
    const library = await vscode.workspace.openTextDocument(def.uri)
    assert.match(library.getText(), /pub fn double/)
    const book = path.join(dir, 'book.shiki')
    await fs.writeFile(book, 'fn base() -> Int { 20 }\nfn answer() -> Int { base() * 2 + 2 }\n')
    const url = await vscode.commands.executeCommand('shiki.openNotebook', vscode.Uri.file(book))
    assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/\?token=[0-9a-f]{64}$/)
    const token = new URL(url).searchParams.get('token')
    const state = await (await fetch(new URL('/api/state', url), {headers: {'X-Shiki-Token': token}})).json()
    assert.equal(state.cells.find(c => c.name === 'answer').value, '42')
    await vscode.commands.executeCommand('shiki.stopNotebooks')
    const untitled = await vscode.workspace.openTextDocument({
      language: 'shiki',
      content: 'fn main() { let x: Bool = 42; assert x }\n',
    })
    assert.equal(untitled.uri.scheme, 'untitled')
    await vscode.window.showTextDocument(untitled)
    for (let i = 0; i < 60 && !vscode.languages.getDiagnostics(untitled.uri).length; i++) await wait(100)
    assert.equal(vscode.languages.getDiagnostics(untitled.uri)[0]?.code, 'SHK-T001')
    const actions = await vscode.commands.executeCommand('vscode.executeCodeActionProvider',
      untitled.uri, vscode.languages.getDiagnostics(untitled.uri)[0].range)
    const guide = actions.find(action => action.command?.command === 'shiki.guide')
    assert.ok(guide)
    assert.match(guide.title, /Browse topics/)
    assert.ok(!guide.command.arguments?.[0])
    // The picker is interactive. Open one of its topics directly.
    await vscode.commands.executeCommand('shiki.guide', 'effects')
    const page = vscode.window.activeTextEditor.document
    assert.equal(page.uri.scheme, 'shiki-guide')
    assert.match(page.getText(), /^effects\s/)
    const bench = path.join(dir, 'bench.shiki')
    await fs.writeFile(bench, '@bench\n@budget(allocs = 0)\nfn scalar() {}\n')
    const budget = await vscode.workspace.openTextDocument(bench)
    const budgetLenses = await vscode.commands.executeCommand('vscode.executeCodeLensProvider', budget.uri)
    assert.ok(budgetLenses.some(lens => lens.command?.command === 'shiki.checkBudget'))
    const keys = await vscode.commands.executeCommand('vscode.executeCompletionItemProvider',
      budget.uri, new vscode.Position(1, 8))
    assert.ok(keys.items.some(item => item.label === 'copy_bytes'))
    await vscode.window.showTextDocument(untitled)
    const untitledNotebook = await vscode.commands.executeCommand('shiki.openNotebook', untitled.uri)
    assert.equal(untitledNotebook, undefined)
    console.log('Shiki extension: untitled LSP diagnostics and notebook file-only guard passed')
    console.log('Shiki extension: notebook server passed')
    console.log('Shiki extension: verified registry definition passed')
    console.log('Shiki extension: definition, hover, completion, diagnostics and format on save passed')
  } finally {
    await fs.rm(dir, {recursive: true, force: true})
  }
}
