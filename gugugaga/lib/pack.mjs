// 打包成可双击的应用（macOS .app / Windows 便携目录 + .zip）：支持杀进程清缓存、编译、组装、隐藏自检与分阶段计时。
import { execFileSync, spawnSync } from 'node:child_process'
import { existsSync, rmSync } from 'node:fs'
import path from 'node:path'
import { build, withHiddenApp } from './app.mjs'
import { bundle, bundleWin, zipWin } from './bundle.mjs'
import {
  appBinary,
  CARGO_TARGET_DIR,
  fail,
  GIT_COMMON_DIR,
  inRoot,
  IS_WIN,
  ROOT,
  sleep,
  TOOLS
} from './common.mjs'
import { until } from './native/steps.mjs'

const BUNDLE = inRoot(IS_WIN ? 'dist/GuguGaga-win64' : 'dist/咕咕嘎嘎.app')
const WIN_ZIP = inRoot('dist/GuguGaga-win64.zip')

function formatDuration(ms) {
  const sec = ms / 1000
  if (sec < 60) {
    return `${sec.toFixed(2)}s`
  }
  const mins = Math.floor(sec / 60)
  const rem = sec - mins * 60
  return `${sec.toFixed(2)}s (${mins}m ${rem.toFixed(1)}s)`
}

/** 结束仍在运行的咕咕嘎嘎主程序与独立终端宿主，避免锁住 dist/ 或 target/ 里的可执行文件。 */
export async function killRelatedProcesses() {
  if (IS_WIN) {
    const killed = []
    for (const image of ['GuguGaga.exe', 'gugugaga-app.exe']) {
      const res = spawnSync('taskkill', ['/F', '/T', '/IM', image], { encoding: 'utf8' })
      if (res.status === 0) {
        killed.push(image)
      }
    }
    if (killed.length > 0) {
      console.log(`已结束相关进程：${killed.join('、')}`)
      await sleep(600)
    }
    return killed.length
  }

  const findPids = () => {
    const rows = execFileSync('ps', ['-axo', 'pid=,command='], {
      encoding: 'utf8',
      maxBuffer: 1 << 28
    })
    const markers = [
      '咕咕嘎嘎.app/Contents/MacOS/gugugaga-app',
      `${path.resolve(CARGO_TARGET_DIR)}/`,
      inRoot('native/gugugaga-app/target')
    ]
    return rows
      .split('\n')
      .map((row) => row.trim())
      .filter(Boolean)
      .map((row) => {
        const space = row.search(/\s/)
        return {
          pid: Number.parseInt(space > 0 ? row.slice(0, space) : row, 10),
          command: space > 0 ? row.slice(space).trim() : ''
        }
      })
      .filter(
        ({ pid, command }) =>
          Number.isFinite(pid) &&
          pid !== process.pid &&
          pid !== process.ppid &&
          !command.includes('gugugaga.mjs') &&
          markers.some((m) => command.includes(m)) &&
          (command.includes('咕咕嘎嘎') || command.includes('gugugaga-app'))
      )
      .map(({ pid }) => pid)
  }

  const initial = findPids()
  if (initial.length === 0) {
    return 0
  }
  for (const signal of ['SIGTERM', 'SIGKILL']) {
    const pids = findPids()
    if (pids.length === 0) {
      break
    }
    for (const pid of pids) {
      try {
        process.kill(pid, signal)
      } catch {}
    }
    for (let wait = 0; wait < 20 && findPids().length > 0; wait += 1) {
      await sleep(75)
    }
  }
  console.log(`已结束相关进程：PID ${initial.join(', ')}`)
  return initial.length
}

/** 杀掉相关进程并彻底清理旧的构建与打包产物（保留工具链与 node_modules）。 */
export async function clean() {
  const started = performance.now()
  await killRelatedProcesses()
  const protectedDirs = new Set(
    [ROOT, GIT_COMMON_DIR, TOOLS].map((dir) => path.resolve(dir).toLowerCase())
  )
  const targets = [
    ...new Set(
      [
        inRoot('dist'),
        inRoot('out'),
        inRoot('native/target'),
        inRoot('native/gugugaga-app/target'),
        inRoot('native/gugugaga-kit/target'),
        CARGO_TARGET_DIR
      ].map((dir) => path.resolve(dir))
    )
  ]
  const removed = []
  for (const dir of targets) {
    const isRoot = path.parse(dir).root.toLowerCase() === dir.toLowerCase()
    const relToRoot = path.relative(dir, ROOT)
    const containsRoot =
      relToRoot === '' || (!relToRoot.startsWith('..') && !path.isAbsolute(relToRoot))
    if (isRoot || containsRoot || protectedDirs.has(dir.toLowerCase())) {
      continue
    }
    if (!existsSync(dir)) {
      continue
    }
    rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 })
    if (existsSync(dir)) {
      fail(`清理失败，目录仍被占用：${dir}`)
    }
    removed.push(path.relative(ROOT, dir) || dir)
  }
  const elapsed = performance.now() - started
  const detail = removed.length > 0 ? removed.join('、') : '无残留'
  console.log(`✓ 已清理旧构建与打包产物（${detail}），耗时 ${formatDuration(elapsed)}`)
  return elapsed
}

export async function pack(args = []) {
  const totalStart = performance.now()
  const quick = args.includes('--quick')
  const shouldClean = args.includes('--clean')
  let cleanMs = 0
  if (shouldClean) {
    cleanMs = await clean()
  }
  let buildMs = 0
  if (!args.includes('--no-build')) {
    const buildStart = performance.now()
    const buildArgs = [
      ...(quick ? ['--quick'] : []),
      ...(args.includes('--force') || shouldClean ? ['--force'] : [])
    ]
    build(buildArgs)
    buildMs = performance.now() - buildStart
  }
  const packStart = performance.now()
  const binary = appBinary(quick ? 'quick' : 'release')
  const shouldVerify = (!quick && !args.includes('--no-verify')) || args.includes('--verify')
  if (IS_WIN) {
    bundleWin(BUNDLE, { binary })
    if (shouldVerify) {
      await tryOut(BUNDLE)
    }
    zipWin(BUNDLE, WIN_ZIP)
    console.log(`✓ ${path.relative(process.cwd(), BUNDLE)}`)
    console.log(`✓ ${path.relative(process.cwd(), WIN_ZIP)}`)
  } else {
    bundle(BUNDLE, { binary })
    if (shouldVerify) {
      await tryOut(BUNDLE)
    }
    console.log(`✓ ${path.relative(process.cwd(), BUNDLE)}`)
  }
  const packMs = performance.now() - packStart
  const totalMs = performance.now() - totalStart
  const parts = [
    ...(shouldClean ? [`清理 ${formatDuration(cleanMs)}`] : []),
    ...(!args.includes('--no-build') ? [`构建 ${formatDuration(buildMs)}`] : []),
    `打包${shouldVerify ? '与自检' : ''} ${formatDuration(packMs)}`,
    `总计 ${formatDuration(totalMs)}`
  ]
  console.log(`⏱ 耗时：${parts.join(' | ')}`)
}

/** 一键重编打包：先杀相关进程、清空所有旧构建与打包产物，再重新构建、打包并输出计时。 */
export function repack(args = []) {
  return pack(args.includes('--clean') ? args : ['--clean', ...args])
}

/** 有些问题只有打包后才暴露：路径不对、少带文件、签名不被接受。 */
export async function tryOut(appPath = BUNDLE) {
  const resources = IS_WIN
    ? path.join(appPath, 'resources/interface')
    : path.join(appPath, 'Contents/Resources/interface')
  if (existsSync(path.join(resources, 'renderer'))) {
    fail('打包产物里仍包含旧界面 interface/renderer')
  }
  const required = [
    'host/vendor/render.html',
    'host/vendor/pdf.html',
    'host/vendor/media.html',
    ...(IS_WIN ? ['host/surface.html', 'host/surface.js'] : [])
  ]
  for (const rel of required) {
    if (!existsSync(path.join(resources, rel))) {
      fail(`打包产物缺少资源：interface/${rel}`)
    }
  }
  const problem = await withHiddenApp(
    async ({ act, tree, log }) => {
      await until(tree, (seen) => seen.includes('project Home'), '主界面')
      const plugins = await act({ ask: 'plugins:listMarketplacePlugins', with: {} })
      if (plugins.length === 0) {
        return '插件市场是空的'
      }
      return log().trim()
    },
    { bundle: appPath }
  ).catch((error) => error.message)
  if (problem) {
    fail(problem)
  }
}
