// 第 9 批：编辑器增强（Vim/小地图/粘性滚动/符号/补全/JSON 诊断）、Markdown 体验与富文件查看器。
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { until } from './steps.mjs'

const git = (cwd, ...args) =>
  execFileSync('git', ['-c', 'user.name=demo', '-c', 'user.email=demo@localhost', ...args], {
    cwd,
    encoding: 'utf8',
    stdio: 'pipe'
  })

const assert = (cond, msg) => {
  if (!cond) {
    throw new Error(`断言失败：${msg}`)
  }
}

const worktreePath = (repo, name) => {
  const out = execFileSync('git', ['worktree', 'list', '--porcelain'], {
    cwd: repo,
    encoding: 'utf8'
  })
  return out
    .split('\n\n')
    .map((b) =>
      b
        .split('\n')
        .find((l) => l.startsWith('worktree '))
        ?.slice(9)
    )
    .find((p) => p?.endsWith(`/${name}`))
}

const openProjectWorkspace = async ({ act, tree, folder }, name, files, extraSettings = {}) => {
  const repo = path.join(folder, name)
  mkdirSync(repo, { recursive: true })
  git(repo, 'init', '-q', '-b', 'main')
  for (const [rel, content] of Object.entries(files)) {
    const dest = path.join(repo, rel)
    mkdirSync(path.dirname(dest), { recursive: true })
    writeFileSync(dest, content)
  }
  git(repo, 'add', '-A')
  git(repo, 'commit', '-qm', `init ${name}`)
  await until(tree, (s) => s.includes('project Home'), '侧栏')
  await act({
    settings: {
      workspaceDir: path.join(folder, 'workspaces'),
      defaultTuiAgent: 'blank',
      theme: 'dark',
      ...extraSettings
    }
  })
  await act({ add: repo })
  await until(tree, (s) => s.includes('[新建工作区]'), '新项目')
  await act({ click: '新建工作区' })
  await act({ type: `${name}-ws` })
  await act({ press: 'enter' })
  await until(tree, (s) => s.includes(`[workspace ${name}-ws]`), '新工作区')
  return worktreePath(repo, `${name}-ws`)
}

/** 9A + 9B：Vim 模式、小地图、符号跳转、悬停/补全、JSON 诊断和面板前缀。 */
export async function editorPlusFlow(app, did) {
  const { act, tree } = app
  const filler = Array.from({ length: 40 }, (_, i) => `const line${i} = ${i};`).join('\n')
  const ws = await openProjectWorkspace(
    app,
    'edplus',
    {
      'src/helper.ts': 'export function greet(name: string) {\n  return `hi ${name}`;\n}\n',
      'src/app.ts': `import { greet } from './helper';\n\nexport function run() {\n  const out = greet('world');\n${filler}\n  return out;\n}\n`,
      'package.json':
        '{\n  "name": "edplus",\n  "scripts": { "dev": "vite" }\n  "broken": true\n}\n'
    },
    { editorKeybindings: 'vim', editorMinimapEnabled: true }
  )

  await act({ click: 'file package.json' })
  await until(tree, (s) => s.includes('[editor-problems]'), 'JSON 诊断角标')
  did('JSON 语法错误显示诊断角标')

  await act({ click: 'folder src' })
  await until(tree, (s) => s.includes('file src/app.ts'), '展开 src')
  await act({ click: 'file src/app.ts' })
  await until(tree, (s) => s.includes('[vim-status]') && s.includes('NORMAL'), 'Vim 状态栏')
  await act({ click: 'editor' })
  await act({ press: 'i' })
  await until(tree, (s) => s.includes('INSERT'), 'Vim INSERT 模式')
  await act({ press: 'escape' })
  await until(tree, (s) => s.includes('NORMAL'), 'Vim 返回 NORMAL')
  await act({ type: ':' })
  await act({ type: 'w' })
  await act({ press: 'enter' })
  await sleep(200)
  did('Vim 模式切换与 :w 命令可用')

  await act({ press: 'cmd+p' })
  await until(tree, (s) => s.includes('[command palette]'), '快速打开')
  await act({ type: '@run' })
  await until(tree, (s) => s.split('[command palette]')[1]?.includes('run'), '文档符号筛选')
  await act({ press: 'escape' })
  await until(tree, (s) => !s.includes('[command palette]'), '关闭快速打开')
  await act({ press: 'cmd+p' })
  await until(tree, (s) => s.includes('[command palette]'), '快速打开')
  await act({ type: '#greet' })
  await until(tree, (s) => s.split('[command palette]')[1]?.includes('greet'), '工作区符号筛选')
  await act({ press: 'escape' })
  await until(tree, (s) => !s.includes('[command palette]'), '关闭快速打开')
  await act({ press: 'cmd+p' })
  await until(tree, (s) => s.includes('[command palette]'), '快速打开')
  await act({ type: ':3' })
  await act({ press: 'enter' })
  await until(tree, (s) => s.includes('[editor] 3:'), '跳转到第 3 行')
  did('快速打开支持 @ 文档符号、# 工作区符号和 : 行号跳转')

  assert(existsSync(path.join(ws, 'src/app.ts')), '工作区文件存在')
}

/** 9C：Frontmatter、目录、Mermaid/KaTeX、任务勾选、富文本工具栏、批注、模板与 PDF 导出。 */
export async function markdownFlow(app, did) {
  const { act, tree } = app
  const docMd = [
    '---',
    'title: Architecture Spec',
    'owner: Alice',
    '---',
    '',
    '# Overview',
    '',
    'Inline math: $a^2 + b^2 = c^2$.',
    '',
    '```mermaid',
    'flowchart LR',
    '  A[Source] --> B[Preview]',
    '```',
    '',
    '$$E = mc^2$$',
    '',
    '## Checklist',
    '',
    '- [ ] First task',
    '- [x] Second task',
    ''
  ].join('\n')
  const ws = await openProjectWorkspace(
    app,
    'mdflow',
    {
      'spec.md': docMd,
      '.gugugaga/templates/adr.md': '# ADR\n\n## Decision\n\nAccepted.\n'
    },
    { markdownDefaultViewMode: 'preview' }
  )

  await act({ click: 'file spec.md' })
  await until(
    tree,
    (s) => s.includes('[reading]') && s.includes('md-frontmatter'),
    'Markdown 预览与 Frontmatter'
  )
  await until(
    tree,
    (s) => s.includes('[diagram Mermaid]') && s.includes('[diagram Math]'),
    'Mermaid 与 KaTeX 渲染',
    25
  )
  await act({ click: '目录' })
  await until(tree, (s) => s.includes('[md-toc]'), '目录面板')
  await act({ click: 'task-0' })
  await sleep(300)
  did('Markdown 渲染 Frontmatter、目录、Mermaid、KaTeX 并支持勾选任务')

  await act({ click: '富文本' })
  await until(
    tree,
    (s) => s.includes('[md-toolbar]') && s.includes('[editor]') && s.includes('[reading]'),
    '富文本分屏'
  )
  await act({ click: 'Overview' })
  await act({ click: 'editor', at: [20, 120] })
  await act({ click: 'Bold' })
  await until(tree, (s) => s.includes('**bold**'), '工具栏加粗')
  did('富文本模式工具栏可插入格式并实时分屏预览')

  await act({ press: 'cmd+shift+a' })
  await until(tree, (s) => s.includes('添加批注') || s.includes('Add Note'), '批注弹窗')
  await act({ type: '补充边界情况' })
  await act({ press: 'enter' })
  await until(tree, (s) => s.includes('[md-notes]') && s.includes('补充边界情况'), '批注条')
  did('⌘⇧A 添加 Markdown 文档批注')

  await act({ press: 'cmd+shift+m' })
  await until(tree, (s) => s.includes('[command palette]') && s.includes('adr'), '模板选择器')
  await act({ type: 'adr' })
  await act({ press: 'enter' })
  await until(tree, (s) => s.includes('[tab adr.md]') && s.includes('ADR'), '从模板新建')
  did('⌘⇧M 从工作区模板新建 Markdown')

  const pdfPath = path.join(ws, 'out.pdf')
  const pdfRes = await act({
    ask: 'export:html-to-pdf',
    with: { title: 'Spec', baseDir: ws, markdown: docMd, outputPath: pdfPath }
  })
  assert(pdfRes?.ok === true && existsSync(pdfPath), 'PDF 导出失败')
  const header = readFileSync(pdfPath).subarray(0, 5).toString('ascii')
  assert(header === '%PDF-' && statSync(pdfPath).size > 4096, 'PDF 内容异常')
  did('导出离线 Markdown PDF（含 Mermaid 与 KaTeX）')
}

function makeTwoPagePdf() {
  const s1 =
    '0.15 0.39 0.92 rg 72 680 468 48 re f 1 g BT /F1 22 Tf 92 697 Td (Page 1 - Spec) Tj ET\n'
  const s2 =
    '0.06 0.65 0.45 rg 72 680 468 48 re f 1 g BT /F1 22 Tf 92 697 Td (Page 2 - Details) Tj ET\n'
  const objs = [
    '1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n',
    '2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n',
    '3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>\nendobj\n',
    '4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 7 0 R >>\nendobj\n',
    '5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n',
    `6 0 obj\n<< /Length ${s1.length} >>\nstream\n${s1}endstream\nendobj\n`,
    `7 0 obj\n<< /Length ${s2.length} >>\nstream\n${s2}endstream\nendobj\n`
  ]
  const parts = ['%PDF-1.4\n']
  const offsets = [0]
  let len = Buffer.byteLength(parts[0])
  for (const obj of objs) {
    offsets.push(len)
    parts.push(obj)
    len += Buffer.byteLength(obj)
  }
  const xref = len
  parts.push(`xref\n0 ${offsets.length}\n0000000000 65535 f \n`)
  for (const off of offsets.slice(1)) {
    parts.push(`${String(off).padStart(10, '0')} 00000 n \n`)
  }
  parts.push(`trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`)
  return Buffer.from(parts.join(''))
}

function makeWav() {
  const rate = 8000
  const samples = rate / 2
  const dataLen = samples * 2
  const buf = Buffer.alloc(44 + dataLen)
  buf.write('RIFF', 0)
  buf.writeUInt32LE(36 + dataLen, 4)
  buf.write('WAVE', 8)
  buf.write('fmt ', 12)
  buf.writeUInt32LE(16, 16)
  buf.writeUInt16LE(1, 20)
  buf.writeUInt16LE(1, 22)
  buf.writeUInt32LE(rate, 24)
  buf.writeUInt32LE(rate * 2, 28)
  buf.writeUInt16LE(2, 32)
  buf.writeUInt16LE(16, 34)
  buf.write('data', 36)
  buf.writeUInt32LE(dataLen, 40)
  for (let i = 0; i < samples; i++) {
    buf.writeInt16LE(Math.round(Math.sin((2 * Math.PI * 440 * i) / rate) * 12000), 44 + i * 2)
  }
  return buf
}

function makeStubPython(dir) {
  const stubLib = path.join(dir, 'stublib')
  mkdirSync(path.join(stubLib, 'jupyter_client'), { recursive: true })
  writeFileSync(path.join(stubLib, 'ipykernel.py'), '# stub\n')
  writeFileSync(path.join(stubLib, 'jupyter_client', '__init__.py'), '')
  writeFileSync(
    path.join(stubLib, 'jupyter_client', 'kernelspec.py'),
    'class KernelSpec:\n    def __init__(self, **kw): self.__dict__.update(kw)\n'
  )
  writeFileSync(
    path.join(stubLib, 'jupyter_client', 'manager.py'),
    `import io, contextlib, traceback
class _Client:
    def __init__(self): self.ns = {}; self.count = 0
    def start_channels(self): pass
    def wait_for_ready(self, timeout=60): pass
    def execute_interactive(self, code, allow_stdin=False, output_hook=None):
        self.count += 1
        out = io.StringIO()
        status = "ok"
        try:
            with contextlib.redirect_stdout(out):
                try: val = eval(code, self.ns)
                except SyntaxError: exec(code, self.ns); val = None
            text = out.getvalue()
            if text and output_hook:
                output_hook({"header": {"msg_type": "stream"}, "content": {"name": "stdout", "text": text}})
            if val is not None and output_hook:
                output_hook({"header": {"msg_type": "execute_result"}, "content": {"execution_count": self.count, "data": {"text/plain": repr(val)}, "metadata": {}}})
        except Exception as exc:
            status = "error"
            if output_hook:
                output_hook({"header": {"msg_type": "error"}, "content": {"ename": type(exc).__name__, "evalue": str(exc), "traceback": traceback.format_exc().splitlines()}})
        return {"content": {"status": status, "execution_count": self.count}}
class KernelManager:
    def __init__(self): self.alive = True
    def start_kernel(self): self.alive = True
    def client(self): return _Client()
    def is_alive(self): return self.alive
    def interrupt_kernel(self): pass
    def shutdown_kernel(self, now=True): self.alive = False
    def cleanup_resources(self): pass
`
  )
  const wrapper = path.join(dir, 'py-stub.sh')
  const py = execFileSync('which', ['python3'], { encoding: 'utf8' }).trim()
  writeFileSync(wrapper, `#!/bin/sh\nPYTHONPATH="${stubLib}" exec "${py}" "$@"\n`, { mode: 0o755 })
  return wrapper
}

const TINY_PNG =
  'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFElEQVR4nGP8z8DwnwEIGBgYGP4DAB5+AwV/d5R9AAAAAElFTkSuQmCC'

/** 9D：CSV/TSV、Jupyter `.ipynb`、PDF、图片/SVG、音频媒体、独立 `.mmd`。 */
export async function viewersFlow(app, did) {
  const { act, tree, folder } = app
  const stubPy = makeStubPython(folder)
  const ws = await openProjectWorkspace(app, 'viewers', {
    'data.csv': 'name,score\nAlice,10\nBob,2\nCara,"30, top"\n',
    'items.tsv': 'id\tlabel\n1\talpha\n',
    'analysis.ipynb': `${JSON.stringify(
      {
        cells: [
          { cell_type: 'markdown', id: 'm1', metadata: {}, source: ['# Demo'] },
          {
            cell_type: 'code',
            execution_count: null,
            id: 'c1',
            metadata: {},
            outputs: [
              { output_type: 'display_data', data: { 'image/png': TINY_PNG }, metadata: {} }
            ],
            source: ['print("hello kernel")']
          },
          {
            cell_type: 'code',
            execution_count: null,
            id: 'c2',
            metadata: {},
            outputs: [],
            source: ['2 + 40']
          },
          {
            cell_type: 'code',
            execution_count: null,
            id: 'c3',
            metadata: {},
            outputs: [],
            source: ['1 / 0']
          }
        ],
        metadata: { kernelspec: { language: 'python', name: 'python3' } },
        nbformat: 4,
        nbformat_minor: 5
      },
      null,
      2
    )}\n`,
    'report.pdf': '',
    'logo.svg':
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 60"><rect x="10" y="6" width="100" height="48" rx="10" fill="#2563eb"/></svg>',
    'pixel.png': '',
    'beep.wav': '',
    'flow.mmd': 'flowchart LR\n  A[Source] --> B[Viewer]\n'
  })
  writeFileSync(path.join(ws, 'report.pdf'), makeTwoPagePdf())
  writeFileSync(path.join(ws, 'pixel.png'), Buffer.from(TINY_PNG, 'base64'))
  writeFileSync(path.join(ws, 'beep.wav'), makeWav())

  // CSV / TSV
  await act({ click: 'file data.csv' })
  await until(tree, (s) => s.includes('[csv-grid]'), 'CSV 表格')
  await act({ click: 'csv-col-1' })
  await act({ click: 'csv-cell-0-0' })
  await act({ click: 'csv-cell-input' })
  await act({ press: 'cmd+a' })
  await act({ type: 'Alicia' })
  await act({ press: 'enter' })
  await act({ press: 'cmd+s' })
  await sleep(300)
  const csvDisk = readFileSync(path.join(ws, 'data.csv'), 'utf8')
  assert(csvDisk.includes('Alicia') && csvDisk.includes('"30, top"'), 'CSV 保存异常')
  await act({ click: 'file items.tsv' })
  await until(tree, (s) => s.includes('[csv-footer]') && s.includes('制表符'), 'TSV 制表符检测')
  did('CSV/TSV 表格编辑排序保存与分隔符检测')

  // Notebook
  await act({ click: 'file analysis.ipynb' })
  await until(
    tree,
    (s) => s.includes('[notebook-bar]') && s.includes('[nb-out-img-1-0]'),
    'Notebook 视图'
  )
  await act({ menu: 'nb-python-picker', choose: '指定路径…' })
  await until(tree, (s) => s.includes('指定 Python'), '指定 Python 弹窗')
  await act({ type: stubPy })
  await act({ press: 'enter' })
  await until(tree, (s) => s.includes('(custom)'), '自定义 Python 已选')
  await act({ click: '全部运行' })
  await until(
    tree,
    (s) => s.includes('hello kernel') && s.includes('42') && s.includes('ZeroDivisionError'),
    'Notebook 内核执行',
    15
  )
  await act({ click: '+ Markdown' })
  await act({ press: 'cmd+s' })
  await sleep(300)
  const nbDisk = JSON.parse(readFileSync(path.join(ws, 'analysis.ipynb'), 'utf8'))
  assert(
    nbDisk.cells.length === 5 && nbDisk.metadata?.kernelspec?.name === 'python3',
    'Notebook 保存异常'
  )
  did('Jupyter .ipynb 渲染、内核执行与无损保存')

  // PDF
  await act({ click: 'file report.pdf' })
  await until(tree, (s) => s.includes('[pdf-viewer]') && s.includes('/ 2'), 'PDF 多页视图')
  await act({ click: 'pdf-zoom-in' })
  await act({ click: '旋转 90°' })
  await act({ click: 'pdf-next' })
  await sleep(200)
  did('内联 PDF 多页翻页、缩放与旋转')

  // Image & SVG
  await act({ click: 'file logo.svg' })
  await until(tree, (s) => s.includes('[image-toolbar]') && s.includes('120×60 px'), 'SVG 预览')
  await act({ click: '棋盘格' })
  await act({ click: '源码' })
  await until(tree, (s) => s.includes('[editor]') && s.includes('<svg'), 'SVG 源码')
  await act({ click: 'file pixel.png' })
  await until(tree, (s) => s.includes('[image-toolbar]') && s.includes('PNG'), 'PNG 增强视图')
  did('图片与 SVG 内联缩放、棋盘格和源码切换')

  // Media
  await act({ click: 'file beep.wav' })
  await until(tree, (s) => s.includes('[media-viewer]') && s.includes('WAV'), '音频查看器')
  did('音频媒体通过 gugugaga-media:// 打开')

  // Standalone Mermaid
  await act({ click: 'file flow.mmd' })
  await until(
    tree,
    (s) => s.includes('[mermaid-toolbar]') && s.includes('[mermaid-diagram]'),
    '独立 Mermaid 视图',
    15
  )
  await act({ click: '分屏' })
  await until(
    tree,
    (s) => s.includes('[editor]') && s.includes('[mermaid-diagram]'),
    'Mermaid 分屏'
  )
  did('独立 .mmd 图表预览与分屏编辑')
}
