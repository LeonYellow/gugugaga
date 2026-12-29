// 工作区、标签、终端、分组，以及在终端里跑的 Claude 和 Codex。
import { mkdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { PLACE, repository, SHORT } from './real-agents.mjs'
import { echo, openWorkspace, tabs, terminals, until } from './steps.mjs'

/** 新文件夹第一次用时，Claude 和 Codex 会先问信不信任，照用户那样回答。 */
export async function trust({ act, tree }, started) {
  const asks = (seen) => /Trust this (repository|folder)\?|Trust and continue/.test(seen)
  const chosen = (seen) => /❯ Yes, I trust|› 1\. Trust/.test(seen)
  for (let round = 0; round < 10; round += 1) {
    const seen = await until(tree, (it) => asks(it) || started(it), 'Agent 开工', 40)
    if (started(seen)) {
      return
    }
    // 刚画出来时它还不听按键，所以看着它真的选中了再确认。
    await act({ press: chosen(seen) ? 'enter' : 'down' })
    await sleep(700)
  }
  throw new Error(`Agent 一直停在信任的提问上：\n${await tree()}`)
}

/** 工作区、标签、分屏和终端。 */
export async function terminalFlow(app, did) {
  const { act, tree } = app
  await openWorkspace(app, 'feature-a')
  did('加项目、建工作区、终端启动')
  await act({ type: 'echo 你好 $((6*7))\n' })
  await until(tree, (seen) => seen.includes('你好 42'), '终端回显')
  did('终端输入中文并看到结果')
  await act({ press: 'cmd+d' })
  const both = await until(tree, (seen) => terminals(seen).length === 2, '第二个窗格')
  if (!both.includes('你好 42')) {
    throw new Error(`分屏后原来的内容不见了：\n${both}`)
  }
  await act({ press: 'cmd+t' })
  await until(tree, (seen) => tabs(seen).length === 2, '第二个标签')
  await act({ press: 'cmd+shift+[' })
  await until(tree, (seen) => seen.includes('你好 42'), '切回来后终端还在')
  did('分屏、多标签，切走再切回内容还在')
  await act({ press: 'cmd+w' })
  await until(tree, (seen) => terminals(seen).length === 1, '关掉一个窗格')
  await echo(app, '还能打字')
  did('关掉窗格后键盘回到剩下的终端')
  await app.restart()
  await until(tree, (seen) => tabs(seen).length === 2, '重启后的标签')
  await until(tree, (seen) => seen.includes('还能打字⏎还能打字'), '重启后终端里的内容')
  await echo(app, '重启之后')
  await until(tree, (seen) => seen.includes('[workspace main]'), '重启后的侧栏')
  did('退出再打开，标签和终端都接着用')
  await app.restart({ computer: true })
  await until(tree, (seen) => tabs(seen).length === 2, '重启电脑后的标签')
  await until(tree, (seen) => terminals(seen).some((line) => line.includes('%')), '新的终端')
  await echo(app, '还能打字')
  await until(tree, (seen) => seen.includes('[workspace feature-a]'), '重启电脑后的侧栏')
  await act({ menu: 'workspace feature-a', choose: '休眠' })
  await until(tree, (seen) => terminals(seen).length === 0, '休眠后离开它')
  await act({ click: 'workspace feature-a' })
  await until(tree, (seen) => terminals(seen).some((line) => line.includes('%')), '唤醒后的终端')
  await echo(app, '还能打字')
  did('重启电脑、休眠再唤醒之后，终端都能重新用')
  await act({ type: 'cd src && sleep 100\n' })
  await until(tree, (seen) => seen.includes('% cd src && sleep 100'), '在跑的命令')
  await sleep(500)
  const before = tabs(await tree()).length
  await act({ press: 'cmd+w' })
  await until(tree, (seen) => seen.includes('停止正在运行的命令？'), '关闭之前的询问')
  await act({ press: 'escape' })
  await until(tree, (seen) => !seen.includes('停止正在运行的命令？'), '取消')
  await act({ press: 'cmd+w' })
  await until(tree, (seen) => seen.includes('停止正在运行的命令？'), '再次询问')
  await act({ press: 'enter' })
  await until(tree, (seen) => tabs(seen).length === before - 1, '标签关掉')
  await act({ press: 'cmd+shift+t' })
  await until(tree, (seen) => tabs(seen).length === before && /src %/.test(seen), '恢复的终端')
  did('关掉正在跑的终端会先问，恢复后还在原来的文件夹')
  await act({ click: 'workspace main' })
  await until(tree, (seen) => !seen.includes('还能打字'), '另一个工作区')
  await act({ menu: 'workspace feature-a', choose: '删除…' })
  await until(tree, (seen) => seen.includes('[删除]'), '删除之前的询问')
  await act({ click: '删除' })
  await until(tree, (seen) => !seen.includes('[workspace feature-a]'), '工作区被删掉')
  did('切换工作区、从菜单删除工作区')
}

/** 终端查找、拖动标签和窗格、快速打开、自定义快捷键和菜单栏。 */
export async function deskFlow(app, did) {
  const { act, tree, folder } = app
  await openWorkspace(app, 'a')
  await act({ type: 'seq 1 300\n' })
  await until(tree, (seen) => seen.includes('300⏎'), '输出')
  await act({ press: 'cmd+f' })
  await act({ type: '29' })
  await until(tree, (seen) => seen.includes('[found] 13/13'), '查找结果')
  await act({ press: 'enter' })
  await until(tree, (seen) => seen.includes('[found] 12/13'), '往上一处')
  await act({ press: 'escape' })
  await echo(app, '查找之后')
  did('在终端里查找，关掉后键盘回到终端')
  await act({ press: 'cmd+t' })
  await until(tree, (seen) => tabs(seen).length === 2, '第二个标签')
  await act({ press: 'cmd+r' })
  await until(tree, (seen) => seen.includes('[tab name]'), '重命名标签')
  await act({ type: '乙' })
  await act({ press: 'enter' })
  await until(tree, (seen) => seen.includes('[tab 乙]'), '新名字')
  await act({ drag: 'tab 乙', onto: 'terminal', at: [0.95, 0.5] })
  await until(tree, (seen) => terminals(seen).length === 2, '拖到边上分出的分组')
  await echo(app, '新分组')
  await act({ drag: 'tab 乙', onto: 'tab 终端', at: [0.1, 0.5] })
  await until(tree, (seen) => terminals(seen).length === 1, '拖回来合上')
  await act({ press: 'cmd+d' })
  await until(tree, (seen) => terminals(seen).length === 2, '第二个窗格')
  await act({ press: 'cmd+shift+enter' })
  await until(tree, (seen) => terminals(seen).length === 1, '放大窗格')
  await act({ press: 'cmd+shift+enter' })
  await until(tree, (seen) => terminals(seen).length === 2, '还原窗格')
  await echo(app, '右边窗格')
  await act({ bar: 'desk terminal.setTitle' })
  await until(tree, (seen) => seen.includes('重命名窗格'), '重命名窗格')
  await act({ type: '丙' })
  await act({ press: 'enter' })
  await until(tree, (seen) => seen.includes('[pane 丙]'), '窗格的新名字')
  await act({ drag: 'pane 丙', onto: 'tab 乙', at: [0.9, 0.5] })
  await until(
    tree,
    (seen) => seen.includes('[tab 丙]') && seen.includes('右边窗格⏎右边窗格'),
    '窗格变成标签'
  )
  did('标签和窗格能拖动、放大，里面的内容还在')
  await act({ press: 'cmd+p' })
  await act({ type: 'main' })
  await until(tree, (seen) => seen.includes('[chosen main.rs]'), '搜到文件')
  await act({ press: 'enter' })
  await until(tree, (seen) => seen.includes('[tab main.rs]'), '文件标签')
  await act({ press: 'ctrl+tab' })
  await act({ release: 'ctrl' })
  await until(tree, (seen) => terminals(seen).length === 1, '回到刚才的标签')
  did('快速打开找到文件，再回到刚才的标签')
  mkdirSync(path.join(folder, '.gugugaga'), { recursive: true })
  const own = { 'worktree.palette': 'Mod+Shift+P', 'terminal.splitRight': ['Alt+D'] }
  writeFileSync(
    path.join(folder, '.gugugaga/keybindings.json'),
    JSON.stringify({ keybindings: own })
  )
  await act({ ask: 'keybindings:reload' })
  await until(tree, async () => !(await act({ press: 'cmd+k' })), '旧快捷键失效')
  await act({ press: 'alt+d' })
  await until(tree, (seen) => terminals(seen).length === 2, '自己的快捷键分屏')
  await act({ press: 'cmd+shift+p' })
  await until(tree, (seen) => seen.includes('[palette]'), '自己的快捷键打开面板')
  await act({ press: 'escape' })
  const bar = JSON.stringify(await act({ bar: '' }))
  if (!bar.includes('"accelerator":"Shift+Cmd+P"') || !bar.includes('"accelerator":"Alt+D"')) {
    throw new Error(`菜单栏没有跟着自定义快捷键变：${bar}`)
  }
  did('自定义快捷键马上生效，菜单栏跟着变')
}

/** 分组、文件夹工作区，以及它们的未读标记。 */
export async function groupFlow(app, did) {
  const { act, tree } = app
  const order = (seen) => [...seen.matchAll(/\[((?:group|project) [^\]]*)\]/g)].map((it) => it[1])
  const ordered = (wanted, what) =>
    until(tree, (seen) => order(seen).join() === wanted.join(), what)
  await until(tree, (seen) => seen.includes('project Home'), '侧栏')
  repository('work/api')
  repository('work/web')
  await act({ add: path.join(PLACE, 'work') })
  await until(tree, (seen) => seen.includes('[导入 2 个]'), '导入面板')
  await act({ click: '导入 2 个' })
  await ordered(['group work', 'project api', 'project web', 'project Home'], '分组')
  did('含多个仓库的文件夹导入成一个分组')
  await act({ click: '新建文件夹工作区' })
  await until(tree, (seen) => seen.includes('[workspace name]'), '新建面板')
  await act({ type: '整体' })
  await act({ press: 'tab' })
  await act({ type: SHORT })
  await act({ press: 'cmd+enter' })
  await trust(app, (seen) => seen.includes(`[agent ${SHORT}]`))
  await act({ click: 'workspace My Workspace' })
  await act({ click: 'group work' })
  await ordered(['group work', 'project Home'], '折叠')
  const done = (seen) => /\[group work\][\s\S]*?checkmark\.circle/.test(seen)
  await until(tree, done, '折叠后的标记', 60)
  await act({ click: 'group work' })
  await until(tree, (seen) => seen.includes('[unread]'), '未读标记')
  await act({ click: 'workspace 整体' })
  await until(tree, (seen) => seen.includes('⏺ 收到') && !seen.includes('[unread]'), '看过了')
  did('文件夹工作区里 Agent 能开工，折叠着也看得到结果')
  await act({ drag: 'project api', onto: 'project Home', at: [0.5, 0.1] })
  await ordered(['group work', 'project web', 'project api', 'project Home'], '拖出分组')
  await act({ drag: 'project api', onto: 'group work', at: [0.5, 0.6] })
  await act({ click: 'group work' })
  await ordered(['group work', 'project Home'], '拖回分组')
  await act({ click: 'group work' })
  await act({ menu: 'project web', choose: '移到分组 › 移出分组' })
  await ordered(['group work', 'project api', 'project Home', 'project web'], '用菜单移出')
  await act({ menu: 'group work', choose: '删除分组…' })
  await act({ click: '删除' })
  await until(tree, (seen) => !seen.includes('[group work]'), '分组删掉')
  await until(tree, (seen) => seen.includes('[project api]'), '项目还在')
  did('项目能拖进拖出分组，删掉分组后项目还在')
}

/** 在终端里启动真的 Claude 和 Codex：它们的状态、提问和通知，以及命令面板。 */
export async function agentFlow(app, did) {
  const { act, tree } = app
  const compose = async (name, task) => {
    await act({ press: 'cmd+shift+n' })
    await until(tree, (seen) => seen.includes('[workspace name]'), '新建面板')
    await act({ type: name })
    await act({ press: 'tab' })
    await act({ type: task })
    await act({ press: 'cmd+enter' })
    await until(tree, (seen) => seen.includes(`[workspace ${name}]`), '新工作区', 20)
    await trust(app, (seen) => seen.includes(`[agent ${task}]`))
  }
  const notices = () => act({ ask: 'notifications:shown' })
  const noticed = async (words) => {
    for (let attempt = 0; attempt < 600; attempt += 1) {
      const found = (await notices()).find((it) => `${it.title} ${it.body}`.includes(words))
      if (found) {
        return found
      }
      await sleep(100)
    }
    throw new Error(`没有等到通知“${words}”，已有的是：${JSON.stringify(await notices())}`)
  }
  await until(tree, (seen) => seen.includes('project Home'), '侧栏')
  await act({ add: repository('terminal') })
  await until(tree, (seen) => seen.includes('[新建工作区]'), '新项目')
  await compose('login', SHORT)
  await until(tree, (seen) => seen.includes(`${SHORT}  收到`), '第一个 Agent 做完', 60)
  did('带着任务新建工作区，Claude 开工并汇报结果')
  await compose('color', '用 AskUserQuestion 工具问我一个问题：要红色还是蓝色？')
  await act({ click: 'workspace main' })
  await until(tree, (seen) => seen.includes('[unread]'), '未读标记', 60)
  const question = await noticed('蓝色')
  await act({ notice: question.id })
  await until(
    tree,
    (seen) => /native \[terminal\][^\n]*enter to select/.test(seen),
    '点通知回到提问'
  )
  if ((await notices()).some((it) => it.id === question.id)) {
    throw new Error('看过的通知没有收起')
  }
  did('Claude 提问时有通知和未读标记，点通知能回到它')
  await act({ press: 'cmd+k' })
  await until(tree, (seen) => seen.includes('[palette]'), '命令面板')
  await act({ type: 'main' })
  await until(tree, (seen) => seen.includes('[chosen main]'), '搜到工作区')
  await act({ press: 'enter' })
  await until(tree, (seen) => !seen.includes('enter to select'), '跳到搜到的工作区')
  await act({ press: 'cmd+k' })
  await act({ type: 'codex' })
  await until(tree, (seen) => seen.includes('[chosen 启动 Codex]'), '搜到命令')
  await act({ press: 'enter' })
  await trust(app, (seen) => seen.includes('[agent Codex]') && seen.includes('Ask Codex'))
  did('命令面板能跳转，也能启动 Codex')
  await act({ type: SHORT })
  await sleep(500)
  await act({ press: 'enter' })
  const works = (seen) => /\[agent Codex\][\s\S]{0,60}spinner/.test(seen)
  await until(tree, works, '标题显示在干活', 20)
  await noticed('Codex 做完了')
  await act({ type: '/quit' })
  await sleep(500)
  await act({ press: 'enter' })
  await until(tree, (seen) => !seen.includes('[agent Codex]'), 'Codex 退出', 20)
  did('Codex 干活、做完都有状态和通知，退出后标记消失')
}
