// 第一次打开时的引导，插件带来的语言、图标、代码配色，项目自己的图标，以及整个界面的大小。
import { mkdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { demo, openWorkspace, terminals, until } from './steps.mjs'

export async function guideFlow({ act, tree, restart }, did) {
  const see = (wanted, what) => until(tree, (seen) => seen.includes(wanted), what)
  const settings = () => act({ ask: 'settings:get', with: {} })
  await see('[guide]', '第一次打开时的引导')
  await act({ click: '语言: English' })
  await see('Continue', '换成英文')
  await act({ click: 'Language: 中文' })
  await see('继续', '换回中文')
  await act({ click: '聊天' })
  await act({ press: 'enter' })
  await see('它们能自己做什么', '选 Agent 那一页')
  await act({ click: '继续' })
  await see('[明暗: 深色]', '选配色那一页')
  // 配色按明暗分开列，电脑自己是哪一种说不准。
  await act({ click: '明暗: 深色' })
  await see('[Dracula]', '深色的配色')
  await act({ click: 'Dracula' })
  await act({ click: '继续' })
  await see('[row 发通知]', '通知那一页')
  await act({ click: '上一步' })
  await see('[Dracula]', '退回一步')
  await act({ click: '继续' })
  await act({ click: '继续' })
  await see('连上 GitHub', 'GitHub 那一页')
  const chosen = await settings()
  const wanted = ['chat', 'dark', 'Dracula', 'zh']
  const got = [
    chosen.agentDefaultSurface,
    chosen.theme,
    chosen.terminalThemeDark,
    chosen.uiLanguage
  ]
  if (got.join() !== wanted.join()) {
    throw new Error(`引导里选的没有存下来：${got.join()}`)
  }
  await act({ click: '完成' })
  await until(tree, (seen) => !seen.includes('[guide]'), '引导关掉')
  await restart()
  await see('project Home', '重新打开后的侧栏')
  await until(tree, async () => (await settings()).uiLanguage === 'zh', '设置读好')
  if ((await tree()).includes('[guide]')) {
    throw new Error('看过的引导又出来了')
  }
  await act({ press: 'cmd+,' })
  await see('[settings page]', '设置')
  await act({ scroll: 'settings page', y: 900 })
  await act({ click: 'open guide' })
  await see('[guide]', '从设置里再打开引导')
  await act({ press: 'escape' })
  await until(tree, (seen) => !seen.includes('[guide]'), '按 Esc 离开')
  did('第一次打开有引导，选的都存下来，看过就不再出现，能从设置里再打开')
}

const HASKELL = 'module Main where\n-- | 说明\nmain :: IO ()\nmain = putStrLn "你好"\n'
const PICTURE =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 9 9"><rect width="9" height="9" fill="red"/></svg>'

export async function looksFlow(app, did) {
  const { act, tree, folder, restart } = app
  const see = (wanted, what, seconds) => until(tree, (seen) => seen.includes(wanted), what, seconds)
  const repo = demo(folder)
  mkdirSync(path.join(repo, 'app'))
  writeFileSync(path.join(repo, 'app/Main.hs'), HASKELL)
  await openWorkspace(app, 'first', repo)
  await act({ click: 'workspace main' })
  const page = async (name) => {
    await act({ press: 'cmd+,' })
    await see('[settings page]', '设置')
    await act({ click: `settings ${name}` })
  }
  const open = async (file) => {
    await act({ press: 'cmd+p' })
    await act({ type: file })
    await see(`text ${file} `, file)
    await act({ press: 'enter' })
    await see(`[tab ${file}]`, `${file} 的标签`)
  }
  const shades = async () => new Map(await act({ shades: 1 }))
  await open('Main.hs')
  if ((await shades()).size > 0) {
    throw new Error('还没装插件，Haskell 就有颜色了')
  }

  const install = async (name) => {
    await act({ click: 'plugin search' })
    for (let letter = 0; letter < 24; letter += 1) {
      await act({ press: 'backspace' })
    }
    await act({ type: name })
    await see(`[安装 ${name}]`, name)
    await act({ click: `安装 ${name}` })
    await see(`[use ${name}]`, `装好 ${name}`, 25)
  }
  await page('插件')
  await install('Haskell 语法高亮')
  await install('Material 彩色图标')
  await install('Dracula 德古拉')
  await see('正在使用“Dracula”', '马上用上')
  await act({ click: '换回去', last: true })
  await act({ click: '返回' })
  await until(tree, async () => (await shades()).get('module'), '打开着的文件有了颜色')
  const usual = (await shades()).get('module')
  await act({ settings: { theme: 'dark', pluginAppThemeDark: await dracula(act) } })
  await until(
    tree,
    async () => ![usual, undefined].includes((await shades()).get('module')),
    '代码换成主题的颜色'
  )
  did('装上语言插件，打开着的文件马上有颜色，颜色跟着主题走')

  await act({ press: 'cmd+shift+e' })
  if (!(await tree()).includes('[folder app]')) {
    await act({ press: 'cmd+shift+e' })
  }
  const signOf = (seen, file) => {
    const lines = seen.split('\n')
    return lines
      .slice(lines.findIndex((it) => it.includes(`[file ${file}]`)))
      .slice(1, 5)
      .join('')
  }
  await until(tree, (seen) => signOf(seen, 'README.md').includes('icon file'), '插件里的文件图标')
  await act({ settings: { pluginIconTheme: null } })
  await until(tree, (seen) => signOf(seen, 'README.md').includes('icon doc.text'), '自带的图标')
  did('装上图标插件就用它的图标，也能换回自带的')

  await page('demo')
  await see('[project mark]', '项目的图标')
  await act({ click: '图标: 图标' })
  await act({ click: '发布' })
  const icon = async () => {
    const all = await act({ ask: 'repos:list', with: {} })
    return all.find((it) => it.displayName === 'demo').repoIcon
  }
  await until(tree, async () => (await icon())?.name === 'Rocket', '选好的图标')
  await act({ click: '图标: 表情' })
  await act({ click: '🦀' })
  await until(tree, async () => (await icon())?.emoji === '🦀', '选好的表情')
  writeFileSync(path.join(repo, 'mark.svg'), PICTURE)
  await act({ drop: 'project mark', files: [path.join(repo, 'mark.svg')] })
  await until(tree, async () => (await icon())?.source === 'upload', '拖进来的图片')
  await restart()
  await see('[project demo]', '重新打开后的项目')
  await until(
    tree,
    (seen) => /\[project demo\][^\n]*\n(?:[^\n]*\n){1,4}? +picture/.test(seen),
    '图片'
  )
  await page('demo')
  await act({ click: '恢复默认' })
  await until(tree, async () => !(await icon()), '恢复默认')
  await see('text DE ', '名字里的字母')
  did('项目能选图标、表情和图片，重启还在，也能恢复默认')
}

/** ⌘+ 放大整个界面，或只放大正在打字的地方；网页和窗口按钮不跟着变大。 */
export async function zoomFlow(app, did) {
  const { act, tree, folder, restart } = app
  const see = (wanted, what, seconds) => until(tree, wanted, what, seconds)
  const kept = async (name) => (await act({ ask: 'ui:get', with: {} }))[name]
  const place = (seen, name) => {
    const found = seen.split('\n').find((line) => line.includes(`[${name}`))
    return found
      ?.match(/\((-?\d+),(-?\d+) (\d+)×(\d+)\)/)
      ?.slice(1)
      .map(Number)
  }
  await act({ settings: { workspaceDir: path.join(folder, 'workspaces') } })
  await openWorkspace(app, 'first')
  const [before] = place(await tree(), 'side edge')
  await act({ press: 'cmd+=' })
  await see((seen) => seen.includes('终端 107%'), '只有终端变大')
  await act({ press: 'cmd+0' })
  await see((seen) => seen.includes('终端 100%'), '终端恢复原样')
  if (place(await tree(), 'side edge')[0] !== before || (await kept('uiZoomLevel')) !== 0) {
    throw new Error('在终端里按 ⌘+ 改了整个界面')
  }
  await act({ press: 'cmd+,' })
  await act({ click: 'settings 外观' })
  await act({ press: 'cmd+=' })
  await act({ click: '放大界面' })
  await see((seen) => seen.includes('界面 120%'), '整个界面变大')
  await until(tree, async () => (await kept('uiZoomLevel')) === 1, '大小存好')
  await act({ press: 'escape' })
  await see((seen) => terminals(seen).length === 1, '回到终端')
  // 指针走 60 点，在放大到 120% 的界面里是 50。
  const [edge] = place(await tree(), 'sidebar edge')
  await act({ drag: 'sidebar edge', x: 60 })
  await see((seen) => place(seen, 'sidebar edge')[0] === edge + 50, '侧栏的边跟着指针走')
  did('⌘+ 在终端里只改终端的字，在别处放大整个界面，拖动仍然跟手')

  await act({ click: 'file README.md' })
  await see((seen) => seen.includes('[tab README.md]'), '文件')
  await act({ press: 'cmd+=' })
  await see((seen) => seen.includes('编辑器 108%'), '文件里的字变大')
  await until(tree, async () => (await kept('editorFontZoomLevel')) === 1, '字号存好')
  await restart()
  await see((seen) => place(seen, 'sidebar edge')?.[0] === edge + 50, '重启后还是这么大')
  await act({ press: 'cmd+,' })
  await act({ click: 'settings 外观' })
  await see((seen) => seen.includes('[interface size]') && seen.includes('text 120%'), '设置里写着')
  await act({ press: 'cmd+0' })
  await see((seen) => seen.includes('界面 100%'), '恢复原样')
  did('文件的字号单独调，重启后都还在，⌘0 恢复')
}

async function dracula(act) {
  const all = await act({ ask: 'plugins:listThemes', with: {} })
  return all.find((it) => it.id.includes('dracula')).id
}
