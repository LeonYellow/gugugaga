// Command palette (⌘K): recent tabs, settings jump, and workspace filtering.
import path from 'node:path'
import { demo, until } from './steps.mjs'

const lines = (seen) =>
  [...seen.matchAll(/\[(goal|chosen) (.+)\] {2}\(/g)].map(([, kind, name]) =>
    kind === 'chosen' ? `>${name}` : name
  )
const chosen = (seen) =>
  lines(seen)
    .find((it) => it.startsWith('>'))
    ?.slice(1)

function check(ok, what, extra) {
  if (!ok) {
    throw new Error(`${what}: ${JSON.stringify(extra)}`)
  }
}

export async function paletteFlow(app, did) {
  const { act, tree, folder } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const has = (name) => (seen) => lines(seen).some((it) => it.replace('>', '').startsWith(name))
  const open = async (text = '') => {
    await act({ press: 'cmd+k' })
    await see((seen) => seen.includes('[command palette]'), '面板')
    if (text) {
      await act({ type: text })
    }
  }
  const closed = (seen) => !seen.includes('[command palette]')

  await see((seen) => seen.includes('project Home'), '侧栏')
  const settings = { defaultTuiAgent: 'blank', workspaceDir: path.join(folder, 'workspaces') }
  await act({ settings })
  await act({ add: demo(folder, 'shop') })
  await see((seen) => /^text main /m.test(seen), '新项目')
  await act({ add: demo(folder, 'notes') })
  await see((seen) => seen.includes('[project notes]'), '第二个项目')
  await act({ click: 'workspace main', last: true })
  await act({ press: 'cmd+t' })
  await see((seen) => /native \[/.test(seen), '终端')

  await see((seen) => seen.includes('[file README.md]'), '文件列表')
  await act({ click: 'file README.md' })
  await see((seen) => seen.includes('[tab README.md]'), '文件')
  await open()
  const first = lines(await tree())
  check(first[0] === '>终端', '最近的标签', first)
  await act({ press: 'enter' })
  await see((seen) => closed(seen) && /native \[/.test(seen), '回到终端')
  did('⌘K 先列最近的标签，回车快速切换')

  await open('字号')
  await see(has('字号'), '设置里的一项')
  check(chosen(await tree()) === '字号', '先选中的', chosen(await tree()))
  await act({ press: 'enter' })
  await see((seen) => seen.includes('[landed 字号]'), '跳到那一行')
  await see((seen) => seen.includes('[row 字号]'), '亮一下就恢复')
  await open('磁盘空间')
  await act({ press: 'enter' })
  await see((seen) => seen.includes('清理哪些工作区') && closed(seen), '不在表里的也能去')
  await act({ press: 'escape' })
  did('搜设置，去到那一行，那一行亮一下')
}
