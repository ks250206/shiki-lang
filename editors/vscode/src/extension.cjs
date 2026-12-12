const vscode = require('vscode')
const { LanguageClient, TransportKind } = require('vscode-languageclient/node')

let client

exports.activate = async function () {
  const command = vscode.workspace.getConfiguration('shiki').get('executablePath', 'shiki')
  client = new LanguageClient('shiki', 'Shiki', {
    command, args: ['lsp'], transport: TransportKind.stdio,
  }, { documentSelector: [{language: 'shiki', scheme: 'file'}] })
  try {
    await client.start()
  } catch (error) {
    vscode.window.showErrorMessage('Shiki を起動できません。CLI のインストールと shiki.executablePath を確認してください。')
    throw error
  }
}

exports.deactivate = () => client?.stop()
