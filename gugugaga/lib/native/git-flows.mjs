// 右侧栏的文件树、搜索、代码编辑器、Markdown 预览、Git 改动/差异/提交/冲突和 PR 面板。
import { execFileSync } from 'node:child_process'
import { readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { demo, openWorkspace, until } from './steps.mjs'

function worktreePath(repo, name) {
  const out = execFileSync('git', ['worktree', 'list', '--porcelain'], {
    cwd: repo,
    encoding: 'utf8'
  })
  return out
    .split('\n\n')
    .map((block) =>
      block
        .split('\n')
        .find((line) => line.startsWith('worktree '))
        ?.slice(9)
    )
    .find((it) => it?.endsWith(`/${name}`))
}

/** 文件树、新建文件、编辑器修改保存、查找替换、文件内容搜索、Markdown 预览。 */
export async function filesFlow(app, did) {
  const { act, tree, folder } = app
  const repo = demo(folder, 'files-demo')
  await act({ settings: { workspaceDir: path.join(folder, 'workspaces') } })
  await openWorkspace(app, 'edit', repo)
  const ws = worktreePath(repo, 'edit')

  // 展开文件夹并打开 main.rs，编辑后保存
  await act({ click: 'folder src' })
  await until(tree, (seen) => seen.includes('[file src/main.rs]'), '展开 src')
  await act({ click: 'file src/main.rs' })
  await until(
    tree,
    (seen) => seen.includes('[editor]') && seen.includes('fn main() {}'),
    '打开编辑器'
  )
  await act({ click: 'editor' })
  await act({ type: '// hello\n' })
  await until(tree, (seen) => seen.includes('// hello'), '编辑内容')
  await act({ press: 'cmd+s' })
  await until(
    tree,
    () => readFileSync(path.join(ws, 'src/main.rs'), 'utf8').includes('// hello'),
    '保存到磁盘'
  )
  did('文件树打开文件、编辑并保存到磁盘')

  // 编辑器内查找替换
  await act({ press: 'cmd+f' })
  await until(tree, (seen) => seen.includes('[find]'), '查找栏')
  await act({ type: 'hello' })
  await until(tree, (seen) => seen.includes('[found] 1/1'), '查找到 1 处')
  await act({ press: 'escape' })

  // 右侧栏搜索文件名和正文
  await act({ click: 'file search' })
  await act({ type: 'hello' })
  await until(tree, (seen) => seen.includes('[found in src/main.rs]'), '搜到正文', 20)
  await act({ press: 'escape' })
  await until(tree, (seen) => seen.includes('[files]'), '回到文件树')
  did('编辑器内查找与右侧栏全文搜索')

  // Markdown 预览
  writeFileSync(path.join(ws, 'README.md'), '# 标题\n\n一段正文与 `code`。\n')
  await act({ click: 'file README.md' })
  await until(
    tree,
    (seen) => seen.includes('[tab README.md]') && seen.includes('[预览]'),
    '打开 Markdown'
  )
  await act({ click: '预览' })
  await until(tree, (seen) => seen.includes('[reading]') && seen.includes('标题'), 'Markdown 预览')
  did('打开 Markdown 并切换预览')

  // 新建文件
  await act({ click: '新建文件' })
  await until(tree, (seen) => seen.includes('[file name]'), '新建文件输入框')
  await act({ type: 'hello.txt' })
  await act({ press: 'enter' })
  await until(tree, (seen) => seen.includes('[file hello.txt]'), '新文件出现在树中')
  did('在右侧栏新建文件')
}

/** Git 改动、差异、并排、暂存、提交、历史与冲突解决。 */
export async function gitFlow(app, did) {
  const { act, tree, folder } = app
  const repo = demo(folder, 'git-demo')
  const git = (cwd, ...args) =>
    execFileSync('git', ['-c', 'user.name=demo', '-c', 'user.email=demo@localhost', ...args], {
      cwd
    })
  await act({ settings: { workspaceDir: path.join(folder, 'workspaces') } })
  await openWorkspace(app, 'work', repo)
  const ws = worktreePath(repo, 'work')

  await act({ click: 'page 改动' })
  await until(tree, (seen) => seen.includes('没有未提交的改动'), '改动页就绪')
  await sleep(500)

  writeFileSync(path.join(ws, 'README.md'), '# demo\n\nline two\n')
  writeFileSync(path.join(ws, 'src/main.rs'), 'fn main() {\n    println!("ok");\n}\n')
  writeFileSync(path.join(ws, 'extra.txt'), 'untracked\n')

  await until(
    tree,
    (seen) => seen.includes('[change src/main.rs]') && seen.includes('[change extra.txt]'),
    '改动列表',
    15
  )

  // 查看差异并切换左右并排
  await act({ click: 'change src/main.rs' })
  await until(tree, (seen) => seen.includes('println!("ok");'), '差异页')
  await act({ click: '左右并排' })
  await until(tree, (seen) => seen.includes('println!("ok");'), '并排差异')
  did('改动列表打开差异视图并切换左右并排')

  // 单个暂存并提交，检查提交记录和提交差异
  await act({ menu: 'change README.md', choose: '暂存' })
  await until(tree, (seen) => seen.includes('[section staged]'), '已暂存分区', 20)
  await act({ click: 'commit message' })
  await act({ type: 'docs: update readme' })
  await act({ click: 'next step' })
  await until(
    tree,
    (seen) => !seen.includes('[section staged]') && seen.includes('docs: update readme'),
    '提交进入历史'
  )
  const seenAfterCommit = await tree()
  const commitMatch = seenAfterCommit.match(/\[commit ([0-9a-f]+)\]/)
  if (!commitMatch) {
    throw new Error('找不到新提交行')
  }
  await act({ click: `commit ${commitMatch[1]}` })
  await until(tree, (seen) => seen.includes('line two'), '提交差异')
  did('单个暂存、提交，并从历史查看提交差异')

  // 暂存全部并提交剩余改动
  await act({ click: 'commit message' })
  await act({ type: 'feat: rest of changes' })
  await act({ click: 'next step' })
  await until(tree, (seen) => seen.includes('没有未提交的改动'), '全部提交完成')
  did('暂存全部并提交')

  // 在主分支造一次冲突再合并进 work，验证冲突卡片与解决流程
  writeFileSync(path.join(repo, 'README.md'), '# demo\n\nfrom main\n')
  git(repo, 'add', 'README.md')
  git(repo, 'commit', '-qm', 'main conflict')
  try {
    git(ws, 'merge', 'main')
  } catch {}
  await until(
    tree,
    (seen) => seen.includes('[operation]') && seen.includes('[section conflicts]'),
    '冲突状态条'
  )
  await act({ menu: 'change README.md', choose: '全用当前分支的' })
  await until(tree, (seen) => seen.includes('冲突都解决了'), '冲突解决')
  await act({ click: '继续' })
  await until(
    tree,
    (seen) => !seen.includes('[operation]') && seen.includes('没有未提交的改动'),
    '完成合并'
  )
  did('识别合并冲突、选择保留当前分支并完成合并')
}
