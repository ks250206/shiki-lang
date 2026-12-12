import { svg } from './chart.js'
import { runReport } from './analysis-worker.js'
import { trainingFiles } from './training.mjs'

const root = document.querySelector('.training')
const el = key => root.querySelector('#train-' + key)
const rate = el('rate'), step = el('step'), chart = el('chart')
let report, timer, revision = 0

function draw() {
  el('epoch').textContent = step.value + ' 回'
  if (!report) return
  const {steps, target_ohm, target_v} = report
  const rms = s => Math.sqrt(s.mse) * 1000
  const width = chart.clientWidth
  const end = Math.max(4, Math.ceil(Math.log10(Math.max(...steps.map(rms)))))
  const x = i => 50 + i / 60 * (width - 65)
  const y = r => 164 - (Math.log10(r) - 1) * 148 / (end - 1)
  chart.replaceChildren()
  chart.setAttribute('viewBox',`0 0 ${width} 191`)
  const label = (x,y,text,anchor) => svg(chart,'text',{x,y,'font-size':11,'text-anchor':anchor,fill:'currentColor'},text)
  for (let k=1;k<=end;k++) {
    const v = 10**k, py = y(v)
    label(42,py+4,k > 4 ? '1e'+k : v,'end')
    svg(chart,'line',{x1:x(0),x2:x(60),y1:py,y2:py,stroke:'currentColor',opacity:.22})
  }
  for (let i=0;i<=60;i+=10) label(x(i),184,i,'middle')
  const ref = y(Math.sqrt(report.target_mse) * 1000)
  svg(chart,'line',{x1:x(0),x2:x(60),y1:ref,y2:ref,stroke:'currentColor','stroke-dasharray':'4 3'})
  const ink = 'var(--sl-color-text-accent)'
  svg(chart,'polyline',{points:steps.map(s=>[x(s.epoch),y(rms(s))].join(',')).join(' '),fill:'none',stroke:ink,'stroke-width':2.3})
  const s = steps[+step.value]
  svg(chart,'line',{x1:x(s.epoch),x2:x(s.epoch),y1:10,y2:164,stroke:ink,opacity:.45})
  svg(chart,'circle',{cx:x(s.epoch),cy:y(rms(s)),r:5.5,fill:ink,stroke:'var(--sl-color-bg)','stroke-width':1.5})
  el('ohm').textContent = s.resistance_ohm.toFixed(2)+' Ω'
  el('volts').textContent = s.offset_v.toFixed(3)+' V'
  el('error').textContent = rms(s).toLocaleString('ja-JP',{maximumFractionDigits:2})+' mV'
  el('status').textContent = '最小二乗法の解は '+target_ohm.toFixed(2)+' Ω、切片は '+target_v.toFixed(3)+' V です。'
}

async function calculate(id, eta) {
  try {
    const data = await runReport(trainingFiles(root.dataset.source, eta))
    if (id !== revision) return
    report = data
    el('panel').hidden = false
    draw()
  } catch (error) {
    if (id !== revision) return
    el('panel').hidden = true
    el('status').textContent = error.message
  }
}

function update() {
  clearTimeout(timer)
  report = null
  const eta = +rate.value / 100
  el('eta').textContent = eta.toFixed(2)
  rate.setAttribute('aria-valuetext',eta.toFixed(2))
  el('status').textContent = 'Shiki で学習中…'
  timer = setTimeout(calculate,85,++revision,eta)
}
chart.addEventListener('click',e => {
  const pt = new DOMPoint(e.clientX,e.clientY).matrixTransform(chart.getScreenCTM().inverse())
  step.value = Math.round((pt.x-50)*60/(chart.clientWidth-65))
  draw()
})
rate.addEventListener('input',update)
step.addEventListener('input',draw)
for (const [key,value] of [['slow',5],['reset',30],['fast',105]]) {
  el(key).addEventListener('click',() => { rate.value = value; step.value = 60; update(); draw() })
}
new ResizeObserver(draw).observe(root)
update()
