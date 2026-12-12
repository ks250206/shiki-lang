import { runReport } from './analysis-worker.js'
import { signalFiles } from './fft.mjs'

const root = document.querySelector('.fourier')
const el = key => root.querySelector('#fft-' + key)
const wave = el('wave'), bars = el('bars'), cursor = el('bin')
const ink = 'var(--sl-color-text-accent)'
const highlight = 'var(--sl-color-orange-high)'
let report, revision = 0, timer

function svg(parent, tag, attrs, text) {
  const node = document.createElementNS('http://www.w3.org/2000/svg', tag)
  for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value)
  if (text !== undefined) node.textContent = text
  parent.append(node)
  return node
}

function axes(chart, xmin, xmax, ymin, ymax, unit) {
  const width = Math.max(240, chart.clientWidth)
  const left = 29, right = width - 24
  const x = n => left + (right-left)*(n-xmin)/(xmax-xmin)
  const y = v => 116 - (v-ymin)*104/(ymax-ymin)
  chart.replaceChildren()
  chart.setAttribute('viewBox', `0 0 ${width} 145`)
  const label = (x,y,value,anchor) => svg(chart,'text',{
    x,y,'text-anchor':anchor,fill:'currentColor','font-size':11,
  },value)
  for (const value of [ymin,(ymax+ymin)/2,ymax]) {
    svg(chart,'line',{x1:left,x2:right,y1:y(value),y2:y(value),stroke:'currentColor',opacity:.22})
    label(left-5, y(value)+4,value,'end')
  }
  const ticks = width < 400 ? 4 : 8
  for (let i = 0; i <= ticks; i++) {
    const n = xmin + (xmax-xmin)*i/ticks
    label(x(n),135,n+(i===ticks?' '+unit:''),'middle')
  }
  return {x,y}
}

function select(i) {
  if (!report) return
  cursor.value = i
  const bin = report.bins[i]
  el('bin-label').textContent = bin.frequency_hz + ' Hz · ' + bin.amplitude_v.toFixed(3) + ' V'
  const marker = bars.querySelector('.cursor-line')
  marker.setAttribute('transform', 'translate(' + bars.querySelectorAll('rect')[i].dataset.center + ' 0)')
}

function draw() {
  if (!report) return
  const {input_v,windowed_v,bins,hann} = report
  const time = axes(wave,0,1,-2,2,'s')
  function trace(values, opacity) {
    svg(wave,'polyline',{
      points:values.map((v,i) => [time.x(i/values.length),time.y(v)]).join(' '),
      stroke:ink,'stroke-width':1.7,opacity,fill:'none','stroke-linejoin':'round',
    })
  }
  trace(input_v,hann ? .27 : 1)
  if (hann) trace(windowed_v,1)
  el('legend').textContent = hann ? '薄線は元の電圧、濃線は窓適用後（V）' : '電圧（V）'
  const {x,y} = axes(bars,0,64,0,1.2,'Hz')
  const w = Math.max(1,(x(1)-x(0))*.76)
  for (const b of bins) {
    const center = x(b.frequency_hz)
    svg(bars,'rect',{
      'data-center':center,x:center-w/2,y:y(b.amplitude_v),width:w,
      height:y(0)-y(b.amplitude_v),fill:ink,rx:Math.min(w/2,1.3),
    })
  }
  svg(bars,'line',{class:'cursor-line',x1:0,x2:0,y1:8,y2:118,stroke:highlight,'stroke-width':1.6,'stroke-dasharray':'4 3'})
  select(+cursor.value)
}

async function calculate(id, hz, volts, hann) {
  try {
    const data = await runReport(signalFiles(root.dataset.source, hz, volts, hann))
    if (id !== revision) return
    report = {...data,hann}
    cursor.value = Math.round(hz)
    el('plots').hidden = false
    draw()
    el('status').textContent = '128 点 · 周波数間隔 1 Hz · 逆変換の最大誤差 ' + data.max_error_v.toExponential(2).replace('e-', 'e‑') + '\u00a0V'
  } catch (error) {
    if (id !== revision) return
    report = null
    el('plots').hidden = true
    el('status').textContent = error.message
  }
}

function update() {
  clearTimeout(timer)
  const hz = +el('hz').value, volts = +el('volts').value
  el('hz-label').textContent = hz + ' Hz'
  el('volts-label').textContent = volts.toFixed(2) + ' V'
  el('status').textContent = 'Shiki で解析中…'
  timer = setTimeout(calculate, 85, ++revision, hz, volts, el('hann').checked)
}
for (const key of ['hz','volts','hann']) el(key).addEventListener('input',update)
cursor.addEventListener('input',() => select(+cursor.value))
bars.addEventListener('click',e => {
  if (!report) return
  const point = new DOMPoint(e.clientX,e.clientY).matrixTransform(bars.getScreenCTM().inverse())
  const distances = Array.from(bars.querySelectorAll('rect'), r => Math.abs(point.x - Number(r.dataset.center)))
  select(distances.indexOf(Math.min(...distances)))
})
el('offset').addEventListener('click',() => { el('hz').value = 24.5; update() })
el('reset').addEventListener('click',() => {
  el('hz').value = 24
  el('volts').value = .5
  el('hann').checked = false
  update()
})
new ResizeObserver(draw).observe(root)
update()
