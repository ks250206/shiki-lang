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
    await fs.writeFile(file, 'fn double(n:Int)->Int{n*2}\nfn main(){let x=double(21)}\n')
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
    console.log('Shiki extension: definition, hover, completion, diagnostics and format on save passed')
  } finally {
    await fs.rm(dir, {recursive: true, force: true})
  }
}
