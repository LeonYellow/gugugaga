// 差异标签（能直接编辑、写意见、查找）、所有改动、逐处解决冲突、Git 图谱。
import { readFileSync, rmSync } from 'node:fs'
import path from 'node:path'
import { commit, demo, git, openWorkspace, until, write } from './steps.mjs'

/** 建一个工作区，返回它的文件夹。 */
async function workspace(app, repo, name) {
  const workspaceDir = path.join(app.folder, 'workspaces')
  await app.act({ settings: { workspaceDir } })
  await openWorkspace(app, name, repo)
  return path.join(workspaceDir, path.basename(repo), name)
}

const read = (folder, name) => readFileSync(path.join(folder, name), 'utf8')

/** 单个文件的差异，和列出所有文件的那种。 */
export async function compareFlow(app, did) {
  const { act, tree, folder } = app
  const repo = demo(folder, 'compare-demo')
  const lines = Array.from({ length: 80 }, (_, at) => `let value_${at} = ${at};`)
  commit(repo, 'lib', { 'src/lib.rs': lines, 'src/deep/other.rs': lines, 'gone.txt': 'one\ntwo\n' })
  const ws = await workspace(app, repo, 'compare')
  const now = [...lines]
  now[12] = 'let value_12 = needle(1200);'
  now.splice(40, 3, 'let three_became_one = 1;')
  write(ws, { 'src/lib.rs': now, 'src/deep/other.rs': [...lines, 'let needle = 1;'] })
  rmSync(path.join(ws, 'gone.txt'))

  await act({ click: 'page 改动' })
  await until(tree, (seen) => seen.includes('[change src/lib.rs]'), '改动', 15)
  await act({ click: 'change src/lib.rs' })
  await until(
    tree,
    (seen) => seen.includes('[editor]') && /\[gone\] .*value_12 = 12;/.test(seen),
    '删掉的行夹在正文里'
  )
  // 改到收起的行时先展开：点可见的最后一行（第 16 行）末尾，和下面收起的第一行接起来。
  await act({ click: 'editor', at: [400, 187] })
  await act({ press: 'delete' })
  await act({ type: ' /* 接上 */ ' })
  await until(
    tree,
    (seen) => seen.includes('value_15 = 15; /* 接上 */ let value_16 = 16;⏎let value_17'),
    '接起来的行都看得见'
  )
  while (!(await tree()).includes('value_15 = 15;⏎')) {
    await act({ bar: 'edit undo' })
  }
  await act({ click: 'unchanged' })
  await until(tree, (seen) => seen.includes('let value_0 = 0;'), '展开没变化的行')
  did('差异收起没变化的行，点开或改到时就显示')

  // 行号上点一下，给那几行写意见。
  await act({ click: 'editor', at: [15, 60] })
  await until(tree, (seen) => seen.includes('[writing a note]'), '写意见')
  await act({ type: '为什么改这里' })
  await act({ press: 'enter' })
  await until(
    tree,
    (seen) => seen.includes('[note]') && seen.includes('[review notes bar]'),
    '意见留在行间'
  )
  did('点行号写意见')

  await act({ click: 'editor' })
  await act({ press: 'cmd+f' })
  await act({ type: 'three_became' })
  await until(tree, (seen) => seen.includes('[found] 1/1'), '在差异里查找')
  await act({ press: 'escape' })
  await act({ type: 'typed_here' })
  await act({ press: 'cmd+w' })
  await until(tree, (seen) => seen.includes('[dialog]'), '没保存就关会问')
  await act({ click: '取消' })
  await act({ press: 'cmd+s' })
  await until(tree, () => read(ws, 'src/lib.rs').includes('typed_here'), '差异里改的存到磁盘')
  did('在差异里查找、直接改并保存')

  await act({ click: '左右并排' })
  await until(tree, (seen) => seen.includes('[before]') && seen.includes('[editor]'), '左右并排')
  await act({ click: '左右并排' })
  await act({ click: 'change gone.txt' })
  await until(tree, (seen) => /\[after\] 1:1 one⏎two/.test(seen), '整个删掉的文件显示原文')
  await act({ click: 'tab lib.rs' })
  await act({ click: '打开文件' })
  await until(tree, (seen) => seen.includes('[在正文里显示改动]'), '文件标签')
  await act({ click: '在正文里显示改动' })
  await until(tree, (seen) => seen.includes('[gone]'), '文件标签里也能看改动')
  did('并排、删掉的文件、在文件标签里看改动')

  await act({ bar: 'desk changes.all' })
  await until(tree, (seen) => seen.includes('3 个文件') && seen.includes('[lines]'), '所有改动')
  await act({ click: '文件列表' })
  await act({ click: 'filter files' })
  await act({ type: 'other' })
  await until(
    tree,
    (seen) =>
      seen.includes('[compared src/deep/other.rs]') && !seen.includes('[compared src/lib.rs]'),
    '筛选文件'
  )
  await act({ press: 'escape' })
  await act({ click: 'compared src/deep/other.rs' })
  await act({ press: 'cmd+f' })
  await act({ type: 'needle' })
  await until(tree, (seen) => /\[found\] \d\/2/.test(seen), '在所有文件里查找')
  did('所有改动：文件列表、筛选、跨文件查找')
}

/** 两边都改了同一个文件，一边还删了另一个。 */
export async function clashFlow(app, did) {
  const { act, tree, folder } = app
  const repo = demo(folder, 'clash-demo')
  const lines = Array.from({ length: 30 }, (_, at) => `let value_${at} = ${at};`)
  commit(repo, 'lib', { 'a.rs': lines, 'gone.rs': 'one\n', 'pixels.bin': '\0old' })
  const ws = await workspace(app, repo, 'clash')
  const side = (who) =>
    lines.map((line, at) => (at === 3 || at === 20 ? `let by = "${who}";` : line))
  rmSync(path.join(repo, 'gone.rs'))
  commit(repo, 'by main', { 'a.rs': side('main'), 'pixels.bin': '\0main' })
  commit(ws, 'by work', {
    'a.rs': side('work'),
    'gone.rs': 'one\ntwo\n',
    'pixels.bin': '\0work'
  })
  await act({ click: 'page 改动' })
  try {
    git(ws, 'merge', 'main')
  } catch {
    // 有冲突时 git 以失败结束，正是要的。
  }
  await until(tree, (seen) => seen.includes('[section conflicts]'), '冲突', 20)
  await act({ click: '逐个解决' })
  await until(tree, (seen) => seen.includes('[clashing a.rs]'), '“解决冲突”标签')
  await act({ click: 'clashing a.rs' })
  await until(tree, (seen) => seen.includes('还有 2 处冲突'), '两处冲突')
  await act({ click: '用当前的 1' })
  await until(tree, (seen) => seen.includes('还有 1 处冲突'), '解决一处')
  await act({ bar: 'edit undo' })
  await until(tree, (seen) => seen.includes('还有 2 处冲突'), '能撤销')
  await act({ click: '用当前的 1' })
  await until(tree, (seen) => seen.includes('还有 1 处冲突'), '再解决一处')
  // 还剩一处就从改动列表标为已解决：先存下已经选的，再问一次。
  await act({ menu: 'change a.rs', choose: '标为已解决' })
  await until(tree, (seen) => seen.includes('“a.rs”里还有冲突标记'), '剩下标记会问')
  await act({ click: '取消' })
  await act({ click: '两边都要 1' })
  await until(tree, (seen) => seen.includes('没有剩下的冲突了'), '两处都解决')
  await act({ menu: 'change a.rs', choose: '标为已解决' })
  const sides = () =>
    read(ws, 'a.rs')
      .match(/by = "\w+"/g)
      ?.join()
  await until(tree, () => sides() === 'by = "work",by = "work",by = "main"', '按选的保存')
  did('逐处选用哪一边，能撤销')
  await until(tree, (seen) => seen.includes('[删除这个文件]'), '自动到下一个文件')
  await act({ click: '删除这个文件' })
  await until(tree, (seen) => seen.includes('没有能逐处选的地方'), '不是文字的文件整个选')
  await act({ click: '用合进来的' })
  await until(tree, (seen) => seen.includes('[all settled]'), '全部解决')
  if (read(ws, 'pixels.bin') !== '\0main') {
    throw new Error('没有用上合进来的那一份')
  }
  await act({ click: '继续' })
  await until(tree, (seen) => !seen.includes('[operation]'), '完成合并')
  if (git(ws, 'status', '--short').trim() !== '') {
    throw new Error('合并之后还有没提交的改动')
  }
  did('一边删掉的、不是文字的文件，完成合并')
}

export async function graphFlow(app, did) {
  const { act, tree, folder } = app
  const repo = demo(folder, 'graph-demo')
  git(repo, 'switch', '-qc', 'feature/search')
  commit(repo, 'index the pages', { 'b.txt': 'b\n' })
  git(repo, 'switch', '-q', 'main')
  commit(repo, 'fix the title', { 'a.txt': 'a\n' })
  git(repo, 'merge', '-q', '--no-ff', '-m', 'merge search', 'feature/search')
  git(repo, 'switch', '-qc', 'next')
  commit(repo, 'new colours', { 'd.txt': 'd\n' })
  git(repo, 'switch', '-q', 'main')
  await workspace(app, repo, 'graph')
  await act({ click: 'page 改动' })
  await act({ bar: 'desk changes.graph' })
  let seen = await until(tree, (it) => it.includes('new colours'), '图谱', 15)
  const row = (subject) => {
    const rows = seen.slice(0, seen.indexOf(`text ${subject}`)).match(/\[graphed [0-9a-f]+\]/g)
    return rows.at(-1).slice(1, -1)
  }
  await act({ click: row('merge search') })
  seen = await until(tree, (it) => (it.match(/\[parent /g) ?? []).length === 2, '两个父提交')
  await act({ click: seen.match(/\[(parent [0-9a-f]+)\]/g)[1].slice(1, -1) })
  await until(tree, (it) => it.includes('[committed b.txt]'), '到父提交')
  did('图谱里看合并的两个父提交')

  await act({ menu: 'shown branches', choose: '只看某个分支或标签…' })
  await until(tree, (it) => it.includes('[command palette]'), '选分支')
  await act({ type: 'next' })
  await until(tree, (it) => it.includes('[chosen next]'), '搜到分支')
  await act({ press: 'enter' })
  await until(tree, (it) => it.includes('[ref next]') && it.includes('[without next]'), '筛选')
  await act({ menu: 'ref next', choose: '切换到这个分支' })
  await until(tree, (it) => /\[branch\][^]*text next/.test(it), '切换分支')
  did('按分支筛选，从图谱切换分支')

  await act({ click: (await tree()).match(/\[(graphed [0-9a-f]+)\]/)[1] })
  await until(tree, (it) => it.includes('[committed d.txt]'), '提交里的文件')
  await act({ click: 'committed d.txt' })
  await until(tree, (it) => it.includes('[tab d.txt]') && it.includes('[after]'), '看一个文件')
  did('打开提交里的文件')
}
