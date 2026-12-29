// 原生界面的检查：走一遍完整流程、量内存。全部隐藏运行，用临时配置。
import { execFileSync } from 'node:child_process'
import path from 'node:path'
import { APP, QUICK_APP, withHiddenApp } from './app.mjs'
import { fail, sleep } from './common.mjs'
import { chatFlow, retryFlow } from './native/chat-flows.mjs'
import { chatPlusFlow } from './native/chat-plus-flows.mjs'
import { draftFlow, quickFlow, startFlow, statusFlow } from './native/daily-flows.mjs'
import { agentFlow, deskFlow, groupFlow, terminalFlow } from './native/desk-flows.mjs'
import { clashFlow, compareFlow, graphFlow } from './native/diff-flows.mjs'
import { editorPlusFlow, markdownFlow, viewersFlow } from './native/editor-plus-flows.mjs'
import { filesFlow, gitFlow } from './native/git-flows.mjs'
import { historyFlow } from './native/history-flows.mjs'
import { crossProviderChatFlow, globalChatAndTodosFlow } from './native/human-ux-flows.mjs'
import { guideFlow, looksFlow, zoomFlow } from './native/look-flows.mjs'
import { fakeProvider, modelsFlow } from './native/model-flows.mjs'
import { skillsFlow, usageFlow } from './native/page-flows.mjs'
import { paletteFlow } from './native/palette-flows.mjs'
import { pluginsFlow } from './native/plugin-flows.mjs'
import { addFlow, composeFlow, hiddenFlow, tidyFlow, walkFlow } from './native/project-flows.mjs'
import { scrollFlow } from './native/scroll-flows.mjs'
import { settingsFlow } from './native/settings-flows.mjs'
import { inboxFlow, sidebarFlow } from './native/side-flows.mjs'
import { spacesFlow } from './native/space-flows.mjs'
import { forgetSessions, PLACE, repository, sessionsIn } from './native/real-agents.mjs'
import { openWorkspace, tabs, terminals, until } from './native/steps.mjs'
import { treeFlow } from './native/tree-flows.mjs'

/** 同时跑这么多个流程。 */
const AT_ONCE = 8

const program = (args) => {
  const given = args.find((arg) => arg.startsWith('--program='))
  return given && path.resolve(given.slice('--program='.length))
}

/**
 * 走一遍完整流程。Agent 都是这台电脑上真的那些，会花一点额度；没安装或没登录的会列出来，不算通过。
 * 只想跑其中几个时写上名字，比如 `smoke 终端 Claude`。
 */
export async function smoke(args) {
  const app = program(args) ?? (args.includes('--quick') ? QUICK_APP : APP)
  const flows = {
    终端: [terminalFlow],
    标签: [deskFlow],
    文件: [filesFlow],
    文件树: [treeFlow],
    Git: [gitFlow],
    差异: [compareFlow],
    冲突: [clashFlow],
    图谱: [graphFlow],
    面板: [paletteFlow],
    设置: [settingsFlow],
    插件: [pluginsFlow],
    用量: [usageFlow],
    技能: [skillsFlow],
    引导: [guideFlow, false, true],
    外观: [looksFlow],
    缩放: [zoomFlow],
    工作区: [spacesFlow],
    添加项目: [addFlow],
    新建: [composeFlow],
    隐藏: [hiddenFlow],
    清理: [tidyFlow],
    侧栏按键: [walkFlow],
    侧栏: [sidebarFlow],
    状态栏: [statusFlow],
    快捷命令: [quickFlow],
    起点: [startFlow],
    草稿: [draftFlow],
    重试: [retryFlow],
    聊天增强: [chatPlusFlow],
    滑动: [scrollFlow],
    模型: [modelsFlow, false, false, fakeProvider],
    编辑器增强: [editorPlusFlow],
    Markdown: [markdownFlow],
    查看器: [viewersFlow],
    新聊天: [globalChatAndTodosFlow],
    跨模型切换: [crossProviderChatFlow, true],
    历史: [historyFlow, true],
    分组: [groupFlow, true],
    收件箱: [inboxFlow, true],
    Agent: [agentFlow, true],
    Claude: [chatFlow('Claude'), true],
    Codex: [chatFlow('Codex'), true],
    Antigravity: [chatFlow('Antigravity'), true]
  }
  const named = args.filter((arg) => !arg.startsWith('--'))
  const wrong = named.find((it) => !flows[it])
  if (wrong) {
    fail(`没有“${wrong}”，可以选：${Object.keys(flows).join('、')}`)
  }
  const [sessions, skipped] = [[], []]
  const flow = (walk, signedIn) => async (it) => {
    const steps = []
    const workspaceDir = signedIn ? { workspaceDir: path.join(PLACE, 'workspaces') } : {}
    await it.act({
      settings: { autoRenameBranchFromWork: false, agentPermissionDefault: 'ask', ...workspaceDir }
    })
    const did = (what) => {
      steps.push(what)
      console.log(`✓ ${what}`)
    }
    const skip = (why) => {
      skipped.push(why)
      console.log(`– ${why}，没有测`)
    }
    try {
      await walk(it, did, skip)
    } catch (error) {
      throw new Error(`“${steps.at(-1) ?? '启动'}”之后出错：${error.message}`)
    } finally {
      sessions.push(...sessionsIn(it.folder))
    }
    const isMeant = (line) => it.prepared?.refused.some((why) => line.includes(why))
    const lines = it.log().split('\n')
    const trouble = lines.filter((line) => line.trim() !== '' && !isMeant(line))
    if (trouble.length > 0) {
      throw new Error(`运行时有报错：\n${trouble.join('\n').slice(-2000)}`)
    }
    if (it.prepared?.wrong.length > 0) {
      throw new Error(`假 GitHub 没准备好：\n${it.prepared.wrong.join('\n').slice(0, 2000)}`)
    }
    return steps.length
  }
  const chosen = Object.entries(flows).filter(
    ([name]) => named.length === 0 || named.includes(name)
  )
  // 用真的 Agent 的最慢，先开始。全部同时启动会忙不过来，等界面的步骤就超时了。
  const waiting = chosen.toSorted(([, a], [, b]) => Number(b[1] ?? false) - Number(a[1] ?? false))
  const done = []
  const worker = async () => {
    while (waiting.length > 0) {
      const [name, [walk, signedIn, firstTime, prepare]] = waiting.shift()
      const run = withHiddenApp(flow(walk, signedIn), {
        program: app,
        signedIn,
        firstTime,
        prepare
      })
      // 一个出错也接着跑其他的，否则它们启动的应用没人收拾。
      const [ended] = await Promise.allSettled([run])
      done.push({ ...ended, name })
    }
  }
  await Promise.all(Array.from({ length: AT_ONCE }, worker))
  // 没用到 Agent 就不清，免得删掉同时在跑的另一批测试的会话。
  if (chosen.some(([, [, signedIn]]) => signedIn)) {
    forgetSessions(sessions)
  }
  const failed = done.filter((it) => it.status === 'rejected')
  if (failed.length > 0) {
    fail(failed.map((it) => `[${it.name}] ${it.reason.message}`).join('\n\n'))
  }
  const left = skipped.length > 0 ? `；没有测的：${skipped.join('、')}` : ''
  console.log(`✓ ${done.reduce((all, it) => all + it.value, 0)} 段流程全部通过${left}`)
}

/** 只有这个进程自己占的内存，和活动监视器里的一致。`ps` 的 RSS 会重复计算共用的系统库。 */
function megabytes(pid) {
  const said = execFileSync('top', ['-l', '1', '-pid', String(pid), '-stats', 'mem'], {
    encoding: 'utf8'
  })
  const [, count, unit] = said
    .trim()
    .split('\n')
    .pop()
    .match(/([\d.]+)([KMG])/)
  return Number(count) * { K: 1 / 1024, M: 1, G: 1024 }[unit]
}

export async function memory(args) {
  const over = []
  const run = async (app) => {
    const { act, tree, folder, pid } = app
    const measure = async (what, most) => {
      await sleep(3000)
      const all = execFileSync('ps', ['-axo', 'pid=,command='], {
        encoding: 'utf8',
        maxBuffer: 1 << 28
      })
      const host = all
        .split('\n')
        .find((row) => row.includes(folder) && row.includes('--terminals'))
      const taken = megabytes(pid) + (host ? megabytes(Number.parseInt(host, 10)) : 0)
      console.log(`${taken.toFixed(0).padStart(5)} MB  ${what}（上限 ${most.toFixed(0)}）`)
      if (taken > most) {
        over.push(what)
      }
      return taken
    }
    const chatRound = async (label) => {
      await act({ press: 'cmd+alt+t' })
      await until(tree, (seen) => seen.includes('[composer]'), label)
      for (let tries = 0; tries < 10; tries += 1) {
        await act({ click: 'model' })
        const seen = await tree()
        if (seen.includes('[model picker]') && seen.includes('低')) {
          const hit = seen.match(/\[(model [^\]]*低[^\]]*)\]/)?.[1]
          await act({ click: hit ?? '低' })
          await act({ press: 'escape' })
          break
        }
        await act({ press: 'escape' }).catch(() => {})
        await sleep(400)
      }
      await act({ type: '写一段 Rust 代码和一张表格，再用十句话解释它们' })
      await act({ press: 'enter' })
      const done = (seen) => seen.includes('复制回答') && !seen.includes('[停止]')
      await until(tree, done, `${label}的回答`, 90)
    }
    await until(tree, (seen) => seen.includes('project Home'), '侧栏')
    await measure('空闲，什么都没打开', 80)
    await act({ settings: { workspaceDir: path.join(PLACE, 'workspaces') } })
    await openWorkspace(app, 'a', repository('memory'))
    const one = await measure('1 个终端', 80)
    await act({ press: 'cmd+d' })
    await act({ press: 'cmd+shift+d' })
    await until(tree, (seen) => terminals(seen).length === 3, '三个窗格')
    await act({ press: 'cmd+t' })
    await until(tree, (seen) => tabs(seen).length === 2, '第二个标签')
    await act({ press: 'cmd+shift+[' })
    await measure('4 个终端', 120)
    await act({ type: 'seq 1 200000\n' })
    await until(tree, (seen) => seen.includes('200000'), '大量输出')
    await measure('其中一个输出 20 万行之后', 120)
    for (let closed = 0; closed < 3; closed += 1) {
      const left = tabs(await tree()).length + terminals(await tree()).length
      await act({ press: 'cmd+w' })
      const fewer = (seen) => tabs(seen).length + terminals(seen).length < left
      await until(tree, fewer, '关掉一个终端')
    }
    await measure('关到只剩 1 个终端（纯终端）', one * 1.1 + 5)
    await act({ settings: { agentDefaultSurface: 'chat', defaultTuiAgent: 'codex' } })
    await until(tree, (seen) => seen.includes('[新建标签]'), '标签栏')
    await chatRound('第 1 次聊天')
    await measure('1 个终端和 1 个聊天（不算 Agent 自己的进程）', 120)
    await act({ press: 'cmd+w' })
    await until(tree, (seen) => tabs(seen).length === 1, '第 1 次聊天关掉')
    const afterChat = await measure('首次聊天关掉后（含系统字形/Metal 缓存）', 80)
    await chatRound('第 2 次聊天')
    await act({ press: 'cmd+w' })
    await until(tree, (seen) => tabs(seen).length === 1, '第 2 次聊天关掉')
    await measure('再次聊天关掉后（防泄漏复验）', afterChat * 1.05 + 4)
  }
  const sessions = []
  const all = (app) => run(app).finally(() => sessions.push(...sessionsIn(app.folder)))
  const options = { program: program(args), signedIn: true }
  const error = await withHiddenApp(all, options).catch((it) => it)
  forgetSessions(sessions)
  if (error || over.length > 0) {
    fail(error?.message ?? `超出上限：${over.join('、')}`)
  }
}
