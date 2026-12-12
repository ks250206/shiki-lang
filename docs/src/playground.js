import { EditorState } from '@codemirror/state'
import { EditorView, keymap, lineNumbers, highlightActiveLine } from '@codemirror/view'
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands'
import { bracketMatching, StreamLanguage } from '@codemirror/language'
import { oneDark } from '@codemirror/theme-one-dark'
import Worker from './playground.worker.js?worker&inline'

const language = StreamLanguage.define({
  startState: () => ({comment: 0}),
  token(stream, state) {
    if (state.comment || stream.match('/*', false)) {
      do {
        if (stream.match('/*')) ++state.comment
        else if (stream.match('*/')) --state.comment
        else stream.next()
      } while (state.comment && !stream.eol())
      return 'comment'
    }
    if (stream.eatSpace()) return null
    if (stream.match('//')) { stream.skipToEnd(); return 'comment' }
    if (stream.match(/^(?:"(?:[^"\\]|\\.)*"?|'(?:[^'\\]|\\.)*'?)/)) return 'string'
    if (stream.match(/^(?:fn|if|else|return|while|match|let|mut|struct|enum|module|pub|import|as|trait|impl|for|in|effects|assert|requires|ensures)\b/)) return 'keyword'
    if (stream.match(/^(?:true|false|result|self)\b|^@test/)) return 'atom'
    if (stream.match(/^\d[\d_]*(?:\.\d+)?/)) return 'number'
    if (stream.match(/^[\p{ID_Start}_][\p{ID_Continue}]*/u)) {
      if (/^[A-Z]/.test(stream.current())) return 'typeName'
      return stream.peek() === '(' ? 'variableName.function' : 'variableName'
    }
    stream.next()
    return null
  },
})

const byId = id => document.getElementById(id)
const samples = JSON.parse(document.querySelector('.playground').dataset.samples)
const select = byId('samples')
const tabs = byId('files')
const status = byId('status')
const output = byId('output')
const jump = byId('jump')
const projects = new Map()
let project, path, active, compilation
const view = new EditorView({parent: byId('editor')})

function message(state, label, text) {
  status.dataset.state = output.dataset.state = state
  status.textContent = label
  output.textContent = text
  jump.hidden = true
}

function finish() {
  if (!active) return
  clearTimeout(active.timer)
  active.worker?.terminate()
  active = null
  byId('run').hidden = byId('check').disabled = false
  byId('stop').hidden = true
}

function resetOutput() {
  finish()
  message('idle', '待機中', '「実行」を押すと、ここに結果が表示されます。')
}

function makeState(name, doc) {
  return EditorState.create({doc, extensions: [
    EditorView.lineWrapping, lineNumbers(), history(), highlightActiveLine(), bracketMatching(), language, oneDark,
    EditorView.contentAttributes.of({'aria-label': name + ' を編集'}),
    keymap.of([
      {key: 'Mod-Enter', run: () => { start('run'); return true }},
      ...defaultKeymap, ...historyKeymap, indentWithTab,
    ]),
    EditorView.updateListener.of(update => {
      if (update.docChanged) resetOutput()
    }),
  ]})
}

function openFile(name) {
  if (path) project.set(path, view.state)
  path = name
  view.setState(project.get(path))
  for (const button of tabs.children) button.setAttribute('aria-pressed', String(button.textContent === path))
}

function choose(key) {
  resetOutput()
  if (path) project.set(path, view.state)
  path = undefined
  const [id, , lesson, files] = samples.find(([id]) => id === key) ?? samples[0]
  select.value = id
  byId('lesson').href = '/' + lesson + '/'
  if (!projects.has(id)) {
    projects.set(id, new Map(Object.entries(files).map(([name, doc]) => [name, makeState(name, doc)])))
  }
  project = projects.get(id)
  tabs.replaceChildren()
  for (const name of project.keys()) {
    const button = document.createElement('button')
    button.textContent = name
    button.onclick = () => openFile(name)
    tabs.append(button)
  }
  openFile('main.shiki')
}

function display({code, stdout, stderr}, mode) {
  finish()
  if (!code) {
    message('success', mode === 'run' ? '実行完了' : '型検査完了',
      mode === 'check' ? '型エラーはありません。' : stdout || '出力はありません。')
    return
  }
  message('error', 'エラー', (stdout || '') + stderr)
  const match = /^(.+\.shiki):(\d+):(\d+):/.exec(stderr)
  if (!match || !project.has(match[1])) return
  const [, name, line, column] = match
  jump.textContent = name + ' の ' + line + ' 行目へ →'
  jump.hidden = false
  jump.onclick = () => {
    openFile(name)
    const row = view.state.doc.line(Number(line))
    const anchor = row.from + [...row.text].slice(0, Number(column) - 1).join('').length
    view.dispatch({selection:{anchor}, scrollIntoView:true})
    view.focus()
  }
}

async function start(mode) {
  if (active) return
  const task = active = {}
  byId('run').hidden = byId('check').disabled = true
  byId('stop').hidden = false
  message('busy', mode === 'check' ? '型検査中' : '実行中', '')
  try {
    compilation ??= fetch('/shiki.wasm').then(async response => {
      if (!response.ok) throw new Error('Wasm load failed')
      return WebAssembly.compile(await response.arrayBuffer())
    })
    const module = await compilation
    if (active !== task) return
    project.set(path, view.state)
    const files = Object.fromEntries([...project].map(([name, state]) => [name, state.doc.toString()]))
    task.worker = new Worker()
    task.worker.onmessage = e => { if (active === task) display(e.data, mode) }
    task.worker.onerror = () => {
      if (active === task) display({code:1, stderr:'実行環境の起動に失敗しました。'}, mode)
    }
    task.timer = setTimeout(() => {
      if (active === task) display({code:1, stderr:'実行時間が 3 秒を超えたため停止しました。'}, mode)
    }, 3000)
    task.worker.postMessage({module, files, mode})
  } catch {
    compilation = null
    if (active === task) display({code:1, stderr:'WebAssembly を読み込めませんでした。再試行してください。'}, mode)
  }
}

select.onchange = () => {
  window.history.replaceState(null, '', '?example=' + select.value)
  choose(select.value)
}
byId('reset').onclick = () => {
  const original = samples.find(([id]) => id === select.value)[3]
  project.set(path, view.state)
  const changed = [...project].some(([name, state]) => original[name] !== state.doc.toString())
  if (changed && !window.confirm('このサンプルの編集を破棄し、元に戻しますか？')) return
  projects.delete(select.value)
  choose(select.value)
}
byId('run').onclick = () => start('run')
byId('check').onclick = () => start('check')
byId('stop').onclick = () => {
  finish()
  message('idle', '停止', '実行を停止しました。')
}
choose(new URLSearchParams(location.search).get('example'))
