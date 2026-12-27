const path = require('node:path')

function guideTopic(code, message) {
  if (/^SHK-(E|R0(09|10|11))/.test(code)) return 'effects'
  if (code === 'SHK-T007') return 'traits'
  if (/^SHK-(T012|R004|K)/.test(code)) return 'contracts'
  if (/^SHK-(T014|B00[45])/.test(code) || /@budget|@no_alloc/.test(message)) return 'performance'
  if (code === 'SHK-R003' || /@test|@bench/.test(message)) return 'testing'
  // Other diagnostics open the searchable list.
  return undefined
}

function guideItems(text) {
  return Array.from(text.matchAll(/^  ([a-z][\w-]*)[ \t]+(.+)$/gm),
    ([, label, description]) => ({ label, description }))
}

const keys = ['allocs', 'copy_bytes']

function budgetCompletions(prefix) {
  if (/^[ \t]*(?:@(?:bench|no_alloc)[ \t]+)*@\w*$/.test(prefix.slice(prefix.lastIndexOf('\n') + 1))) {
    return [['budget', 'budget(allocs = ${1:0}, copy_bytes = ${2:0})']]
  }
  const args = /@budget\s*\(([^()]*)$/.exec(prefix)?.[1]
  if (args == null || !/(?:^|,)\s*\w*$/.test(args) || args.includes('//')) return []
  return keys.filter(key => !new RegExp('\\b' + key + '\\s*=').test(args))
    .map(key => [key, key + ' = ${1:0}'])
}

function benchmarks(text) {
  const declarations = /^[ \t]*((?:@(?:bench\b|no_alloc\b|budget\s*\([^)]*\))\s*)+)(?:pub\s+)?fn\s+([\p{ID_Start}_][\p{ID_Continue}]*)\s*\(/gmu
  const result = []
  for (const m of text.replace(/\/\/[^\n]*/g, s => ' '.repeat(s.length)).matchAll(declarations)) {
    if (/@(bench|budget)\b/.test(m[1])) result.push({ name: m[2], offset: m.index })
  }
  return result
}

function budgetReport({ stdout, failed, stderr }) {
  // Preserve 64-bit decimal counters on hosts without JSON.parse context.source.
  let doc
  try {
    doc = JSON.parse(stdout.replace(/("(?:observed|limit)"\s*:\s*)(\d+)/g, '$1"$2"'))
  } catch {
    throw new Error(stderr.trim() || 'Expected JSON output from shiki bench --check-budget.')
  }
  if (doc?.schemaVersion !== 1 || !Array.isArray(doc.benchmarks) || !doc.benchmarks.length) {
    throw new Error(stderr || 'No matching benchmarks in schemaVersion 1 output')
  }
  let exceeded = false
  const lines = doc.benchmarks.map(row => {
    if (!row.budget) return row.name + ' — no @budget'
    const metrics = keys.filter(key => row.budget[key]).map(key => {
      const { passed, observed, limit } = row.budget[key]
      if (typeof passed !== 'boolean' || !/^\d+$/.test(observed) || !/^\d+$/.test(limit)) {
        throw new Error('Invalid @budget result')
      }
      exceeded ||= !passed
      return (passed ? 'PASS ' : 'FAIL ') + key + ' observed ' + observed + ' / limit ' + limit
    })
    if (!metrics.length) throw new Error('Empty @budget result')
    return row.name + ' — ' + metrics.join('  ·  ')
  })
  if (failed && !exceeded) throw new Error(stderr || 'Benchmark execution failed')
  return lines.join('\n')
}

/**
 * @param {typeof import('vscode')} vscode
 * @param {import('vscode').ExtensionContext} context
 * @param {import('vscode').DocumentSelector} selector
 * @param {(args: string[], cwd?: string, token?: import('vscode').CancellationToken) => Promise<{stdout: string, failed: boolean, stderr: string}>} cli
 * @param {(error: Error) => void} reportError
 */
function registerTools(vscode, context, selector, cli, reportError) {
  const { commands, languages, window, workspace } = vscode
  const output = window.createOutputChannel('Shiki Budgets')
  let checkingBudget = false
  const quickFix = vscode.CodeActionKind.QuickFix
  const guarded = handler => async (...args) => {
    try {
      if (workspace.isTrusted) return await handler(...args)
    } catch (error) {
      reportError(error)
    }
  }

  context.subscriptions.push(output,
    workspace.registerTextDocumentContentProvider('shiki-guide', {
      async provideTextDocumentContent(uri) {
        const [, lang, topic] = uri.path.split('/')
        if (!/^(en|ja)$/.test(lang) || !/^[a-z][\w-]*$/.test(topic)) throw new Error('Invalid guide page')
        return (await cli(['guide', topic, '--lang', lang])).stdout
      },
    }),
    commands.registerCommand('shiki.guide', guarded(async topic => {
      const preference = workspace.getConfiguration('shiki').get('guide.language', 'auto')
      const lang = preference === 'auto' ? (vscode.env.language.startsWith('ja') ? 'ja' : 'en') : preference
      if (!topic) {
        const items = guideItems((await cli(['guide', 'list', '--lang', lang])).stdout)
        if (!items.length) throw new Error('No topics returned by shiki guide list')
        topic = (await window.showQuickPick(items, { matchOnDescription: true, title: 'Shiki Guide' }))?.label
      }
      if (!topic) return
      const uri = vscode.Uri.parse('shiki-guide:/' + lang + '/' + topic)
      return window.showTextDocument(await workspace.openTextDocument(uri), { preview: true })
    })),
    languages.registerCodeActionsProvider(selector, {
      provideCodeActions(_doc, _range, { diagnostics }) {
        const actions = []
        for (const d of diagnostics) {
          const code = typeof d.code === 'object' ? d.code.value : d.code
          if (typeof code !== 'string' || !/^SHK-[A-Z]\d+$/.test(code)) continue
          const topic = guideTopic(code, d.message)
          const title = 'Shiki Guide: ' + (topic ?? 'Browse topics') + ' (' + code + ')'
          const action = new vscode.CodeAction(title, quickFix)
          action.diagnostics = [d]
          action.command = { title, command: 'shiki.guide', arguments: [topic] }
          actions.push(action)
        }
        return actions
      },
    }, { providedCodeActionKinds: [quickFix] }),
    languages.registerCompletionItemProvider(selector, {
      provideCompletionItems(doc, position) {
        const prefix = doc.getText().slice(0, doc.offsetAt(position))
        return budgetCompletions(prefix).map(([label, snippet]) => {
          const item = new vscode.CompletionItem(label, vscode.CompletionItemKind.Snippet)
          item.insertText = new vscode.SnippetString(snippet)
          return item
        })
      },
    }, '@', '(', ','),
    languages.registerCodeLensProvider({ language: 'shiki', scheme: 'file' }, {
      provideCodeLenses(doc) {
        return benchmarks(doc.getText()).map(({ name, offset }) => {
          const start = doc.positionAt(offset)
          return new vscode.CodeLens(new vscode.Range(start, start), {
            command: 'shiki.checkBudget', title: 'Check budget · ' + name,
            tooltip: 'Run Native benchmarks with names containing ' + name,
            arguments: [doc.uri, doc.version, name],
          })
        })
      },
    }),
    commands.registerCommand('shiki.checkBudget', guarded(async (uri, version, name) => {
      if (checkingBudget) {
        output.show(true)
        return
      }
      const doc = workspace.textDocuments.find(d => d.uri.toString() === uri.toString())
      if (!doc || uri.scheme !== 'file' || doc.languageId !== 'shiki' || doc.isDirty ||
          version !== doc.version || !benchmarks(doc.getText()).some(b => b.name === name)) {
        throw new Error('Save the local Shiki document and click its current budget lens.')
      }
      checkingBudget = true
      try {
        output.show(true)
        output.appendLine('Checking ' + path.basename(uri.fsPath) + ' · filter ' + name)
        await window.withProgress({
          location: vscode.ProgressLocation.Notification,
          title: 'Shiki: Checking budget for ' + name, cancellable: true,
        }, async (_progress, token) => {
          if (token.isCancellationRequested) return
          try {
            const result = await cli(['bench', uri.fsPath, '--target', 'native', '--filter', name,
              '--check-budget', '--json'], path.dirname(uri.fsPath), token)
            if (!token.isCancellationRequested) output.appendLine(budgetReport(result))
          } catch (error) {
            if (!token.isCancellationRequested) throw error
          }
          if (token.isCancellationRequested) output.appendLine('Budget check cancelled.')
        })
      } finally {
        checkingBudget = false
      }
    })),
  )
}

module.exports = { registerTools, guideTopic, guideItems, budgetCompletions, benchmarks, budgetReport }
