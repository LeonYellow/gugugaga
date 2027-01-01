/** Windows WebView2 surface runtime for `gugugaga-kit`. */
import { symbolSvg } from './icons'

type WinWebview = {
  postMessage: (msg: unknown) => void
  addEventListener: (ev: string, fn: (e: { data: unknown }) => void) => void
}
type LookSpec = {
  bg?: string
  hv?: string
  pr?: string
  bd?: string
  r?: number
  op?: number
  sh?: boolean
  fade?: boolean
  cl?: boolean
}
type ActsSpec = {
  ck?: boolean
  mn?: boolean
  hv?: boolean
  dg?: boolean
  md?: boolean
  dp?: boolean
  wh?: boolean
  sc?: boolean
  sw?: boolean
  mw?: boolean
  th?: boolean
  cu?: string
}
type SpanSpec = {
  t?: string
  c?: string
  bg?: string
  wt?: number
  mo?: boolean
  it?: boolean
  ul?: boolean
  st?: boolean
  lk?: string
}
type RichParaSpec = {
  sz: number
  lh: number
  wt: number
  in?: number
  ab?: number
  al?: string
  cd?: string
  mg?: { bk?: string }
  mk?: string
  sp?: SpanSpec[]
}
type ListRowSpec = {
  i: number
  k: string | number
  y?: number
  h?: number
  n?: SurfaceNode
}
type ListSpec = {
  h?: number
  fix?: boolean
  st?: number | null
  from?: number
  rows?: ListRowSpec[]
}
type SketchStrokeSpec = {
  k: string
  pts?: number[][]
  at?: [number, number]
  a?: [number, number]
  b?: [number, number]
  c?: string
  w?: number
  r?: number
  t?: string
  sz?: number
}
type SurfaceNode = {
  id: number | string
  k: string
  key?: string
  name?: string
  hint?: string
  st?: Record<string, unknown>
  lk?: LookSpec
  ac?: ActsSpec
  ch?: SurfaceNode[]
  rev?: string
  w?: { sz: number; wt: number; c: string; al?: string; mo?: boolean; ln: number; sp?: SpanSpec[] }
  r?: { c: string; lk?: string; wr?: boolean; mn?: boolean; ps?: RichParaSpec[] }
  ic?: { name: string; size: number; color?: string; url?: string }
  pic?: string
  rg?: { s?: number; r: string; c: string }
  sk?: SketchStrokeSpec[]
  fd?: {
    sec?: boolean
    ph?: string
    dis?: boolean
    sp?: boolean
    sz: number
    c: string
    sf: string
    mo?: boolean
    v?: string
    ak?: number
    vc?: boolean
    ct?: number
    fc?: boolean
    ch?: [number, number]
    hk?: boolean
    em?: string
    hp?: boolean
  }
  sw?: { on?: boolean; en?: boolean }
  ls?: ListSpec
  nat?: { id: number | string; kind: string }
}
type MenuItemSpec = {
  k: string
  i?: number
  title?: string
  about?: string
  shortcut?: string
  color?: string
  symbol?: string
  art?: { url?: string }
  enabled?: boolean
  checked?: boolean
  items?: MenuItemSpec[]
}
type TermCell = [number, string, string, string | null, number]
type TermSnap = {
  bg?: string
  fg?: string
  pad?: [number, number]
  grid?: TermCell[][]
  cursor?: [number, number, string, number, string] | null
  sel?: [number, number, number][]
  hover?: [number, number][]
}
type TermMsg = {
  family?: string
  fontSize?: number
  spacing?: number
  hover?: boolean
  snap?: TermSnap | null
}
type EdSpan = [number, number, string | null, number]
type EdLine = {
  i: number
  st: number
  t?: string
  sp?: EdSpan[]
  bg?: string | null
  mk?: string | null
  fd: number
}
type EdState = {
  total?: number
  lh?: number
  font: string
  size: number
  weight?: number
  wraps?: boolean
  editable?: boolean
  picks?: boolean
  colors: Record<string, string>
  sel?: [number, number]
  scrollTop?: number
  sticky?: { i: number; t: string }[]
  lines?: EdLine[]
  zones?: { id: string; line: number; h: number; bg?: string | null }[]
}
type HostMsg = {
  op?: string
  tree?: number | string
  root?: SurfaceNode
  zone?: string
  id?: number | string
  ls?: ListSpec
  by?: number
  name?: string
  action?: string
  value?: string
  focus?: boolean
  caret?: number
  x?: number
  y?: number
  items?: MenuItemSpec[]
  family?: string
  size?: number
  spacing?: number
  fontSize?: number
  hover?: boolean
  snap?: TermSnap | null
  dx?: number
  dy?: number
  text?: string
  code?: number
  mods?: { cmd?: boolean; ctrl?: boolean; alt?: boolean; shift?: boolean }
  // EdState fields
  total?: number
  lh?: number
  font?: string
  weight?: number
  wraps?: boolean
  editable?: boolean
  picks?: boolean
  colors?: Record<string, string>
  sel?: [number, number]
  scrollTop?: number
  sticky?: { i: number; t: string }[]
  lines?: EdLine[]
  zones?: { id: string; line: number; h: number; bg?: string | null }[]
}
const webview = (window as unknown as { chrome?: { webview?: WinWebview } }).chrome?.webview
const post = (msg: Record<string, unknown>): void => webview?.postMessage(msg)

const rootEl = document.getElementById('root')!
const menuBackdrop = document.getElementById('ts-menu-backdrop')!

let currentZoom = 1.0
let mainTreeId = 0

// Element caches keyed by node id / native id / zone host id.
const domById = new Map<number, HTMLElement>()
const metaById = new Map<number, SurfaceNode>()
const treeByNode = new Map<number, number>()
const fieldSeq = new Map<number, number>()
const zoneHosts = new Map<string, HTMLElement>()

// Native terminal & editor states.
const termStates = new Map<number, TermHost>()
const edStates = new Map<number, EdHost>()

// ---- Layout reporting (coalesced via rAF) ----

let layoutQueued = false
function queueLayout(): void {
  if (layoutQueued) {
    return
  }
  layoutQueued = true
  requestAnimationFrame(reportLayout)
}

function reportLayout(): void {
  layoutQueued = false
  const frames: Record<string, [number, number, number, number]> = {}
  const rects: Record<string, [number, number, number, number]> = {}
  const inv = 1 / (currentZoom || 1)
  for (const [id, el] of domById) {
    if (!el.isConnected) {
      domById.delete(id)
      metaById.delete(id)
      treeByNode.delete(id)
      fieldSeq.delete(id)
      continue
    }
    const r = el.getBoundingClientRect()
    const box: [number, number, number, number] = [
      r.left * inv,
      r.top * inv,
      r.width * inv,
      r.height * inv
    ]
    rects[String(id)] = box
    const key = el.dataset.key
    if (key) {
      frames[key] = box
    }
  }
  for (const [nid, host] of termStates) {
    if (!host.el.isConnected) {
      continue
    }
    const r = host.el.getBoundingClientRect()
    rects[String(nid)] = [r.left * inv, r.top * inv, r.width * inv, r.height * inv]
  }
  for (const [nid, host] of edStates) {
    if (!host.el.isConnected) {
      continue
    }
    const r = host.el.getBoundingClientRect()
    rects[String(nid)] = [r.left * inv, r.top * inv, r.width * inv, r.height * inv]
  }
  const focus = activeFocusInfo()
  post({
    ev: 'layout',
    frames,
    rects,
    focused: focus.id,
    focusedKind: focus.kind,
    focusedKeys: focus.keys,
    reading: focus.reading,
    composing: isComposing
  })
}

let isComposing = false

function activeFocusInfo(): { id: number | null; kind: string; keys: string[]; reading: boolean } {
  const active = document.activeElement as HTMLElement | null
  if (!active || active === document.body) {
    return { id: null, kind: '', keys: [], reading: false }
  }
  const keys: string[] = []
  let cur: HTMLElement | null = active
  let foundId: number | null = null
  let foundKind = ''
  let reading = false
  while (cur && cur !== document.body) {
    if (cur.dataset.key) {
      keys.push(cur.dataset.key)
    }
    if (foundId === null) {
      if (cur.dataset.nativeId) {
        foundId = Number(cur.dataset.nativeId)
        foundKind = cur.dataset.nativeKind || 'native'
      } else if (cur.dataset.nid) {
        foundId = Number(cur.dataset.nid)
        foundKind = cur.dataset.kind || ''
        if (foundKind === 'rich') {
          reading = true
        }
      }
    }
    cur = cur.parentElement
  }
  return { id: foundId, kind: foundKind, keys, reading }
}

function sendFocus(): void {
  const f = activeFocusInfo()
  post({
    ev: 'focus',
    id: f.id,
    kind: f.kind,
    keys: f.keys,
    reading: f.reading,
    composing: isComposing
  })
}

document.addEventListener('focusin', sendFocus, true)
document.addEventListener('focusout', () => setTimeout(sendFocus, 0), true)
document.addEventListener(
  'compositionstart',
  () => {
    isComposing = true
    post({ ev: 'composing', on: true })
  },
  true
)
document.addEventListener(
  'compositionend',
  () => {
    isComposing = false
    post({ ev: 'composing', on: false })
  },
  true
)

// ---- Keyboard mapping (Windows -> GuguGaga shared virtual keycodes) ----

const KEY_TO_CODE: Record<string, number> = {
  Enter: 36,
  Escape: 53,
  Tab: 48,
  ' ': 49,
  Backspace: 51,
  Delete: 117,
  ArrowLeft: 123,
  ArrowRight: 124,
  ArrowDown: 125,
  ArrowUp: 126,
  Home: 115,
  End: 119,
  PageUp: 116,
  PageDown: 121,
  F1: 122,
  F2: 120,
  F3: 99,
  F4: 118,
  F5: 96,
  F6: 97,
  F7: 98,
  F8: 100,
  F9: 101,
  F10: 109,
  F11: 103,
  F12: 111,
  '[': 33,
  ']': 30,
  '-': 27,
  '=': 24,
  ',': 43,
  '.': 47,
  '/': 44,
  '\\': 42,
  ';': 41,
  "'": 39,
  '`': 50
}

const LETTER_CODE: Record<string, number> = {
  a: 0,
  s: 1,
  d: 2,
  f: 3,
  h: 4,
  g: 5,
  z: 6,
  x: 7,
  c: 8,
  v: 9,
  b: 11,
  q: 12,
  w: 13,
  e: 14,
  r: 15,
  y: 16,
  t: 17,
  '1': 18,
  '2': 19,
  '3': 20,
  '4': 21,
  '6': 22,
  '5': 23,
  '9': 25,
  '7': 26,
  '8': 28,
  '0': 29,
  o: 31,
  u: 32,
  i: 34,
  p: 35,
  l: 37,
  j: 38,
  k: 40,
  n: 45,
  m: 46
}

function keyCodeOf(e: KeyboardEvent): number {
  if (KEY_TO_CODE[e.key] !== undefined) {
    return KEY_TO_CODE[e.key]
  }
  const low = e.key.toLowerCase()
  if (LETTER_CODE[low] !== undefined) {
    return LETTER_CODE[low]
  }
  if (e.code.startsWith('Key')) {
    const ch = e.code.slice(3).toLowerCase()
    if (LETTER_CODE[ch] !== undefined) {
      return LETTER_CODE[ch]
    }
  }
  if (e.code.startsWith('Digit')) {
    const ch = e.code.slice(5)
    if (LETTER_CODE[ch] !== undefined) {
      return LETTER_CODE[ch]
    }
  }
  return 0
}

function modsOf(e: KeyboardEvent | MouseEvent | WheelEvent): Record<string, boolean> {
  // On Windows, Ctrl is the primary modifier (`cmd` / Mod) for app shortcuts and click modifiers.
  // Terminals/editors read `e.ctrlKey` directly in `termKey`/`edKey`; never set both `cmd` and
  // `ctrl` here or every `Mod+<key>` chord becomes `Mod+Ctrl+<key>` and misses `Keymap`.
  return {
    cmd: e.ctrlKey || e.metaKey,
    ctrl: false,
    alt: e.altKey,
    shift: e.shiftKey
  }
}

function isStandardInputEdit(
  e: KeyboardEvent,
  inp?: HTMLInputElement | HTMLTextAreaElement
): boolean {
  const k = e.key.toLowerCase()
  const code = e.code
  const match = (ch: string, c: string) => k === ch || code === c
  if (e.ctrlKey && !e.altKey && !e.shiftKey) {
    return (
      match('c', 'KeyC') ||
      match('v', 'KeyV') ||
      match('x', 'KeyX') ||
      match('a', 'KeyA') ||
      match('z', 'KeyZ') ||
      match('y', 'KeyY') ||
      k === 'insert' ||
      code === 'Insert'
    )
  }
  if (e.ctrlKey && !e.altKey && e.shiftKey) {
    return match('v', 'KeyV') || match('z', 'KeyZ')
  }
  if (!e.ctrlKey && !e.altKey && e.shiftKey) {
    if (k === 'insert' || code === 'Insert') {
      return true
    }
    if ((k === 'delete' || code === 'Delete') && inp && inp.selectionStart !== inp.selectionEnd) {
      return true
    }
  }
  return false
}

window.addEventListener(
  'keydown',
  (e) => {
    if (isComposing || e.isComposing || e.keyCode === 229) {
      return
    }
    if (openMenuEl) {
      if (e.key === 'Escape') {
        e.preventDefault()
        closeMenu()
        return
      }
    }
    const active = document.activeElement as HTMLElement | null
    const inInput =
      active &&
      (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA') &&
      !active.classList.contains('ts-ime-sink')
    const inTerminal = active?.closest('.ts-terminal') != null
    const inEditor = active?.closest('.ts-editor') != null

    // Report modifier key press.
    if (['Control', 'Shift', 'Alt', 'Meta'].includes(e.key)) {
      post({ ev: 'held', mods: modsOf(e) })
      return
    }

    // Let native text inputs keep standard Ctrl+C/V/X/A/Z/Y, Ctrl+Shift+V/Z, Shift+Insert, etc.
    if (inInput && isStandardInputEdit(e, active as HTMLInputElement | HTMLTextAreaElement)) {
      return
    }
    // Inputs with custom `fieldKey` handlers own Enter (including Ctrl/Alt/Shift+Enter), Escape,
    // and Tab so they are never double-dispatched as both `key` and `fieldKey`.
    if (inInput && active) {
      const nid = Number(active.dataset.id)
      const meta = Number.isFinite(nid) ? metaById.get(nid) : undefined
      if (meta?.fd?.hk && (e.key === 'Enter' || e.key === 'Escape' || e.key === 'Tab')) {
        return
      }
    }
    // Let Ctrl+C / Ctrl+Insert copy any DOM text selection (e.g. chat messages / markdown previews).
    if (
      !inInput &&
      !inTerminal &&
      !inEditor &&
      e.ctrlKey &&
      !e.altKey &&
      !e.shiftKey &&
      (e.key.toLowerCase() === 'c' ||
        e.code === 'KeyC' ||
        e.key === 'Insert' ||
        e.code === 'Insert')
    ) {
      const sel = window.getSelection()?.toString() ?? ''
      if (sel) {
        post({ ev: 'clipboardWrite', text: sel })
        return
      }
    }
    // In terminal, Ctrl+C (without Shift) / Ctrl+D / Ctrl+Z / Ctrl+L / Ctrl+R go to PTY unless app shortcut.
    if (inTerminal && e.ctrlKey && !e.shiftKey && !e.altKey) {
      const ptyCtrl = ['c', 'd', 'z', 'l', 'r', 'a', 'e', 'u', 'w', 'h', 'j', 'm', '[', '\\', ']']
      if (ptyCtrl.includes(e.key.toLowerCase())) {
        return
      }
    }
    if (inEditor && isStandardInputEdit(e)) {
      // Let editor handle Undo/Redo/Copy/Cut/Paste/SelectAll via app command.
    }

    const wantsGlobal =
      e.ctrlKey ||
      e.metaKey ||
      e.altKey ||
      e.key === 'Escape' ||
      /^F\d+$/.test(e.key) ||
      (!inInput && !inTerminal && !inEditor)

    if (wantsGlobal) {
      const code = keyCodeOf(e)
      const typed =
        e.key.length === 1 ? e.key : e.key === 'Enter' ? '\r' : e.key === 'Tab' ? '\t' : ''
      if (e.ctrlKey || e.metaKey || /^F\d+$/.test(e.key)) {
        e.preventDefault()
      }
      post({ ev: 'key', code, typed, mods: modsOf(e) })
    }
  },
  true
)

window.addEventListener(
  'keyup',
  (e) => {
    if (['Control', 'Shift', 'Alt', 'Meta'].includes(e.key)) {
      post({ ev: 'held', mods: modsOf(e) })
    }
  },
  true
)

const resetInputState = () => {
  isComposing = false
  post({ ev: 'held', mods: { cmd: false, ctrl: false, alt: false, shift: false } })
}
window.addEventListener('blur', resetInputState)
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    resetInputState()
  }
})

window.addEventListener('contextmenu', (e) => {
  e.preventDefault()
})

// ---- Tree Renderer & Reconciler ----

function applyStyle(
  el: HTMLElement,
  kind: string,
  st: Record<string, unknown>,
  lk?: LookSpec,
  ac?: ActsSpec
): void {
  const s = el.style
  if (st.display === 'none') {
    s.display = 'none'
  } else if (kind === 'label') {
    s.display = ''
  } else if (kind === 'rich' || kind === 'list') {
    s.display = 'block'
  } else if (kind === 'icon') {
    s.display = 'inline-flex'
  } else {
    s.display = (st.display as string) ?? 'flex'
  }
  s.position = (st.position as string) ?? 'relative'
  s.flexDirection = (st.flexDirection as string) ?? 'row'
  s.flexWrap = (st.flexWrap as string) ?? 'nowrap'
  s.alignItems = (st.alignItems as string) ?? ''
  s.alignSelf = (st.alignSelf as string) ?? ''
  s.alignContent = (st.alignContent as string) ?? ''
  s.justifyContent = (st.justifyContent as string) ?? ''
  s.flexGrow = st.flexGrow !== undefined ? String(st.flexGrow) : '0'
  s.flexShrink = st.flexShrink !== undefined ? String(st.flexShrink) : '0'
  s.flexBasis = (st.flexBasis as string) ?? 'auto'
  s.width = (st.width as string) ?? ''
  s.height = (st.height as string) ?? ''
  s.minWidth = (st.minWidth as string) ?? '0'
  s.minHeight = (st.minHeight as string) ?? '0'
  s.maxWidth = (st.maxWidth as string) ?? ''
  s.maxHeight = (st.maxHeight as string) ?? ''
  s.padding = (st.padding as string) ?? ''
  s.marginTop = (st.marginTop as string) ?? ''
  s.marginRight = (st.marginRight as string) ?? ''
  s.marginBottom = (st.marginBottom as string) ?? ''
  s.marginLeft = (st.marginLeft as string) ?? ''
  s.top = (st.top as string) ?? ''
  s.right = (st.right as string) ?? ''
  s.bottom = (st.bottom as string) ?? ''
  s.left = (st.left as string) ?? ''
  s.columnGap = (st.columnGap as string) ?? ''
  s.rowGap = (st.rowGap as string) ?? ''
  s.overflowX = (st.overflowX as string) ?? ''
  s.overflowY = (st.overflowY as string) ?? ''
  s.aspectRatio = st.aspectRatio !== undefined ? String(st.aspectRatio) : ''

  // Look
  s.backgroundColor = lk?.bg ?? ''
  s.border = lk?.bd ? `1px solid ${lk.bd}` : ''
  s.borderRadius = lk?.r ? `${lk.r}px` : ''
  s.opacity = lk?.op !== undefined ? String(lk.op) : ''
  s.boxShadow = lk?.sh ? '0 10px 30px rgba(0,0,0,0.45), 0 2px 8px rgba(0,0,0,0.25)' : ''
  if (lk?.cl) {
    s.overflow = 'hidden'
  }
  el.classList.toggle('ts-enter', !!lk?.fade)
  el.classList.toggle('ts-hoverable', !!lk?.hv)
  el.dataset.bg = lk?.bg ?? ''
  el.dataset.hv = lk?.hv ?? ''
  el.dataset.pr = lk?.pr ?? ''

  // Pointer behavior
  const interactive = !!(
    ac &&
    (ac.ck || ac.mn || ac.hv || ac.dg || ac.md || ac.dp || ac.wh || ac.sc || ac.mw)
  )
  if (ac?.th) {
    s.pointerEvents = 'none'
  } else if (interactive) {
    s.pointerEvents = 'auto'
  } else {
    s.pointerEvents = ''
  }
  s.cursor = ac?.cu ?? (ac?.ck ? 'pointer' : '')
}

function renderNode(node: SurfaceNode, treeId: number, existing?: HTMLElement): HTMLElement {
  const id = Number(node.id)
  const kind: string = node.k
  let el =
    existing && existing.dataset.nid === String(id) && existing.dataset.kind === kind
      ? existing
      : createNodeElement(node, treeId)

  el.dataset.nid = String(id)
  el.dataset.kind = kind
  if (node.key) {
    el.dataset.key = node.key
  } else {
    delete el.dataset.key
  }
  if (node.name) {
    el.dataset.name = node.name
  } else {
    delete el.dataset.name
  }
  if (node.hint) {
    el.title = node.hint
  } else {
    el.removeAttribute('title')
  }

  domById.set(id, el)
  metaById.set(id, node)
  treeByNode.set(id, treeId)

  applyStyle(el, kind, node.st || {}, node.lk, node.ac)
  patchContent(el, node, treeId)
  return el
}

function createNodeElement(node: SurfaceNode, treeId: number): HTMLElement {
  const id = Number(node.id)
  const kind: string = node.k
  const el = document.createElement('div')
  el.className = 'ts-node'
  el.dataset.nid = String(id)
  el.dataset.kind = kind

  if (kind === 'pane' || kind === 'scroll') {
    if (kind === 'scroll') {
      el.classList.add('ts-scroll')
    }
    attachPaneEvents(el, id)
  } else if (kind === 'label') {
    el.classList.add('ts-label')
    attachPaneEvents(el, id)
  } else if (kind === 'rich') {
    el.classList.add('ts-rich')
    el.tabIndex = -1
    attachRichEvents(el, id)
  } else if (kind === 'icon') {
    el.classList.add('ts-icon')
    attachPaneEvents(el, id)
  } else if (kind === 'picture') {
    const img = document.createElement('img')
    img.className = 'ts-pic'
    img.draggable = false
    el.appendChild(img)
    attachPaneEvents(el, id)
  } else if (kind === 'ring' || kind === 'sketch') {
    el.style.pointerEvents = 'none'
    attachPaneEvents(el, id)
  } else if (kind === 'field' || kind === 'area') {
    const inp = document.createElement(kind === 'area' ? 'textarea' : 'input')
    inp.className = kind === 'area' ? 'ts-area' : 'ts-field'
    if (kind === 'area') {
      ;(inp as HTMLTextAreaElement).rows = 1
    }
    el.appendChild(inp)
    attachFieldEvents(el, inp, id, kind === 'area')
  } else if (kind === 'switch') {
    const sw = document.createElement('div')
    sw.className = 'ts-switch'
    sw.addEventListener('click', (e) => {
      e.stopPropagation()
      const m = metaById.get(id)
      if (!m?.sw?.en) {
        return
      }
      post({ ev: 'switch', tree: treeByNode.get(id) ?? treeId, id, on: !m.sw.on })
    })
    el.appendChild(sw)
  } else if (kind === 'list') {
    el.classList.add('ts-list')
    const canvas = document.createElement('div')
    canvas.className = 'ts-list-canvas'
    el.appendChild(canvas)
    attachListEvents(el, id)
  } else if (kind === 'spinner') {
    const sp = document.createElement('div')
    sp.className = 'ts-spinner'
    sp.style.width = '100%'
    sp.style.height = '100%'
    el.appendChild(sp)
  } else if (kind === 'native') {
    el.style.overflow = 'hidden'
  }
  return el
}

function attachPaneEvents(el: HTMLElement, id: number): void {
  let dragging = false
  let startX = 0
  let startY = 0
  let moved = false

  el.addEventListener('mouseenter', () => {
    const m = metaById.get(id)
    if (el.dataset.hv) {
      el.style.backgroundColor = el.dataset.hv
    }
    if (m?.ac?.hv) {
      post({ ev: 'hover', tree: treeByNode.get(id), id, on: true })
    }
  })
  el.addEventListener('mouseleave', () => {
    const m = metaById.get(id)
    if (el.dataset.hv || el.dataset.pr) {
      el.style.backgroundColor = el.dataset.bg || ''
    }
    if (m?.ac?.hv) {
      post({ ev: 'hover', tree: treeByNode.get(id), id, on: false })
    }
  })
  el.addEventListener('mousedown', (e) => {
    const m = metaById.get(id)
    if (!m?.ac) {
      return
    }
    if (e.button === 1 && m.ac.md) {
      e.preventDefault()
      e.stopPropagation()
      const r = el.getBoundingClientRect()
      const inv = 1 / (currentZoom || 1)
      post({
        ev: 'middle',
        tree: treeByNode.get(id),
        id,
        count: e.detail || 1,
        ...modsOf(e),
        x: (e.clientX - r.left) * inv,
        y: (e.clientY - r.top) * inv
      })
      return
    }
    if (e.button !== 0) {
      return
    }
    if (m.ac.mw && e.target === el) {
      post({ ev: 'windowDrag' })
      return
    }
    if (el.dataset.pr) {
      el.style.backgroundColor = el.dataset.pr
    }
    if (m.ac.dg) {
      dragging = true
      moved = false
      startX = e.clientX
      startY = e.clientY
      e.stopPropagation()
      const inv = 1 / (currentZoom || 1)
      const onMove = (ev: MouseEvent) => {
        if (!dragging) {
          return
        }
        const dx = (ev.clientX - startX) * inv
        const dy = (ev.clientY - startY) * inv
        if (!moved && Math.hypot(dx, dy) < 3) {
          return
        }
        const began = !moved
        moved = true
        post({
          ev: 'drag',
          tree: treeByNode.get(id),
          id,
          x: dx,
          y: dy,
          ax: ev.clientX * inv,
          ay: ev.clientY * inv,
          began,
          ended: false
        })
      }
      const onUp = (ev: MouseEvent) => {
        window.removeEventListener('mousemove', onMove, true)
        window.removeEventListener('mouseup', onUp, true)
        if (el.dataset.pr) {
          el.style.backgroundColor = el.dataset.bg || ''
        }
        if (moved) {
          const dx = (ev.clientX - startX) * inv
          const dy = (ev.clientY - startY) * inv
          post({
            ev: 'drag',
            tree: treeByNode.get(id),
            id,
            x: dx,
            y: dy,
            ax: ev.clientX * inv,
            ay: ev.clientY * inv,
            began: false,
            ended: true
          })
        }
        dragging = false
      }
      window.addEventListener('mousemove', onMove, true)
      window.addEventListener('mouseup', onUp, true)
    }
  })
  el.addEventListener('mouseup', () => {
    if (el.dataset.pr) {
      el.style.backgroundColor = el.dataset.hv || el.dataset.bg || ''
    }
  })
  el.addEventListener('click', (e) => {
    const m = metaById.get(id)
    if (!m?.ac?.ck || moved) {
      return
    }
    e.stopPropagation()
    const r = el.getBoundingClientRect()
    const inv = 1 / (currentZoom || 1)
    post({
      ev: 'click',
      tree: treeByNode.get(id),
      id,
      count: e.detail || 1,
      ...modsOf(e),
      x: (e.clientX - r.left) * inv,
      y: (e.clientY - r.top) * inv
    })
  })
  el.addEventListener('contextmenu', (e) => {
    const m = metaById.get(id)
    if (!m?.ac?.mn) {
      return
    }
    e.preventDefault()
    e.stopPropagation()
    const inv = 1 / (currentZoom || 1)
    post({ ev: 'menu', tree: treeByNode.get(id), id, x: e.clientX * inv, y: e.clientY * inv })
  })
  el.addEventListener(
    'wheel',
    (e) => {
      const m = metaById.get(id)
      if (!m?.ac) {
        return
      }
      if (m.ac.sc) {
        e.preventDefault()
        e.stopPropagation()
        post({ ev: 'scrolls', tree: treeByNode.get(id), id, dx: -e.deltaX, dy: -e.deltaY })
      } else if (m.ac.wh && Math.abs(e.deltaX) > Math.abs(e.deltaY)) {
        e.preventDefault()
        e.stopPropagation()
        post({ ev: 'wheel', tree: treeByNode.get(id), id, dx: e.deltaX })
      } else if (m.ac.sw && Math.abs(e.deltaY) > Math.abs(e.deltaX) && !e.ctrlKey) {
        // A short composer shares its conversation's scroll. A tall input, a menu
        // or a code block retains native scrolling when it can consume the event.
        const target = (e.target as HTMLElement).closest<HTMLElement>(
          'textarea, .ts-scroll, .ts-list'
        )
        if (target && target.scrollHeight > target.clientHeight + 1) {
          return
        }
        const list = el.querySelector<HTMLElement>('.ts-list[data-name="conversation"]')
        if (list && list.scrollHeight > list.clientHeight + 1) {
          e.preventDefault()
          e.stopPropagation()
          const scale = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? list.clientHeight : 1
          list.scrollTop += (e.deltaY * scale) / (currentZoom || 1)
        }
      }
    },
    { passive: false }
  )
  el.addEventListener('dragover', (e) => {
    if (metaById.get(id)?.ac?.dp) {
      e.preventDefault()
    }
  })
  el.addEventListener('drop', (e) => {
    if (!metaById.get(id)?.ac?.dp) {
      return
    }
    e.preventDefault()
    e.stopPropagation()
    const files: string[] = []
    if (e.dataTransfer?.files) {
      for (const f of Array.from(e.dataTransfer.files)) {
        const p = (f as unknown as { path?: string }).path || f.name
        if (p) {
          files.push(p)
        }
      }
    }
    if (files.length > 0) {
      post({ ev: 'drop', tree: treeByNode.get(id), id, files })
    }
  })
}

function resizeTextArea(inp: HTMLInputElement | HTMLTextAreaElement): void {
  if (inp.tagName !== 'TEXTAREA') {
    return
  }
  inp.style.height = 'auto'
  inp.style.height = `${Math.max(inp.scrollHeight, 20)}px`
}

function emitFieldChange(inp: HTMLInputElement | HTMLTextAreaElement, id: number): void {
  resizeTextArea(inp)
  const seq = (fieldSeq.get(id) ?? 0) + 1
  fieldSeq.set(id, seq)
  const caret = inp.selectionStart ?? inp.value.length
  const s1 = inp.selectionEnd ?? caret
  post({
    ev: 'fieldChange',
    tree: treeByNode.get(id),
    id,
    value: inp.value,
    caret,
    s0: caret,
    s1,
    seq
  })
}

function insertTextIntoField(
  inp: HTMLInputElement | HTMLTextAreaElement,
  id: number,
  text: string
): void {
  if (inp.disabled || inp.readOnly || !text) {
    return
  }
  const s0 = inp.selectionStart ?? inp.value.length
  const s1 = inp.selectionEnd ?? s0
  inp.focus()
  if (typeof inp.setRangeText === 'function') {
    inp.setRangeText(text, s0, s1, 'end')
  } else {
    inp.value = inp.value.slice(0, s0) + text + inp.value.slice(s1)
    const caret = s0 + text.length
    inp.setSelectionRange(caret, caret)
  }
  emitFieldChange(inp, id)
}

function isImageMetadataText(plain: string): boolean {
  const trimmed = plain.trim()
  if (!trimmed) {
    return true
  }
  if (/[\n\r\t]/.test(trimmed)) {
    return false
  }
  if (/^(https?|file):\/\/\S+$/i.test(trimmed)) {
    return true
  }
  return /\.(png|jpe?g|gif|webp|bmp|heic|tiff?|svg)$/i.test(trimmed)
}

function sendImageFileAsPng(id: number, file: File): void {
  const postPng = (dataUrl: string) => {
    const b64 = dataUrl.includes(',') ? dataUrl.split(',')[1] : ''
    if (b64) {
      post({ ev: 'fieldPaste', tree: treeByNode.get(id), id, png: b64 })
    }
  }
  if (file.type === 'image/png') {
    const reader = new FileReader()
    reader.onload = () => postPng(String(reader.result || ''))
    reader.readAsDataURL(file)
    return
  }
  // Convert JPEG/WebP/GIF/BMP clipboard images to PNG so saved `paste-*.png` files are genuine PNGs.
  if (typeof createImageBitmap === 'function') {
    createImageBitmap(file)
      .then((bmp) => {
        const canvas = document.createElement('canvas')
        canvas.width = bmp.width
        canvas.height = bmp.height
        const ctx = canvas.getContext('2d')
        if (ctx) {
          ctx.drawImage(bmp, 0, 0)
          postPng(canvas.toDataURL('image/png'))
        }
        bmp.close()
      })
      .catch(() => {
        post({ ev: 'fieldPaste', tree: treeByNode.get(id), id, text: '' })
      })
    return
  }
  post({ ev: 'fieldPaste', tree: treeByNode.get(id), id, text: '' })
}

function attachFieldEvents(
  el: HTMLElement,
  inp: HTMLInputElement | HTMLTextAreaElement,
  id: number,
  multiline: boolean
): void {
  inp.addEventListener('input', () => {
    emitFieldChange(inp, id)
  })
  inp.addEventListener('select', () => {
    const s0 = inp.selectionStart ?? 0
    const s1 = inp.selectionEnd ?? s0
    post({ ev: 'fieldSelect', tree: treeByNode.get(id), id, caret: s0, s0, s1 })
  })
  inp.addEventListener('keyup', () => {
    const s0 = inp.selectionStart ?? 0
    const s1 = inp.selectionEnd ?? s0
    post({ ev: 'fieldSelect', tree: treeByNode.get(id), id, caret: s0, s0, s1 })
  })
  inp.addEventListener('blur', () => {
    post({ ev: 'fieldBlur', tree: treeByNode.get(id), id })
  })
  inp.addEventListener('contextmenu', (e) => {
    e.preventDefault()
    e.stopPropagation()
    const s0 = inp.selectionStart ?? 0
    const s1 = inp.selectionEnd ?? s0
    const selected = s1 > s0 ? inp.value.slice(s0, s1) : ''
    const inv = 1 / (currentZoom || 1)
    post({
      ev: 'fieldMenu',
      tree: treeByNode.get(id),
      id,
      x: e.clientX * inv,
      y: e.clientY * inv,
      selected,
      hasSelection: s1 > s0,
      canEdit: !inp.disabled && !inp.readOnly,
      hasValue: inp.value.length > 0
    })
  })
  inp.addEventListener('paste', (e) => {
    const m = metaById.get(id)
    if (!m?.fd?.hp) {
      return
    }
    const text = e.clipboardData?.getData('text/plain') ?? ''
    const items = e.clipboardData?.items ? Array.from(e.clipboardData.items) : []
    const imgItem = items.find((item) => item.type.startsWith('image/'))
    if (imgItem && isImageMetadataText(text)) {
      e.preventDefault()
      const file = imgItem.getAsFile()
      if (file) {
        sendImageFileAsPng(id, file)
      } else {
        post({ ev: 'fieldPaste', tree: treeByNode.get(id), id, text: '' })
      }
      return
    }
    if (text) {
      // Match composer's LONG_PASTE_THRESHOLD (32 KB) and MAX_MESSAGE_BYTES (256 KB);
      // normal text pastes go straight into the native control without round-trips.
      if (text.length >= 32768 || inp.value.length + text.length > 262144) {
        e.preventDefault()
        post({ ev: 'fieldPaste', tree: treeByNode.get(id), id, text })
      }
      return
    }
    // No plain text or inline image in DOM clipboardData: let Rust inspect Win32 clipboard
    // for copied Explorer files (CF_HDROP), DIB/PNG images, or CF_UNICODETEXT fallback.
    e.preventDefault()
    post({ ev: 'fieldPaste', tree: treeByNode.get(id), id, text: '' })
  })
  inp.addEventListener('keydown', (e) => {
    if (isComposing || e.isComposing || e.keyCode === 229) {
      return
    }
    const m = metaById.get(id)
    if (!m?.fd?.hk) {
      return
    }
    let keyName: string | null = null
    if (e.key === 'Enter') {
      if (!multiline) {
        keyName = 'enter'
      } else {
        const em = m.fd.em || 'enter'
        const isMod = e.ctrlKey || e.metaKey
        const isSend =
          isMod ||
          (em === 'enter' && !e.shiftKey && !e.altKey) ||
          (em === 'shift-enter' && e.shiftKey && !e.altKey)
        if (!isSend) {
          // Allow native `<textarea>` newline insertion for non-sending Enter combos.
          return
        }
        keyName = 'enter'
      }
    } else if (e.key === 'Escape') {
      keyName = 'escape'
    } else if (e.key === 'Tab') {
      keyName = e.shiftKey ? 'backTab' : 'tab'
    } else if (e.key === 'ArrowUp' && (e.ctrlKey || e.metaKey)) {
      keyName = 'first'
    } else if (e.key === 'ArrowDown' && (e.ctrlKey || e.metaKey)) {
      keyName = 'last'
    } else if (e.key === 'ArrowUp' && (!multiline || (inp.selectionStart ?? 0) === 0)) {
      keyName = 'up'
    } else if (
      e.key === 'ArrowDown' &&
      (!multiline || (inp.selectionEnd ?? 0) >= inp.value.length)
    ) {
      keyName = 'down'
    } else if (e.key === 'Backspace' && inp.value.length === 0) {
      keyName = 'backspaceAtStart'
    } else if (
      (e.key === 'Backspace' || (e.key === 'Delete' && inp.selectionStart === inp.selectionEnd)) &&
      e.shiftKey
    ) {
      keyName = 'shiftDelete'
    }

    if (keyName) {
      if (
        keyName === 'enter' ||
        keyName === 'escape' ||
        keyName === 'tab' ||
        keyName === 'backTab'
      ) {
        e.preventDefault()
      }
      e.stopPropagation()
      post({
        ev: 'fieldKey',
        tree: treeByNode.get(id),
        id,
        key: keyName,
        cmd: e.ctrlKey || e.metaKey,
        shift: e.shiftKey,
        alt: e.altKey
      })
    }
  })
  el.dataset.bound = '1'
}

function attachRichEvents(el: HTMLElement, id: number): void {
  const reportSel = () => {
    const sel = window.getSelection()
    if (!sel || sel.isCollapsed || !el.contains(sel.anchorNode)) {
      post({ ev: 'richSelect', tree: treeByNode.get(id), id, text: '' })
      return
    }
    const text = sel.toString()
    const pOf = (n: Node | null): number => {
      let cur = n instanceof HTMLElement ? n : n?.parentElement
      while (cur && cur !== el) {
        if (cur.dataset.pi !== undefined) {
          return Number(cur.dataset.pi)
        }
        cur = cur.parentElement
      }
      return 0
    }
    const a = pOf(sel.anchorNode)
    const b = pOf(sel.focusNode)
    post({
      ev: 'richSelect',
      tree: treeByNode.get(id),
      id,
      text,
      first: Math.min(a, b),
      last: Math.max(a, b)
    })
  }
  el.addEventListener('mouseup', reportSel)
  el.addEventListener('keyup', reportSel)
  el.addEventListener('click', (e) => {
    const target = (e.target as HTMLElement | null)?.closest('[data-link]') as HTMLElement | null
    if (target?.dataset.link) {
      e.preventDefault()
      e.stopPropagation()
      post({ ev: 'richFollow', tree: treeByNode.get(id), id, url: target.dataset.link })
    }
  })
  el.addEventListener('contextmenu', (e) => {
    const m = metaById.get(id)
    if (!m?.r?.mn) {
      return
    }
    e.preventDefault()
    e.stopPropagation()
    const sel = window.getSelection()
    const text = sel && !sel.isCollapsed && el.contains(sel.anchorNode) ? sel.toString() : ''
    const linkEl = (e.target as HTMLElement | null)?.closest('[data-link]') as HTMLElement | null
    const inv = 1 / (currentZoom || 1)
    post({
      ev: 'richMenu',
      tree: treeByNode.get(id),
      id,
      x: e.clientX * inv,
      y: e.clientY * inv,
      text,
      first: 0,
      last: 0,
      link: linkEl?.dataset.link ?? null
    })
  })
}

// At most one IPC report per frame. Ordinary scroll events only read the
// scroll offset, not the layout of all the paragraphs and images in the list.
const listReports = new WeakMap<HTMLElement, (measure: boolean) => void>()

function attachListEvents(el: HTMLElement, id: number): void {
  let raf = 0
  let needsMeasure = false
  let moved = false
  let lastViewport = 0
  const send = () => {
    raf = 0
    if (!el.isConnected) {
      return
    }
    const heights: Record<string, [number, number]> = Object.create(null)
    const canvas = el.firstElementChild as HTMLElement | null
    const vh = el.clientHeight
    let changed = vh !== lastViewport
    if (needsMeasure && canvas && el.dataset.fixed !== '1') {
      const inv = 1 / (currentZoom || 1)
      for (const child of Array.from(canvas.children) as HTMLElement[]) {
        const key = child.dataset.rk
        if (!key) {
          continue
        }
        const h = child.getBoundingClientRect().height * inv
        if (h >= 1 && Math.abs(h - Number(child.dataset.mh || '0')) > 0.25) {
          child.dataset.mh = String(h)
          heights[key] = [Number(child.dataset.index), h]
          changed = true
        }
      }
    }
    if (vh > 0 && (changed || moved)) {
      lastViewport = vh
      post({
        ev: 'listScroll',
        tree: treeByNode.get(id),
        id,
        top: el.scrollTop,
        vh,
        moved,
        heights
      })
    }
    moved = false
    needsMeasure = false
  }
  const queue = (measure: boolean) => {
    needsMeasure ||= measure
    if (!raf) {
      raf = requestAnimationFrame(send)
    }
  }
  listReports.set(el, queue)
  el.addEventListener(
    'scroll',
    () => {
      moved = true
      queue(false)
    },
    { passive: true }
  )
  new ResizeObserver(() => queue(true)).observe(el)
}

function renderSpansInto(
  container: HTMLElement,
  spans: SpanSpec[],
  baseColor: string,
  linkColor?: string
): void {
  container.textContent = ''
  for (const sp of spans) {
    const s = document.createElement('span')
    s.textContent = sp.t || ''
    if (sp.c) {
      s.style.color = sp.c
    } else if (sp.lk && linkColor) {
      s.style.color = linkColor
    }
    if (sp.bg) {
      s.style.backgroundColor = sp.bg
      s.style.borderRadius = '3px'
      s.style.padding = '0 3px'
    }
    if (sp.wt) {
      s.style.fontWeight = String(sp.wt)
    }
    if (sp.mo) {
      s.style.fontFamily = '"Cascadia Mono", Consolas, monospace'
    }
    if (sp.it) {
      s.style.fontStyle = 'italic'
    }
    const dec: string[] = []
    if (sp.ul) {
      dec.push('underline')
    }
    if (sp.st) {
      dec.push('line-through')
    }
    if (dec.length) {
      s.style.textDecoration = dec.join(' ')
    }
    if (sp.lk) {
      s.className = 'ts-rich-link'
      s.dataset.link = sp.lk
    }
    container.appendChild(s)
  }
  if (!container.style.color) {
    container.style.color = baseColor
  }
}

function patchChildren(parent: HTMLElement, children: SurfaceNode[], treeId: number): void {
  const existingById = new Map<number, HTMLElement>()
  for (const ch of Array.from(parent.children) as HTMLElement[]) {
    if (ch.dataset.nid) {
      existingById.set(Number(ch.dataset.nid), ch)
    }
  }
  const desired: HTMLElement[] = []
  for (const child of children) {
    const cid = Number(child.id)
    const prev = existingById.get(cid)
    desired.push(renderNode(child, treeId, prev))
  }
  // Minimal DOM mutation to preserve scroll/focus/selection.
  for (let i = 0; i < desired.length; i++) {
    const want = desired[i]
    const cur = parent.children[i]
    if (cur !== want) {
      parent.insertBefore(want, cur ?? null)
    }
  }
  while (parent.children.length > desired.length) {
    parent.removeChild(parent.lastElementChild!)
  }
}

function patchList(el: HTMLElement, ls: ListSpec, treeId: number): void {
  const canvas = el.firstElementChild as HTMLElement
  const before = el.scrollTop
  el.dataset.fixed = ls.fix ? '1' : '0'
  canvas.style.height = `${Math.max(ls.h || 0, 0)}px`
  const existing = new Map<string, HTMLElement>()
  for (const ch of Array.from(canvas.children) as HTMLElement[]) {
    if (ch.dataset.rk) {
      existing.set(ch.dataset.rk, ch)
    }
  }
  const kept = new Set<string>()
  for (const row of ls.rows || []) {
    const rk = String(row.k)
    kept.add(rk)
    let wrap = existing.get(rk)
    if (!wrap) {
      wrap = document.createElement('div')
      wrap.className = 'ts-list-row'
      wrap.dataset.rk = rk
      canvas.appendChild(wrap)
    }
    wrap.dataset.index = String(row.i)
    wrap.style.top = `${row.y || 0}px`
    wrap.style.height = row.h !== undefined ? `${row.h}px` : ''
    if (!row.n) {
      // Already-mounted rows are moved in place by scroll-only patches.
      continue
    }
    const prevInner = wrap.firstElementChild as HTMLElement | undefined
    const inner = renderNode(row.n, treeId, prevInner)
    if (row.h !== undefined && !row.n?.st?.height) {
      inner.style.height = `${row.h}px`
    }
    if (inner !== prevInner) {
      wrap.textContent = ''
      wrap.appendChild(inner)
    }
  }
  for (const [rk, wrap] of existing) {
    if (!kept.has(rk)) {
      wrap.remove()
    }
  }
  if (ls.st !== undefined && ls.st !== null) {
    // An asynchronous measurement must not undo a newer wheel event. Explicit
    // reveals have no `from` value and always win.
    if (!el.isConnected) {
      // New elements are built detached. Their scrollTop stays zero until mount.
      const top = Number(ls.st)
      requestAnimationFrame(() => {
        if (el.isConnected && el.scrollTop === 0) {
          el.scrollTop = top
        }
      })
    } else if (ls.from === undefined || Math.abs(before - ls.from) <= 1) {
      el.scrollTop = Number(ls.st)
    }
  }
  listReports.get(el)?.(true)
}

function patchContent(el: HTMLElement, node: SurfaceNode, treeId: number): void {
  const kind: string = node.k
  if (kind === 'pane' || kind === 'scroll') {
    patchChildren(el, node.ch || [], treeId)
    if (node.rev) {
      const target = el.querySelector(`[data-key="${CSS.escape(node.rev)}"]`) as HTMLElement | null
      target?.scrollIntoView({ block: 'nearest' })
    }
  } else if (kind === 'label') {
    const w = node.w
    const sig = JSON.stringify(w)
    if (el.dataset.sig === sig) {
      return
    }
    el.dataset.sig = sig
    el.style.fontSize = `${w.sz}px`
    el.style.fontWeight = String(w.wt)
    el.style.color = w.c
    el.style.textAlign = w.al || 'left'
    el.style.fontFamily = w.mo ? '"Cascadia Mono", Consolas, monospace' : ''
    el.classList.toggle('one-line', w.ln === 1)
    el.classList.toggle('clamp', w.ln > 1)
    if (w.ln > 1) {
      ;(el.style as unknown as Record<string, string>)['-webkit-line-clamp'] = String(w.ln)
    }
    renderSpansInto(el, w.sp || [], w.c)
  } else if (kind === 'rich') {
    const r = node.r
    const sig = JSON.stringify(r)
    if (el.dataset.sig === sig) {
      return
    }
    el.dataset.sig = sig
    el.textContent = ''
    el.style.color = r.c
    ;(r.ps || []).forEach((p: RichParaSpec, idx: number) => {
      const pEl = document.createElement('div')
      pEl.className = `ts-rich-p${r.wr ? '' : ' nowrap'}`
      pEl.dataset.pi = String(idx)
      pEl.style.fontSize = `${p.sz}px`
      pEl.style.lineHeight = `${p.lh}px`
      pEl.style.fontWeight = String(p.wt)
      if (p.in) {
        pEl.style.paddingLeft = `${p.in}px`
      }
      if (p.ab) {
        pEl.style.marginTop = `${p.ab}px`
      }
      if (p.al) {
        pEl.style.textAlign = p.al
      }
      if (p.cd !== undefined) {
        pEl.style.fontFamily = `"${p.cd || 'Cascadia Mono'}", Consolas, monospace`
      }
      if (p.mg?.bk) {
        pEl.style.backgroundColor = p.mg.bk
      }
      if (p.mk) {
        const mk = document.createElement('span')
        mk.textContent = `${p.mk} `
        mk.style.opacity = '0.7'
        mk.style.userSelect = 'none'
        pEl.appendChild(mk)
      }
      const body = document.createElement('span')
      renderSpansInto(body, p.sp || [], r.c, r.lk)
      pEl.appendChild(body)
      el.appendChild(pEl)
    })
  } else if (kind === 'icon') {
    const ic = node.ic
    el.style.width = `${ic.size}px`
    el.style.height = `${ic.size}px`
    if (ic.color) {
      el.style.color = ic.color
    }
    const sig = `${ic.name}|${ic.url || ''}|${ic.color || ''}`
    if (el.dataset.sig !== sig) {
      el.dataset.sig = sig
      if (ic.url) {
        el.innerHTML = `<img src="${ic.url}" draggable="false" style="width:100%;height:100%;object-fit:contain">`
      } else {
        el.innerHTML = symbolSvg(ic.name)
      }
    }
  } else if (kind === 'picture') {
    const img = el.firstElementChild as HTMLImageElement
    if (img.src !== node.pic) {
      img.src = node.pic
    }
  } else if (kind === 'ring') {
    const rg = node.rg
    const r = 9
    const circ = 2 * Math.PI * r
    const dash = circ * (rg.s || 0)
    el.innerHTML = `<svg viewBox="0 0 24 24" style="width:100%;height:100%;transform:rotate(-90deg)"><circle cx="12" cy="12" r="${r}" fill="none" stroke="${rg.r}" stroke-width="2.6"/><circle cx="12" cy="12" r="${r}" fill="none" stroke="${rg.c}" stroke-width="2.6" stroke-dasharray="${dash} ${circ}" stroke-linecap="round"/></svg>`
  } else if (kind === 'sketch') {
    const parts: string[] = []
    for (const s of node.sk || []) {
      if (s.k === 'line' || s.k === 'ink') {
        const pts = (s.pts || []).map((p: number[]) => `${p[0]},${p[1]}`).join(' ')
        parts.push(
          `<polyline points="${pts}" fill="none" stroke="${s.c}" stroke-width="${s.w}" stroke-linecap="round" stroke-linejoin="round"/>`
        )
      } else if (s.k === 'dot') {
        parts.push(`<circle cx="${s.at[0]}" cy="${s.at[1]}" r="${s.r}" fill="${s.c}"/>`)
      } else if (s.k === 'rect') {
        const x = Math.min(s.a[0], s.b[0]),
          y = Math.min(s.a[1], s.b[1])
        parts.push(
          `<rect x="${x}" y="${y}" width="${Math.abs(s.b[0] - s.a[0])}" height="${Math.abs(s.b[1] - s.a[1])}" fill="none" stroke="${s.c}" stroke-width="${s.w}"/>`
        )
      } else if (s.k === 'oval') {
        const cx = (s.a[0] + s.b[0]) / 2,
          cy = (s.a[1] + s.b[1]) / 2
        parts.push(
          `<ellipse cx="${cx}" cy="${cy}" rx="${Math.abs(s.b[0] - s.a[0]) / 2}" ry="${Math.abs(s.b[1] - s.a[1]) / 2}" fill="none" stroke="${s.c}" stroke-width="${s.w}"/>`
        )
      } else if (s.k === 'text') {
        const esc = String(s.t || '')
          .replace(/&/g, '&amp;')
          .replace(/</g, '&lt;')
        parts.push(
          `<text x="${s.at[0]}" y="${s.at[1] + s.sz}" font-size="${s.sz}" fill="${s.c}" font-weight="600">${esc}</text>`
        )
      }
    }
    el.innerHTML = `<svg style="width:100%;height:100%;overflow:visible">${parts.join('')}</svg>`
  } else if (kind === 'field' || kind === 'area') {
    const fd = node.fd
    const inp = el.firstElementChild as HTMLInputElement | HTMLTextAreaElement
    if (kind === 'field') {
      ;(inp as HTMLInputElement).type = fd.sec ? 'password' : 'text'
    }
    inp.placeholder = fd.ph || ''
    inp.disabled = Boolean(fd.dis)
    inp.spellcheck = Boolean(fd.sp)
    inp.style.fontSize = `${fd.sz}px`
    inp.style.color = fd.c
    inp.style.setProperty('--ph', fd.sf)
    inp.style.fontFamily = fd.mo ? '"Cascadia Mono", Consolas, monospace' : ''
    const fid = Number(node.id)
    const seq = fieldSeq.get(fid) ?? 0
    const ack = fd.ak ?? 0
    const firstInit = el.dataset.inited !== '1'
    el.dataset.inited = '1'
    const nextVal = fd.v || ''
    const canSync = firstInit || Boolean(fd.vc) || ack >= seq
    if (canSync && inp.value !== nextVal && !(document.activeElement === inp && isComposing)) {
      const focused = document.activeElement === inp
      const s0 = inp.selectionStart
      const s1 = inp.selectionEnd
      inp.value = nextVal
      if (focused && s0 !== null && fd.ct === undefined) {
        const end = s1 ?? s0
        inp.setSelectionRange(Math.min(s0, inp.value.length), Math.min(end, inp.value.length))
      }
    }
    if (kind === 'area') {
      inp.style.height = 'auto'
      inp.style.height = `${Math.max(inp.scrollHeight, 20)}px`
    }
    if (fd.fc) {
      setTimeout(() => {
        inp.focus()
        if (fd.ch) {
          inp.setSelectionRange(fd.ch[0], fd.ch[1])
        }
      }, 0)
    }
    if (fd.ct !== undefined) {
      inp.setSelectionRange(fd.ct, fd.ct)
    }
  } else if (kind === 'switch') {
    const sw = el.firstElementChild as HTMLElement
    sw.classList.toggle('on', Boolean(node.sw.on))
    sw.classList.toggle('dis', !node.sw.en)
  } else if (kind === 'list') {
    patchList(el, node.ls, treeId)
  } else if (kind === 'native') {
    const nid = Number(node.nat.id)
    const nkind: string = node.nat.kind
    el.dataset.nativeId = String(nid)
    el.dataset.nativeKind = nkind
    if (nkind === 'terminal') {
      const host = ensureTermHost(nid)
      if (host.el.parentElement !== el) {
        el.textContent = ''
        el.appendChild(host.el)
        host.measureAndResize()
      }
    } else if (nkind === 'editor') {
      const host = ensureEdHost(nid)
      if (host.el.parentElement !== el) {
        el.textContent = ''
        el.appendChild(host.el)
      }
    }
  }
}

// ---- Context Menu Overlay ----

let openMenuEl: HTMLElement | null = null

function closeMenu(notify = true): void {
  if (openMenuEl) {
    openMenuEl.remove()
    openMenuEl = null
  }
  menuBackdrop.style.display = 'none'
  if (notify) {
    post({ ev: 'menuClose' })
  }
}

menuBackdrop.addEventListener('mousedown', () => closeMenu())

function buildMenuDom(items: MenuItemSpec[]): HTMLElement {
  const box = document.createElement('div')
  box.className = 'ts-menu'
  for (const item of items) {
    if (item.k === 'line') {
      const d = document.createElement('div')
      d.className = 'ts-menu-line'
      box.appendChild(d)
    } else if (item.k === 'heading') {
      const d = document.createElement('div')
      d.className = 'ts-menu-head'
      d.textContent = item.title
      box.appendChild(d)
    } else if (item.k === 'group') {
      const row = document.createElement('div')
      row.className = 'ts-menu-item'
      row.innerHTML = `<span class="ts-menu-check"></span><div class="ts-menu-body"><div class="ts-menu-title"></div></div><span class="ts-menu-sc">›</span>`
      row.querySelector('.ts-menu-title')!.textContent = item.title
      let sub: HTMLElement | null = null
      row.addEventListener('mouseenter', () => {
        if (sub) {
          return
        }
        sub = buildMenuDom(item.items || [])
        const r = row.getBoundingClientRect()
        sub.style.left = `${Math.min(r.right + 2, window.innerWidth - 210)}px`
        sub.style.top = `${Math.min(r.top, window.innerHeight - 240)}px`
        document.body.appendChild(sub)
      })
      row.addEventListener('mouseleave', (e) => {
        const to = e.relatedTarget as Node | null
        if (sub && (!to || !sub.contains(to))) {
          sub.remove()
          sub = null
        }
      })
      box.appendChild(row)
    } else if (item.k === 'act') {
      const row = document.createElement('div')
      row.className = `ts-menu-item${item.enabled ? '' : ' dis'}`
      const ck = document.createElement('span')
      ck.className = 'ts-menu-check'
      ck.textContent = item.checked ? '✓' : ''
      row.appendChild(ck)
      if (item.art?.url) {
        const img = document.createElement('img')
        img.src = item.art.url
        img.style.width = '14px'
        img.style.height = '14px'
        row.appendChild(img)
      } else if (item.symbol) {
        const ic = document.createElement('span')
        ic.className = 'ts-icon'
        ic.style.width = '14px'
        ic.style.height = '14px'
        if (item.color) {
          ic.style.color = item.color
        }
        ic.innerHTML = symbolSvg(item.symbol)
        row.appendChild(ic)
      }
      const body = document.createElement('div')
      body.className = 'ts-menu-body'
      const title = document.createElement('div')
      title.className = 'ts-menu-title'
      title.textContent = item.title
      if (item.color) {
        title.style.color = item.color
      }
      body.appendChild(title)
      if (item.about) {
        const ab = document.createElement('div')
        ab.className = 'ts-menu-about'
        ab.textContent = item.about
        body.appendChild(ab)
      }
      row.appendChild(body)
      if (item.shortcut) {
        const sc = document.createElement('span')
        sc.className = 'ts-menu-sc'
        sc.textContent = item.shortcut
        row.appendChild(sc)
      }
      if (item.enabled) {
        row.addEventListener('click', (e) => {
          e.stopPropagation()
          document.querySelectorAll('.ts-menu').forEach((m) => m.remove())
          openMenuEl = null
          menuBackdrop.style.display = 'none'
          post({ ev: 'menuChoose', index: item.i })
        })
      }
      box.appendChild(row)
    }
  }
  return box
}

function openMenu(x: number, y: number, items: MenuItemSpec[]): void {
  closeMenu(false)
  menuBackdrop.style.display = 'block'
  const menu = buildMenuDom(items)
  document.body.appendChild(menu)
  const r = menu.getBoundingClientRect()
  const left = Math.max(6, Math.min(x * currentZoom, window.innerWidth - r.width - 8))
  const top = Math.max(6, Math.min(y * currentZoom, window.innerHeight - r.height - 8))
  menu.style.left = `${left}px`
  menu.style.top = `${top}px`
  openMenuEl = menu
}

// ---- Terminal Canvas Host ----

class TermHost {
  id: number
  el: HTMLElement
  canvas: HTMLCanvasElement
  ime: HTMLTextAreaElement
  ctx: CanvasRenderingContext2D
  family = 'Cascadia Mono, Consolas, monospace'
  fontSize = 13
  spacing = 1.2
  cw = 8
  ch = 18
  padX = 8
  padY = 8
  lastSnap: TermSnap | null = null
  selecting = false

  constructor(id: number) {
    this.id = id
    this.el = document.createElement('div')
    this.el.className = 'ts-terminal'
    this.el.dataset.nativeId = String(id)
    this.el.dataset.nativeKind = 'terminal'
    this.el.tabIndex = 0
    this.canvas = document.createElement('canvas')
    this.ctx = this.canvas.getContext('2d')!
    this.ime = document.createElement('textarea')
    this.ime.className = 'ts-ime-sink'
    this.el.appendChild(this.canvas)
    this.el.appendChild(this.ime)
    this.bind()
  }

  private cellOf(e: MouseEvent): {
    col: number
    row: number
    right: boolean
    x: number
    y: number
  } {
    const r = this.canvas.getBoundingClientRect()
    const x = (e.clientX - r.left) / (currentZoom || 1)
    const y = (e.clientY - r.top) / (currentZoom || 1)
    const colF = (x - this.padX) / this.cw
    const col = Math.max(0, Math.floor(colF))
    const row = Math.max(0, Math.floor((y - this.padY) / this.ch))
    return { col, row, right: colF - col > 0.5, x, y }
  }

  private bind(): void {
    new ResizeObserver(() => this.measureAndResize()).observe(this.el)
    this.el.addEventListener('mousedown', (e) => {
      this.ime.focus()
      const c = this.cellOf(e)
      if (e.button === 0) {
        if (e.ctrlKey || e.metaKey) {
          post({
            ev: 'termClick',
            id: this.id,
            col: c.col,
            row: c.row,
            x: c.x,
            y: c.y,
            button: 0,
            cmd: true,
            shift: e.shiftKey
          })
          return
        }
        this.selecting = true
        const kind = e.detail >= 3 ? 'line' : e.detail === 2 ? 'word' : 'simple'
        post({ ev: 'termSelect', id: this.id, kind, col: c.col, row: c.row, right: c.right })
      } else if (e.button === 1) {
        e.preventDefault()
        post({
          ev: 'termClick',
          id: this.id,
          col: c.col,
          row: c.row,
          x: c.x,
          y: c.y,
          button: 2,
          cmd: e.ctrlKey,
          shift: e.shiftKey
        })
      }
    })
    window.addEventListener('mousemove', (e) => {
      if (!this.selecting) {
        return
      }
      const c = this.cellOf(e)
      post({ ev: 'termSelect', id: this.id, kind: 'drag', col: c.col, row: c.row, right: c.right })
    })
    window.addEventListener('mouseup', () => {
      if (!this.selecting) {
        return
      }
      this.selecting = false
      post({ ev: 'termSelect', id: this.id, kind: 'end' })
    })
    this.el.addEventListener('mousemove', (e) => {
      if (this.selecting) {
        return
      }
      const c = this.cellOf(e)
      post({ ev: 'termHover', id: this.id, col: c.col, row: c.row, x: c.x, y: c.y })
    })
    this.el.addEventListener('mouseleave', () => {
      post({ ev: 'termHover', id: this.id, leave: true })
    })
    this.el.addEventListener('contextmenu', (e) => {
      e.preventDefault()
      e.stopPropagation()
      const c = this.cellOf(e)
      post({ ev: 'termMenu', id: this.id, x: c.x, y: c.y, ctrl: e.ctrlKey })
    })
    this.el.addEventListener(
      'wheel',
      (e) => {
        e.preventDefault()
        e.stopPropagation()
        const c = this.cellOf(e)
        const lines = Math.round(-e.deltaY / 36) || (e.deltaY > 0 ? -1 : 1)
        post({ ev: 'termWheel', id: this.id, lines, col: c.col, row: c.row })
      },
      { passive: false }
    )

    this.ime.addEventListener('focus', () => post({ ev: 'termFocus', id: this.id, on: true }))
    this.ime.addEventListener('blur', () => post({ ev: 'termFocus', id: this.id, on: false }))
    this.ime.addEventListener('compositionend', () => {
      if (this.ime.value) {
        post({ ev: 'termInput', id: this.id, text: this.ime.value })
        this.ime.value = ''
      }
    })
    this.ime.addEventListener('input', () => {
      if (isComposing) {
        return
      }
      if (this.ime.value) {
        post({ ev: 'termInput', id: this.id, text: this.ime.value })
        this.ime.value = ''
      }
    })
    this.ime.addEventListener('paste', (e) => {
      e.preventDefault()
      const text = e.clipboardData?.getData('text/plain')
      post({ ev: 'termPaste', id: this.id, text: text ?? null })
    })
    this.ime.addEventListener('keydown', (e) => {
      if (isComposing || e.isComposing || e.keyCode === 229) {
        return
      }
      if (['Control', 'Shift', 'Alt', 'Meta'].includes(e.key)) {
        return
      }
      const special = e.key.length > 1 || e.ctrlKey || e.altKey || e.metaKey
      if (special) {
        e.preventDefault()
        post({
          ev: 'termKey',
          id: this.id,
          code: keyCodeOf(e),
          key: e.key,
          ctrl: e.ctrlKey,
          alt: e.altKey,
          shift: e.shiftKey,
          cmd: e.metaKey
        })
      }
    })
  }

  measureAndResize(): void {
    const r = this.el.getBoundingClientRect()
    if (r.width < 10 || r.height < 10) {
      return
    }
    const dpr = window.devicePixelRatio || 1
    this.canvas.width = Math.round(r.width * dpr)
    this.canvas.height = Math.round(r.height * dpr)
    this.ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
    this.ctx.font = `${this.fontSize}px ${this.family}`
    this.cw = Math.max(4, this.ctx.measureText('M').width)
    this.ch = Math.max(10, Math.round(this.fontSize * 1.35 * this.spacing))
    post({ ev: 'termCell', id: this.id, cw: this.cw, ch: this.ch })
    const cols = Math.max(2, Math.floor((r.width - this.padX * 2) / this.cw))
    const rows = Math.max(1, Math.floor((r.height - this.padY * 2) / this.ch))
    post({ ev: 'termResize', id: this.id, cols, rows })
    this.draw()
  }

  update(msg: TermMsg): void {
    const fontChanged =
      msg.family !== this.family || msg.fontSize !== this.fontSize || msg.spacing !== this.spacing
    if (msg.family) {
      this.family = msg.family
    }
    if (msg.fontSize) {
      this.fontSize = msg.fontSize
    }
    if (msg.spacing) {
      this.spacing = msg.spacing
    }
    this.el.style.cursor = msg.hover ? 'pointer' : 'text'
    this.lastSnap = msg.snap
    if (msg.snap?.pad) {
      this.padX = msg.snap.pad[0]
      this.padY = msg.snap.pad[1]
    }
    if (fontChanged) {
      this.measureAndResize()
    } else {
      this.draw()
    }
  }

  draw(): void {
    const snap = this.lastSnap
    if (!snap) {
      return
    }
    const r = this.el.getBoundingClientRect()
    const ctx = this.ctx
    const dpr = window.devicePixelRatio || 1
    if (
      this.canvas.width !== Math.round(r.width * dpr) ||
      this.canvas.height !== Math.round(r.height * dpr)
    ) {
      this.canvas.width = Math.max(1, Math.round(r.width * dpr))
      this.canvas.height = Math.max(1, Math.round(r.height * dpr))
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
    ctx.fillStyle = snap.bg || '#0a0a0a'
    ctx.fillRect(0, 0, r.width, r.height)

    const baseline = Math.round(this.ch * 0.78)
    const grid: TermCell[][] = snap.grid || []
    for (let row = 0; row < grid.length; row++) {
      const cells = grid[row]
      if (!cells || cells.length === 0) {
        continue
      }
      const y = this.padY + row * this.ch
      for (const cell of cells) {
        const [col, ch, fg, bg, bits] = cell
        const x = this.padX + col * this.cw
        const w = bits & 16 ? this.cw * 2 : this.cw
        if (bg) {
          ctx.fillStyle = bg
          ctx.fillRect(x, y, w + 0.5, this.ch + 0.5)
        }
        if (ch && ch !== ' ') {
          const weight = bits & 1 ? 'bold ' : ''
          const italic = bits & 2 ? 'italic ' : ''
          ctx.font = `${italic}${weight}${this.fontSize}px ${this.family}`
          ctx.fillStyle = fg
          ctx.fillText(ch, x, y + baseline)
        }
        if (bits & 4) {
          ctx.fillStyle = fg
          ctx.fillRect(x, y + baseline + 2, w, 1)
        }
        if (bits & 8) {
          ctx.fillStyle = fg
          ctx.fillRect(x, y + Math.round(this.ch * 0.52), w, 1)
        }
      }
    }

    if (snap.cursor) {
      const cx = this.padX + snap.cursor.c * this.cw
      const cy = this.padY + snap.cursor.r * this.ch
      ctx.fillStyle = snap.curColor || '#fff'
      ctx.strokeStyle = snap.curColor || '#fff'
      if (snap.cursor.s === 'beam') {
        ctx.fillRect(cx, cy, 2, this.ch)
      } else if (snap.cursor.s === 'underline') {
        ctx.fillRect(cx, cy + this.ch - 2, this.cw, 2)
      } else if (snap.cursor.s === 'hollow') {
        ctx.strokeRect(cx + 0.5, cy + 0.5, this.cw - 1, this.ch - 1)
      } else {
        ctx.globalAlpha = 0.65
        ctx.fillRect(cx, cy, this.cw, this.ch)
        ctx.globalAlpha = 1
      }
      this.ime.style.left = `${cx}px`
      this.ime.style.top = `${cy}px`
    }

    // Subtle scrollback indicator
    if (snap.hist > 0 && snap.off > 0) {
      const total = snap.hist + snap.rows
      const thumbH = Math.max(24, (snap.rows / total) * r.height)
      const ratio = 1 - snap.off / snap.hist
      const thumbY = ratio * (r.height - thumbH)
      ctx.fillStyle = 'rgba(180,180,190,0.38)'
      ctx.fillRect(r.width - 6, thumbY, 4, thumbH)
    }
  }
}

function ensureTermHost(id: number): TermHost {
  let host = termStates.get(id)
  if (!host) {
    host = new TermHost(id)
    termStates.set(id, host)
  }
  return host
}

// ---- Code Editor Host ----

class EdHost {
  id: number
  el: HTMLElement
  stickyEl: HTMLElement
  scrollEl: HTMLElement
  contentEl: HTMLElement
  ime: HTMLTextAreaElement
  state: EdState | null = null

  constructor(id: number) {
    this.id = id
    this.el = document.createElement('div')
    this.el.className = 'ts-editor'
    this.el.dataset.nativeId = String(id)
    this.el.dataset.nativeKind = 'editor'
    this.el.tabIndex = 0
    this.stickyEl = document.createElement('div')
    this.stickyEl.className = 'ts-ed-sticky'
    this.scrollEl = document.createElement('div')
    this.scrollEl.className = 'ts-ed-scroll'
    this.contentEl = document.createElement('div')
    this.contentEl.className = 'ts-ed-content'
    this.scrollEl.appendChild(this.contentEl)
    this.ime = document.createElement('textarea')
    this.ime.className = 'ts-ime-sink'
    this.el.appendChild(this.stickyEl)
    this.el.appendChild(this.scrollEl)
    this.el.appendChild(this.ime)
    this.bind()
  }

  private bind(): void {
    let raf = 0
    this.scrollEl.addEventListener('scroll', () => {
      if (raf) {
        return
      }
      raf = requestAnimationFrame(() => {
        raf = 0
        post({
          ev: 'edScroll',
          id: this.id,
          top: this.scrollEl.scrollTop,
          left: this.scrollEl.scrollLeft,
          vh: this.scrollEl.clientHeight,
          vw: this.scrollEl.clientWidth
        })
      })
    })
    this.el.addEventListener('mousedown', () => this.ime.focus())
    this.el.addEventListener('contextmenu', (e) => {
      e.preventDefault()
      e.stopPropagation()
      const r = this.el.getBoundingClientRect()
      const inv = 1 / (currentZoom || 1)
      post({
        ev: 'edMenu',
        id: this.id,
        x: (e.clientX - r.left) * inv,
        y: (e.clientY - r.top) * inv
      })
    })
    this.ime.addEventListener('focus', () => post({ ev: 'edFocus', id: this.id, on: true }))
    this.ime.addEventListener('blur', () => post({ ev: 'edFocus', id: this.id, on: false }))
    this.ime.addEventListener('compositionend', () => {
      if (this.ime.value) {
        post({ ev: 'edInput', id: this.id, text: this.ime.value })
        this.ime.value = ''
      }
    })
    this.ime.addEventListener('input', () => {
      if (isComposing) {
        return
      }
      if (this.ime.value) {
        post({ ev: 'edInput', id: this.id, text: this.ime.value })
        this.ime.value = ''
      }
    })
    this.ime.addEventListener('keydown', (e) => {
      if (isComposing || e.isComposing || e.keyCode === 229) {
        return
      }
      if (['Control', 'Shift', 'Alt', 'Meta'].includes(e.key)) {
        return
      }
      const nav = [
        'Backspace',
        'Delete',
        'Enter',
        'Tab',
        'ArrowLeft',
        'ArrowRight',
        'ArrowUp',
        'ArrowDown',
        'Home',
        'End',
        'Escape'
      ]
      if (nav.includes(e.key) || (e.ctrlKey && e.key === ' ')) {
        e.preventDefault()
        post({
          ev: 'edKey',
          id: this.id,
          key: e.key,
          shift: e.shiftKey,
          ctrl: e.ctrlKey,
          alt: e.altKey
        })
      }
    })
  }

  update(st: EdState): void {
    this.state = st
    const c = st.colors
    this.el.style.backgroundColor = c.bg
    this.el.style.color = c.text
    this.scrollEl.style.fontFamily = `"${st.font}", "Cascadia Mono", Consolas, monospace`
    this.scrollEl.style.fontSize = `${st.size}px`
    this.scrollEl.style.fontWeight = String(st.weight || 400)
    const lh = st.lh || 20
    const digits = Math.max(2, String(st.total || 1).length)
    const gutterW = Math.ceil(14 + digits * (st.size * 0.62) + 22)

    // Sticky headers
    this.stickyEl.textContent = ''
    if (st.sticky && st.sticky.length > 0) {
      this.stickyEl.style.display = 'block'
      this.stickyEl.style.backgroundColor = c.bg
      this.stickyEl.style.fontSize = `${st.size}px`
      for (const h of st.sticky) {
        const r = document.createElement('div')
        r.style.display = 'flex'
        r.style.height = `${lh}px`
        r.style.lineHeight = `${lh}px`
        r.style.cursor = 'pointer'
        r.innerHTML = `<span style="width:${gutterW}px;text-align:right;padding-right:10px;color:${c.nums};flex-shrink:0">${h.i + 1}</span><span></span>`
        r.lastElementChild!.textContent = h.t
        this.stickyEl.appendChild(r)
      }
    } else {
      this.stickyEl.style.display = 'none'
    }

    const totalH = (st.total || 1) * lh + 60
    this.contentEl.style.height = `${totalH}px`
    // Preserve zone host elements across line redraws.
    const existingZones = new Map<string, HTMLElement>()
    for (const z of Array.from(this.contentEl.querySelectorAll('.ts-ed-zone')) as HTMLElement[]) {
      if (z.dataset.zoneId) {
        existingZones.set(z.dataset.zoneId, z)
      }
    }
    this.contentEl.textContent = ''

    const [selA, selB] = st.sel || [0, 0]
    const selLo = Math.min(selA, selB)
    const selHi = Math.max(selA, selB)
    const charW = Math.max(6, st.size * 0.6)

    for (const line of st.lines || []) {
      const y = 6 + line.i * lh
      const row = document.createElement('div')
      row.className = 'ts-ed-row'
      row.style.top = `${y}px`
      row.style.height = `${lh}px`
      row.style.lineHeight = `${lh}px`
      const lineEnd = line.st + (line.t?.length || 0)
      const isCaretLine = selA >= line.st && selA <= lineEnd
      if (line.bg) {
        row.style.backgroundColor = line.bg
      } else if (isCaretLine) {
        row.style.backgroundColor = c.line
      }

      const gut = document.createElement('div')
      gut.className = 'ts-ed-gutter'
      gut.style.width = `${gutterW}px`
      gut.style.color = c.nums
      if (line.mk) {
        const mk = document.createElement('span')
        mk.className = 'ts-ed-mark'
        mk.style.backgroundColor =
          line.mk === 'a' ? c.added : line.mk === 'r' ? c.removed : c.changed
        gut.appendChild(mk)
      }
      const numSpan = document.createElement('span')
      numSpan.textContent = String(line.i + 1)
      gut.appendChild(numSpan)
      if (line.fd > 0) {
        const fbtn = document.createElement('span')
        fbtn.textContent = line.fd === 2 ? '▸' : '▾'
        fbtn.style.fontSize = '10px'
        fbtn.style.opacity = '0.65'
        fbtn.addEventListener('click', (e) => {
          e.stopPropagation()
          post({ ev: 'edFold', id: this.id, line: line.i })
        })
        gut.appendChild(fbtn)
      }
      gut.addEventListener('click', (e) => {
        e.stopPropagation()
        if (st.picks) {
          post({ ev: 'edNumber', id: this.id, a: line.i + 1, b: line.i + 1 })
        }
      })
      gut.addEventListener('contextmenu', (e) => {
        e.preventDefault()
        e.stopPropagation()
        const r = this.el.getBoundingClientRect()
        const inv = 1 / (currentZoom || 1)
        post({
          ev: 'edBeside',
          id: this.id,
          line: line.i + 1,
          x: (e.clientX - r.left) * inv,
          y: (e.clientY - r.top) * inv
        })
      })
      row.appendChild(gut)

      const code = document.createElement('div')
      code.className = `ts-ed-code${st.wraps ? ' wrap' : ''}`
      const raw: string = line.t || ''
      const spans: EdSpan[] = line.sp || []
      if (spans.length === 0) {
        code.textContent = raw
      } else {
        let pos = 0
        for (const [s, e, color, bits] of spans) {
          if (s > pos) {
            code.appendChild(document.createTextNode(raw.slice(pos, s)))
          }
          const sp = document.createElement('span')
          sp.textContent = raw.slice(s, e)
          if (color) {
            sp.style.color = color
          }
          if (bits & 1) {
            sp.style.fontWeight = '700'
          }
          if (bits & 2) {
            sp.style.fontStyle = 'italic'
          }
          if (bits & 4) {
            sp.style.textDecoration = 'underline'
          }
          if (bits & 8) {
            sp.style.textDecoration = 'line-through'
          }
          code.appendChild(sp)
          pos = e
        }
        if (pos < raw.length) {
          code.appendChild(document.createTextNode(raw.slice(pos)))
        }
      }

      // Highlight selection / caret on this line.
      if (selHi > selLo && selHi > line.st && selLo <= lineEnd) {
        const aCol = Math.max(0, selLo - line.st)
        const bCol = Math.min(raw.length, selHi - line.st)
        const hi = document.createElement('div')
        hi.style.position = 'absolute'
        hi.style.left = `${6 + aCol * charW}px`
        hi.style.width = `${Math.max(4, (bCol - aCol) * charW)}px`
        hi.style.top = '0'
        hi.style.bottom = '0'
        hi.style.backgroundColor = 'rgba(96,165,250,0.28)'
        hi.style.pointerEvents = 'none'
        code.appendChild(hi)
      }
      if (isCaretLine && st.editable) {
        const col = Math.max(0, selA - line.st)
        const caret = document.createElement('div')
        caret.className = 'ts-ed-caret'
        caret.style.left = `${6 + col * charW}px`
        caret.style.backgroundColor = c.accent || '#60a5fa'
        code.appendChild(caret)
      }

      code.addEventListener('mousedown', (e) => {
        const r = code.getBoundingClientRect()
        const col = Math.max(0, Math.min(raw.length, Math.round((e.clientX - r.left - 6) / charW)))
        const unit = line.st + col
        if (e.ctrlKey || e.metaKey) {
          post({ ev: 'edFollow', id: this.id, unit })
        } else {
          post({ ev: 'edSelect', id: this.id, a: unit, b: unit })
        }
      })
      row.appendChild(code)
      this.contentEl.appendChild(row)
    }

    // Re-attach inline diff/comment/conflict zones.
    for (const z of st.zones || []) {
      let host = existingZones.get(z.id)
      if (!host) {
        host = document.createElement('div')
        host.className = 'ts-ed-zone'
        host.dataset.zoneId = z.id
        zoneHosts.set(z.id, host)
      }
      host.style.top = `${6 + z.line * lh}px`
      host.style.minHeight = `${z.h}px`
      if (z.bg) {
        host.style.backgroundColor = z.bg
      }
      this.contentEl.appendChild(host)
    }

    if (Math.abs(this.scrollEl.scrollTop - (st.scrollTop || 0)) > 2) {
      this.scrollEl.scrollTop = st.scrollTop || 0
    }
  }
}

function ensureEdHost(id: number): EdHost {
  let host = edStates.get(id)
  if (!host) {
    host = new EdHost(id)
    edStates.set(id, host)
  }
  return host
}

// ---- Incoming Commands from Rust ----

webview?.addEventListener('message', (event) => {
  const msg = (
    typeof event.data === 'string' ? JSON.parse(event.data) : event.data
  ) as HostMsg | null
  if (!msg || !msg.op) {
    return
  }
  switch (msg.op) {
    case 'tree': {
      mainTreeId = Number(msg.tree)
      const prev = rootEl.firstElementChild as HTMLElement | undefined
      const next = renderNode(msg.root, mainTreeId, prev)
      next.style.width = '100%'
      next.style.height = '100%'
      if (next !== prev) {
        rootEl.textContent = ''
        rootEl.appendChild(next)
      }
      // Sync root background color to body for zero-flash resize.
      if (msg.root?.lk?.bg) {
        document.documentElement.style.backgroundColor = msg.root.lk.bg
        document.body.style.backgroundColor = msg.root.lk.bg
      }
      queueLayout()
      break
    }
    case 'zoneTree': {
      const host = zoneHosts.get(msg.zone)
      if (host) {
        const prev = host.firstElementChild as HTMLElement | undefined
        const next = renderNode(msg.root, Number(msg.tree), prev)
        if (next !== prev) {
          host.textContent = ''
          host.appendChild(next)
        }
        queueLayout()
      }
      break
    }
    case 'listPatch': {
      const el = domById.get(Number(msg.id))
      if (el) {
        patchList(el, msg.ls, Number(msg.tree))
        queueLayout()
      }
      break
    }
    case 'zoom': {
      currentZoom = Number(msg.by) || 1.0
      rootEl.style.transform = currentZoom === 1 ? '' : `scale(${currentZoom})`
      rootEl.style.width = `${100 / currentZoom}%`
      rootEl.style.height = `${100 / currentZoom}%`
      queueLayout()
      break
    }
    case 'focus': {
      const el = domById.get(Number(msg.id))
      const target = (el?.querySelector('input,textarea') as HTMLElement | null) ?? el
      target?.focus()
      break
    }
    case 'focusNative': {
      const nid = Number(msg.id)
      const th = termStates.get(nid)
      if (th) {
        th.ime.focus()
        break
      }
      const eh = edStates.get(nid)
      if (eh) {
        eh.ime.focus()
        break
      }
      break
    }
    case 'blur': {
      ;(document.activeElement as HTMLElement | null)?.blur()
      break
    }
    case 'fieldInsert': {
      const el = msg.id !== undefined ? domById.get(Number(msg.id)) : null
      const active = document.activeElement as HTMLElement | null
      const inp =
        (el?.querySelector('input,textarea') as HTMLInputElement | HTMLTextAreaElement | null) ??
        (active && (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA')
          ? (active as HTMLInputElement | HTMLTextAreaElement)
          : null)
      if (inp) {
        const nid =
          msg.id !== undefined
            ? Number(msg.id)
            : Number((inp.closest('[data-nid]') as HTMLElement | null)?.dataset.nid ?? '0')
        insertTextIntoField(inp, nid, msg.text ?? '')
      }
      break
    }
    case 'fieldEdit': {
      const fid = Number(msg.id)
      const el = domById.get(fid)
      const inp = el?.querySelector('input,textarea') as
        | HTMLInputElement
        | HTMLTextAreaElement
        | null
      if (!inp) {
        break
      }
      const act = String(msg.action || '')
      inp.focus()
      if (act === 'selectAll') {
        inp.select()
      } else if (act === 'copy' || act === 'cut') {
        const s0 = inp.selectionStart ?? 0
        const s1 = inp.selectionEnd ?? s0
        if (s1 > s0) {
          post({ ev: 'clipboardWrite', text: inp.value.slice(s0, s1) })
          if (act === 'cut' && !inp.disabled && !inp.readOnly) {
            if (typeof inp.setRangeText === 'function') {
              inp.setRangeText('', s0, s1, 'start')
            } else {
              inp.value = inp.value.slice(0, s0) + inp.value.slice(s1)
              inp.setSelectionRange(s0, s0)
            }
            emitFieldChange(inp, fid)
          }
        }
      }
      break
    }
    case 'editAction': {
      const action = String(msg.name || '')
      const active = document.activeElement as HTMLElement | null
      const inInp =
        active &&
        (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA') &&
        !active.classList.contains('ts-ime-sink')
          ? (active as HTMLInputElement | HTMLTextAreaElement)
          : null
      if (inInp) {
        const nid = Number((inInp.closest('[data-nid]') as HTMLElement | null)?.dataset.nid ?? '0')
        if ((action === 'paste' || action === 'pasteAndMatchStyle') && msg.text) {
          insertTextIntoField(inInp, nid, msg.text)
          break
        }
        if (action === 'selectAll') {
          inInp.select()
          break
        }
        if (action === 'copy' || action === 'cut') {
          const s0 = inInp.selectionStart ?? 0
          const s1 = inInp.selectionEnd ?? s0
          if (s1 > s0) {
            post({ ev: 'clipboardWrite', text: inInp.value.slice(s0, s1) })
            if (action === 'cut' && !inInp.disabled && !inInp.readOnly) {
              if (typeof inInp.setRangeText === 'function') {
                inInp.setRangeText('', s0, s1, 'start')
              } else {
                inInp.value = inInp.value.slice(0, s0) + inInp.value.slice(s1)
                inInp.setSelectionRange(s0, s0)
              }
              emitFieldChange(inInp, nid)
            }
          }
          break
        }
      } else if (action === 'copy') {
        const sel = window.getSelection()?.toString() ?? ''
        if (sel) {
          post({ ev: 'clipboardWrite', text: sel })
          break
        }
      }
      const map: Record<string, string> = {
        copy: 'copy',
        cut: 'cut',
        paste: 'paste',
        pasteAndMatchStyle: 'paste',
        selectAll: 'selectAll',
        undo: 'undo',
        redo: 'redo',
        delete: 'delete'
      }
      const cmd = map[action]
      if (cmd) {
        try {
          document.execCommand(cmd)
        } catch {}
      }
      break
    }
    case 'setField': {
      const el = domById.get(Number(msg.id))
      const inp = el?.querySelector('input,textarea') as
        | HTMLInputElement
        | HTMLTextAreaElement
        | null
      if (inp) {
        inp.value = msg.value ?? ''
        if (msg.focus) {
          inp.focus()
        }
        if (msg.caret !== undefined) {
          inp.setSelectionRange(msg.caret, msg.caret)
        }
      }
      break
    }
    case 'menuOpen': {
      openMenu(Number(msg.x), Number(msg.y), msg.items || [])
      break
    }
    case 'termFrame': {
      ensureTermHost(Number(msg.id)).update(msg)
      break
    }
    case 'termFont': {
      const th = ensureTermHost(Number(msg.id))
      th.family = msg.family || th.family
      th.fontSize = msg.size || th.fontSize
      th.spacing = msg.spacing || th.spacing
      th.measureAndResize()
      break
    }
    case 'edState': {
      ensureEdHost(Number(msg.id)).update(msg)
      break
    }
    case 'driveClick': {
      const el = domById.get(Number(msg.id))
      if (el) {
        const target = (el.querySelector('input,textarea') as HTMLElement | null) ?? el
        target.focus()
        el.click()
      }
      break
    }
    case 'driveScroll': {
      const el = domById.get(Number(msg.id))
      if (el) {
        el.scrollTop += Number(msg.dy || 0)
        el.scrollLeft += Number(msg.dx || 0)
      }
      break
    }
    case 'driveType': {
      const active = document.activeElement as HTMLInputElement | HTMLTextAreaElement | null
      if (active && (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA')) {
        active.setRangeText(
          String(msg.text || ''),
          active.selectionStart ?? active.value.length,
          active.selectionEnd ?? active.value.length,
          'end'
        )
        active.dispatchEvent(new Event('input', { bubbles: true }))
      }
      break
    }
    case 'driveKey': {
      const active = document.activeElement as HTMLElement | null
      const code = Number(msg.code || 0)
      const text = String(msg.text || '')
      const mods = msg.mods || {}
      const termEl = active?.closest('.ts-terminal') as HTMLElement | null
      if (termEl?.dataset.nativeId) {
        post({ ev: 'termKey', id: Number(termEl.dataset.nativeId), code, text, mods })
        break
      }
      const edEl = active?.closest('.ts-editor') as HTMLElement | null
      if (edEl?.dataset.nativeId) {
        post({ ev: 'edKey', id: Number(edEl.dataset.nativeId), code, text, mods })
        break
      }
      if (active) {
        const keyMap: Record<number, string> = {
          36: 'Enter',
          53: 'Escape',
          48: 'Tab',
          51: 'Backspace',
          117: 'Delete',
          123: 'ArrowLeft',
          124: 'ArrowRight',
          125: 'ArrowDown',
          126: 'ArrowUp'
        }
        const key = keyMap[code] ?? text
        active.dispatchEvent(
          new KeyboardEvent('keydown', {
            key,
            bubbles: true,
            cancelable: true,
            ctrlKey: !!mods.ctrl || !!mods.cmd,
            shiftKey: !!mods.shift,
            altKey: !!mods.alt
          })
        )
      }
      break
    }
  }
})

window.addEventListener('resize', queueLayout)
post({ ev: 'ready' })
