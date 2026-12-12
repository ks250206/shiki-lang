import { runReport } from './analysis-worker.js'
import { calibrationFiles } from './calibration.mjs'
import { svg } from './chart.js'

const root = document.querySelector('.calibration')
const el = key => root.querySelector('#fit-' + key)
const delta = el('delta')
let revision = 0, timer, report

function axes(chart, ticks) {
  const w = chart.clientWidth, h = chart.clientHeight
  const x = ma => 39 + (w - 58) * ma / 50
  const y = v => h - 23 - (h - 34) * (v - ticks[0]) / (ticks.at(-1) - ticks[0])
  chart.replaceChildren()
  chart.setAttribute('viewBox', `0 0 ${w} ${h}`)
  const label = (x,y,value,anchor) => svg(chart,'text',{
    x,y,'font-size':11,'text-anchor':anchor,fill:'currentColor',
  },value)
  for (const tick of ticks) {
    svg(chart,'line',{x1:x(0)-12,x2:x(50)+12,y1:y(tick),y2:y(tick),stroke:'currentColor',opacity:tick ? .18 : .55})
    label(24,y(tick)+4,tick,'end')
  }
  for (const ma of report.current_ma) label(x(ma),h-5,Math.round(ma),'middle')
  return {x,y}
}

function draw() {
  if (!report) return
  const {current_ma, voltage_v, endpoints, fitted} = report
  const volts = el('voltage'), errors = el('residual')
  const top = axes(volts, [0,1,2,3])
  const peak = Math.max(...[...endpoints.residual_mv, ...fitted.residual_mv].map(Math.abs))
  const scale = Math.max(50, Math.ceil(peak / 50) * 50)
  const bottom = axes(errors, [-scale,0,scale])
  for (const [line, color, offset] of [[endpoints, 'var(--two)', -5], [fitted, 'var(--six)', 5]]) {
    const predicted = i => top.y(voltage_v[i] - line.residual_mv[i] / 1000)
    svg(volts,'line',{
      x1:top.x(0), x2:top.x(50), y1:predicted(0), y2:predicted(5),
      stroke:color, 'stroke-width':2.25, 'stroke-dasharray':offset < 0 ? '6 4' : 'none',
    })
    line.residual_mv.forEach((v,i) => {
      const bar = svg(errors,'rect',{
        x:bottom.x(current_ma[i])+offset-4, y:bottom.y(Math.max(0,v)),
        width:8, height:Math.abs(bottom.y(0)-bottom.y(v)), rx:1.5, fill:color,
      })
      svg(bar,'title',{},`${offset < 0 ? '2 点' : '6 点'} · ${Math.round(current_ma[i])} mA · ${v.toFixed(2)} mV`)
    })
  }
  voltage_v.forEach((v,i) => {
    const dot = svg(volts,'circle',{
      cx:top.x(current_ma[i]), cy:top.y(v), r:i === 5 ? 5.5 : 4.4,
      fill:'var(--ink)',stroke:'var(--sl-color-bg)','stroke-width':1.5,
    })
    svg(dot,'title',{},`${Math.round(current_ma[i])} mA · ${v.toFixed(2)} V`)
  })
}

async function calculate(id, change) {
  try {
    const result = await runReport(calibrationFiles(root.dataset.source, change))
    if (id !== revision) return
    report = result
    for (const name of ['endpoints','fitted']) {
      const model = report[name]
      const [r, v, rms] = el(name).querySelectorAll('td')
      r.textContent = model.resistance_ohm.toFixed(2) + ' Ω'
      v.textContent = model.offset_v.toFixed(3) + ' V'
      rms.textContent = model.rms_mv.toFixed(2) + ' mV'
    }
    el('result').hidden = false
    draw()
    const diff = report.endpoints.rms_mv - report.fitted.rms_mv
    el('status').textContent = '6 点での RMS は両端 2 点より ' + diff.toFixed(2) + ' mV 低下'
  } catch (error) {
    if (id !== revision) return
    report = null
    el('result').hidden = true
    el('status').textContent = error.message
  }
}

function update() {
  clearTimeout(timer)
  const change = Number(delta.value)
  const reading = (2.62 + change / 1000).toFixed(2) + ' V'
  el('reading').textContent = reading
  delta.setAttribute('aria-valuetext', reading)
  el('status').textContent = 'Shiki で推定中…'
  timer = setTimeout(calculate, 85, ++revision, change)
}
delta.addEventListener('input', update)
el('reset').addEventListener('click', () => { delta.value = 0; update() })
el('shift').addEventListener('click', () => { delta.value = 300; update() })
new ResizeObserver(draw).observe(root)
update()
