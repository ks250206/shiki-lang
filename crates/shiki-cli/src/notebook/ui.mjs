// Browser UI of `shiki notebook serve` and the rich part of the offline
// `shiki notebook FILE --html` export (ADR 0101). Untrusted text reaches the
// DOM only through textContent, form values and attributes of a closed set of
// elements; nothing is parsed as HTML. Images load from data: URIs only.

function nbEl(parent, tag, text, cls) {
  const el = document.createElement(tag)
  if (text !== null && text !== undefined) el.textContent = text
  if (cls) el.className = cls
  if (parent) parent.append(el)
  return el
}

const safeHref = url => /^(https?:|mailto:)/i.test(url) || url.startsWith('#')

function nbInline(parent, text) {
  const pattern = /(`+)([\s\S]*?)\1|\*\*([^*]+)\*\*|__([^_]+)__|\*([^*\s][^*]*)\*|_([^_\s][^_]*)_|\[([^\]]+)\]\(([^)\s]+)\)/g
  let last = 0
  for (const m of text.matchAll(pattern)) {
    if (m.index > last) parent.append(document.createTextNode(text.slice(last, m.index)))
    last = m.index + m[0].length
    if (m[1]) nbEl(parent, 'code', m[2])
    else if (m[3] || m[4]) nbInline(nbEl(parent, 'strong'), m[3] || m[4])
    else if (m[5] || m[6]) nbInline(nbEl(parent, 'em'), m[5] || m[6])
    else if (safeHref(m[8])) {
      const a = nbEl(parent, 'a')
      a.href = m[8]
      a.rel = 'noopener noreferrer'
      a.target = '_blank'
      nbInline(a, m[7])
    } else nbInline(parent, m[7])
  }
  if (last < text.length) parent.append(document.createTextNode(text.slice(last)))
}

/// Quotes nested deeper than this render as plain text, so a cell cannot
/// make the page recurse without bound.
const NB_QUOTE_DEPTH = 8

/// CommonMark subset: headings, paragraphs, lists, quotes, rules and fenced
/// code. Raw HTML stays literal text.
export function renderMarkdown(parent, text, depth = 0) {
  const box = nbEl(parent, 'div', null, 'nb-doc')
  const lines = String(text).split(/\r?\n/)
  let i = 0
  const paragraph = []
  const flush = () => {
    if (paragraph.length) nbInline(nbEl(box, 'p'), paragraph.join(' '))
    paragraph.length = 0
  }
  while (i < lines.length) {
    const line = lines[i]
    const t = line.trim()
    let m
    if (!t) { flush(); i++ }
    else if (t.startsWith('```')) {
      flush()
      const code = []
      i++
      while (i < lines.length && !lines[i].trim().startsWith('```')) code.push(lines[i++])
      i++
      nbEl(nbEl(box, 'pre'), 'code', code.join('\n'))
    } else if ((m = /^(#{1,6})\s+(.*)$/.exec(t))) {
      flush()
      nbInline(nbEl(box, 'h' + m[1].length), m[2].replace(/\s+#+$/, ''))
      i++
    } else if (/^(-{3,}|\*{3,}|_{3,})$/.test(t)) { flush(); nbEl(box, 'hr'); i++ }
    else if (t.startsWith('>')) {
      flush()
      const quote = []
      while (i < lines.length && lines[i].trim().startsWith('>')) quote.push(lines[i++].trim().replace(/^>\s?/, ''))
      if (depth < NB_QUOTE_DEPTH) renderMarkdown(nbEl(box, 'blockquote'), quote.join('\n'), depth + 1)
      else nbInline(nbEl(box, 'p'), quote.join(' '))
    } else if (/^([-*+]|\d+[.)])\s+/.test(t)) {
      flush()
      const ordered = /^\d/.test(t)
      const list = nbEl(box, ordered ? 'ol' : 'ul')
      while (i < lines.length && /^([-*+]|\d+[.)])\s+/.test(lines[i].trim()) && /^\d/.test(lines[i].trim()) === ordered) {
        nbInline(nbEl(list, 'li'), lines[i++].trim().replace(/^([-*+]|\d+[.)])\s+/, ''))
      }
    } else { paragraph.push(t); i++ }
  }
  flush()
  return box
}

function parseJson(text) {
  if (typeof text !== 'string' || !text.trimStart().startsWith('{') || text.length > 4194304) return null
  try { return JSON.parse(text) } catch { return null }
}

const base64 = /^[A-Za-z0-9+/=\s]*$/
function nbImage(parent, src, alt) {
  const img = nbEl(parent, 'img', null, 'nb-image')
  img.alt = alt
  img.src = src
  return img
}
const svgUri = markup => 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(markup)

function renderTable(parent, columns, rows) {
  const box = nbEl(parent, 'div', null, 'nb-table')
  const filter = nbEl(box, 'input')
  filter.type = 'search'
  filter.placeholder = 'Filter rows'
  filter.setAttribute('aria-label', 'Filter rows')
  const meta = nbEl(box, 'div', null, 'nb-meta')
  const table = nbEl(box, 'table')
  const head = nbEl(nbEl(table, 'thead'), 'tr')
  const body = nbEl(table, 'tbody')
  let order = rows.map((_, i) => i)
  let sort = {column: -1, up: true}
  const limit = 500
  const draw = () => {
    body.replaceChildren()
    const needle = (filter.value || '').toLowerCase()
    const shown = order.filter(i => !needle || rows[i].some(v => String(v).toLowerCase().includes(needle)))
    for (const i of shown.slice(0, limit)) {
      const tr = nbEl(body, 'tr')
      for (const v of rows[i]) nbEl(tr, 'td', String(v))
    }
    meta.textContent = shown.length + ' / ' + rows.length + ' rows' + (shown.length > limit ? ' (first ' + limit + ' shown)' : '')
  }
  columns.forEach((name, c) => {
    const b = nbEl(nbEl(head, 'th'), 'button', String(name))
    b.title = 'Sort'
    b.onclick = () => {
      sort = {column: c, up: sort.column === c ? !sort.up : true}
      const key = v => (v !== '' && Number.isFinite(Number(v))) ? Number(v) : String(v)
      order = rows.map((_, i) => i).sort((x, y) => {
        const a = key(rows[x][c]), b2 = key(rows[y][c])
        const r = typeof a === 'number' && typeof b2 === 'number' ? a - b2 : String(a).localeCompare(String(b2))
        return sort.up ? r : -r
      })
      draw()
    }
  })
  filter.oninput = draw
  draw()
}

/// Show a cell value: plot, table, image, Markdown or text.
export function renderValue(parent, value) {
  if (value === null || value === undefined) return
  const fig = readPlot(value)
  if (fig) return renderPlot(parent, fig)
  const v = parseJson(value)
  if (v && v.shiki_table === 1 && Array.isArray(v.columns) && Array.isArray(v.rows) &&
      v.rows.every(r => Array.isArray(r) && r.length === v.columns.length)) {
    return renderTable(parent, v.columns, v.rows)
  }
  if (v && v.shiki_image === 1 && typeof v.data === 'string') {
    if (v.mime === 'image/svg+xml') return nbImage(parent, svgUri(v.data), 'SVG image')
    if (v.mime === 'image/png' && base64.test(v.data)) return nbImage(parent, 'data:image/png;base64,' + v.data.replace(/\s/g, ''), 'PNG image')
  }
  if (v && v.shiki_markdown === 1 && typeof v.text === 'string') return renderMarkdown(parent, v.text)
  const uri = /^data:image\/(png|jpeg|gif|webp);base64,([A-Za-z0-9+/=\s]*)$/.exec(value)
  if (uri) return nbImage(parent, value, uri[1].toUpperCase() + ' image')
  if (value.trimStart().startsWith('<svg')) return nbImage(parent, svgUri(value), 'SVG image')
  nbEl(parent, 'pre', value)
}

function renderOutput(parent, cell) {
  if (!cell) return
  if (cell.error) nbEl(parent, 'pre', cell.error, 'nb-error')
  if (cell.type !== 'Unit') renderValue(parent, cell.value)
  if (cell.stdout) nbEl(parent, 'pre', cell.stdout)
}

/// Offline export: documentation, Markdown cells and outputs in file order.
export function renderBook(parent, book) {
  const byName = new Map(book.cells.map(c => [c.name, c]))
  const segments = book.segments || book.cells.map(c => ({kind: 'cell', name: c.name}))
  for (const s of segments) {
    if (s.kind === 'markdown') { if (s.markdown) renderMarkdown(parent, s.markdown); continue }
    if (s.kind !== 'cell') continue
    const cell = byName.get(s.name)
    const section = nbEl(parent, 'section', null)
    section.style.cssText = 'margin-bottom:24px'
    if (s.doc) renderMarkdown(section, s.doc)
    if (!cell) continue
    const h = nbEl(section, 'h2', cell.name + ' · ' + cell.status)
    h.style.fontSize = '16px'
    renderOutput(section, cell)
  }
}

function widgetControl(row, w, send) {
  const id = 'w' + Math.random().toString(36).slice(2)
  const label = nbEl(row.labels, 'label', w.label)
  label.htmlFor = id
  const cellBox = nbEl(row.labels, 'div')
  let input
  let read
  if (w.kind === 'select') {
    input = nbEl(cellBox, 'select')
    for (const option of w.options) nbEl(input, 'option', option).value = option
    read = () => input.value
  } else {
    input = nbEl(cellBox, 'input')
    if (w.kind === 'checkbox') { input.type = 'checkbox'; read = () => input.checked }
    else if (w.kind === 'text') { input.type = 'text'; input.maxLength = 4096; read = () => input.value }
    else {
      input.type = w.kind === 'slider' || w.kind === 'range' ? 'range' : 'number'
      if (w.min !== null) input.min = w.min
      if (w.max !== null) input.max = w.max
      input.step = w.kind === 'number' ? 'any' : (w.step || 1)
      const integer = w.kind === 'slider' || w.kind === 'integer'
      read = () => integer ? Math.round(Number(input.value)) : Number(input.value)
    }
  }
  input.id = id
  const shown = input.type === 'range' ? nbEl(cellBox, 'output') : null
  const set = value => {
    if (w.kind === 'checkbox') input.checked = value
    else input.value = value
    if (shown) shown.textContent = String(value)
  }
  set(w.value)
  let timer
  const commit = () => { clearTimeout(timer); send(read()) }
  if (input.type === 'range') {
    input.oninput = () => { shown.textContent = String(read()); clearTimeout(timer); timer = setTimeout(commit, 120) }
  }
  input.onchange = commit
  return {input, set}
}

/// The interactive notebook. State comes from the JSON API only.
export function startNotebook(root, {token, app}) {
  history.replaceState(null, '', location.pathname)
  let state = null
  let shape = ''
  let busy = false
  let editors = []
  let localConflict = false
  let keptDom = false
  const views = new Map()
  const api = async (method, path, body) => {
    busy = true
    try {
      const res = await fetch(path, {
        method, headers: {'X-Shiki-Token': token, 'Content-Type': 'application/json'},
        body: body === undefined ? undefined : JSON.stringify(body),
        cache: 'no-store', credentials: 'omit',
      })
      const data = await res.json()
      if (!res.ok) throw new Error(data.error || res.statusText)
      return data
    } finally { busy = false }
  }
  const act = async (method, path, body, opts) => {
    try { apply(await api(method, path, body), opts) } catch (e) { notice(e.message) }
  }
  const collectDrafts = () => editors
    .filter(area => area.value !== area.dataset.orig)
    .map(area => ({
      index: Number(area.dataset.index),
      kind: area.dataset.kind,
      name: area.dataset.name || null,
      orig: area.dataset.orig,
      value: area.value,
      focused: document.activeElement === area,
      selection: [area.selectionStart, area.selectionEnd],
    }))
  const commitDrafts = async () => {
    if (keptDom) {
      keptDom = false
      await act('POST', '/api/source', {source: editors.map(a => a.value).join('')}, {discardDrafts: true})
      return
    }
    for (const area of [...editors]) {
      if (area.value !== area.dataset.orig) await area.commit()
    }
  }
  let banner = null
  const notice = message => {
    if (!banner) return
    banner.textContent = message || ''
    banner.hidden = !message
  }

  root.replaceChildren()
  if (app) root.classList.add('nb-app')
  const bar = nbEl(root, 'header', null, 'nb-bar')
  const title = nbEl(bar, 'h1', 'Shiki Notebook')
  const meta = nbEl(bar, 'span', '', 'nb-meta')
  if (!app) {
    nbEl(bar, 'button', 'Run all').onclick = async () => { await commitDrafts(); await act('POST', '/api/run', {force: true}) }
    nbEl(bar, 'button', 'Save').onclick = async () => { await commitDrafts(); await act('POST', '/api/save', {}) }
  }
  banner = nbEl(root, 'div', '', 'nb-banner')
  banner.hidden = true
  const conflict = nbEl(root, 'div', null, 'nb-banner')
  conflict.hidden = true
  nbEl(conflict, 'span', 'The file changed on disk while this page has unsaved edits. ')
  nbEl(conflict, 'button', 'Reload from disk').onclick = () => {
    localConflict = false
    keptDom = false
    act('POST', '/api/reload', {}, {discardDrafts: true})
  }
  nbEl(conflict, 'button', 'Overwrite with my version').onclick = async () => {
    localConflict = false
    await commitDrafts()
    await act('POST', '/api/save', {force: true})
  }
  const list = nbEl(root, 'div')

  const insertTemplate = kind => {
    const names = new Set((state?.segments || []).map(s => s.name))
    let n = 1
    while (names.has('cell' + n)) n++
    return kind === 'markdown' ? '//! New text\n' : 'fn cell' + n + '() -> Int {\n  0\n}\n'
  }
  const adder = index => {
    const row = nbEl(list, 'div', null, 'nb-add')
    nbEl(row, 'button', '+ Cell').onclick = () => act('POST', '/api/edit', {op: 'insert', index, text: insertTemplate('cell')})
    nbEl(row, 'button', '+ Markdown').onclick = () => act('POST', '/api/edit', {op: 'insert', index, text: insertTemplate('markdown')})
  }

  const editor = (box, index, seg, draft) => {
    const text = seg.text
    const value = draft ? draft.value : text
    const area = nbEl(box, 'textarea', null, 'nb-code')
    area.value = value
    area.spellcheck = false
    area.dataset.index = String(index)
    area.dataset.orig = text
    area.dataset.kind = seg.kind
    if (seg.name) area.dataset.name = seg.name
    area.rows = Math.min(30, Math.max(2, value.split('\n').length))
    const commit = () => area.value !== area.dataset.orig
      ? act('POST', '/api/edit', {op: 'replace', index, text: area.value})
      : Promise.resolve()
    area.onchange = commit
    area.commit = commit
    area.onkeydown = e => {
      if (e.key === 'Tab' && !e.shiftKey) {
        e.preventDefault()
        area.setRangeText('  ', area.selectionStart, area.selectionEnd, 'end')
      } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
        e.preventDefault()
        if (area.value !== area.dataset.orig) commit()
        else act('POST', '/api/run', {force: true})
      }
    }
    editors.push(area)
    return area
  }

  const tools = (head, index, count) => {
    const move = (to, text) => {
      const b = nbEl(head, 'button', text)
      b.disabled = to < 0 || to >= count
      b.onclick = () => act('POST', '/api/edit', {op: 'move', from: index, to})
    }
    move(index - 1, '↑')
    move(index + 1, '↓')
    const del = nbEl(head, 'button', '✕')
    del.title = 'Delete'
    del.onclick = () => confirm('Delete this cell?') && act('POST', '/api/edit', {op: 'delete', index})
  }

  const fillCell = (view, cell) => {
    const key = JSON.stringify([cell?.status, cell?.value, cell?.stdout, cell?.error, cell?.type])
    if (view.status) {
      view.status.textContent = cell ? cell.status : 'not run'
      view.status.className = 'nb-status ' + (cell ? cell.status : '')
    }
    if (view.approve) {
      view.approve.box.hidden = !cell?.requiresApproval
      view.approve.input.checked = (state.approved || []).includes(view.name)
    }
    const specs = JSON.stringify((cell?.widgets || []).map(w => [w.kind, w.label, w.min, w.max, w.step, w.options]))
    if (specs !== view.specs) {
      view.specs = specs
      view.widgets.replaceChildren()
      view.controls = new Map()
      for (const w of cell?.widgets || []) {
        const control = widgetControl({labels: view.widgets}, w, value =>
          act('POST', '/api/widget', {cell: view.name, label: w.label, value}))
        view.controls.set(w.label, control)
      }
    } else {
      for (const w of cell?.widgets || []) {
        const control = view.controls.get(w.label)
        if (control && document.activeElement !== control.input) control.set(w.value)
      }
    }
    if (key !== view.output) {
      view.output = key
      view.out.replaceChildren()
      renderOutput(view.out, cell)
    }
  }

  const build = (restored = new Map(), focusedTarget = null) => {
    const focus = focusedTarget ? String(focusedTarget.index) : document.activeElement?.dataset?.index
    const selection = focusedTarget ? focusedTarget.selection
      : (focus !== undefined ? [document.activeElement.selectionStart, document.activeElement.selectionEnd] : null)
    list.replaceChildren()
    views.clear()
    editors = []
    const segments = state.segments
    if (!app) adder(0)
    segments.forEach((s, index) => {
      if (app && s.kind === 'code') return
      const draft = restored.get(index) || null
      const box = nbEl(list, 'section', null, 'nb-segment nb-' + s.kind)
      if (s.kind === 'markdown') {
        if (s.markdown) renderMarkdown(box, s.markdown)
        if (!app) {
          const head = nbEl(box, 'div', null, 'nb-head')
          nbEl(head, 'span', 'Markdown', 'nb-name')
          tools(head, index, segments.length)
          editor(box, index, s, draft)
        }
      } else if (s.kind === 'code') {
        const head = nbEl(box, 'div', null, 'nb-head')
        nbEl(head, 'span', 'Shared declarations', 'nb-name')
        tools(head, index, segments.length)
        editor(box, index, s, draft)
      } else {
        if (s.doc) renderMarkdown(box, s.doc)
        const view = {name: s.name, widgets: null, out: null, specs: null, output: null}
        if (!app) {
          const head = nbEl(box, 'div', null, 'nb-head')
          nbEl(head, 'span', s.name, 'nb-name')
          const approve = nbEl(head, 'label')
          const input = nbEl(approve, 'input')
          input.type = 'checkbox'
          nbEl(approve, 'span', ' allow effects')
          input.onchange = () => act('POST', '/api/approve', {cell: s.name, approved: input.checked})
          view.approve = {box: approve, input}
          view.status = nbEl(head, 'span', '', 'nb-status')
          tools(head, index, segments.length)
          editor(box, index, s, draft)
        }
        view.widgets = nbEl(box, 'div', null, 'nb-widgets')
        view.out = nbEl(box, 'div')
        views.set(s.name, view)
      }
      if (!app) adder(index + 1)
    })
    if (focus !== undefined) {
      const area = editors.find(e => e.dataset.index === focus)
      if (area) { area.focus?.(); if (selection) area.setSelectionRange?.(...selection) }
    }
  }

  const apply = (next, opts = {}) => {
    const drafts = opts.discardDrafts ? [] : collectDrafts()
    const nextShape = JSON.stringify(next.segments)
    let restored = new Map()
    let focusedTarget = null
    let keepDom = false
    if (nextShape !== shape && drafts.length > 0) {
      const used = new Set()
      for (const draft of drafts) {
        let target = -1
        if (draft.kind === 'cell' && draft.name) {
          target = next.segments.findIndex((s, i) => !used.has(i) && s.kind === 'cell' && s.name === draft.name)
        } else if (next.segments[draft.index]?.kind === draft.kind && !used.has(draft.index)) {
          target = draft.index
        }
        if (target < 0) {
          if (opts.fromPoll) {
            keepDom = true
            keptDom = true
            localConflict = true
          }
          break
        }
        used.add(target)
        const serverText = next.segments[target].text
        if (serverText !== draft.value) {
          restored.set(target, draft)
          if (opts.fromPoll && serverText !== draft.orig) localConflict = true
        }
        if (draft.focused) focusedTarget = {index: target, selection: draft.selection}
      }
    }
    state = next
    const hasDrafts = keepDom ? drafts.length > 0 : restored.size > 0
    title.textContent = (next.file || 'Shiki Notebook') + ((next.dirty || hasDrafts) ? ' •' : '')
    document.title = title.textContent + ' — Shiki Notebook'
    const c = next.cache || {}
    meta.textContent = (app ? 'app · ' : '') + 'cache ' + (c.hits || 0) + ' hits / ' + (c.misses || 0) + ' runs'
    notice(next.error || (localConflict && !next.conflict ? 'The file changed on disk while you had unsubmitted edits; your draft was kept in the editor.' : ''))
    conflict.hidden = !(next.conflict || localConflict)
    if (nextShape !== shape && !keepDom) { keptDom = false; shape = nextShape; build(restored, focusedTarget) }
    const byName = new Map(next.cells.map(cell => [cell.name, cell]))
    for (const [name, view] of views) fillCell(view, byName.get(name))
  }

  addEventListener('keydown', async e => {
    if (!app && e.key === 's' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      await commitDrafts()
      await act('POST', '/api/save', {})
    }
  })
  act('GET', '/api/state')
  setInterval(async () => {
    if (busy || !state) return
    try {
      const suffix = !app && collectDrafts().length > 0 ? '?unsaved=1' : ''
      const next = await api('GET', '/api/poll' + suffix)
      if (next.changed) apply(next, {fromPoll: true})
    } catch (e) { notice(e.message) }
  }, 1000)
}
