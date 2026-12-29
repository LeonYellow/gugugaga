// 设置：改了就生效，重启还在；快捷键、主题、项目脚本和清理工作区。
import { execFileSync } from 'node:child_process'
import { existsSync, realpathSync } from 'node:fs'
import path from 'node:path'
import { demo, openWorkspace, terminals, until } from './steps.mjs'

export async function settingsFlow(app, did) {
  const { act, tree, folder } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const repo = demo(folder)
  await openWorkspace(app, 'first', repo)
  const settings = () => act({ ask: 'settings:get', with: {} })
  const saved = (wanted, what) => until(tree, async () => wanted(await settings()), what)
  const page = async (name) => {
    await act({ click: `settings ${name}` })
    await see((seen) => seen.includes('[settings page]'), name)
  }

  // 终端跟着设置变：字大了，一行就放得下更少的字。
  const wide = async (when) => {
    await act({ type: `echo "${when}$COLUMNS。"\n` })
    const told = new RegExp(`${when}(\\d+)。`)
    return Number((await see((it) => told.test(it), '终端有多宽')).match(told)[1])
  }
  const before = await wide('原来')
  await act({ press: 'cmd+,' })
  await see((seen) => seen.includes('[settings page]'), '设置')
  await act({ type: '字号' })
  await see((seen) => seen.includes('[字号] 14'), '搜到字号')
  await act({ click: '字号', count: 2 })
  await act({ type: '20' })
  await act({ press: 'enter' })
  await saved((it) => it.terminalFontSize === 20, '字号存好了')
  await act({ press: 'escape' })
  await act({ press: 'escape' })
  await see((seen) => terminals(seen).length === 1, '回到终端')
  const after = await wide('后来')
  if (!(after < before)) {
    throw new Error(`字号从 14 改到 20，一行却从 ${before} 个字变成 ${after} 个`)
  }
  did('搜到字号并改掉，终端马上跟着变')

  await act({ press: 'cmd+,' })
  await page('快捷键')
  await act({ click: 'shortcut search' })
  await act({ type: '设置' })
  await see((seen) => seen.includes('[keys of 设置]'), '这条命令')
  await act({ click: 'keys of 设置' })
  await act({ press: 'cmd+shift+u' })
  await see((seen) => /\[keys of 设置\][^\n]*\n\s*text ⇧⌘U/.test(seen), '新的按键')
  await act({ click: '返回' })
  await see((seen) => terminals(seen).length === 1, '离开设置')
  await act({ press: 'cmd+shift+u' })
  await see((seen) => seen.includes('[settings page]'), '新按键打开设置')
  did('给命令录一个新的快捷键，马上能用')

  await page('插件')
  await act({ click: 'plugin search' })
  await act({ type: 'Dracula' })
  await see((seen) => seen.includes('[安装 Dracula 德古拉]'), '能装的插件')
  await act({ click: '安装 Dracula 德古拉' })
  await see((seen) => seen.includes('[use Dracula 德古拉]'), '装好的插件', 20)
  await act({ click: '换回去' })
  await page('外观')
  await act({ click: '明暗: 深色' })
  await see((seen) => seen.includes('[深色时的主题]'), '主题')
  await until(
    tree,
    async () =>
      (await act({ menu: '深色时的主题' })).some((it) => JSON.stringify(it).includes('Dracula')),
    '主题在菜单里'
  )
  await act({ menu: '深色时的主题', choose: 'Dracula' })
  await saved((it) => it.theme === 'dark' && it.pluginAppThemeDark?.includes('dracula'), '选好主题')
  did('从插件市场装一个主题并用上')

  // 项目自己的脚本，在新工作区里真的跑过。
  await page('demo')
  await act({ click: '建好工作区之后' })
  await act({ type: 'echo ready > made.txt' })
  await page('通用')
  await act({ click: '返回' })
  await act({ press: 'cmd+shift+n' })
  await see((seen) => seen.includes('[workspace name]'), '新建面板')
  await act({ type: 'second' })
  await act({ press: 'cmd+enter' })
  await see((seen) => seen.includes('[workspace second]'), '新工作区', 20)
  const made = path.join(realpathSync(folder), 'gugugaga/workspaces/demo/second')
  await until(tree, () => existsSync(path.join(made, 'made.txt')), '脚本写的文件', 20)
  did('项目设置里的脚本在新工作区里跑过')

  // 只检出一部分、别处建的工作区、从 issue 开工时说的话。
  const outside = path.join(folder, 'by-hand')
  execFileSync('git', ['worktree', 'add', '-q', '-b', 'by-hand', outside], { cwd: repo })
  await act({ press: 'cmd+shift+u' })
  await page('demo')
  await see((seen) => seen.includes('[放进侧栏 by-hand]'), '别处建的工作区')
  await act({ scroll: 'settings page', y: 1300 })
  await act({ click: '名字' })
  await act({ type: '前端' })
  await act({ click: '文件夹' })
  await act({ type: 'docs' })
  await act({ click: 'add preset' })
  await see((seen) => seen.includes('[row 前端]'), '存好的部分')
  await act({ scroll: 'settings page', y: 900 })
  await act({ click: '放进侧栏 by-hand' })
  await act({ click: '返回' })
  await see((seen) => seen.includes('[workspace by-hand]'), '放进侧栏的工作区')
  await act({ press: 'cmd+shift+n' })
  await see((seen) => seen.includes('[检出]'), '能选检出哪一部分')
  await act({ type: 'part' })
  await act({ menu: '检出', choose: '前端' })
  await act({ press: 'cmd+enter' })
  await see((seen) => seen.includes('[workspace part]'), '只有一部分的工作区', 20)
  const part = path.join(realpathSync(folder), 'gugugaga/workspaces/demo/part')
  if (existsSync(path.join(part, 'src')) || !existsSync(path.join(part, 'README.md'))) {
    throw new Error('应该只检出 docs 和最外层的文件')
  }
  did('只检出一部分、接管别处建的工作区')

  // 很久没用、什么都没改的那个会被清掉，正在用的留下。
  const repos = await act({ ask: 'repos:list', with: {} })
  const { id: repoId } = repos.find((it) => it.displayName === 'demo')
  const { worktrees } = await act({ ask: 'worktrees:listDetected', with: { repoId } })
  const { id: worktreeId, path: gone } = worktrees.find((it) => it.displayName === 'first')
  const old = Date.now() - 40 * 86_400_000
  const updates = { lastActivityAt: old, createdAt: old }
  await act({ ask: 'worktrees:updateMeta', with: { worktreeId, updates } })
  await act({ press: 'cmd+shift+u' })
  await page('清理和空间')
  await act({ click: '没有改动的' })
  await act({ click: '看看会删哪些' })
  const fate = (seen, name) =>
    seen.match(
      new RegExp(`row demo / ${name}\\][\\s\\S]*?text (.*) \\(.*\\n\\s*text (.*) \\(`)
    )?.[2]
  await see(
    (seen) => fate(seen, 'first') === '没有改动的' && fate(seen, 'second') === '还没到时间',
    '会删哪些',
    20
  )
  await act({ click: '删除这 1 个…' })
  await see((seen) => seen.includes('删除这 1 个工作区？'), '删除之前的询问')
  await act({ press: 'enter' })
  await until(tree, () => !existsSync(gone), '文件夹被删掉', 20)
  await act({ click: '返回' })
  await see(
    (seen) => !seen.includes('[workspace first]') && seen.includes('[workspace second]'),
    '侧栏'
  )
  did('按规则清理工作区：先看会删哪些，确认后才删，正在用的留下')

  await app.restart()
  await see((seen) => seen.includes('[workspace second]'), '重启后的侧栏')
  await act({ press: 'cmd+shift+u' })
  await see((seen) => seen.includes('[settings page]'), '重启后的快捷键')
  await page('外观')
  await see((seen) => /\[深色时的主题\][^\n]*\n\s*text Dracula/.test(seen), '重启后的主题')
  await page('终端')
  await see((seen) => seen.includes('[字号] 20'), '重启后的字号')
  did('退出再打开，字号、快捷键和主题都还在')
}
