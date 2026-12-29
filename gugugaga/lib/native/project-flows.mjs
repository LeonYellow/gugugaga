// 项目和工作区的来去：添加项目、新建工作区、隐藏项目、别处建的工作区、检查和清理。都不启动 Agent。
import { execFileSync } from 'node:child_process'
import { chmodSync, existsSync, rmSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { commit, demo, git, openWorkspace, until, write } from './steps.mjs'

const branches = (repo) =>
  execFileSync('git', ['-C', repo, 'branch', '--format=%(refname:short)']).toString()

const tools = ({ act, tree, folder }) => ({
  see: (wanted, what, seconds) =>
    until(
      tree,
      typeof wanted === 'string' ? (seen) => seen.includes(wanted) : wanted,
      what ?? String(wanted),
      seconds
    ),
  /** 等磁盘上的事情发生。 */
  async happens(test, what) {
    for (let attempt = 0; attempt < 80; attempt += 1) {
      if (test()) {
        return
      }
      await sleep(100)
    }
    throw new Error(`没有等到${what}`)
  },
  async ready() {
    await act({
      settings: { workspaceDir: path.join(folder, 'workspaces'), defaultTuiAgent: 'blank' }
    })
  },
  async project(name) {
    return (await act({ ask: 'repos:list' })).find((it) => it.displayName === name).id
  }
})

/** 克隆、新建、文件夹里有好几个仓库。 */
export async function addFlow(app, did) {
  const { act, folder } = app
  const { see, ready, happens } = tools(app)
  await ready()
  await openWorkspace(app, 'first')
  const parent = path.join(folder, 'code')
  const source = demo(folder, 'shop')
  const open = async (which) => {
    await act({ menu: '添加项目', choose: which })
    await see('[new project form]')
  }
  await open('克隆仓库…')
  await act({ type: source })
  await act({ click: 'folder for the project' })
  await act({ press: 'cmd+a' })
  await act({ type: parent })
  await act({ press: 'enter' })
  await see('[project shop]', '克隆好了')
  await happens(() => existsSync(path.join(parent, 'shop/.git')), '克隆到选的文件夹')
  await open('克隆仓库…')
  await act({ type: source })
  await see('这个仓库已经在那里了')
  await act({ press: 'enter' })
  await see((seen) => !seen.includes('[new project form]'), '直接添加')
  const other = demo(path.join(folder, 'other'), 'shop')
  await open('克隆仓库…')
  await act({ type: other })
  await see((seen) => seen.includes('是另一个仓库') && seen.includes('shop-2'), '换个名字')
  await act({ press: 'enter' })
  await happens(() => existsSync(path.join(parent, 'shop-2/.git')), '换了名字克隆')
  await see((seen) => !seen.includes('[new project form]'), '克隆完')
  did('克隆到选的文件夹，记得上次的，同名的换个名字')
  await open('克隆仓库…')
  await act({ type: path.join(folder, 'nowhere') })
  await act({ press: 'enter' })
  await see('does not exist', '说出原因')
  await act({ press: 'escape' })
  await open('新建空项目…')
  await act({ press: 'enter' })
  await see('先起个名字')
  await act({ type: 'shop' })
  await act({ press: 'enter' })
  await see('那里已经有同名的文件夹')
  await act({ press: 'cmd+a' })
  await act({ type: 'fresh' })
  await act({ press: 'enter' })
  await see('[project fresh]', '新建好了')
  did('新建项目不碰已有的文件夹，不成时说清楚')
  const many = path.join(folder, 'many')
  for (const name of ['api', 'web', 'docs']) {
    demo(many, name)
  }
  await act({ add: many })
  await see('[导入 3 个]', '找到三个')
  await act({ click: 'take docs' })
  await act({ click: '导入 2 个' })
  const imported = (seen) =>
    ['[group many]', '[project api]', '[project web]'].every((it) => seen.includes(it))
  await see((seen) => imported(seen) && !seen.includes('[project docs]'), '导入两个')
  did('文件夹里的仓库可以挑着导入')
}

/** 新建工作区：不用等，能反悔，不成能改；分支、上级、备注、部分检出和安装脚本。 */
export async function composeFlow(app, did) {
  const { act, folder } = app
  const { see, ready, happens, project } = tools(app)
  await ready()
  const repo = demo(folder)
  git(repo, 'checkout', '-qb', 'feature/login')
  git(repo, 'commit', '-q', '--allow-empty', '-m', 'login')
  git(repo, 'checkout', '-q', 'main')
  commit(repo, 'folders', { 'api/a.txt': ['x'], 'web/ui/a.txt': ['x'] })
  await openWorkspace(app, 'first', repo)
  const place = (name) => path.join(folder, 'workspaces/demo', name)
  const branch = (name) =>
    execFileSync('git', ['-C', place(name), 'branch', '--show-current'])
      .toString()
      .trim()
  const form = async (name) => {
    await act({ press: 'cmd+shift+n' })
    await see('[new workspace]')
    if (name) {
      await act({ type: name })
    }
  }
  // 检出后要等这么久，像很大的仓库。
  const slow = (seconds) => {
    write(repo, { '.git/hooks/post-checkout': ['#!/bin/sh', `sleep ${seconds}`] })
    chmodSync(path.join(repo, '.git/hooks/post-checkout'), 0o755)
  }
  slow(2)
  await form('slow')
  await act({ press: 'enter' })
  const waits = (seen) => seen.includes('[making slow]') && seen.includes('[workspace on its way]')
  await see((seen) => waits(seen) && !seen.includes('[new workspace]'), '马上关掉', 2)
  await act({ click: 'workspace first' })
  await see('工作区“slow”建好了')
  await act({ click: '去看看' })
  await see('slow %', '过去了')
  did('新建工作区不用等，去了别处会说建好了')
  await form('nope')
  await act({ press: 'enter' })
  await see('[making nope]')
  await act({ click: '不建了', last: true })
  await see((seen) => !seen.includes('[making nope]') && seen.includes('slow %'), '回到原来的')
  await happens(() => existsSync(place('nope')), '建到一半的')
  await happens(() => !existsSync(place('nope')) && !branches(repo).includes('nope'), '收拾干净')
  slow(0)
  did('建到一半能反悔，不留下文件夹和分支')

  await form('bad')
  await act({ click: '更多选项' })
  await act({ click: 'branch of the new workspace' })
  await act({ type: 'a..b' })
  await act({ click: 'note of the new workspace' })
  await act({ type: '先修登录' })
  await act({ click: '新建', last: true })
  await see('没有建成：分支不能叫这个名字')
  await act({ click: '改一改…' })
  const kept = ['[workspace name] bad', 'a..b', '先修登录']
  await see((seen) => kept.every((it) => seen.includes(it)), '写过的都在')
  await act({ click: 'branch of the new workspace' })
  await act({ press: 'cmd+a' })
  await act({ type: 'topic/good' })
  await act({ click: 'parent of the new workspace' })
  await see('[pick]')
  await act({ type: 'first' })
  await act({ press: 'enter' })
  await see((seen) => !seen.includes('[pick]') && seen.includes('[workspace name] bad'), '选了上级')
  await act({ press: 'cmd+enter' })
  await see(
    (seen) => seen.includes('[workspace bad]') && seen.includes('[children of first]'),
    '建好'
  )
  if (branch('bad') !== 'topic/good') {
    throw new Error(`分支名不对：${branch('bad')}`)
  }
  did('没建成能改了再建，分支名、上级和备注都能写')

  const goOn = async () => {
    await form()
    await act({ click: 'start of the new workspace' })
    await see('[palette]')
    await act({ type: 'login' })
    await see('[chosen feature/login]')
    await act({ press: 'enter' })
    await see('从它开新分支')
    await act({ click: '分支怎么用: 接着用它' })
  }
  await goOn()
  await act({ press: 'cmd+enter' })
  await see('[workspace feature-login]', '接着用分支')
  if (branch('feature-login') !== 'feature/login') {
    throw new Error(`没有接着用那个分支：${branch('feature-login')}`)
  }
  await act({ click: 'workspace first' })
  await goOn()
  await see('工作区“feature-login”正在用它')
  await act({ press: 'cmd+enter' })
  await see('feature-login %', '打开已有的')
  did('能接着用已有的分支，被占着时打开那个工作区')

  await form('part')
  await act({ click: '更多选项' })
  await act({ menu: '检出', choose: '只要几个文件夹…' })
  await see('web/ui')
  await act({ type: 'web/ui' })
  await act({ press: 'enter' })
  await act({ press: 'cmd+enter' })
  await see('[name of the preset] ui')
  await act({ press: 'enter' })
  await see((seen) => !seen.includes('[name of the preset]'), '存好')
  await act({ press: 'cmd+enter' })
  await see('part %', '建好')
  if (
    existsSync(path.join(place('part'), 'api')) ||
    !existsSync(path.join(place('part'), 'web/ui'))
  ) {
    throw new Error('检出的文件夹不对')
  }
  did('能只检出几个文件夹，起个名字下次再用')
  // git 认不出的写法，要到建了一半才知道。
  await form('half')
  await act({ menu: '检出', choose: '只要几个文件夹…' })
  await see('web/ui', '文件夹列表')
  await act({ type: 'src/*.ts' })
  await see('src/*.ts')
  await act({ press: 'enter' })
  await act({ press: 'cmd+enter' })
  await see('[name of the preset]')
  await act({ press: 'enter' })
  await see((seen) => !seen.includes('[name of the preset]'), '存好')
  await act({ press: 'cmd+enter' })
  await see('没有建成')
  await act({ click: '重试' })
  await sleep(500)
  await see('没有建成')
  if (branches(repo).includes('half') || existsSync(place('half'))) {
    throw new Error(`没建成的留下了东西：${branches(repo)}`)
  }
  await act({ click: '收起', last: true })
  did('建到一半失败不留下文件夹和分支')

  commit(repo, 'setup', { 'gugugaga.yaml': ['scripts:', '  setup: echo ready > ready.txt'] })
  const updates = { hookSettings: { setupRunPolicy: 'ask' } }
  await act({ ask: 'repos:update', with: { repoId: await project('demo'), updates } })
  // 有没有脚本，看它从哪个提交开始。
  await form()
  await see('运行安装脚本')
  await act({ click: 'start of the new workspace' })
  await act({ type: 'login' })
  await see('[chosen feature/login]')
  await act({ press: 'enter' })
  await see(
    (seen) => seen.includes('从它开新分支') && !seen.includes('运行安装脚本'),
    '那时还没有脚本'
  )
  await act({ press: 'escape' })
  await form('asked')
  await see('运行安装脚本')
  await act({ press: 'cmd+enter' })
  await see('先选要不要运行安装脚本')
  await act({ click: '看看命令' })
  await see('echo ready > ready.txt')
  await act({ click: '运行安装脚本: 运行' })
  await act({ click: '更多选项' })
  await act({ click: '建好后接着建下一个' })
  await act({ press: 'cmd+enter' })
  await see((seen) => /\[workspace name\] +\(/.test(seen), '接着写下一个')
  await see('它的安装脚本你还没看过')
  await act({ press: 'escape' })
  await act({ click: '看脚本…' })
  await see('运行这个项目自带的安装脚本')
  await act({ click: '运行', last: true })
  await happens(() => existsSync(path.join(place('asked'), 'ready.txt')), '脚本跑完')
  did('安装脚本先看再跑，能连着建几个')
}

/** 隐藏项目，和别的程序建的工作区。 */
export async function hiddenFlow(app, did) {
  const { act, folder } = app
  const { see, ready, project } = tools(app)
  await ready()
  await openWorkspace(app, 'first')
  const repo = path.join(folder, 'demo')
  await act({ add: demo(folder, 'notes') })
  await see('project notes')
  git(repo, 'worktree', 'add', '-q', '.claude/worktrees/fix-login', '-b', 'fix-login')
  git(repo, 'worktree', 'add', '-q', path.join(folder, 'elsewhere'), '-b', 'elsewhere')
  const updates = { displayName: 'demo' }
  await act({ ask: 'repos:update', with: { repoId: await project('demo'), updates } })
  await see('[strangers]', '别处建的')
  await act({ click: 'strangers' })
  await see('[strangers list]')
  await act({ click: '列出来 fix-login' })
  await see('[workspace fix-login]', '进了侧栏')
  await act({ press: 'escape' })
  await act({ click: '不列出来，也不再提它们' })
  await see((seen) => !seen.includes('[strangers]'), '不再提')
  did('别处建的工作区单独说一声，可以挑着列出来')
  await act({ menu: 'project notes', choose: '在侧栏里隐藏' })
  await see('hidden projects')
  await act({ press: 'cmd+k' })
  await act({ type: 'notes' })
  await see((seen) => !seen.includes('[chosen notes]') && !seen.includes('[goal notes]'), '搜不到')
  await act({ press: 'escape' })
  await act({ click: 'hidden projects' })
  await act({ click: '显示 notes' })
  const back = (seen) => seen.includes('[project notes]') && !seen.includes('hidden projects')
  await see(back, '又显示')
  await act({ menu: 'project notes', choose: '在侧栏里隐藏' })
  await see('hidden projects')
  await act({ click: '撤销', last: true })
  await see(back, '撤销')
  did('项目能藏起来，随时放回来')
}

/** 键盘在侧栏的列表里走，用不着的入口能藏起来。 */
export async function walkFlow(app, did) {
  const { act, tree } = app
  const { see, ready, project } = tools(app)
  await ready()
  await openWorkspace(app, 'one')
  const repoId = await project('demo')
  for (const name of ['two', 'three']) {
    await act({ ask: 'worktrees:create', with: { repoId, name } })
  }
  await see('[workspace three]')
  const holds = (seen) => /^keyboard: .*Terminal/.test(seen)
  await act({ press: 'cmd+shift+0' })
  await see((seen) => !holds(seen), '键盘在列表里')
  await act({ press: 'up' })
  await see((seen) => seen.includes('two %') && !holds(seen), '上一个，键盘还在列表里')
  await act({ press: 'up' })
  await act({ press: 'enter' })
  await see((seen) => seen.includes('three %') && holds(seen), '回车就去终端')
  did('键盘能在侧栏里上下走，回车去终端')
  await act({ menu: '历史会话', choose: '在侧栏里隐藏' })
  await see((seen) => !seen.includes('group [历史会话]'), '藏起来')
  await act({ settings: { showHistoryButton: true } })
  await see('group [历史会话]', '在设置里放回来')
  if (!(await tree()).includes('group [活动]')) {
    throw new Error('别的入口也没了')
  }
  did('侧栏上方用不着的入口能藏起来')
}

/** 逐个检查工作区再删，删之前再看一眼。 */
export async function tidyFlow(app, did) {
  const { act, folder } = app
  const { see, ready, project } = tools(app)
  await ready()
  const repo = demo(folder)
  write(repo, { '.git/info/exclude': ['.env', 'target/', 'data/', '.claude/'] })
  write(repo, { 'data/old.csv': ['1'], '.claude/x': ['1'] })
  // 仓库自带的收尾脚本，用户没看过。
  const ran = path.join(folder, 'ran.txt')
  commit(repo, 'last script', { 'gugugaga.yaml': ['scripts:', `  archive: echo x >> '${ran}'`] })
  await openWorkspace(app, 'clean', repo)
  const repoId = await project('demo')
  for (const name of ['merged', 'dirty', 'swapped', 'ahead', 'secret', 'holder']) {
    await act({ ask: 'worktrees:create', with: { repoId, name } })
  }
  const at = (name) => path.join(folder, 'workspaces/demo', name)
  commit(at('merged'), 'work', { 'm.txt': ['x'] })
  git(repo, 'merge', '-q', '--no-edit', 'merged')
  write(at('dirty'), { 'new.txt': ['x'] })
  write(at('swapped'), { 'one.txt': ['x'] })
  // 主目录也有这个文件夹，里面的文件不一样；被忽略的地方还藏着另一个工作区。
  write(at('secret'), { 'data/results.csv': ['2'] })
  git(at('holder'), 'worktree', 'add', '-q', '.claude/worktrees/inner')
  write(path.join(at('holder'), '.claude/worktrees/inner'), { 'work.txt': ['x'] })
  commit(at('ahead'), 'work', { 'a.txt': ['x'] })
  write(at('secret'), { '.env': ['K=1'] })
  write(at('clean'), { 'target/x': ['x'] })
  await act({ bar: 'desk workspace.review' })
  await see((seen) => /text \S*检查的 /.test(seen), '查完', 20)
  await see('只有这里有 .env 等 2 个', '逐个文件比对')
  await see('里面还有 1 个工作区', '藏着的工作区')
  for (const name of ['clean', 'merged', 'dirty', 'swapped', 'holder']) {
    await act({ click: `candidate ${name}` })
  }
  await act({ click: 'delete the picked' })
  await see('永久删除')
  // 确认的时候又写了东西，或者换了一个文件，数目还是一样。
  write(at('merged'), { 'late.txt': ['x'] })
  rmSync(path.join(at('swapped'), 'one.txt'))
  write(at('swapped'), { 'two.txt': ['x'] })
  await act({ click: '永久删除' })
  await see('[完成]', '删完', 20)
  const all = ['clean', 'merged', 'dirty', 'swapped', 'ahead', 'secret', 'holder']
  const left = all.filter((name) => existsSync(at(name)))
  if (left.join() !== 'merged,swapped,ahead,secret,holder') {
    throw new Error(`剩下的不对：${left.join()}`)
  }
  if (!existsSync(path.join(at('holder'), '.claude/worktrees/inner/work.txt'))) {
    throw new Error('里面的工作区没了')
  }
  await see('自带删除前的脚本，你没看过', '说脚本没有运行')
  if (existsSync(ran)) {
    throw new Error('没看过的脚本跑了')
  }
  await act({ click: '完成' })
  await act({ press: 'escape' })
  did('挑着清理工作区，确认后又改过的、里面还有别的工作区的都不删')

  await act({ menu: 'workspace ahead', choose: '删除…' })
  await see((seen) => seen.includes('你还没看过') && seen.includes('echo x >>'), '先看脚本')
  await act({ click: '运行它，再删除' })
  await see((seen) => !seen.includes('[workspace ahead]'), '删掉')
  if (!existsSync(ran)) {
    throw new Error('看过的脚本没有跑')
  }
  did('工作区自带的收尾脚本，看过了才运行')
}
