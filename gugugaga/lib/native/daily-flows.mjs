// 每天都会碰到的几样：状态栏、快捷命令、新工作区从哪里开始、引用和没写完的话。都不花额度。
import { execFileSync } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { demo, openWorkspace, tabs, terminals, until } from './steps.mjs'

const git = (cwd, who, ...args) =>
  execFileSync('git', ['-c', `user.name=${who}`, '-c', `user.email=${who}@localhost`, ...args], {
    cwd,
    encoding: 'utf8'
  }).trim()
const stored = (folder, name) =>
  JSON.parse(readFileSync(path.join(folder, `data/state/${name}.json`), 'utf8'))
const quotes = (seen) => seen.match(/\[quote\]/g)?.length ?? 0

/** 两家各留一份假的用量记录：Codex 说额度，Claude 说今天花了多少。 */
function usage(home) {
  const now = Date.now()
  const at = (ago) => new Date(now - ago * 1000).toISOString()
  const write = (file, rows) => {
    mkdirSync(path.dirname(path.join(home, file)), { recursive: true })
    writeFileSync(path.join(home, file), rows.map((it) => `${JSON.stringify(it)}\n`).join(''))
  }
  const window = (used, minutes) => ({
    used_percent: used,
    window_minutes: minutes,
    resets_at: Math.floor(now / 1000) + minutes * 30
  })
  const event = (type, payload, ago) => ({ timestamp: at(ago), type, payload })
  const limits = { primary: window(78, 300), secondary: window(34, 10_080), plan_type: 'plus' }
  write('.codex/sessions/2026/01/01/rollout-2026-01-01T00-00-00-0000.jsonl', [
    event('session_meta', { id: 'c', cwd: '/tmp', source: 'cli' }, 9),
    event('event_msg', { type: 'token_count', info: {}, rate_limits: limits }, 5)
  ])
  const said = { id: 'm', model: 'claude-opus-5-6', content: [{ type: 'text', text: 'ok' }] }
  const spent = { input_tokens: 20_000, output_tokens: 40_000 }
  const row = { cwd: '/tmp', timestamp: at(5), sessionId: 's' }
  write('.claude/projects/-tmp/00000000-0000-0000-0000-000000000000.jsonl', [
    { ...row, type: 'user', message: { role: 'user', content: 'hi' } },
    { ...row, type: 'assistant', requestId: 'r', message: { ...said, usage: spent } }
  ])
  mkdirSync(path.join(home, 'data/state'), { recursive: true })
  const future = now + 3_600_000
  writeFileSync(
    path.join(home, 'data/state/limits.json'),
    JSON.stringify({
      antigravity: {
        at: now,
        session: { usedPercent: 12, windowMinutes: 300, resetsAt: future, resetDescription: null },
        weekly: { usedPercent: 5, windowMinutes: 10080, resetsAt: future, resetDescription: null },
        buckets: [
          {
            id: 'gemini-5h',
            group: 'Gemini Models',
            windowMinutes: 300,
            usedPercent: 12,
            resetsAt: future,
            resetDescription: null
          },
          {
            id: 'gemini-weekly',
            group: 'Gemini Models',
            windowMinutes: 10080,
            usedPercent: 5,
            resetsAt: future,
            resetDescription: null
          },
          {
            id: '3p-weekly',
            group: 'Claude and GPT models',
            windowMinutes: 10080,
            usedPercent: 83,
            resetsAt: future,
            resetDescription: null
          }
        ]
      }
    })
  )
}

export async function statusFlow(app, did) {
  const { act, tree, folder, restart } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  usage(folder)
  await restart()
  const repo = demo(folder)
  const file = path.join(repo, 'src/main.rs')
  writeFileSync(file, 'fn main() {\n    one();\n}\n')
  git(repo, 'Ada', 'commit', '-qam', 'one')
  writeFileSync(file, '// two\nfn main() {\n    one();\n}\n')
  git(repo, 'Lin', 'commit', '-qam', 'two')
  await openWorkspace(app, 'bar', repo)
  await act({ ask: 'rateLimits:refreshOnOwnerReturn', with: [] })
  await see(
    (seen) => seen.includes('text 78%') && seen.includes('text 12%') && /text \$\d/.test(seen),
    '额度和今天的费用'
  )
  await act({ menu: 'status-usage', choose: '显示剩余比例' })
  await see((seen) => seen.includes('text 22% 剩') && seen.includes('text 88% 剩'), '剩余的额度')
  const menuText = (await act({ menu: 'status-usage' })).join('\n')
  if (
    !menuText.includes('Claude') ||
    !menuText.includes('Codex') ||
    !menuText.includes('Antigravity')
  ) {
    throw new Error(`三家额度没都显示在菜单里：\n${menuText}`)
  }
  const limits = await act({ ask: 'rateLimits:get', with: [] })
  const agyGroups = new Set((limits?.antigravity?.buckets ?? []).map((b) => b.group))
  if (!agyGroups.has('Gemini Models') || !agyGroups.has('Claude and GPT models')) {
    throw new Error(`Antigravity 额度池不完整：${JSON.stringify(limits?.antigravity?.buckets)}`)
  }
  did('状态栏显示额度和费用，能换成看剩余')

  await act({ click: 'folder src' })
  await see((seen) => seen.includes('[file src/main.rs]'), '展开 src')
  await act({ click: 'file src/main.rs' })
  await see((seen) => seen.includes('[editor]') && seen.includes('text Lin · '), '第一行是谁写的')
  await act({ click: 'editor' })
  await act({ press: 'up' })
  await see((seen) => seen.includes('text Ada · '), '另一行是谁写的')
  await act({ type: 'x' })
  await see((seen) => seen.includes('text 未提交的更改'), '改过的一行')
  await act({ press: 'cmd+s' })
  await act({ press: 'up' })
  await see((seen) => seen.includes('text Ada · '), '上面一行')
  await act({ click: 'status-blame' })
  await see((seen) => tabs(seen).length === 3 && seen.includes('text one '), '那次提交')
  did('状态栏跟着光标说这一行是谁写的，点一下看那次提交')

  await act({ menu: 'status-bar', choose: '隐藏状态栏' })
  await see((seen) => !seen.includes('[status-bar]'), '藏起来')
  await sleep(500)
  await restart()
  await see((seen) => seen.includes('[workspace bar]'), '再打开')
  await act({ bar: 'desk view.toggleStatusBar' })
  await see((seen) => seen.includes('[status-bar]'), '又显示')
  did('状态栏能藏起来，重启后还是那样')
}

export async function quickFlow(app, did) {
  const { act, tree } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  await openWorkspace(app, 'quick')
  const make = async (name, command, change) => {
    await act({ bar: 'desk quickCommands.add' })
    await see((seen) => seen.includes('[quick-modal]'), '新建弹窗')
    await act({ type: name })
    await act({ press: 'tab' })
    await act({ type: command })
    await change?.()
    await act({ press: 'cmd+enter' })
    await see((seen) => !seen.includes('[quick-modal]') && seen.includes('[quick-menu]'), '保存')
  }
  await make('两句', 'echo one\necho two')
  await act({ click: 'quick-run' })
  await see((seen) => tabs(seen).length === 2 && seen.includes('one⏎two'), '在新标签里运行')
  await see((seen) => seen.includes('[tab 两句]'), '标签用它的名字')
  await make('全局的', 'echo three', () =>
    act({ menu: 'quick-draft-scope', choose: '全局（所有项目可用）' })
  )
  await act({ bar: 'desk tab.openQuickCommandsMenu' })
  await see((seen) => seen.includes('[palette]') && seen.includes('全局的'), '挑一条')
  await act({ type: '全局' })
  await act({ press: 'enter' })
  await see((seen) => tabs(seen).length === 3 && seen.includes('three⏎'), '从面板运行')
  did('新建快捷命令，从标签栏和面板运行，多行一次跑完')

  // 别处写了一半的那条，改别的时不能丢。
  const half = { id: 'half', label: '', command: 'ls', appendEnter: true }
  const kept = async () => (await act({ ask: 'settings:get', with: {} })).terminalQuickCommands
  const saved = await kept()
  await act({ settings: { terminalQuickCommands: [...saved, half] } })
  await act({ menu: 'quick-menu', choose: '管理快捷命令…' })
  await see((seen) => seen.includes('[quick-scope-filter]'), '设置页')
  await act({ click: '删除' })
  const left = async () => (await kept()).map((it) => it.label).join()
  await until(tree, async () => (await left()) === '全局的,', '只删了一条')
  did('在设置里删掉一条，其余原样留着')
}

export async function startFlow(app, did) {
  const { act, tree, folder } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const repo = demo(folder)
  git(repo, 'demo', 'checkout', '-qb', 'feature/login')
  git(repo, 'demo', 'commit', '-q', '--allow-empty', '-m', 'login')
  git(repo, 'demo', 'tag', 'v1')
  git(repo, 'demo', 'checkout', '-q', 'main')
  await openWorkspace(app, 'plain', repo)
  const create = async (name, from, goal) => {
    await act({ press: 'cmd+shift+n' })
    await see((seen) => seen.includes('[start of the new workspace]'), '新建弹窗')
    await act({ type: name })
    await act({ click: 'start of the new workspace' })
    await see((seen) => seen.includes('[palette]') && seen.includes('feature/login'), '分支列表')
    await act({ type: from })
    await see((seen) => seen.includes(`[chosen ${goal}]`), '找到起点')
    await act({ press: 'enter' })
    await see((seen) => seen.includes(`[workspace name] ${name}`), '写了一半的还在')
    await act({ press: 'cmd+enter' })
  }
  const head = (name) => git(repo, 'demo', 'log', '-1', '--format=%s', name)
  await create('branch', 'login', 'feature/login')
  await see((seen) => seen.includes('[workspace branch]'), '从分支建好')
  await create('tag', 'v1', '用“v1”（标签或提交）')
  await see((seen) => seen.includes('[workspace tag]'), '从标签建好')
  if (`${head('branch')},${head('tag')},${head('plain')}` !== 'login,login,first') {
    throw new Error('新工作区的起点不对')
  }
  did('新工作区从选中的分支或标签开始')
  await create('nowhere', 'nope', '用“nope”（标签或提交）')
  const told = (seen) => /text .*invalid reference: nope/.test(seen)
  await see((seen) => told(seen) && seen.includes('没有建成'), '说明错在哪')
  await act({ click: '改一改…' })
  await see((seen) => seen.includes('[workspace name] nowhere'), '回到写好的表单')
  await act({ press: 'escape' })
  await see((seen) => !seen.includes('[workspace name]'), '关掉')
  did('起点不存在时说清楚，写好的内容不丢')
}

export async function draftFlow(app, did, skip) {
  const { act, tree, folder, restart } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const repo = demo(folder)
  writeFileSync(path.join(repo, 'README.md'), '# demo\n\n第一段说明。\n')
  git(repo, 'demo', 'commit', '-qam', 'more')
  await openWorkspace(app, 'draft', repo)
  await sleep(1500)
  if (!(await act({ menu: '新建标签' })).some((it) => it.startsWith('用聊天打开'))) {
    return skip('没有能聊天的 Agent')
  }
  const quote = async (count) => {
    await act({ press: 'cmd+shift+l' })
    await see((seen) => quotes(seen) === count, `第 ${count} 条引用`, 30)
  }
  await act({ type: 'echo from-terminal\n' })
  await see((seen) => seen.includes('from-terminal⏎from-terminal'), '输出')
  await act({ drag: 'terminal', x: -438, y: -380 })
  await quote(1)
  await act({ click: 'file README.md' })
  await see((seen) => seen.includes('[reading]') && seen.includes('第一段说明'), '预览')
  await sleep(300)
  await act({ click: 'reading', at: [90, 62] })
  await act({ click: 'reading', at: [90, 62], count: 2 })
  await quote(2)
  did('在终端和预览里选中文字，引用到新开的聊天')

  await act({ type: '写到一半' })
  await see((seen) => seen.includes('[composer] 写到一半'), '写的话')
  // 马上退出，不给它慢慢存的时间。
  await restart()
  const whole = (seen) => seen.includes('[composer] 写到一半') && quotes(seen) === 2
  await see(whole, '重启后都还在', 20)
  await act({ click: 'remove quote' })
  await see((seen) => quotes(seen) === 1, '去掉一条')
  await act({ press: 'enter' })
  const sent = (seen) => /\[said by the user\][^[]*\n\s+text > README\.md⏎> /.test(seen)
  await see((seen) => sent(seen) && quotes(seen) === 0, '引用跟着消息发出去', 30)
  await until(
    tree,
    () => Object.keys(stored(folder, 'session').chatDrafts).length === 0,
    '草稿清掉'
  )
  if (terminals(await tree()).length > 0) {
    throw new Error('发完之后不在聊天里')
  }
  did('没写完的话和引用重启后还在，发出去就不留了')
  return undefined
}
