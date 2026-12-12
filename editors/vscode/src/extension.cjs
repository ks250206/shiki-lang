const vscode = require('vscode')
const { LanguageClient, TransportKind } = require('vscode-languageclient/node')

let client

exports.activate = async function (context) {
  const command = vscode.workspace.getConfiguration('shiki').get('executablePath', 'shiki')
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

exports.deactivate = () => client?.stop()
