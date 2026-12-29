// 用触控板滑动一段很长的对话。对话是编出来的，不启动 Agent。
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { demo, moved, swipe, until } from './steps.mjs'

const TURNS = 160
const WORDS = '先收掉前两步的尾巴，再把仍然指向旧文档的行都取出来，逐个改成新的写法。'

/** 长短不一的回答，有的带列表、代码和表格。 */
function answer(n) {
  const parts = [`第 ${n} 段：${WORDS.repeat(1 + ((n * 7) % 5))}`]
  if (n % 3 === 0) {
    parts.push(`- 里面有 \`code_${n}\`\n- 另一条：${WORDS}`)
  }
  if (n % 4 === 1) {
    parts.push(`\`\`\`rust\nfn step_${n}() {\n    // ${WORDS.repeat(3)}\n}\n\`\`\``)
  }
  if (n % 5 === 2) {
    parts.push(`| 名字 | 说明 |\n| --- | --- |\n| 甲 ${n} | ${WORDS} |`)
  }
  return parts.join('\n\n')
}

/** 对话在磁盘上的样子，一行一条，见 `backend/chat/journal.rs`。 */
function conversation() {
  const began = Date.now() - TURNS * 60_000
  const lines = [{ epoch: 'made-up' }]
  const put = (itemId, body, turn) => {
    const sequence = lines.length
    const turnScope = turn ? { kind: 'turn', turnItemId: turn } : { kind: 'thread' }
    const observedAt = began + sequence * 1000
    lines.push({ itemId, revision: 1, sequence, changed: sequence, observedAt, turnScope, body })
  }
  const said = (role, text) => ({ kind: 'message', role, blocks: [{ type: 'text', text }] })
  for (let at = 0; at < TURNS; at += 1) {
    const turn = `t${at}`
    put(`u${at}`, said('user', `第 ${at} 个问题：${WORDS}`))
    const times = { startedAt: began + at * 60_000, completedAt: began + at * 60_000 + 30_000 }
    put(turn, { kind: 'turn', turnId: turn, state: 'completed', ...times, outcome: 'success' })
    for (let part = 0; part < 3; part += 1) {
      const n = at * 3 + part
      const tool = { kind: 'tool-call', name: 'Bash', state: 'completed' }
      put(`x${n}`, { ...tool, input: { command: `echo ${n}` }, output: { head: `${n}` } }, turn)
      put(`a${n}`, said('assistant', answer(n)), turn)
    }
  }
  return `${lines.map((it) => JSON.stringify(it)).join('\n')}\n`
}

/** 建一个聊天，退出后把它的记录换成很长的一段，再打开。 */
async function openLongChat({ act, tree, folder, restart }) {
  const see = (words) => until(tree, (seen) => seen.includes(words), `“${words}”`)
  await see('project Home')
  const agentCmdOverrides = { claude: '/usr/bin/true' }
  await act({
    settings: { defaultTuiAgent: 'claude', agentDefaultSurface: 'chat', agentCmdOverrides }
  })
  await act({ add: demo(folder) })
  await see('[page 文件]')
  await act({ press: 'cmd+alt+t' })
  await see('[composer]')
  const state = path.join(folder, 'data/state')
  const file = path.join(state, 'chats.json')
  const known = () => (existsSync(file) ? Object.keys(JSON.parse(readFileSync(file, 'utf8'))) : [])
  await until(tree, () => known().length === 1, '存下的聊天')
  const [id] = known()
  await restart({
    between() {
      mkdirSync(path.join(state, 'chats'), { recursive: true })
      writeFileSync(path.join(state, `chats/${id}.jsonl`), conversation())
    }
  })
  await see(`第 ${TURNS - 1} 个问题`)
  await sleep(600)
}

export async function scrollFlow(app, did) {
  const { act, tree } = app
  await openLongChat(app)
  const many = (by, count = 10) => Array.from({ length: count }, () => by)
  const list = 'conversation'
  const go = (step) => swipe(act, list, step)
  const page = async () => (await tree()).split(`list [${list}]`)[1].split('list [files]')[0]
  const place = (line) =>
    line
      ?.match(/\((-?\d+),(-?\d+) (\d+)×(\d+)\)$/)
      ?.slice(1)
      .map(Number)
  const find = async (words) => place((await page()).split('\n').find((it) => it.includes(words)))
  const asked = async () => Number((await page()).match(/第 (\d+) 个问题/)?.[1])

  // 停在最后时往上一点点，也要跟着手指走，而且留在那里。
  const little = moved(await go({ y: many(-3) }))
  if (little > -28) {
    throw new Error(`在最后慢慢往上滑了 30，画面只走了 ${-little}`)
  }
  const last = `第 ${TURNS - 1} 个问题`
  const before = await find(last)
  await act({ type: '写几个字，界面会重画' })
  await sleep(300)
  const after = await find(last)
  if (before?.[1] !== after?.[1]) {
    throw new Error(`滑上去以后没有留在原处：${before} → ${after}`)
  }
  did('停在最后时慢慢往上滑，画面跟着手指走，重画也留在原处')

  // 指针在输入框和右边的空白上，滑的也是对话。
  for (const at of [
    [300, 710],
    [870, 600]
  ]) {
    const by = moved(await go({ at, y: many(-20, 8) }))
    if (by > -150) {
      throw new Error(`指针在 ${at.join(',')} 时往上滑了 160，画面只走了 ${-by}`)
    }
  }
  did('指针停在输入框上也能滑动上面的对话')

  // 一直往上：更早的消息自己接上来，画面不跳。
  const seen = [await asked()]
  for (let round = 0; round < 40 && seen.at(-1) !== 0; round += 1) {
    const frames = await go({ y: many(-80, 20) })
    const back = Math.max(...frames.map(([, by]) => by ?? 0))
    if (back > 60) {
      throw new Error(`往上滑时画面往回跳了 ${back}，停在第 ${await asked()} 个问题`)
    }
    seen.push(await asked())
  }
  const leaps = seen.slice(1).map((it, at) => seen[at] - it)
  if (seen.at(-1) !== 0 || leaps.some((it) => it < 0) || Math.max(...leaps) > TURNS / 3) {
    throw new Error(`从最后滑到最早，每次停在第几个问题：${seen.join('、')}`)
  }
  did(`滑了 ${leaps.length} 次到最早的一条，更早的消息接上来时画面不跳`)

  // 代码块上往旁边滑，动的是代码；歪着往下滑，动的是对话。
  let code
  for (let round = 0; round < 12 && !(code?.[1] > 120 && code[1] < 520); round += 1) {
    await go({ y: many(25, 6) })
    code = await find('fn step_')
  }
  const [left, top] = place((await tree()).split('\n').find((it) => it.includes(`list [${list}]`)))
  const at = [code[0] - left + 60, code[1] - top + 12]
  const aside = moved(await go({ at, x: many(15), y: [1, 0, 0, 9] }))
  const crooked = moved(await go({ at, y: many(12), x: [1, 0, 14, 0, 13] }))
  if (Math.abs(aside) > 1 || crooked < 110) {
    throw new Error(`代码块上往旁边滑时对话走了 ${aside}，歪着往下滑 120 时走了 ${crooked}`)
  }
  did('代码块上往旁边滑只动代码，歪着往下滑只动对话')
}
