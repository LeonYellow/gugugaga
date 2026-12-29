// 和真的 Agent 聊天。
import { existsSync, realpathSync } from 'node:fs'
import { createServer } from 'node:http'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { redPicture, repository, SHORT } from './real-agents.mjs'
import { demo, moved, swipe, tabs, terminals, until } from './steps.mjs'

/** 测试时选哪个模型、多想还是少想，以及哪些事只有它做得到。 */
const HELPER = '任务是运行 `sleep 5; echo hi` 再用一句话报告。等它报告之后'
const AGENTS = {
  Claude: {
    choices: ['Haiku'],
    asks: true,
    steers: true,
    lists: '先用 TaskCreate 建两个任务“数文件”和“打招呼”，再',
    helps: `启动一个子智能体（general-purpose），${HELPER}`
  },
  Codex: { choices: ['低'], steers: true, helps: `启动一个子智能体 say_hi，${HELPER}` },
  Antigravity: {
    choices: ['Gemini'],
    lists: '先用 update_steps 列两步“数文件”和“打招呼”，再',
    helps: `用 invoke_subagent 启动一个子智能体，${HELPER}`
  }
}

/** 最后一句话之后的内容。 */
const latest = (seen) => seen.split('[said by the user]').at(-1)

/** 和一个 Agent 完整聊一遍。 */
export const chatFlow = (agent) => async (app, did, skip) => {
  const { act, tree } = app
  const { choices, asks, steers, lists, helps } = AGENTS[agent]
  const place = repository(agent.toLowerCase())
  const see = (wanted, what, seconds) => until(tree, wanted, `${agent} 的${what}`, seconds)
  const sees = (words, seconds) => see((seen) => seen.includes(words), `“${words}”`, seconds)
  /** 发一句话，等它开工。 */
  const say = async (words) => {
    await act({ type: words })
    await act({ press: 'enter' })
    await see((seen) => /\[停止\]|\[failure\]|\[ask\]/.test(seen), '开工', 30)
  }
  /** 等它做完，路上要批准的都批准。 */
  const rests = async (what) => {
    for (let round = 0; round < 20; round += 1) {
      const seen = await see((it) => /\[ask\]/.test(it) || !it.includes('[停止]'), what, 120)
      if (!seen.includes('[ask]')) {
        return seen
      }
      await act({ press: 'cmd+enter' })
      await sleep(400)
    }
    throw new Error(`${agent} 一直在请求批准`)
  }
  const answers = async (words, what) => {
    const seen = await rests(what)
    if (!latest(seen).includes(words)) {
      throw new Error(`${agent} 的${what}不对，应该有“${words}”：\n${seen}`)
    }
  }

  await until(tree, (seen) => seen.includes('project Home'), '侧栏')
  const settings = { agentDefaultSurface: 'chat', defaultTuiAgent: agent.toLowerCase() }
  await act({ settings })
  await act({ add: place })
  await until(tree, (seen) => seen.includes('[新建工作区]'), '新项目')
  await sleep(1500)
  if (!(await tree()).includes(`[start ${agent}]`)) {
    return skip(`${agent} 没有安装`)
  }
  await act({ click: `start ${agent}` })
  await sees('[composer]')
  await say(SHORT)
  if ((await rests('第一句回答')).includes('[在终端里登录]')) {
    return skip(`${agent} 没有登录`)
  }
  await answers('收到', '第一句回答')
  for (const wanted of choices) {
    await act({ click: 'model' })
    const shown = await see(
      (seen) => seen.includes('[model picker]') && seen.includes(wanted),
      `模型面板里的“${wanted}”`,
      15
    )
    const hit = shown.match(new RegExp(`\\[(model [^\\]]*${wanted}[^\\]]*)\\]`))?.[1]
    await act({ click: hit ?? wanted })
    await act({ press: 'escape' })
    await see((seen) => seen.split('[model]')[1]?.slice(0, 260).includes(wanted), '新选的模型')
  }
  await say('读一下 README.md，只告诉我标题是什么')
  await answers('天气小工具', '读文件之后的回答')
  await act({ click: 'worked', last: true })
  await see((seen) => /\[run\]|\[step\]/.test(seen), '做过的事')
  if (!(await tree()).includes('[step]')) {
    await act({ click: 'run', last: true })
  }
  await sees('[step]')
  did(`${agent}：换模型，读文件并回答，能展开看每一步`)

  await say('运行命令 touch yes.txt，然后只说完成')
  await sees('[ask]', 90)
  await act({ press: 'cmd+enter' })
  await rests('建文件')
  await say('运行命令 touch no.txt。如果我拒绝，就只说好的')
  await sees('[ask]', 90)
  await act({ press: 'escape' })
  await see((seen) => !/\[停止\]|\[ask\]/.test(seen), '被拒绝之后', 90)
  const made = ['yes.txt', 'no.txt'].map((it) => existsSync(path.join(place, it)))
  if (made.join() !== 'true,false') {
    throw new Error(`${agent}：允许的 yes.txt 和拒绝的 no.txt 是否存在：${made.join('、')}`)
  }
  did(`${agent}：允许的命令真的执行了，拒绝的没有`)

  if (asks) {
    await say('用 AskUserQuestion 工具问我要红色还是蓝色，然后只回答我选的颜色')
    await sees('[option 蓝色]', 60)
    await act({ press: '2' })
    await answers('蓝', '听到选择之后的回答')
    did(`${agent}：提问，用数字键回答`)
  }

  if (helps) {
    await act({ menu: 'permissions', choose: '完全访问' })
    const end = lists ? '把两项都标成完成，' : ''
    await say(`${lists ?? ''}${helps}${end}只回答：做完了`)
    await see((seen) => seen.includes('[helpers at work]'), '助手开工', 90)
    if (lists && !(await tree()).includes('[tasks]')) {
      throw new Error(`${agent} 列了任务，却没有任务清单`)
    }
    await act({ click: 'helpers at work' })
    await see((seen) => /\[helper sheet\][^]*\[run\]/.test(seen), '助手做的事', 60)
    await see((seen) => !seen.includes('[helpers at work]'), '助手做完', 90)
    await act({ press: 'escape' })
    await see((seen) => !seen.includes('[helper sheet]'), '抽屉关掉')
    await see((seen) => latest(seen).includes('做完了') && !seen.includes('[停止]'), '收工', 90)
    if (lists && !/\[tasks\][^]*text 2\/2/.test(await tree())) {
      throw new Error(`${agent} 做完了，任务清单却没有`)
    }
    await act({ menu: 'permissions', choose: '请求批准' })
    did(`${agent}：${lists ? '任务清单跟着走，' : ''}能看助手在做什么`)
  }

  await say('不用工具，从 1 数到 300，每行一个数字')
  await see((seen) => /\b7\b[\s⏎]+8\b/.test(latest(seen)), '数数', 90)
  await act({ type: '不用再数了，只回答三个字：不数了' })
  await act({ press: 'enter' })
  if (!steers) {
    await sees('[queued message]')
    await act({ click: '引导' })
  }
  await answers('不数了', '插进来的话')
  // 数得少了，快的一口气就输出完，看不出停没停。
  await say('不用工具，从 1 数到 2000，每行一个数字')
  await see((seen) => /\b7\b[\s⏎]+8\b/.test(latest(seen)), '数数', 90)
  await see(
    async () => (await swipe(act, 'conversation', { y: [0] })).at(-1)[0] > 300,
    '数满一屏',
    60
  )
  // 它一边往外写，一边往上滑：停在哪就留在哪。
  const up = moved(
    await swipe(act, 'conversation', { y: [-5, -5, -5, -5, -5, -5, -5, -5, -5, -5] })
  )
  await sleep(700)
  const drift = moved(await swipe(act, 'conversation', { y: [0] }))
  if (up > -45 || Math.abs(drift) > 1 || !(await tree()).includes('[回到最新]')) {
    throw new Error(`${agent} 边写边往上滑 50，画面走了 ${-up}，之后又自己走了 ${drift}`)
  }
  await act({ click: '停止' })
  await see((seen) => !seen.includes('[停止]'), '停下', 20)
  if (/\b1999\b/.test(latest(await tree()))) {
    throw new Error(`${agent} 没有停下来`)
  }
  did(`${agent}：${steers ? '干活时插话' : '排队后立即发送'}，边写边往上滑不会被拽走，停止`)

  await act({ drop: 'composer', files: [redPicture(path.join(place, '图.png'))] })
  await sees('[attached picture]')
  await say('这张图是什么颜色？只回答颜色')
  await answers('红', '看图之后的回答')
  await act({ type: '看 @ma' })
  await sees('[offers]')
  await act({ press: 'tab' })
  await see((seen) => /\[composer\] 看 @src\/main\.rs/.test(seen), '补全的文件名')
  await act({ type: '，只回答它有几行' })
  await act({ press: 'enter' })
  await answers('1', '看文件之后的回答')
  did(`${agent}：看懂图片，用 @ 引用文件`)

  await app.restart()
  await sees('只回答它有几行')
  await say('最开始我让你运行命令建了哪个文件？只回答文件名')
  await answers('yes.txt', '重启之后的回答')
  did(`${agent}：退出再打开，还记得之前聊过什么`)

  await act({ bar: 'desk chat.sayings' })
  await sees(`goal ${SHORT}`)
  await act({ type: '两个字' })
  await sees(`[chosen ${SHORT}]`)
  await act({ press: 'enter' })
  await see((seen) => seen.split('list [conversation]')[1]?.includes(SHORT), '最早的话')
  await act({ press: 'cmd+t' })
  await until(tree, (seen) => terminals(seen).length === 1, '终端')
  await act({ press: 'cmd+shift+[' })
  await see((seen) => seen.split('list [conversation]')[1]?.includes(SHORT), '原来的位置')
  await act({ click: '回到最新' })
  await act({ press: 'cmd+f' })
  await act({ type: '天气小工具' })
  await see((seen) => /\[found\] \d+\/\d+/.test(seen), '查找结果')
  await act({ press: 'escape' })
  did(`${agent}：跳回最早的话，切走再回来还在原处，能查找`)

  const before = tabs(await tree()).length
  await say('不用工具，从 1 数到 300，每行一个数字')
  await act({ press: 'cmd+w' })
  await sees(`停止这个聊天里的 ${agent}？`)
  await act({ press: 'enter' })
  await see((seen) => tabs(seen).length === before - 1, '标签关掉')
  await act({ press: 'cmd+shift+t' })
  await see((seen) => tabs(seen).length === before && seen.includes('[composer]'), '恢复的聊天')
  await act({ type: '还没写完的话' })
  await act({ press: 'cmd+w' })
  await see((seen) => tabs(seen).length === before - 1, '标签再次关掉')
  await act({ press: 'cmd+shift+t' })
  await sees('[composer] 还没写完的话')
  did(`${agent}：关掉正在干活的聊天会先问，能恢复，没发出去的话也还在`)
  return undefined
}

/** 真的 Claude，连到本机一个总说自己太忙的地址：不用登录，也不花额度。 */
export async function retryFlow({ act, tree, folder }, did, skip) {
  const places = process.env.PATH.split(':').map((it) => path.join(it, 'claude'))
  const claude = places.find((it) => existsSync(it))
  if (!claude) {
    return skip('Claude 没有安装')
  }
  const busy = createServer((request, answer) => {
    request.resume()
    answer.writeHead(529, { 'content-type': 'application/json' })
    answer.end('{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}')
  })
  await new Promise((ready) => busy.listen(0, '127.0.0.1', ready))
  const env = {
    ANTHROPIC_BASE_URL: `http://127.0.0.1:${busy.address().port}`,
    ANTHROPIC_API_KEY: 'none',
    PATH: process.env.PATH
  }
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  try {
    await see((seen) => seen.includes('project Home'), '侧栏')
    await act({
      settings: {
        defaultTuiAgent: 'claude',
        agentDefaultSurface: 'chat',
        agentCmdOverrides: { claude: realpathSync(claude) },
        agentDefaultEnv: { claude: env }
      }
    })
    await act({ add: demo(folder) })
    await see((seen) => seen.includes('[page 文件]'), '进到项目里')
    await act({ press: 'cmd+alt+t' })
    await see((seen) => seen.includes('[composer]'), '输入框')
    await act({ type: '你好' })
    await act({ press: 'enter' })
    await see((seen) => /服务繁忙，.*（第 \d 次，最多 \d+ 次）/.test(seen), '重试的提示', 40)
    did('聊天用上了自己设的命令和环境变量，服务繁忙时说清楚第几次重试')
    await act({ type: '还有一句' })
    await act({ press: 'cmd+enter' })
    await see((seen) => seen.includes('已排队'), '排队的话')
    await act({ press: 'escape' })
    await see((seen) => seen.includes('后停止') && seen.includes('已暂停'), '停下')
    await act({ click: '继续' })
    await see((seen) => seen.split('[said by the user]').length === 3, '接着发出去的话', 20)
    did('重试时能停下，排队的话留着，点一下接着发')
  } finally {
    busy.close()
    busy.closeAllConnections()
  }
}
