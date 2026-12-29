// 文件树的撤销、拷贝、合并文件夹，改动列表的筛选和多选，保存时格式化和换行符。
import { chmodSync, existsSync, readFileSync } from 'node:fs'
import path from 'node:path'
import { commit, demo, git, openWorkspace, until, write } from './steps.mjs'

/** 在等号两边各补一个空格。 */
const FORMATTER = `#!/usr/bin/env python3
import re, sys
print(re.sub(r'[ ]*=[ ]*', ' = ', sys.stdin.read()), end='')
`

const read = (folder, name) => readFileSync(path.join(folder, name), 'utf8')

export async function treeFlow(app, did) {
  const { act, tree, folder } = app
  const repo = demo(folder, 'tree-demo')
  commit(repo, 'files', {
    'java/com/acme/Main.java': 'class Main {}\n',
    'java/com/acme/Other.java': 'class Other {}\n',
    'docs/guide.md': '# guide\n'
  })
  const workspaceDir = path.join(folder, 'workspaces')
  await act({ settings: { workspaceDir } })
  await openWorkspace(app, 'tree', repo)
  const ws = path.join(workspaceDir, 'tree-demo/tree')
  const is = (name) => existsSync(path.join(ws, name))

  await until(tree, (seen) => seen.includes('[folder java]'), '文件树', 15)
  await act({ click: 'folder java' })
  await until(
    tree,
    (seen) => seen.includes('java/com/acme') && seen.includes('[file java/com/acme/Main.java]'),
    '只含一个文件夹的层级合成一行'
  )
  await act({ click: 'file java/com/acme/Other.java' })
  await act({ press: 'cmd+backspace' })
  await until(tree, (seen) => seen.includes('[dialog]'), '删除前确认')
  await act({ press: 'enter' })
  await until(tree, () => !is('java/com/acme/Other.java'), '删除')
  await act({ bar: 'edit undo' })
  await until(tree, () => is('java/com/acme/Other.java'), '撤销删除')
  await act({ bar: 'edit redo' })
  await until(tree, () => !is('java/com/acme/Other.java'), '重做删除')
  await act({ menu: 'file README.md', choose: '重命名…' })
  await until(tree, (seen) => seen.includes('[file name]'), '改名框')
  await act({ type: 'READ' })
  await act({ press: 'enter' })
  await until(tree, () => is('READ.md'), '改名')
  await act({ bar: 'edit undo' })
  await until(tree, () => is('README.md') && !is('READ.md'), '撤销改名')
  did('文件树：合并文件夹，删除和改名都能撤销')

  await act({ click: 'folder docs' })
  await until(tree, (seen) => seen.includes('[file docs/guide.md]'), '展开 docs')
  await act({ click: 'file docs/guide.md' })
  await act({ bar: 'edit copy' })
  await act({ menu: 'folder src', choose: '粘贴文件' })
  await until(tree, () => is('src/guide.md'), '粘贴文件')
  await act({ click: 'folder docs' })
  await act({ bar: 'edit copy' })
  await act({ bar: 'edit paste' })
  await until(tree, () => is('docs 2/guide.md') && !is('docs/docs'), '文件夹贴在自己旁边')
  write(folder, { 'dropped.txt': 'from elsewhere\n' })
  await act({ drop: 'opened area', files: [path.join(folder, 'dropped.txt')] })
  await until(tree, (seen) => seen.includes('[tab dropped.txt]'), '拖进来的文件打开了')
  did('拷贝粘贴文件，把别处的文件拖进来打开')

  write(ws, {
    'java/com/acme/Main.java': 'class Main { int a; }\n',
    'docs/guide.md': '# guide\n\nmore\n',
    'notes.txt': 'n\n'
  })
  await act({ settings: { sourceControlViewMode: 'tree' } })
  await act({ click: 'page 改动' })
  await until(tree, (seen) => seen.includes('[change notes.txt]'), '改动', 15)
  await act({ click: 'changes in docs' })
  await until(tree, (seen) => !seen.includes('[change docs/guide.md]'), '折叠一个文件夹')
  await act({ click: 'changes in docs' })
  await act({ click: 'change docs/guide.md', held: 'cmd' })
  await act({ click: 'change notes.txt', held: 'cmd' })
  await until(tree, (seen) => seen.includes('已选 2 个'), '选两个')
  await act({ click: '暂存所选' })
  const staged = () => git(ws, 'diff', '--cached', '--name-only').trim().split('\n').join()
  await until(tree, () => staged() === 'docs/guide.md,notes.txt', '一起暂存')
  await act({ click: '筛选文件' })
  await act({ type: 'main' })
  await until(
    tree,
    (seen) =>
      seen.includes('[change java/com/acme/Main.java]') && !seen.includes('[change notes.txt]'),
    '筛选'
  )
  await act({ press: 'escape' })
  await until(tree, (seen) => seen.includes('[change notes.txt]'), '不再筛选')
  did('改动列表：按文件夹折叠、多选暂存、筛选')

  write(ws, { 'tools/fmt': FORMATTER, 'a.js': 'a=1\n', 'new.txt': '' })
  chmodSync(path.join(ws, 'tools/fmt'), 0o755)
  const repos = await act({ ask: 'repos:list' })
  const own = repos.find((it) => it.path.endsWith('/tree-demo'))
  const editorFormatter = { command: 'tools/fmt ${file}', include: ['*.js'] }
  await act({ ask: 'repos:update', with: { repoId: own.id, updates: { editorFormatter } } })
  await act({ settings: { editorFormatOnSave: true, editorEndOfLine: 'crlf' } })
  await act({ click: 'page 文件' })
  for (const [name, wanted] of [
    ['a.js', 'a = 1\nb = 2'],
    ['new.txt', 'b=2\r\n']
  ]) {
    await until(tree, (seen) => seen.includes(`[file ${name}]`), name, 15)
    await act({ click: `file ${name}` })
    await until(tree, (seen) => seen.includes(`[where] ${name}`) || seen.includes(name), name)
    await act({ bar: 'desk editor.find' })
    await act({ press: 'escape' })
    await act({ press: 'cmd+down' })
    await act({ type: name === 'a.js' ? 'b=2' : 'b=2\n' })
    await act({ press: 'cmd+s' })
    await until(tree, () => read(ws, name) === wanted, `保存 ${name}`)
  }
  did('保存时用项目的命令格式化，新文件用设置里的换行符')
}
