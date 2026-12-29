// 第 7 批（聊天与终端）：标签颜色与 ⌃⇥、+ 全局搜索与带设置启动、斜杠与技能、模型选择器、队列内联编辑、右侧栏智能体页与交接弹窗。
import { existsSync, mkdirSync, realpathSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import path from 'node:path'
import { demo, until } from './steps.mjs'

function seedSession(homeDir, projectDir) {
  const projSlug = projectDir.replace(/[^a-zA-Z0-9-]/g, '-')
  const dir = path.join(homeDir, '.claude', 'projects', projSlug)
  mkdirSync(dir, { recursive: true })
  const now = new Date().toISOString()
  const lines = [
    {
      type: 'user',
      uuid: 'u1',
      timestamp: now,
      cwd: projectDir,
      gitBranch: 'main',
      sessionId: 'b7-smoke-session',
      message: { role: 'user', content: 'Review src/main.rs for GuguGaga' }
    },
    {
      type: 'assistant',
      uuid: 'a1',
      timestamp: now,
      cwd: projectDir,
      gitBranch: 'main',
      sessionId: 'b7-smoke-session',
      message: {
        role: 'assistant',
        model: 'claude-sonnet-4-6',
        content: [{ type: 'text', text: 'Checked src/main.rs and all tests pass cleanly.' }]
      }
    }
  ]
  writeFileSync(
    path.join(dir, 'b7-smoke-session.jsonl'),
    `${lines.map((l) => JSON.stringify(l)).join('\n')}\n`
  )
}

export async function chatPlusFlow({ act, tree, folder }, did) {
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  // 种一个演示技能与一份历史记录，不碰真实账号。
  const skillDir = path.join(folder, '.claude', 'skills', 'code-review')
  mkdirSync(skillDir, { recursive: true })
  writeFileSync(
    path.join(skillDir, 'SKILL.md'),
    '---\nname: code-review\ndescription: Review recent diffs\n---\n# Code Review\n'
  )
  const repo = demo(folder)
  seedSession(folder, repo)

  await see((seen) => seen.includes('project Home'), '侧栏')
  await act({ add: repo })
  await see((seen) => seen.includes('[page 文件]'), '工作区')

  // 标签颜色、内联改名、⌃⇥ 浮层
  await act({ press: 'cmd+t' })
  await see((seen) => (seen.match(/\[tab 终端\]/g) ?? []).length >= 1, '终端标签')
  await act({ menu: 'tab 终端', choose: '标签颜色 › 蓝色' })
  await act({ press: 'cmd+t' })
  await see((seen) => (seen.match(/\[tab 终端\]/g) ?? []).length >= 2, '第二个标签')
  await act({ press: 'ctrl+tab' })
  await see((seen) => seen.includes('切换选项卡'), '⌃⇥ 浮层')
  await act({ release: 'ctrl' })
  did('标签颜色与 ⌃⇥ 切换浮层正常')

  // + 菜单全局搜索
  await act({ menu: '新建标签', choose: '搜索标签页、文件、网址和智能体…' })
  await see((seen) => seen.includes('[palette]'), '+ 全局搜索')
  await act({ type: 'main.rs' })
  await see((seen) => seen.includes('main.rs'), '搜到工作区文件')
  await act({ press: 'escape' })
  did('+ 菜单全局搜索可搜文件与网页')

  // 右侧栏智能体页、展开详情、打开交接弹窗
  await act({ click: 'page 智能体' })
  await see((seen) => seen.includes('[agents panel]'), '右侧栏智能体页')
  await act({ click: 'panel scope 全部' })
  await see((seen) => seen.includes('side session Review src/main.rs'), '右侧栏列出历史会话', 15)
  await act({ click: 'side session Review src/main.rs for GuguGaga' })
  await see((seen) => seen.includes('[交接给智能体]'), '展开会话详情')
  await act({ click: '交接给智能体' })
  await see((seen) => seen.includes('[handoff dialog]'), '交接弹窗')
  await act({ press: 'escape' })
  await see((seen) => !seen.includes('[handoff dialog]'), '关闭交接弹窗')
  did('右侧栏智能体页能展开详情并打开交接弹窗')

  // 历史会话页视图选项与搜索高亮
  await act({ press: 'cmd+shift+y' })
  await see((seen) => seen.includes('[view options]'), '历史页查看选项')
  await act({ type: 'GuguGaga' })
  await see((seen) => seen.includes('[found in session]'), '历史全文搜索命中', 15)
  await act({ press: 'escape' })
  await act({ click: 'workspace main' })
  await see((seen) => seen.includes('[page 文件]'), '回到工作区')
  did('历史页查看选项与全文搜索正常')

  // 聊天斜杠菜单、技能、计划模式胶囊、模型选择器、队列内联编辑（连本地 529 桩，不花额度）
  const places = process.env.PATH.split(':').map((it) => path.join(it, 'claude'))
  const claude = places.find((it) => existsSync(it))
  if (claude) {
    const busy = createServer((req, res) => {
      req.resume()
      res.writeHead(529, { 'content-type': 'application/json' })
      res.end('{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}')
    })
    await new Promise((r) => busy.listen(0, '127.0.0.1', r))
    try {
      await act({
        settings: {
          defaultTuiAgent: 'claude',
          agentDefaultSurface: 'chat',
          agentCmdOverrides: { claude: realpathSync(claude) },
          agentDefaultEnv: {
            claude: {
              ANTHROPIC_BASE_URL: `http://127.0.0.1:${busy.address().port}`,
              ANTHROPIC_API_KEY: 'none',
              PATH: process.env.PATH
            }
          }
        }
      })
      await act({ press: 'cmd+alt+t' })
      await see((seen) => seen.includes('[composer]'), '聊天输入框')
      await act({ type: '/code' })
      await see((seen) => seen.includes('/code-review'), '搜到技能')
      await act({ press: 'escape' })
      for (let i = 0; i < 5; i++) {
        await act({ press: 'backspace' })
      }
      await act({ type: '/plan' })
      await act({ press: 'enter' })
      await see((seen) => seen.includes('[plan mode chip]'), '独立计划模式胶囊')
      await act({ click: 'model' })
      await see((seen) => seen.includes('[model picker]'), '可搜索模型选择器')
      await act({ press: 'escape' })
      await act({ type: '测试排队' })
      await act({ press: 'enter' })
      await see((seen) => seen.includes('[停止]'), '开始发送')
      await act({ type: '第一条排队' })
      await act({ press: 'cmd+enter' })
      await see((seen) => seen.includes('[queued message]'), '进入队列')
      await act({ click: '编辑消息' })
      await see((seen) => seen.includes('[edit queued]'), '内联编辑队列消息')
      await act({ press: 'escape' })
      await see(
        (seen) => !seen.includes('[edit queued]') && seen.includes('[queued message]'),
        'Esc 取消内联编辑而不停下 Agent'
      )
      did('聊天斜杠技能、计划模式胶囊、模型选择器与队列内联编辑正常')
    } finally {
      busy.close()
      busy.closeAllConnections()
    }
  }
}
