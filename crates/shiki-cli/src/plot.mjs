// Shared by Playground and the offline Notebook export. Inputs are numeric
// series and plain text only. No HTML, SVG markup or user-supplied URLs.
const colors = ['#126b70', '#c04c25', '#5843a3', '#884599', '#8b6606', '#3266b1', '#0072B2', '#D55E00', '#009E73', '#CC79A7', '#E69F00', '#000000']
const color = i => colors[i % colors.length]
const kinds = ['line', 'scatter', 'bar', 'histogram']
const label = s => typeof s === 'string' && s.length <= 512
const axis = a => a && label(a.label) && Number.isInteger(a.intervals) &&
  a.intervals >= 1 && a.intervals <= 12 && Number.isFinite(a.high - a.low) &&
  Number.isFinite(a.low) && Number.isFinite(a.high) && a.low !== a.high
// low maps to the left or bottom edge; low > high reverses the axis.
const inside = (a, v) => v >= Math.min(a.low, a.high) && v <= Math.max(a.low, a.high)

export function readPlot(text) {
  if (typeof text !== 'string' || text.length > 2097152 || !text.includes('"shiki_plot"')) return null
  try {
    const f = JSON.parse(text)
    if (f?.shiki_plot === 2) return publication(f) ? f : null
    if (f?.shiki_plot !== 1 || !label(f.title) || !Array.isArray(f.panels) ||
        !f.panels.length || f.panels.length > 12) return null
    for (const p of f.panels) {
      if (!axis(p.x) || !axis(p.y) || !Array.isArray(p.series) ||
          !p.series.length || p.series.length > 128) return null
      for (const k of ['x', 'y']) {
        const log = p['log_' + k]
        if (log !== undefined && typeof log !== 'boolean') return null
        const a = p[k]
        if (log && (!(a.low > 0) || !(a.high > 0) || Math.log(a.high) === Math.log(a.low))) return null
      }
      let bins
      for (const s of p.series) {
        if (!label(s.name) || !kinds.includes(s.kind) || !Array.isArray(s.x) || !Array.isArray(s.y) ||
            s.x.length !== s.y.length || s.x.length > 262144) return null
        // Series with gaps or clipping carry their visible polylines (ADR 0388).
        if (s.paths === undefined ? !s.x.length : !polylines(p, s.paths)) return null
        // values holds the heights of bars, which a limit may have cut.
        if (s.values !== undefined && (!Array.isArray(s.values) || (s.values.length && s.values.length !== s.x.length) ||
            s.values.some(v => !Number.isFinite(v)))) return null
        for (const k of ['x','y']) {
          const unit = k + '_unit'
          if (!label(s[unit]) || s[unit] !== p.series[0][unit] ||
              s[k].some(v => !Number.isFinite(v) || !inside(p[k], v))) return null
        }
        if (s.kind === 'histogram' && s.x.length) {
          const e = s.edges
          if (!Array.isArray(e) || e.length !== s.x.length + 1 || e.length > 1025 ||
              e.some((v,i) => !Number.isFinite(v) || !inside(p.x, v) ||
                  (i && v <= e[i-1]) || (bins && v !== bins[i])) ||
              (bins && e.length !== bins.length)) return null
          bins = e
        }
        // Gaps alone also set paths, so only the clip flag lifts the baseline.
        if (s.clip !== undefined && typeof s.clip !== 'boolean') return null
        if (isBar(s) && !s.clip && !inside(p.y, 0)) return null
      }
    }
    return f
  } catch { return null }
}

function polylines(p, paths) {
  return Array.isArray(paths) && paths.every(run => Array.isArray(run) && run.length === 2 &&
    run.every(Array.isArray) && run[0].length === run[1].length && run[0].length > 1 &&
    run[0].every((v, i) => Number.isFinite(v) && Number.isFinite(run[1][i]) && inside(p.x, v) && inside(p.y, run[1][i])))
}

const heights = s => s.values?.length ? s.values : s.y
function isBar(s) { return s.kind === 'bar' || s.kind === 'histogram' }
function node(parent, tag, text, css) {
  const el = document.createElement(tag)
  if (text !== null) el.textContent = text
  if (css) el.style.cssText = css
  parent.append(el)
  return el
}
function svg(parent, tag, attrs = {}, text = '') {
  const el = document.createElementNS('http://www.w3.org/2000/svg', tag)
  for (const [key, value] of Object.entries(attrs)) el.setAttribute(key, value)
  if (text) el.textContent = text
  parent.append(el)
  return el
}
const format = n => Number(n.toPrecision(6)).toString()
const clamp = (n, min, max) => Math.max(min, Math.min(n,max))
function button(parent, text, run) {
  const b = node(parent,'button',text,'background:white;color:#163c43;border:1px solid #b8ccc9;border-radius:6px;padding:5px 10px;font:inherit;cursor:pointer;min-height:32px')
  b.type = 'button'
  b.onclick = run
  return b
}
const row = 'display:flex;gap:6px;align-items:center;flex-wrap:wrap;font-size:13px;line-height:1.4'
const ink = '#203746'

export function renderPlot(parent, fig) {
  const box = node(parent,'section',null,'padding:12px;background:#fffefa;color:#203746;font:15px/1.5 system-ui,sans-serif;overflow-wrap:anywhere')
  box.className = 'shiki-figure'
  if (fig.shiki_plot === 2) return drawPublication(box, fig)
  node(box,'strong',fig.title,'display:block;font-size:19px;margin:0 0 10px')
  const nav = node(box,'div',null,row)
  let zoom = 1, offsetX = 0, offsetY = 0
  const views = []
  const redraw = () => {
    const limit = (zoom - 1) / 2
    offsetX = clamp(offsetX,-limit,limit)
    offsetY = clamp(offsetY,-limit,limit)
    scale.textContent = Math.round(100 * zoom) + '%'
    for (const view of views) view.draw()
  }
  const change = factor => {
    const old = zoom
    zoom = clamp(zoom * factor,1,16)
    offsetX *= zoom / old
    offsetY *= zoom / old
    redraw()
  }
  button(nav,'−',()=>change(0.5)).setAttribute('aria-label','縮小')
  const scale = node(nav,'output','100%','min-width:4em;text-align:center')
  button(nav,'＋',()=>change(2)).setAttribute('aria-label','拡大')
  button(nav,'リセット',()=>{ zoom = 1; redraw() })
  const save = button(nav,'PNG に保存',()=>download(fig,views,save))
  const readout = node(box,'output','点や棒を選んで値を確認。拡大後はドラッグか矢印キーで移動できます。','display:block;background:#e2f1ef;padding:8px 10px;border-radius:6px;margin:10px 0;font-size:13px;color:#16585a')
  readout.setAttribute('aria-live','polite')
  for (const panel of fig.panels) {
    const legend = node(box,'div',null,row)
    const visible = panel.series.map(()=>true)
    const chart = svg(box,'svg',{viewBox:'0 0 580 302',width:'100%',tabindex:0,'aria-label':panel.y.label + ' / ' + panel.x.label})
    chart.style.cssText = 'display:block;width:100%;height:auto;touch-action:pan-y;user-select:none;overflow:hidden;font:15px system-ui,sans-serif'
    const show = (s,i) => {
      readout.textContent = s.name + '　' + panel.x.label + ' ' + format(s.x[i]) + '　' + panel.y.label + ' ' + format(heights(s)[i])
    }
    let width, W, H
    function draw() {
      const compact = chart.getBoundingClientRect().width < 440
      width = compact ? 340 : 580
      const X = compact ? 51 : 71, Y = compact ? 32 : 40
      W = width - X - (compact ? 21 : 26)
      H = compact ? 150 : 201
      chart.setAttribute('viewBox', '0 0 '+width+' '+(Y+H+61))
      chart.style.fontSize = compact ? '14px' : '15px'
      chart.replaceChildren()
      chart.style.touchAction = zoom === 1 ? 'pan-y' : 'none'
      chart.style.cursor = zoom > 1 ? 'grab' : 'default'
      const txt = (x,y,t,anchor='middle') => svg(chart,'text',{x,y,fill:ink,'text-anchor':anchor},t)
      txt(12,23,panel.y.label,'start').setAttribute('font-weight','600')
      txt(X + W/2,Y+H+51,panel.x.label)
      for (const k of ['x','y']) {
        const a = panel[k]
        const horizontal = k === 'x'
        const offset = horizontal ? offsetX : -offsetY
        for (let i=0; i<=a.intervals; i++) {
          const u=i/a.intervals
          const t = clamp((u - 0.5 - offset)/zoom + 0.5,0,1)
          const v = t === 0 ? a.low : t === 1 ? a.high : panel['log_' + k]
            ? Math.exp(Math.log(a.low) + (Math.log(a.high) - Math.log(a.low)) * t)
            : a.low + (a.high - a.low) * t
          const x=X+W*u, y=Y+H*(1-u)
          const line = horizontal ? {x1:x,y1:Y,x2:x,y2:Y+H} : {x1:X,y1:y,x2:X+W,y2:y}
          svg(chart,'line',{...line,stroke:'#dce4e4'})
          const digit = !panel['log_' + k] && Math.abs(v) < Math.abs(a.high-a.low)*1e-12 ? '0' : format(v)
          const stride = Math.ceil(a.intervals / (horizontal ? (compact ? 5 : 8) : 8))
          if (i !== a.intervals && (i % stride || a.intervals-i < stride)) continue
          if (horizontal) txt(x,Y+H+21,digit)
          else txt(X-9,y+5,digit,'end')
        }
      }
      const plot = svg(chart,'svg',{x:X-8,y:Y-7,width:W+16,height:H+14,overflow:'hidden'})
      const pos = (a,v,log) => {
        const scale = log ? Math.log : x => x
        return ((scale(v)-scale(a.low))/(scale(a.high)-scale(a.low))-0.5)*zoom + 0.5
      }
      const px = v=>8 + W*(pos(panel.x,v,panel.log_x)+offsetX)
      const py = v=>7 + H*(1-pos(panel.y,v,panel.log_y)+offsetY)
      const bars = panel.series.filter(s => s.kind === 'bar')
      const histograms = panel.series.filter(s => s.kind === 'histogram')
      panel.series.forEach((s,j)=>{
        if (!visible[j]) return
        const c=color(j), base=py(clamp(0,Math.min(panel.y.low,panel.y.high),Math.max(panel.y.low,panel.y.high)))
        if (s.kind==='line') for (const [xs,ys] of s.paths || [[s.x,s.y]]) svg(plot,'polyline',{points:xs.map((v,i)=>px(v)+','+py(ys[i])).join(' '),stroke:c,'stroke-width':2.6,fill:'none'})
        s.x.forEach((v,i)=>{
          const x=px(v), y=py(s.y[i])
          let point
          if (isBar(s)) {
            const hist = s.kind === 'histogram'
            const group = hist ? histograms : bars
            const start = hist ? px(s.edges[i]) : x-8
            const step = (hist ? px(s.edges[i+1])-start : 16) / group.length
            const left = start + group.indexOf(s)*step
            const width = hist ? Math.abs(step) : step - Math.min(1, step/2)
            point=svg(plot,'rect',{x:hist && step < 0 ? left+step : left,y:Math.min(y,base),width,height:Math.max(1,Math.abs(y-base)),fill:c,rx:1})
          } else point=svg(plot,'circle',{cx:x,cy:y,r:s.kind==='line'?4:6,fill:c,stroke:'white','stroke-width':1.5})
          point.setAttribute('tabindex','0')
          point.setAttribute('aria-label',s.name+' '+format(v)+' / '+format(heights(s)[i]))
          point.style.cursor='crosshair'
          point.onpointerenter=point.onfocus=point.onclick=()=>show(s,i)
        })
      })
    }
    panel.series.forEach((s,i)=>{
      const b=button(legend,'● '+s.name,()=>{
        visible[i]=!visible[i]
        b.style.opacity=visible[i]?'1':'.55'
        b.setAttribute('aria-pressed',String(visible[i]))
        draw()
      })
      b.setAttribute('aria-pressed','true')
      b.style.color=color(i)
    })
    let drag
    chart.onpointerdown=e=>{
      if (zoom===1 || e.button!==0) return
      drag={x:e.clientX,y:e.clientY,ox:offsetX,oy:offsetY}
      chart.setPointerCapture(e.pointerId)
    }
    chart.onpointermove=e=>{
      if (!drag) return
      const ratio = width/chart.getBoundingClientRect().width
      offsetX=drag.ox+(e.clientX-drag.x)*ratio/W
      offsetY=drag.oy+(e.clientY-drag.y)*ratio/H
      redraw()
    }
    chart.onlostpointercapture=chart.onpointerup=chart.onpointercancel=()=>{drag=null}
    chart.onkeydown=e=>{
      const dir = {ArrowLeft:[1,0],ArrowRight:[-1,0],ArrowUp:[0,1],ArrowDown:[0,-1]}[e.key]
      if (!dir || zoom===1) return
      e.preventDefault()
      offsetX+=dir[0]*0.1
      offsetY+=dir[1]*0.1
      redraw()
    }
    views.push({draw,chart,visible})
  }
  redraw()
  if (typeof ResizeObserver !== 'undefined') {
    let width = box.clientWidth
    const observer = new ResizeObserver(()=>{
      if (!box.isConnected) { observer.disconnect(); return }
      if (box.clientWidth === width) return
      width = box.clientWidth
      redraw()
    })
    observer.observe(box)
  }
}

function download(fig,views,save) {
  const root=document.createElementNS('http://www.w3.org/2000/svg','svg')
  const gaps=fig.panels.map(p=>Math.floor((p.series.length-1)/3)*22)
  const height=52+views.length*344+gaps.reduce((s,g)=>s+g,0)
  root.setAttribute('viewBox','0 0 580 '+height)
  root.setAttribute('width','1160')
  root.setAttribute('height',height*2)
  svg(root,'rect',{width:580,height,fill:'#fffefa'})
  svg(root,'text',{x:14,y:32,fill:ink,'font-size':20,'font-family':'sans-serif'},fig.title)
  let y=52
  views.forEach(({chart,visible},index)=>{
    fig.panels[index].series.forEach((s,i)=>{
      if (visible[i]) svg(root,'text',{x:14+184*(i%3),y:y+15+22*Math.floor(i/3),fill:color(i),'font-size':14,'font-family':'sans-serif'},'● '+s.name)
    })
    const copy=chart.cloneNode(true)
    copy.style.removeProperty('width')
    copy.style.removeProperty('height')
    copy.setAttribute('width',580)
    copy.setAttribute('height',302)
    copy.setAttribute('y',y+24+gaps[index])
    y+=344+gaps[index]
    root.append(copy)
  })
  const url=URL.createObjectURL(new Blob([new XMLSerializer().serializeToString(root)],{type:'image/svg+xml'}))
  const img=new Image()
  img.onload=()=>{
    URL.revokeObjectURL(url)
    const canvas=document.createElement('canvas')
    canvas.width=1160
    canvas.height=height*2
    canvas.getContext('2d').drawImage(img,0,0)
    const a=document.createElement('a')
    a.href=canvas.toDataURL('image/png')
    a.download='shiki.png'
    a.click()
  }
  img.onerror=()=>{ URL.revokeObjectURL(url); save.textContent='PNG 出力エラー' }
  img.src=url
}

// The CLI export passes the richer Notebook renderer (ADR 0101) as `render`.
export function renderNotebook(parent,book,render) {
  if (render) return render(parent,book)
  for (const cell of book.cells) {
    const section=node(parent,'section',null,'margin-bottom:24px')
    node(section,'h2',cell.name + ' · ' + cell.status,'font-size:16px')
    const fig=readPlot(cell.value)
    if (fig) renderPlot(section,fig)
    else if (cell.value!==null) node(section,'pre',cell.value,'white-space:pre-wrap;overflow-wrap:anywhere')
    if (cell.stdout) node(section,'pre',cell.stdout,'white-space:pre-wrap;overflow-wrap:anywhere')
  }
}

// The same point coordinates and text runs as the CLI. This is a closed list
// of primitives: no attributes, CSS, markup or resource URLs come from JSON.
const strokes = {solid:'none', dash:'4 2', dot:'1 2', 'dash-dot':'4 2 1 2'}
const within = (x,min,max) => Number.isFinite(x) && x>=min && x<=max
function publication(fig) {
  if (!label(fig.title) || !within(fig.width_mm,25,500) || !within(fig.height_mm,25,500) ||
      !label(fig.font) || !fig.font.trim() || fig.font.length>80 || !/^[\p{L}\p{N} -]+$/u.test(fig.font) ||
      !Array.isArray(fig.shapes) || !within(fig.shapes.length,1,16384)) return false
  return fig.shapes.every(shape=>{
    if (!shape || Object.keys(shape).length !== 1) return false
    if (Array.isArray(shape.Path) && shape.Path.length===6) {
      const [role,d,c,width,dash,alpha]=shape.Path
      return label(role) && /^[a-z-]{1,32}$/.test(role) &&
        typeof d==='string' && /^[MLHVAZ0-9 .,-]+$/.test(d) &&
        typeof c==='string' && /^#[0-9a-f]{6}$/i.test(c) && within(width,0,8) &&
        typeof dash==='string' && Object.hasOwn(strokes,dash) && within(alpha,0,1)
    }
    if (!Array.isArray(shape.Text) || shape.Text.length!==7) return false
    const [x,y,parts,size,anchor,angle,bold]=shape.Text
    return within(x,-4096,4096) && within(y,-4096,4096) && within(size,1,48) &&
      ['start','middle','end'].includes(anchor) && [0,90,-90].includes(angle) && typeof bold==='boolean' &&
      Array.isArray(parts) && parts.length<=256 && parts.every(p=>Array.isArray(p) && p.length===2 &&
        label(p[0]) && [-1,0,1].includes(p[1]))
  })
}

function drawPublication(box, fig) {
  const w=fig.width_mm, h=fig.height_mm, pt=72/25.4
  const chart=svg(box,'svg',{width:w+'mm',height:h+'mm',viewBox:'0 0 '+w*pt+' '+h*pt,
    'font-family':fig.font,fill:'#202020',role:'img','aria-label':fig.title})
  chart.style.cssText='display:block;max-width:100%;height:auto;margin:auto'
  svg(chart,'title',{},fig.title)
  for (const shape of fig.shapes) {
    if (shape.Path) {
      const [role,d,c,width,dash,opacity]=shape.Path
      const attrs=width===0 ? {fill:c} : {stroke:c,'stroke-width':width,'stroke-dasharray':strokes[dash],fill:'none'}
      svg(chart,'path',{class:role,d,opacity,...attrs})
    } else {
      const [x,y,parts,size,anchor,angle,bold]=shape.Text
      const el=svg(chart,'text',{transform:'translate('+x+' '+y+') rotate('+angle+')','text-anchor':anchor,
        'font-size':size,'font-weight':bold?'bold':'normal'})
      for (const [part,shift] of parts) {
        if (!shift) el.append(document.createTextNode(part))
        else svg(el,'tspan',{'baseline-shift':shift===1?'super':'sub','font-size':'70%'},part)
      }
    }
  }
}
