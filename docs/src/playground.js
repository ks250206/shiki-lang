import {readPlot, renderPlot} from '../../crates/shiki-cli/src/plot.mjs'
import { EditorState } from '@codemirror/state'
import { EditorView, keymap, lineNumbers, highlightActiveLine } from '@codemirror/view'
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands'
import { bracketMatching, StreamLanguage } from '@codemirror/language'
import { autocompletion, closeBrackets, closeBracketsKeymap, completeFromList } from '@codemirror/autocomplete'
import { oneDark } from '@codemirror/theme-one-dark'
import Worker from './playground.worker.js?worker&inline'
import {loadCompiler} from './compiler.mjs'

// Overlap the download and compilation with editor setup and reading time.
// A failed speculative load is retried by the next explicit action.
if (!navigator.connection?.saveData) loadCompiler().catch(() => {})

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
    if (stream.match(/^(?:theorem|axiom|by|exact|apply|trans|rfl|symm|simp|async|await|generator|yield|defer|comptime|macro|fn|type|const|if|else|return|break|continue|while|loop|match|let|mut|(?:affine|linear)(?=\s+(?:struct|enum)\b)|struct|enum|module|pub|import|as|trait|impl|for|in|effect(?=\s+[A-Z]\w*\s*[\[({])|effects|assert|requires|ensures|decreases|invariant|newtype|where)\b/)) return 'keyword'
    if (stream.match(/^(?:true|false|result|self)\b|^@test/)) return 'atom'
    if (stream.match(/^(?:0x[0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+|[0-9][0-9_]*(?:\.[0-9][0-9_]*)?(?:[eE][+-]?[0-9][0-9_]*)?)(?:[iu](?:8|16|32|64|128)|bf16|f(?:16|32|64))?/)) return 'number'
    if (stream.match(/^(?:\*\*|[-+*\/%=|&<>!?^])/)) return 'operator'
    if (stream.match(/^[\p{ID_Start}_][\p{ID_Continue}]*/u)) {
      if (/^[A-Z]/.test(stream.current())) return 'typeName'
      return stream.peek() === '(' ? 'variableName.function' : 'variableName'
    }
    stream.next()
    return null
  },
})

const completions = completeFromList([
  ...'theorem axiom by exact apply trans rfl symm simp async await generator yield defer comptime macro fn type const if else return break continue while match let mut affine linear struct enum module pub import as trait impl for in effect effects assert requires ensures decreases invariant newtype where true false'.split(' ').map(label => ({label, type: 'keyword'})),
  ...'Int I8 I16 I32 I64 I128 U8 U16 U32 U64 U128 F16 BF16 F32 F64 Tensor Quantity Complex Ohm Hertz Volt Ampere Watt Bool Char String Send Sync Option Result Array Map Set Unit Csv Json Regex Bytes Uuid Hash BigInt Rational Decimal Interval'.split(' ').map(label => ({label, type: 'type'})),
  ...'println Some None Ok Err'.split(' ').map(label => ({label, type: 'function'})),
])

const byId = id => document.getElementById(id)
const samples = JSON.parse(document.querySelector('.playground').dataset.samples)
const select = byId('samples')
const tabs = byId('files')
const status = byId('status')
const output = byId('output')
const jump = byId('jump')
const projects = new Map()
let project, path, active, programWorker, notebookWorker, notebookMode
const view = new EditorView({parent: byId('editor')})

function message(state, label, text) {
  status.dataset.state = output.dataset.state = state
  status.textContent = label
  byId('chart-output').replaceChildren()
  byId('book-output').replaceChildren()
  output.hidden = false
  output.textContent = text
  jump.hidden = true
  byId('fill-hole').hidden = true
}

function closeNotebook() {
  notebookWorker?.terminate()
  notebookWorker = null
}

function finish(keepWorker = false) {
  if (!active) return
  clearTimeout(active.timer)
  if (active.worker && !keepWorker) {
    if (active.worker === notebookWorker) closeNotebook()
    else {
      active.worker.terminate()
      programWorker = null
    }
  }
  active = null
  byId('run').hidden = byId('check').disabled = byId('fmt').disabled = false
  byId('stop').hidden = true
}

function resetOutput() {
  finish()
  message('idle', '待機中', notebookMode ? '「再計算」を押すと、セルごとに結果を表示します。' : '「実行」を押すと、ここに結果が表示されます。')
}

function makeState(name, doc) {
  return EditorState.create({doc, extensions: [
    EditorView.lineWrapping, lineNumbers(), history(), highlightActiveLine(), bracketMatching(), language, oneDark,
    closeBrackets(), autocompletion({override: [completions]}),
    EditorView.contentAttributes.of({'aria-label': name + ' を編集'}),
    keymap.of([
      {key: 'Mod-Enter', run: () => { start('run'); return true }},
      {key: 'Shift-Alt-f', run: () => { start('fmt'); return true }},
      ...closeBracketsKeymap, ...defaultKeymap, ...historyKeymap, indentWithTab,
    ]),
    EditorView.updateListener.of(update => {
      if (update.docChanged) resetOutput()
    }),
  ]})
}

function openFile(name) {
  if (active?.mode === 'fmt' && name !== path) resetOutput()
  if (path) project.set(path, view.state)
  path = name
  view.setState(project.get(path))
  for (const button of tabs.children) button.setAttribute('aria-pressed', String(button.textContent === path))
}

function setMode(book) {
  notebookMode = book
  byId('program-mode').setAttribute('aria-pressed', String(!book))
  byId('book-mode').setAttribute('aria-pressed', String(book))
  byId('run-label').textContent = book ? '再計算' : '実行'
  byId('book-help').hidden = !book
  resetOutput()
  closeNotebook()
  programWorker?.terminate()
  programWorker = null
}

function choose(key) {
  setMode(key === 'notebook' || key === 'notebook-plot')
  if (path) project.set(path, view.state)
  path = undefined
  const [id, , lesson, files] = samples.find(([id]) => id === key) ?? samples[0]
  select.value = id
  byId('lesson').href = import.meta.env.BASE_URL + lesson + '/'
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

function display({code, stdout, stderr, cells, fatal}, mode) {
  finish(!fatal)
  if (cells) {
    message('success', cells.length + ' セル', '引数のない関数を追加してください。')
    output.hidden = cells.length > 0
    showCells(cells)
    return
  }
  if (!code && mode === 'fmt') {
    if (view.state.doc.toString() !== stdout) {
      view.dispatch({changes: {from: 0, to: view.state.doc.length, insert: stdout}, userEvent: 'format'})
    }
    message('success', '整形完了', path + ' を整形しました。')
    view.focus()
    return
  }
  if (!code) {
    const figure = mode === 'run' && readPlot(stdout)
    const text = (figure ? '' : stdout || '') + (stderr || '')
    message('success', mode === 'run' ? '実行完了' : '型検査完了',
      mode === 'check' ? '型エラーはありません。' : text || '出力はありません。')
    if (figure) {
      output.hidden = !text
      renderPlot(byId('chart-output'),figure)
    }
    return
  }
  message('error', 'エラー', (stdout || '') + stderr)
  const match = /^(.+\.shiki):(\d+):(\d+):/.exec(stderr)
  if (!match || !project.has(match[1])) return
  const [, name, line, column] = match
  jump.textContent = name + ' の ' + line + ' 行目へ →'
  jump.hidden = false
  const hole = /error\[SHK-H001\]: unfilled hole (\?\S+) expects (.+)/.exec(stderr)
  if (hole) {
    const form = byId('fill-hole')
    const input = byId('replacement')
    const snapshot = project.get(name).doc
    const row = snapshot.line(Number(line))
    const from = row.from + [...row.text].slice(0, Number(column) - 1).join('').length
    const to = from + hole[1].length
    if (snapshot.sliceString(from, to) === hole[1]) {
      byId('expected').textContent = hole[1] + ' に必要な型は ' + hole[2] + ' です'
      input.value = ''
      form.hidden = false
      form.onsubmit = event => {
        event.preventDefault()
        const expr = input.value.trim()
        if (!expr || form.hidden) return
        openFile(name)
        if (view.state.doc !== snapshot) return
        view.dispatch({changes: {from, to, insert: '(' + expr + ')'}})
        start('check')
      }
    }
  }
  jump.onclick = () => {
    openFile(name)
    const row = view.state.doc.line(Number(line))
    const anchor = row.from + [...row.text].slice(0, Number(column) - 1).join('').length
    view.dispatch({selection:{anchor}, scrollIntoView:true})
    view.focus()
  }
}

async function start(mode, approve = []) {
  if (active) return
  if (notebookMode && mode === 'run') mode = 'notebook'
  const task = active = {mode}
  byId('run').hidden = byId('check').disabled = byId('fmt').disabled = true
  byId('stop').hidden = false
  message('busy', mode === 'fmt' ? '整形中' : mode === 'check' ? '型検査中' : '実行中', '')
  try {
    const module = await loadCompiler()
    if (active !== task) return
    project.set(path, view.state)
    const files = Object.fromEntries([...project].map(([name, state]) => [name, state.doc.toString()]))
    task.worker = mode === 'notebook' ? (notebookWorker ??= new Worker()) : (programWorker ??= new Worker())
    task.worker.onmessage = e => { if (active === task) display(e.data, mode) }
    task.worker.onerror = () => {
      if (active === task) display({code:1, fatal: true, stderr:'実行環境の起動に失敗しました。'}, mode)
    }
    const seconds = notebookMode ? 10 : 3
    task.timer = setTimeout(() => {
      if (active === task) display({code:1, fatal: true, stderr:`実行時間が ${seconds} 秒を超えたため停止しました。`}, mode)
    }, seconds * 1000)
    task.worker.postMessage({module, files, mode, target: path, approve, notebookMode})
  } catch {
    if (active === task) display({code:1, fatal: true, stderr:'WebAssembly を読み込めませんでした。再試行してください。'}, mode)
  }
}

byId('program-mode').onclick = () => {
  if (notebookMode) setMode(false)
}
byId('book-mode').onclick = () => {
  if (notebookMode) return
  // Open a working example from the untouched initial project. In any
  // other project, switch how the current source is evaluated in place.
  if (select.value === samples[0][0] && [...project].every(([name, state]) =>
    samples[0][3][name] === (name === path ? view.state : state).doc.toString())) {
    select.value = 'notebook'
    select.onchange()
  } else setMode(true)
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
byId('fmt').onclick = () => start('fmt')
byId('check').onclick = () => start('check')
byId('stop').onclick = () => {
  finish()
  message('idle', '停止', '実行を停止しました。')
}
function decodeSharedCode(encoded) {
  if (!encoded || encoded.length > 24000) return null
  try {
    const b64 = encoded.replace(/-/g, '+').replace(/_/g, '/')
    const pad = b64 + '='.repeat((4 - (b64.length % 4)) % 4)
    const bytes = Uint8Array.from(atob(pad), c => c.charCodeAt(0))
    return new TextDecoder('utf-8', {fatal: true}).decode(bytes)
  } catch {
    return null
  }
}

const initialParams = new URLSearchParams(location.search)
const sharedCode = decodeSharedCode(initialParams.get('code'))
choose(initialParams.get('example'))
if (sharedCode != null && path) {
  const state = makeState(path, sharedCode)
  project.set(path, state)
  view.setState(state)
  message('idle', '待機中', 'リファレンスのコード例を読み込みました。「実行」を押すと結果が表示されます。')
}

function showCells(cells) {
  const host = byId('book-output')
  const labels = {computed: '計算済み', cached: '再利用', approval_required: '承認待ち', blocked: '依存先の承認待ち'}
  const approvals = []
  const add = (parent, tag, text) => {
    const node = document.createElement(tag)
    if (text != null) node.textContent = text
    parent.append(node)
    return node
  }
  for (const cell of cells) {
    const row = add(host, 'section')
    row.className = 'cell'
    row.dataset.status = cell.status
    row.dataset.cell = cell.name
    const title = add(row, 'div')
    title.className = 'cell-heading'
    add(title, 'strong', cell.name + ' · ' + cell.type)
    add(title, 'small', labels[cell.status])
    if (cell.dependencies.length) add(row, 'small', '参照先　' + cell.dependencies.join('、'))
    const figure = readPlot(cell.value)
    if (figure) renderPlot(row, figure)
    else if (cell.value !== null && cell.type !== 'Unit') add(row, 'pre', cell.value)
    if (cell.stdout) add(row, 'pre', cell.stdout)
    if (cell.requiresApproval) {
      const label = add(row, 'label')
      const box = add(label, 'input')
      box.type = 'checkbox'
      box.value = cell.name
      label.append(cell.name + ' の Console 出力を今回だけ許可')
      approvals.push(box)
    }
  }
  if (approvals.length) {
    const button = add(host, 'button', '選択したセルを許可して再計算')
    button.className = 'approve'
    button.disabled = true
    for (const box of approvals) box.onchange = () => {
      button.disabled = !approvals.some(b => b.checked)
    }
    button.onclick = () => start('run', approvals.filter(b => b.checked).map(b => b.value))
  }
}
