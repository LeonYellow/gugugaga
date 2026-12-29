// 工作区和它的分支：切换、忽略文件、谁改的、父子关系，以及删除时该说清楚的事。
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { demo, openWorkspace, until } from './steps.mjs'

export async function spacesFlow(app, did) {
  const { act, tree, folder } = app
  const repo = demo(folder)
  const git = (cwd, ...args) =>
    execFileSync('git', ['-c', 'user.name=demo', '-c', 'user.email=demo@localhost', ...args], {
      cwd,
      encoding: 'utf8'
    }).trim()
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  git(repo, 'branch', 'side')
  await openWorkspace(app, 'work', repo)
  const { id: repoId } = (await act({ ask: 'repos:list', with: {} })).find(
    (it) => it.displayName === 'demo'
  )
  const spaces = async () =>
    (await act({ ask: 'worktrees:listDetected', with: { repoId } })).worktrees
  const space = async (name) => (await spaces()).find((it) => it.displayName === name)
  const { path: work, id: workId, branch } = await space('work')

  await act({ click: 'page 改动' })
  await see((seen) => seen.includes('没有未提交的改动'), '改动页')
  await until(
    tree,
    async () => (await act({ menu: '分支操作' })).includes('切换分支 › side'),
    '分支列表'
  )
  await act({ menu: '分支操作', choose: '切换分支 › side' })
  await until(tree, () => git(work, 'symbolic-ref', '--short', 'HEAD') === 'side', '切到另一个分支')
  await see((seen) => /\[branch\][^\n]*\n(?:.*\n){0,2}?\s*text side/.test(seen), '显示新的分支')
  const own = branch.replace('refs/heads/', '')
  await act({ menu: '分支操作', choose: `切换分支 › ${own}` })
  await until(tree, () => git(work, 'symbolic-ref', '--short', 'HEAD') === own, '切回来')
  did('从改动页切换分支')

  writeFileSync(path.join(work, 'debug log.txt'), 'x\n')
  await see((seen) => seen.includes('[change debug log.txt]'), '没跟踪的文件', 15)
  await act({ menu: 'change debug log.txt', choose: '加到 .gitignore' })
  await see(
    (seen) => !seen.includes('[change debug log.txt]') && seen.includes('[change .gitignore]'),
    '被忽略了',
    15
  )
  if (readFileSync(path.join(work, '.gitignore'), 'utf8') !== '/debug\\ log.txt\n') {
    throw new Error('.gitignore 里写的不对')
  }
  git(work, 'add', '-A')
  git(work, 'commit', '-qm', '不要日志')
  await act({ click: 'page 文件' })
  await act({ click: 'file .gitignore' })
  await see((seen) => seen.includes('[tab .gitignore]'), '打开文件')
  await act({ menu: '更多', choose: '这一行是谁改的' })
  await see((seen) => /demo · (刚刚|\d分前)⏎不要日志/.test(seen), '谁改的')
  await act({ click: '查看这次提交' })
  await see((seen) => seen.includes('/debug\\ log.txt'), '那次提交')
  did('忽略一个文件，并查到某一行是谁在哪次提交里写的')

  // 本地的 main 落后时能跟上，也能撤销；子模块里的改动能单独提交。
  const origin = path.join(folder, 'origin.git')
  git(folder, 'clone', '-q', '--bare', repo, origin)
  git(repo, 'remote', 'add', 'origin', origin)
  const other = path.join(folder, 'other')
  git(folder, 'clone', '-q', origin, other)
  writeFileSync(path.join(other, 'news.txt'), 'x\n')
  git(other, 'add', '-A')
  git(other, 'commit', '-qm', '别人的提交')
  git(other, 'push', '-q')
  git(repo, 'fetch', '-q', 'origin')
  const main = () => git(repo, 'rev-parse', 'main')
  const first = main()
  await act({ click: 'page 改动' })
  await act({ menu: '分支操作', choose: '获取' })
  const update = '更新本地的 main（落后 1 个提交）'
  // 还在获取时菜单里的它是灰的。
  await until(
    tree,
    async (seen) =>
      !seen.includes('正在获取') && (await act({ menu: '分支操作' })).includes(update),
    '落后几个'
  )
  await act({ menu: '分支操作', choose: update })
  await until(tree, () => main() === git(other, 'rev-parse', 'main'), '跟上远程')
  await see((seen) => seen.includes('[撤销]'), '能撤销')
  await act({ click: '撤销' })
  await until(tree, () => main() === first, '撤销')
  git(work, '-c', 'protocol.file.allow=always', 'submodule', 'add', '-q', origin, 'lib')
  git(work, 'commit', '-qam', '加子模块')
  writeFileSync(path.join(work, 'lib/README.md'), '# 改了子模块\n')
  await see((seen) => seen.includes('[change lib]'), '子模块有改动', 15)
  await act({ menu: 'change lib', choose: '去这个子模块里提交' })
  await see((seen) => seen.includes('[change README.md]'), '子模块里的改动')
  await act({ click: 'commit message' })
  await act({ type: '子模块里的提交' })
  await act({ click: 'next step' })
  const inside = () => git(path.join(work, 'lib'), 'log', '-1', '--format=%s')
  await until(tree, () => inside() === '子模块里的提交', '在子模块里提交')
  await act({ menu: 'repository', choose: 'work' })
  await see((seen) => seen.includes('[change lib]'), '回到外面')
  git(work, 'add', '-A')
  git(work, 'commit', '-qm', '子模块有新提交')
  did('本地基准分支跟上远程并能撤销，子模块里能单独提交')

  // 拖动排序，重启还在；也能换回按最近用过的排。
  for (const name of ['甲', '乙']) {
    await act({ click: '新建工作区' })
    await act({ type: name })
    await act({ press: 'enter' })
    await see((seen) => seen.includes(`[workspace ${name}]`), name, 20)
  }
  const order = (seen) =>
    [...seen.matchAll(/\[workspace (work|甲|乙)\]/g)].map((it) => it[1]).join('')
  await act({ drag: 'workspace work', onto: 'workspace 乙', at: [0.5, 0.2] })
  await see((seen) => order(seen) === 'work乙甲', '拖到最前面')
  await app.restart()
  await see((seen) => order(seen) === 'work乙甲', '重启后的顺序')
  await act({ menu: 'project demo', choose: '按最近用过的排列' })
  await see((seen) => order(seen) !== 'work乙甲', '按最近用过的排')
  await act({ click: 'workspace work' })
  did('工作区能拖动排序')

  // 从 work 里又建了一个，放在它里面。
  const inner = path.join(work, 'inner')
  git(work, 'worktree', 'add', '-q', '-b', 'inner', inner)
  const nested = `${repoId}::${inner}`
  await act({
    ask: 'worktrees:updateMeta',
    with: { worktreeId: nested, updates: { imported: true, displayName: 'inner' } }
  })
  await act({
    ask: 'worktrees:updateLineage',
    with: { worktreeId: nested, parentWorktreeId: workId }
  })
  /** 侧栏里名字的左边在哪。改动列表里也可能有同名的一行，所以从它自己那一行找起。 */
  const left = (seen, name) =>
    Number(
      seen.match(new RegExp(`\\[workspace ${name}\\][^\\n]*\\n\\s*text ${name} \\((\\d+),`))?.[1] ??
        0
    )
  await see((seen) => left(seen, 'inner') > left(seen, 'work'), '下级工作区缩进在下面')
  await act({ menu: 'workspace inner', choose: '上级和下级 › 移出上级工作区' })
  await see((seen) => left(seen, 'inner') === left(seen, 'work'), '移出来')
  did('工作区的上下级关系看得见，也能解除')

  // 很多工作区时，滚下去再滚回来，每一行都还在。
  const many = Array.from({ length: 40 }, (_, at) => `many-${at}`)
  for (const name of many) {
    git(repo, 'worktree', 'add', '-q', '-b', name, path.join(folder, name))
  }
  const show = (externalWorktreeVisibility) =>
    act({ ask: 'repos:update', with: { repoId, updates: { externalWorktreeVisibility } } })
  await show('show')
  const rows = (seen) => seen.match(/\[workspace /g)?.length ?? 0
  const full = rows(await see((seen) => rows(seen) > 15, '很多工作区', 20))
  await act({ scroll: 'workspaces', y: [1200, -1200] })
  if (rows(await tree()) < full) {
    throw new Error(`滚回来只剩 ${rows(await tree())} 行，原来有 ${full} 行`)
  }
  await act({ scroll: 'workspaces', y: [1200, -220, -220, -220] })
  await see((seen) => seen.includes('[回到顶部]'), '回到顶部的按钮')
  await act({ click: '回到顶部' })
  await see((seen) => seen.includes('[project Home]') && !seen.includes('[回到顶部]'), '回到顶部')
  for (const name of many) {
    git(repo, 'worktree', 'remove', path.join(folder, name))
  }
  await show('hide')
  await see((seen) => seen.includes('[workspace work]') && rows(seen) < 10, '又只剩自己的')
  did('侧栏很长时滚来滚去，每一行都还在')

  // 移出侧栏的，文件都还在，从项目设置里能放回来。
  const { path: kept } = await space('甲')
  await act({ menu: 'workspace 甲', choose: '移出侧栏…' })
  await see((seen) => seen.includes('把“甲”移出侧栏？'), '移出之前的询问')
  await act({ press: 'enter' })
  await see((seen) => !seen.includes('[workspace 甲]'), '移出侧栏')
  if (!existsSync(path.join(kept, 'README.md'))) {
    throw new Error('移出侧栏不该动文件')
  }
  await act({ menu: 'project demo', choose: '项目设置' })
  await see((seen) => seen.includes('[放进侧栏 甲]'), '项目设置里能放回来')
  await act({ scroll: 'settings page', y: 2000 })
  await act({ click: '放进侧栏 甲' })
  await act({ click: '返回' })
  await see((seen) => seen.includes('[workspace 甲]'), '放回侧栏')
  await act({ click: 'workspace work' })
  did('工作区能移出侧栏再放回来，文件不动')

  // 删除前的脚本失败、里面还有别的工作区、分支没有合并，都要说清楚。
  const ran = path.join(folder, 'ran')
  const scripts = { setup: '', archive: `printf 1 >> '${ran}'; echo 数据库停不下来; exit 3` }
  await act({ ask: 'repos:update', with: { repoId, updates: { hookSettings: { scripts } } } })
  await act({ menu: 'workspace work', choose: '删除…' })
  await see(
    (seen) =>
      seen.includes('会一起删掉') &&
      seen.includes(inner) &&
      seen.includes('子模块里还没推送的提交也会删掉') &&
      !seen.includes('还没有提交，会丢失'),
    '里面的工作区和子模块的后果'
  )
  await act({ press: 'enter' })
  await see(
    (seen) => seen.includes('删除前的脚本失败了') && seen.includes('数据库停不下来'),
    '脚本失败',
    15
  )
  await act({ press: 'enter' })
  await see((seen) => seen.includes('还没有合并，所以留着'), '留着的分支', 20)
  if (readFileSync(ran, 'utf8') !== '1') {
    throw new Error('删除前的脚本只该跑一次')
  }
  if (existsSync(work) || existsSync(inner)) {
    throw new Error('工作区的文件夹还在')
  }
  const branches = () => git(repo, 'branch', '--format=%(refname:short)').split('\n')
  if (!branches().includes(own)) {
    throw new Error(`没合并的分支不该自己消失：${branches()}`)
  }
  await act({ click: '分支也删掉' })
  await until(tree, () => !branches().includes(own), '分支删掉')
  await see(
    (seen) => !seen.includes('[workspace work]') && !seen.includes('[workspace inner]'),
    '侧栏'
  )
  did('删除工作区时说清楚：里面还有什么、脚本为什么失败、子模块的后果、哪个分支留着')
}
