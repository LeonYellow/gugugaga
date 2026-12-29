// 历史会话，以及把终端里的 Agent 当聊天看。用真的 Claude 说几句很短的话。
import { trust } from './desk-flows.mjs'
import { repository, SHORT } from './real-agents.mjs'
import { tabs, terminals, until } from './steps.mjs'

/** 终端里聊一句，换成聊天的样子再聊一句，然后从历史里找到它、读它，在聊天和终端里都接着聊。 */
export async function historyFlow(app, did) {
  const { act, tree } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  await see((seen) => seen.includes('project Home'), '侧栏')
  await act({ settings: { defaultTuiAgent: 'claude', agentDefaultSurface: 'terminal' } })
  await act({ add: repository('history') })
  await see((seen) => seen.includes('[新建工作区]'), '新项目')
  await act({ press: 'cmd+shift+n' })
  await see((seen) => seen.includes('[workspace name]'), '新建面板')
  await act({ type: 'past' })
  await act({ press: 'tab' })
  await act({ type: SHORT })
  await act({ press: 'cmd+enter' })
  await see((seen) => seen.includes('[workspace past]'), '新工作区', 20)
  await trust(app, (seen) => seen.includes(`[agent ${SHORT}]`))
  await see((seen) => seen.includes(`${SHORT}  收到`), 'Claude 回答', 60)

  await act({ press: 'cmd+shift+j' })
  const read = (seen) => seen.split('list [conversation]')[1] ?? ''
  await see((seen) => read(seen).includes('收到') && terminals(seen).length === 0, '聊天的样子')
  await act({ type: '只回答一个字：好' })
  await act({ press: 'enter' })
  await see((seen) => /只回答一个字：好[\s\S]*text 好/.test(read(seen)), '在这里说的话有回答', 60)
  await act({ press: 'cmd+shift+j' })
  await see((seen) => terminals(seen).length === 1 && seen.includes('⏺ 好'), '回到终端')
  did('终端里的 Claude 能当聊天看，也能在那里说话')

  const resumed = (seen) =>
    terminals(seen).length === 1 && seen.includes(SHORT) && seen.includes('⏺ 好')
  await act({ menu: 'workspace past', choose: '休眠' })
  await see((seen) => terminals(seen).length === 0, '休眠后离开它')
  await act({ click: 'workspace past' })
  await see(resumed, '唤醒后 Claude 接着原来的对话', 40)
  await app.restart({ computer: true })
  await see(resumed, '重启电脑后 Claude 接着原来的对话', 40)
  did('休眠再唤醒、重启电脑之后，Claude 都接着原来的对话')

  await act({ press: 'cmd+shift+y' })
  await act({ click: 'scope 当前工作区' })
  await see((seen) => seen.includes(`[session ${SHORT}]`), '历史里的这段对话', 30)
  await act({ press: 'down' })
  await see((seen) => read(seen).includes('只回答一个字：好'), '读到原文')
  await act({ type: '一个字' })
  await see((seen) => seen.includes('[found in session]'), '搜到说过的话', 20)
  did('在历史会话里找到它，能读原文，也能按说过的话搜')

  // 还开着就回到原来的窗格；关掉之后另开一个接着聊。
  await act({ press: 'enter' })
  await see((seen) => terminals(seen).length === 1 && seen.includes('⏺ 好'), '回到原来的窗格')
  const before = tabs(await tree()).length
  await act({ press: 'cmd+w' })
  await see((seen) => seen.includes('[停止并关闭]'), '关闭之前的询问')
  await act({ press: 'enter' })
  await see((seen) => tabs(seen).length === before - 1, '关掉')
  await act({ press: 'cmd+shift+y' })
  await act({ menu: `session ${SHORT}`, choose: '在聊天中继续' })
  await see((seen) => read(seen).includes('只回答一个字：好'), '聊天里有之前的内容', 20)
  await act({ type: '我最开始让你回答哪两个字？只回答那两个字' })
  await act({ press: 'enter' })
  await see((seen) => /哪两个字[\s\S]*text 收到/.test(read(seen)), '它记得之前的话', 60)
  did('还开着时回到原处，关掉后能在聊天里接着聊，它记得之前的内容')
}
