// 侧栏：分组、筛选、上下级、多选、悬浮卡、批量删除，以及活动收件箱。
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { repository, SHORT } from './real-agents.mjs'
import { demo, openWorkspace, until } from './steps.mjs'

/** 侧栏里的分组和工作区，从上到下：`§` 是一组，`#` 是项目。 */
const names = (seen) =>
  [...seen.matchAll(/\[(workspace|section|project) ([^\]]+)\]/g)]
    .filter((it) => !['bar', 'card', 'name', 'details'].includes(it[2]))
    .map((it) => ({ workspace: '', section: '§', project: '#' })[it[1]] + it[2])
    .join(' ')

/** 不花额度。 */
export async function sidebarFlow(app, did) {
  const { act, tree, folder, program, restart } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const repo = demo(folder)
  writeFileSync(path.join(repo, '.gitignore'), '.env\n')
  const who = ['-c', 'user.name=demo', '-c', 'user.email=demo@localhost']
  execFileSync('git', [...who, 'add', '-A'], { cwd: repo })
  execFileSync('git', [...who, 'commit', '-qm', 'ignore'], { cwd: repo })
  await openWorkspace(app, 'login', repo)
  const repos = await act({ ask: 'repos:list', with: {} })
  const { id: repoId } = repos.find((it) => it.displayName === 'demo')
  const space = async (name) =>
    (await act({ ask: 'worktrees:listDetected', with: { repoId } })).worktrees.find(
      (it) => it.displayName === name
    )
  for (const name of ['tests', 'map', 'old']) {
    await act({ ask: 'worktrees:create', with: { repoId, name } })
  }
  await see((seen) => seen.includes('[workspace old]'), '四个工作区', 20)

  const gugugaga = (...args) =>
    execFileSync(path.join(folder, 'data/bin/gugugaga'), args, {
      env: { ...process.env, GUGUGAGA_DEV_USER_DATA_PATH: path.join(folder, 'data'), HOME: folder }
    })
  if (existsSync(path.join(folder, 'data/bin/gugugaga')) && program) {
    gugugaga('worktree', 'create', '--name', 'by-cli', '--repo', 'demo')
    await see((seen) => seen.includes('[made by cli]'), '命令行建的', 20)
    gugugaga('worktree', 'set', '--worktree', 'by-cli', '--comment', '**先看**日志')
    await see((seen) => seen.includes('[note]'), '备注标记')
    await act({ hover: 'workspace by-cli' })
    await see((seen) => /\[card note\][^]*先看/.test(seen), '悬浮卡里的备注')
    await act({ hover: 'workspace by-cli', leaves: true })
    await see((seen) => !seen.includes('[workspace card]'), '悬浮卡关掉')
  }
  did('命令行创建和修改工作区，侧栏和悬浮卡马上看得到')

  await act({ drag: 'workspace tests', onto: 'workspace login', at: [0.5, 0.5] })
  await see((seen) => seen.includes('[children of login]'), '成为下级')
  await act({ click: 'children of login' })
  await see((seen) => !seen.includes('[workspace tests]'), '折叠')
  await restart()
  const folded = (seen) =>
    seen.includes('[children of login]') && !seen.includes('[workspace tests]')
  await see(folded, '重启后还折叠着', 20)
  await act({ click: 'children of login' })
  await see((seen) => seen.includes('[workspace tests]'), '展开')
  did('拖到另一个上面就成为它的下级，能折叠，重启还在')

  // 从 login 往下建，要接着它的分支。
  const git = (cwd, ...args) => execFileSync('git', [...who, ...args], { cwd, encoding: 'utf8' })
  git((await space('login')).path, 'commit', '-q', '--allow-empty', '-m', '登录')
  await act({ menu: 'workspace login', choose: '上级和下级 › 新建下级工作区…' })
  await see((seen) => seen.includes('[parent of the new workspace]'), '新建下级')
  await act({ type: 'deeper' })
  await act({ press: 'cmd+enter' })
  await see((seen) => seen.includes('[workspace deeper]'), '下级建好', 20)
  const deeper = await space('deeper')
  const last = git(deeper.path, 'log', '-1', '--format=%s').trim()
  if (deeper.parentWorktreeId !== (await space('login')).id || last !== '登录') {
    throw new Error(`下级没有接着上级：${last}`)
  }
  did('新建的下级工作区从上级的分支开始')

  await act({ menu: 'sidebar choices', choose: '分组依据 › 状态' })
  await see((seen) => seen.includes('[section 进行中]'), '按状态分组')
  await act({ menu: 'workspace old', choose: '移至状态 › 评审中' })
  await see((seen) => seen.includes('[section 评审中]'), '移到评审中')
  await act({ drag: 'workspace map', onto: 'workspace old', at: [0.5, 0.5] })
  const moved = async () => (await space('map')).workspaceStatus === 'in-review'
  await until(tree, moved, '拖过去改了状态')
  await act({ menu: 'sidebar choices', choose: '分组依据 › 项目' })
  did('按状态分组，拖进另一组就改了状态')

  await act({ menu: 'workspace map', choose: '置顶' })
  await see((seen) => names(seen).startsWith('§置顶 map #Home'), '置顶的一组')
  await act({ drag: 'workspace tests', onto: 'workspace old', at: [0.5, 0.1] })
  const isOut = async () => !(await space('tests')).parentWorktreeId
  await until(tree, isOut, '拖到外面就不再是下级')
  await see((seen) => /tests old/.test(names(seen)), '排在它前面')
  await act({ drag: 'workspace old', onto: 'workspace map', at: [0.5, 0.5] })
  await see((seen) => /^§置顶 (map old|old map) #Home/.test(names(seen)), '拖进置顶')
  await act({ menu: 'workspace old', choose: '取消置顶' })
  await see((seen) => names(seen).startsWith('§置顶 map #Home'), '取消置顶')
  await act({ menu: 'sidebar choices', choose: '隐藏 › 休眠的' })
  await see((seen) => !seen.includes('[workspace old]'), '休眠的藏起来')
  await act({ click: 'search' })
  await act({ type: 'old' })
  await see((seen) => seen.includes('[workspace old]'), '搜索不管筛选')
  await act({ press: 'escape' })
  await restart()
  await see(
    (seen) => seen.includes('[workspace login]') && !seen.includes('[workspace old]'),
    '重启后还藏着',
    20
  )
  await act({ menu: 'sidebar choices', choose: '清除 1 个筛选条件' })
  await see((seen) => seen.includes('[workspace old]'), '又都显示')
  await act({ menu: 'sidebar choices', choose: '工作区排序 › 名称' })
  await see((seen) => /deeper old tests/.test(names(seen)), '按名称排')
  did('置顶、筛选和排序都照选的来，重启还在')

  await act({ menu: 'workspace old', choose: '编辑详情…' })
  await see((seen) => seen.includes('[details note]'), '详情')
  await act({ click: 'details name', count: 2 })
  await act({ type: 'older' })
  await act({ press: 'tab' })
  await act({ type: '先放着' })
  await act({ press: 'cmd+enter' })
  await until(tree, async () => (await space('older'))?.comment === '先放着', '名称和备注存好')
  did('在详情里改名称、写备注')

  const [{ path: older }, { path: map }] = [await space('older'), await space('map')]
  writeFileSync(path.join(older, 'new.txt'), 'x')
  writeFileSync(path.join(map, '.env'), 'A=1')
  await act({ click: 'workspace login' })
  await act({ click: 'workspace older', held: 'cmd' })
  await act({ click: 'workspace map', held: 'cmd' })
  // 当前这个也算在内，再点一下就去掉。
  await act({ click: 'workspace login', held: 'cmd' })
  await act({ click: '删除所选…' })
  const told = (seen) =>
    seen.includes('older — 1 项改动没有提交') && seen.includes('map — 1 个只有这里有的文件')
  await see(told, '批量删除之前说清楚', 20)
  await act({ press: 'enter' })
  const gone = (seen) => !seen.includes('[workspace older]') && !seen.includes('[workspace map]')
  await see(gone, '删掉', 30)
  if (existsSync(older) || existsSync(map)) {
    throw new Error('删掉的工作区文件夹还在')
  }
  did('选中几个一起删，先说清楚会丢什么')

  const dropped = path.join(folder, 'dropped')
  mkdirSync(dropped)
  execFileSync('git', ['init', '-q', dropped])
  await act({ drop: 'workspaces', files: [dropped] })
  await see((seen) => seen.includes('[project dropped]'), '拖进来的项目', 20)
  did('把文件夹拖进侧栏就添加项目')
}

/** 用真的 Claude 说一句很短的话。 */
export async function inboxFlow(app, did, skip) {
  const { act, tree, restart } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const entry = `activity ${SHORT}`
  await see((seen) => seen.includes('project Home'), '侧栏')
  await act({ settings: { agentDefaultSurface: 'chat', defaultTuiAgent: 'claude' } })
  await act({ add: repository('inbox') })
  await see((seen) => seen.includes('[新建工作区]'), '新项目')
  await act({ press: 'cmd+shift+n' })
  await see((seen) => seen.includes('[workspace name]'), '新建面板')
  await act({ type: 'greet' })
  await act({ press: 'tab' })
  await act({ type: SHORT })
  await act({ press: 'cmd+enter' })
  await see((seen) => seen.includes('[workspace greet]'), '新工作区', 20)
  await act({ click: 'workspace My Workspace' })
  const done = await see(
    (seen) =>
      /\[活动\][^\n]*\n(?:.*\n){1,3}\s*text 1 /.test(seen) || seen.includes('[在终端里登录]'),
    '做完之后的数字',
    60
  )
  if (done.includes('[在终端里登录]')) {
    return skip('Claude 没有登录')
  }
  await act({ click: '活动' })
  const isNew = (seen) => new RegExp(`\\[${entry}\\][^]*\\[new\\]`).test(seen)
  await see(isNew, '收件箱里的新消息')
  await restart()
  await see(isNew, '重启后还是未读', 20)
  await act({ click: 'only unread' })
  await act({ click: entry })
  await see((seen) => seen.includes('复制回答') && !seen.includes('[new]'), '打开那段聊天', 20)
  await see((seen) => seen.includes(`[${entry}]`), '看过的先留着')
  await act({ menu: entry, choose: '标为未读' })
  await see(isNew, '又标成未读')
  await act({ click: '全部标为已读' })
  await see((seen) => !seen.includes('[new]'), '全部已读')
  await act({ menu: entry, choose: '清除' })
  await see((seen) => seen.includes('[empty inbox]'), '清空')
  did('做完的事进收件箱，能打开、标记、清除，重启后也记得看没看过')
  return undefined
}
