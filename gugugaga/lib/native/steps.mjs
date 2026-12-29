// 原生界面的自动测试共用的步骤。
import { execFileSync } from 'node:child_process'
import { mkdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { sleep } from '../common.mjs'

/** 在一个文件夹里运行 git，返回它的输出。 */
export const git = (cwd, ...args) =>
  execFileSync('git', ['-c', 'user.name=demo', '-c', 'user.email=demo@localhost', ...args], {
    cwd,
    encoding: 'utf8',
    stdio: 'pipe'
  })

/** 写几个文件，内容可以给成一行一个的数组。 */
export function write(folder, files) {
  for (const [name, text] of Object.entries(files)) {
    const file = path.join(folder, name)
    mkdirSync(path.dirname(file), { recursive: true })
    writeFileSync(file, Array.isArray(text) ? `${text.join('\n')}\n` : text)
  }
}

/** 写几个文件并提交。 */
export function commit(repo, message, files) {
  write(repo, files)
  git(repo, 'add', '-A')
  git(repo, 'commit', '-qm', message)
}

/** 在临时 HOME 里建一个有一次提交的仓库。 */
export function demo(folder, name = 'demo') {
  const repo = path.join(folder, name)
  mkdirSync(repo, { recursive: true })
  git(repo, 'init', '-q', '-b', 'main')
  commit(repo, 'first', { 'README.md': '# demo\n', 'src/main.rs': 'fn main() {}\n' })
  return repo
}

/** 反复看界面，直到出现想要的内容。真的 Agent 要想一会儿，等它们时把秒数给长一点。 */
export async function until(tree, wanted, what, seconds = 9) {
  let seen = ''
  const end = Date.now() + seconds * 1000
  while (Date.now() < end) {
    seen = await tree()
    if (await wanted(seen)) {
      return seen
    }
    await sleep(150)
  }
  throw new Error(`等不到${what}，界面上是：\n${seen}`)
}

export const terminals = (seen) =>
  seen.split('\n').filter((line) => line.trim().startsWith('native ['))
export const tabs = (seen) => seen.match(/\[tab /g) ?? []

export const echo = async ({ act, tree }, words) => {
  await act({ type: `echo ${words}\n` })
  await until(tree, (seen) => seen.includes(`${words}⏎${words}`), `终端里的“${words}”`)
}

/** 加项目、建工作区，停在它的第一个终端里，不启动 Agent。 */
export async function openWorkspace({ act, tree, folder }, name, project = demo(folder)) {
  await until(tree, (seen) => seen.includes('project Home'), '侧栏')
  await act({ settings: { defaultTuiAgent: 'blank' } })
  await act({ add: project })
  await until(tree, (seen) => seen.includes('[新建工作区]'), '新项目')
  await act({ click: '新建工作区' })
  await act({ type: name })
  await act({ press: 'enter' })
  await until(tree, (seen) => seen.includes(`[workspace ${name}]`), '新工作区')
  await until(tree, (seen) => terminals(seen).some((line) => line.includes('%')), '终端提示符')
}

/**
 * 像两根手指在触控板上那样滑：`y`、`x` 是每一下的距离，往下、往右为正，`at` 是指针离左上角多远。
 * 等画面停稳后返回每一帧的 `[离顶上多远, 画面走了多少, 隔了几毫秒]`，看不出走了多少时是 null。
 */
export async function swipe(act, name, step) {
  await act({ swipe: name, ...step })
  for (;;) {
    await sleep(50)
    const seen = await act({ swiped: true })
    if (seen) {
      return seen
    }
  }
}

/** 画面一共走了多少。 */
export const moved = (frames) => frames.reduce((all, [, by]) => all + (by ?? 0), 0)
