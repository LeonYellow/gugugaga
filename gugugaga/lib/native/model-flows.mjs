// Codex 接到自己的服务商、旁边钉着一份旧的模型清单时，服务商新出的模型也要列出来。
// Codex 是这台电脑上真的那个，服务商是本机的一个假地址，只回答“有哪些模型”，不花额度。
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { demo, until } from './steps.mjs'

const KEY = 'test-key'
const NEW = { slug: 'gugugaga-latest', display_name: 'Gugugaga Latest' }

const codex = () =>
  process.env.PATH.split(':')
    .map((it) => path.join(it, 'codex'))
    .find((it) => existsSync(it))

/** 假服务商，和一个指向它的 Codex 配置：清单里只钉了一个模型。 */
export async function fakeProvider(folder) {
  const program = codex()
  if (!program) {
    return { refused: [], wrong: [], close() {} }
  }
  const dump = execFileSync(program, ['debug', 'models', '--bundled'], {
    encoding: 'utf8',
    maxBuffer: 1 << 26
  })
  const known = JSON.parse(dump).models.filter((it) => it.visibility === 'list')
  const [old, newer] = [known.at(-1), known[0]]
  // 只有服务商知道的那个：照着已有的抄一份，排在最前面。
  const latest = { ...newer, ...NEW, priority: -1 }
  const asked = []
  const server = createServer((request, answer) => {
    const url = new URL(request.url, 'http://localhost')
    const whole = url.searchParams.has('client_version')
    asked.push({ whole, path: url.pathname, key: request.headers.authorization })
    if (url.pathname !== '/v1/models' || request.headers.authorization !== `Bearer ${KEY}`) {
      answer.writeHead(401).end('{"error":{"message":"no"}}')
      return
    }
    const names = { data: [old, newer].map((it) => ({ id: it.slug, object: 'model' })) }
    answer.writeHead(200, { 'content-type': 'application/json' })
    answer.end(JSON.stringify(whole ? { models: [latest, newer, old] } : names))
  })
  await new Promise((ready) => server.listen(0, '127.0.0.1', ready))
  const home = path.join(folder, '.codex')
  mkdirSync(home, { recursive: true })
  writeFileSync(path.join(home, 'pinned.json'), JSON.stringify({ models: [old] }))
  writeFileSync(
    path.join(home, 'config.toml'),
    [
      'model_provider = "fake"',
      `model = "${old.slug}"`,
      'model_catalog_json = "pinned.json"',
      '[model_providers.fake]',
      'name = "fake"',
      `base_url = "http://127.0.0.1:${server.address().port}/v1"`,
      `experimental_bearer_token = "${KEY}"`,
      'wire_api = "responses"',
      ''
    ].join('\n')
  )
  return {
    refused: [],
    wrong: [],
    asked,
    names: [old.slug, newer.slug, NEW.slug],
    close() {
      server.close()
      server.closeAllConnections()
    }
  }
}

export async function modelsFlow({ act, tree, folder, prepared }, did, skip) {
  if (!prepared.names) {
    return skip('Codex 没有安装')
  }
  const [old, newer, latest] = prepared.names
  await until(tree, (seen) => seen.includes('project Home'), '侧栏')
  const listed = async (more = {}) => {
    const params = { agent: 'codex', waitForListing: true, ...more }
    const answer = await act({
      ask: 'runtime:call',
      with: { method: 'agentSession.modelCatalog', params }
    })
    const told = answer?.value?.result ?? answer?.value ?? answer?.result ?? answer
    return (told?.models ?? []).map((it) => it.id)
  }
  // 先是 Codex 自己清单里的那一个；服务商回答之后，新的也在，而且排在前面。
  let ids = await listed()
  if (!ids.includes(old)) {
    throw new Error(`Codex 自己的清单里应该有 ${old}，列出来的是：${ids.join('、')}`)
  }
  for (let round = 0; round < 60 && !ids.includes(latest); round += 1) {
    await sleep(250)
    ids = await listed()
  }
  if (ids[0] !== latest || !ids.includes(newer) || !ids.includes(old)) {
    throw new Error(`应该依次有 ${latest}、${newer}、${old}，列出来的是：${ids.join('、')}`)
  }
  const strangers = prepared.asked.filter((it) => it.key !== `Bearer ${KEY}`)
  if (strangers.length > 0 || !prepared.asked.some((it) => it.whole)) {
    throw new Error(`问服务商的方式不对：${JSON.stringify(prepared.asked)}`)
  }
  did('Codex 的服务商新出的模型列出来了，排在前面，自己清单里的也还在')

  // 没变化就不再要那份长的清单；点刷新会再问一次名字。
  const known = prepared.asked.length
  await listed()
  await listed({ relist: true })
  await until(tree, () => prepared.asked.length > known, '刷新时再问服务商')
  await sleep(600)
  const again = prepared.asked.slice(known)
  if (again.some((it) => it.whole) || again.length !== 1) {
    throw new Error(`刷新时应该只问一次名字：${JSON.stringify(again)}`)
  }
  did('没有新模型时不重复下载整份清单，刷新只问一次')

  // 聊天里的模型面板也看得到。
  await act({ settings: { agentDefaultSurface: 'chat', defaultTuiAgent: 'codex' } })
  await act({ add: demo(folder) })
  await until(tree, (seen) => seen.includes('[新建工作区]'), '新项目')
  await sleep(1200)
  await act({ click: 'start Codex' })
  await until(tree, (seen) => seen.includes('[composer]'), '聊天输入框')
  await act({ click: 'model' })
  await until(
    tree,
    (seen) => seen.includes(`[model ${NEW.display_name}]`),
    '模型面板里的新模型',
    20
  )
  const rests = () => until(tree, (seen) => seen.includes('[list models again]'), '问完', 20)
  await rests()
  const before = prepared.asked.length
  await act({ click: 'list models again' })
  await until(tree, () => prepared.asked.length > before, '点刷新后再问服务商')
  await rests()
  await act({ press: 'escape' })
  did('聊天的模型面板里有新模型，能手动刷新')
}
