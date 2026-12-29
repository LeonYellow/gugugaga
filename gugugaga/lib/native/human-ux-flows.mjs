// 全局一键新聊天、项目上下文绑定、本地待办（与 GitHub 分离），以及同会话无缝跨厂商切换模型。
import { sleep } from '../common.mjs'
import { repository } from './real-agents.mjs'
import { demo, until } from './steps.mjs'

/** 不花额度：全局新聊天（⌘N）、目录上下文绑定/解绑、统一模型选择器。 */
export async function globalChatAndTodosFlow({ act, tree, folder }, did) {
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const repo = demo(folder)

  await see((seen) => seen.includes('project Home'), '侧栏')
  const initial = await tree()
  if (!initial.includes('[新聊天]')) {
    throw new Error(`侧栏入口不对（应有 新聊天）：\n${initial}`)
  }
  if (
    initial.includes('group [待办]') ||
    initial.includes('group [GitHub]') ||
    initial.includes('group [自动化]') ||
    initial.includes('group [远程主机]')
  ) {
    throw new Error(`侧栏仍残留已裁剪的入口：\n${initial}`)
  }
  did('侧栏已精简为新聊天与核心工作区')

  // 全局一键新聊天（⌘N）：不强制选项目，直接进入干净聊天框并聚焦输入
  await act({ press: 'cmd+n' })
  await see(
    (seen) => seen.includes('[composer]') && seen.includes('[context picker]'),
    '全局新聊天页'
  )
  const chatTree = await tree()
  if (!chatTree.includes('无项目 · 绑定目录')) {
    throw new Error(`新聊天默认应为无项目上下文：\n${chatTree}`)
  }
  // 统一模型选择器可打开、搜索并关闭
  await act({ click: 'model' })
  await see((seen) => seen.includes('[model picker]'), '统一模型选择器')
  await act({ press: 'escape' })
  await see((seen) => !seen.includes('[model picker]'), '关闭模型选择器')
  did('⌘N 一键进入全局新聊天，默认无项目上下文并可打开统一模型选择器')

  // 添加本地 Git 项目后，可在聊天内随时绑定/切换/解绑项目上下文
  await act({ add: repo })
  await see((seen) => seen.includes('[workspace main]'), '项目 demo 已加入')
  await act({ press: 'cmd+n' })
  await see((seen) => seen.includes('[context picker]'), '回到新聊天')
  await act({ menu: 'context picker', choose: 'demo' })
  await see(
    (seen) => seen.includes('[在工作区打开]') && seen.includes('[switch branch]'),
    '绑定项目 demo 上下文'
  )
  await act({ menu: 'context picker', choose: '无项目（纯聊天）' })
  await see(
    (seen) => seen.includes('无项目 · 绑定目录') && !seen.includes('[在工作区打开]'),
    '解绑回纯聊天'
  )
  did('全局聊天支持随时绑定项目上下文、显示分支与工作区入口，并可随时解绑')
}

/** 真 Codex ↔ 真 Antigravity 同会话无缝跨厂商切换模型并保留上下文记忆。 */
export async function crossProviderChatFlow(app, did, skip) {
  const { act, tree } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const latest = (seen) => seen.split('[said by the user]').at(-1) ?? ''
  const rests = async (what) => {
    for (let round = 0; round < 15; round += 1) {
      const seen = await see((it) => /\[ask\]/.test(it) || !it.includes('[停止]'), what, 120)
      if (!seen.includes('[ask]')) {
        return seen
      }
      await act({ press: 'cmd+enter' })
      await sleep(400)
    }
    throw new Error(`一直在请求批准：${what}`)
  }

  await see((seen) => seen.includes('project Home'), '侧栏')
  await act({ settings: { agentDefaultSurface: 'chat', defaultTuiAgent: 'codex' } })
  await act({ add: repository('cross-model') })
  await see((seen) => seen.includes('[project cross-model]'), '测试项目')

  // 全局一键新聊天，绑定测试项目
  await act({ press: 'cmd+n' })
  await see((seen) => seen.includes('[composer]'), '全局新聊天')
  await act({ menu: 'context picker', choose: 'cross-model' })

  // 先打开统一模型选择器确认同时装了 Codex 和 Antigravity
  await act({ click: 'model' })
  const pickerTree = await see(
    (seen) => seen.includes('[model picker]') && !seen.includes('正在加载模型'),
    '统一模型选择器加载完成',
    25
  )
  if (
    !pickerTree.includes('[provider filter codex]') ||
    !pickerTree.includes('[provider filter antigravity]')
  ) {
    await act({ press: 'escape' })
    return skip('需要同时安装 Codex 与 Antigravity 才能测试跨厂商切换')
  }
  // 选 Codex 低强度，确保快且稳定
  await act({ click: 'provider filter codex' })
  const codexShown = await see((seen) => seen.includes('[model '), 'Codex 模型列表', 15)
  const codexHit = codexShown.match(/\[(model [^\]]*)\]/)?.[1]
  if (codexHit) {
    await act({ click: codexHit })
  }
  if ((await tree()).includes('text 低 ')) {
    await act({ click: '低' })
  }
  await act({ press: 'escape' })

  // 第一轮：告诉 Codex 暗号
  await act({ click: 'composer' })
  await act({ type: '记住这个暗号：GuguGaga信号42。只回复「已记住」三个字，不要运行任何命令。' })
  await act({ press: 'enter' })
  await see((seen) => /\[停止\]|\[failure\]|\[ask\]/.test(seen), 'Codex 开工', 30)
  const firstReply = await rests('Codex 第一轮回答')
  if (firstReply.includes('[在终端里登录]')) {
    return skip('Codex 没有登录')
  }
  if (!latest(firstReply).includes('已记住')) {
    throw new Error(`Codex 没有正确回复「已记住」：\n${latest(firstReply)}`)
  }
  if (!firstReply.includes('[turn model ')) {
    throw new Error(`第一轮回复缺少模型角标：\n${firstReply}`)
  }
  did('第一轮：全局聊天内用 Codex 记住暗号，回复带模型角标')

  // 不开新标签、不点交接，在同一个会话里直接切到 Antigravity 的 Gemini 模型！
  await act({ click: 'model' })
  await see((seen) => seen.includes('[provider filter antigravity]'), '切到 Antigravity 筛选', 10)
  await act({ click: 'provider filter antigravity' })
  const agyShown = await see(
    (seen) => seen.includes('[model ') && seen.includes('Gemini'),
    'Antigravity Gemini 模型',
    20
  )
  const agyHit = agyShown.match(/\[(model [^\]]*Gemini[^\]]*)\]/)?.[1]
  if (!agyHit) {
    throw new Error(`没有找到 Antigravity 的 Gemini 模型：\n${agyShown}`)
  }
  await act({ click: agyHit })
  await act({ press: 'escape' })
  await see(
    (seen) => seen.split('[model]')[1]?.slice(0, 260).includes('Gemini'),
    '输入框模型切换为 Gemini'
  )

  // 第二轮：同一对话框直接问 Antigravity 刚才的暗号！
  await act({ click: 'composer' })
  await act({ type: '刚才我让你记住的暗号是什么？只回答暗号本身，不要运行任何命令。' })
  await act({ press: 'enter' })
  await see((seen) => /\[停止\]|\[failure\]|\[ask\]/.test(seen), 'Antigravity 开工', 30)
  const secondReply = await rests('Antigravity 跨厂商接续回答')
  if (secondReply.includes('[在终端里登录]')) {
    return skip('Antigravity 没有登录')
  }
  if (!latest(secondReply).includes('GuguGaga信号42')) {
    throw new Error(`切换 Antigravity 后未能承接上下文记住暗号：\n${latest(secondReply)}`)
  }
  const badges = secondReply.match(/\[turn model [^\]]+\]/g) ?? []
  if (badges.length < 2) {
    throw new Error(`应显示两轮各自的模型角标，实际只有：${badges.join(', ')}`)
  }
  did(
    `第二轮：同会话无缝切换 Antigravity 准确回忆暗号「GuguGaga信号42」，两轮分别标注模型（${badges.join(' / ')}）`
  )
}
