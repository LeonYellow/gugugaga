// 插件：从自带的目录安装，用上再换回去，更新，卸载；遇到不认识的文件时推荐。不连外面的服务。
import { readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'
import { commit, demo, openWorkspace, until } from './steps.mjs'

export async function pluginsFlow(app, did) {
  const { act, tree, folder, restart } = app
  const see = (wanted, what, seconds = 12) =>
    until(
      tree,
      typeof wanted === 'string' ? (seen) => seen.includes(wanted) : wanted,
      what ?? String(wanted),
      seconds
    )
  const chosen = async (key) => (await act({ ask: 'settings:get' }))[key]
  const open = async () => {
    await act({ press: 'cmd+,' })
    await act({ click: '插件' })
    await see('[plugin search]')
  }
  await act({
    settings: { workspaceDir: path.join(folder, 'workspaces'), pluginUpdatePolicy: 'manual' }
  })
  const repo = demo(folder)
  commit(repo, 'files', { 'main.gleam': ['pub fn main() {}'], 'a.nix': ['{ }'], 'b.zzz': ['x'] })
  await openWorkspace(app, 'first', repo)
  await see('[file main.gleam]', '文件列表')
  await act({ click: 'file main.gleam' })
  await see('[advice]', '推荐插件')
  await act({ click: '看看插件' })
  await see('[安装 Gleam 语法高亮]', '它的页面')
  await act({ press: 'escape' })
  await see('[plugin search]', '插件列表')
  await act({ press: 'escape' })
  await act({ click: '暂时不用' })
  await see((seen) => !seen.includes('[advice]'), '暂时不提')
  await act({ click: 'file a.nix' })
  await see('[advice]', '另一种文件')
  await act({ click: '不再为 .nix 推荐' })
  await see((seen) => !seen.includes('[advice]'), '不再提')
  await act({ click: 'file b.zzz' })
  await see('[tab b.zzz]')
  await sleep(300)
  if ((await tree()).includes('[advice]')) {
    throw new Error('没有插件也推荐了')
  }
  did('遇到不认识的文件，有插件就推荐，说过不要就不再提')

  await open()
  await see('[plugin 暮色与余烬]', '中文名')
  await act({ click: 'kind 图标' })
  await see((seen) => !seen.includes('[plugin 暮色与余烬]'), '只看图标')
  await act({ click: 'kind 图标' })
  await act({ click: 'plugin search' })
  await act({ type: 'nord' })
  await act({ click: '安装 Nord 极地' })
  await see('[in use Nord 极地]', '装好就用上')
  await act({ click: '换回去' })
  await see('[使用 Nord 极地]', '换回去')
  if ((await chosen('theme')) !== 'system' || (await chosen('pluginAppThemeDark'))) {
    throw new Error('没有换回原来的样子')
  }
  await act({ click: '使用 Nord 极地' })
  await see('[in use Nord 极地]', '再用上')
  did('装好主题就用上，点一下能换回去')

  // 装的好像是旧的版本。
  const state = path.join(folder, 'data/state/plugins.json')
  await sleep(1200)
  const all = JSON.parse(readFileSync(state, 'utf8'))
  const key = Object.keys(all.installed).find((it) => it.includes('nord'))
  const { version } = all.installed[key]
  all.installed[key].version = '0.9.0'
  writeFileSync(state, JSON.stringify(all))
  await restart()
  await see('project Home', '重启')
  await open()
  await see('[显示: 有更新]')
  await act({ click: '显示: 有更新' })
  await act({ click: 'update Nord 极地' })
  await see((seen) => seen.includes('更新好了') && seen.includes('都是最新的'), '更新')
  await act({ click: '显示: 已安装' })
  await act({ click: 'plugin Nord 极地' })
  await see((seen) => seen.includes('[repository of the plugin]') && seen.includes(version), '详情')
  await act({ press: 'escape' })
  did('有新版本时能更新，详情里看得到来历')

  await act({ menu: '更多操作 Nord 极地', choose: '卸载…' })
  await act({ click: '卸载', last: true })
  await see((seen) => !seen.includes('[plugin Nord 极地]'), '卸载')
  if (await chosen('pluginAppThemeDark')) {
    throw new Error('卸载以后还留着它的主题')
  }
  await act({ menu: '添加插件', choose: '从 Git 安装…' })
  await act({ type: 'https://me:secret@github.com/a/b' })
  await act({ press: 'enter' })
  await see('地址里不要写用户名或令牌', '说明地址哪里不对')
  await act({ press: 'escape' })
  did('卸载后不留下它的配色，地址写得不对会说')
}
