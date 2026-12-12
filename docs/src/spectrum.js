import Worker from './playground.worker.js?worker&inline'
import { spectrumFiles } from './spectrum.mjs'

const root = document.querySelector('.spectrum')
const el = name => root.querySelector('#eis-' + name)
const chart = el('chart')
const index = el('index')
const mode = el('mode')
const sample = el('csv').value
const fmt = n => Number(n.toPrecision(5)).toString()
const ink = 'var(--sl-color-text-accent)'
let points, coords, compilation
function svg(tag, attrs, text) {
  const node = document.createElementNS('http://www.w3.org/2000/svg', tag)
  for (const [key,value] of Object.entries(attrs)) node.setAttribute(key, value)
  if (text !== undefined) node.textContent = text
  chart.append(node)
  return node
}

function select(i) {
  index.value = i
  const p = points[i]
  const items = [fmt(p.frequency_hz)+' Hz', 'Re '+fmt(p.real_ohm)+' Ω',
    'Im '+fmt(p.imag_ohm)+' Ω', '|Z| '+fmt(p.magnitude_ohm)+' Ω', fmt(p.phase_deg)+'°']
  el('cursor').replaceChildren(...items.map(item => {
    const span = document.createElement('span')
    span.textContent = item
    return span
  }))
  const marker = chart.querySelector('.marker')
  marker.setAttribute('cx', coords[i][0])
  marker.setAttribute('cy', coords[i][1])
}

function draw() {
  if (!points) return
  chart.replaceChildren()
  const nyquist = mode.value === 'nyquist'
  const phase = mode.value === 'phase'
  const xs = points.map(p => nyquist ? p.real_ohm : Math.log10(p.frequency_hz))
  const ys = points.map(p => nyquist ? p.nyquist_y_ohm : phase ? p.phase_deg : Math.log10(p.magnitude_ohm))
  const left = 86, top = 40, width = 430, height = 214
  const range = values => {
    const lo = Math.min(...values), hi = Math.max(...values)
    return [lo/2+hi/2, hi-lo || Math.abs(lo)*.1 || 1]
  }
  const [mx,dx] = range(xs), [my,dy] = range(ys)
  let sx = dx * 1.12, sy = dy * 1.12
  if (nyquist) {
    const unit = Math.max(sx / width, sy / height)
    sx = unit * width
    sy = unit * height
  }
  if (!Number.isFinite(sx+sy) || !sx || !sy) throw new Error('グラフの表示範囲を超えました。')
  const x = a => left + width * (.5+(a-mx)/sx)
  const y = b => top + height * (.5-(b-my)/sy)
  const label = (x,y,s,anchor='middle') => svg('text',{x,y,'font-size':15,fill:'currentColor','text-anchor':anchor},s)
  function tick(v,log) {
    if (log) v = 10 ** v
    return Number.isFinite(v) ? Number(v.toPrecision(3)).toString() : ''
  }
  const grid = {stroke:'currentColor','stroke-opacity':.16}
  // Choose simple steps in display coordinates, including base-10 exponents.
  function ticks(center, span) {
    const unit = 10 ** Math.floor(Math.log10(span/4))
    const step = [1,2,2.5,5,10].map(n => n*unit).find(n => n >= span/5)
    if (!step) return [center]
    const start = Math.ceil((center-span/2)/step)
    return Array.from({length:6},(_,i)=>(start+i)*step).filter(n => n <= center+span/2)
  }
  for (const a of ticks(mx,sx)) {
    const u = x(a)
    svg('line',{x1:u,x2:u,y1:top,y2:top+height,...grid})
    label(u,top+height+24,tick(a,!nyquist))
  }
  for (const b of ticks(my,sy)) {
    const v = y(b)
    svg('line',{x1:left,x2:left+width,y1:v,y2:v,...grid})
    label(left-9,v+5,tick(b,!nyquist && !phase),'end')
  }
  const yTitle = nyquist ? '−Im Z  (Ω)' : phase ? '位相  (°)' : '|Z|  (Ω)   ·   log'
  const xTitle = nyquist ? 'Re Z  (Ω)' : '周波数  (Hz)   ·   log'
  label(left,20,yTitle,'start')
  label(left+width/2,311,xTitle)
  chart.setAttribute('aria-label',mode.selectedOptions[0].text+'　'+xTitle+' / '+yTitle)
  coords = xs.map((a,i) => [x(a),y(ys[i])])
  svg('polyline',{points:coords.join(' '),fill:'none',stroke:ink,'stroke-width':2})
  for (const [cx,cy] of coords) svg('circle',{cx,cy,r:4,stroke:ink,fill:'var(--sl-color-bg)','stroke-width':2})
  svg('circle',{class:'marker',r:7,fill:ink,stroke:'var(--sl-color-bg)','stroke-width':2})
  select(+index.value)
}

function show(report) {
  points = report.points
  index.max = points.length-1
  index.value = Math.floor((points.length-1)/2)
  el('fit').replaceChildren()
  const f = report.fit
  if (f) {
    for (const [name,value,unit] of [['直列抵抗',f.series_ohm,'Ω'],['並列抵抗',f.parallel_ohm,'Ω'],
      ['静電容量',f.capacitance_f*1e6,'μF'],['ピーク',f.peak_hz,'Hz'],['残差 RMS',f.rms_ohm,'Ω']]) {
      const tile = document.createElement('div')
      const number = document.createElement('strong')
      number.textContent = Number(value.toPrecision(name === '残差 RMS' ? 3 : 5))+' '+unit
      tile.append(name,number)
      el('fit').append(tile)
    }
  }
  draw()
  el('result').hidden = false
  el('status').textContent = points.length+' 点を解析しました。スライダーで測定点を選べます。'
}

function fail(error) {
  points = null
  el('result').hidden = true
  el('status').textContent = error.message
}
async function analyze() {
  const controls = ['run','reset','rc','csv'].map(el)
  controls.forEach(c => c.disabled = true)
  el('status').textContent = 'Shiki で解析中…'
  let worker, timer
  try {
    const files = spectrumFiles(root.dataset.source,el('csv').value,el('rc').checked)
    compilation ??= fetch(import.meta.env.BASE_URL+'shiki.wasm').then(async r => {
      if (!r.ok) throw new Error('Shiki を読み込めませんでした。')
      return WebAssembly.compile(await r.arrayBuffer())
    }).catch(e => { compilation = null; throw e })
    const module = await compilation
    const result = await new Promise((resolve,reject) => {
      worker = new Worker()
      timer = setTimeout(() => reject(new Error('解析時間が上限を超えました。')), 5000)
      worker.onmessage = e => resolve(e.data)
      worker.onerror = () => reject(new Error('解析処理を開始できませんでした。'))
      worker.postMessage({module, files, mode:'run'})
    })
    if (result.code || !result.stdout.startsWith('{')) throw new Error(result.stderr || result.stdout)
    show(JSON.parse(result.stdout))
  } catch(e) {
    fail(e)
  } finally {
    clearTimeout(timer)
    worker?.terminate()
    controls.forEach(c => c.disabled = false)
  }
}

chart.addEventListener('pointermove',e => {
  if (!points || e.pointerType==='touch') return
  const loc = new DOMPoint(e.clientX,e.clientY).matrixTransform(chart.getScreenCTM().inverse())
  const distances = coords.map(([x,y]) => Math.hypot(x-loc.x,y-loc.y))
  select(distances.indexOf(Math.min(...distances)))
})
mode.addEventListener('change',() => { try { draw() } catch(e) { fail(e) } })
index.addEventListener('input',() => select(+index.value))
el('run').addEventListener('click',analyze)
el('reset').addEventListener('click',() => {
  el('csv').value = sample
  el('rc').checked = true
  mode.value = 'nyquist'
  analyze()
})
analyze()
