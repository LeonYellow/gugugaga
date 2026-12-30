// Compile and launch GuguGaga: pure Rust native app (macOS AppKit / Windows WebView2) with offline rendering assets.
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import {
  constants,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync
} from 'node:fs'
import { request } from 'node:http'
import { homedir, tmpdir } from 'node:os'
import path from 'node:path'
import { appBinary, fail, inRoot, IS_WIN, NODE, read, ROOT, run, sleep } from './common.mjs'

const WORKSPACE = 'native/Cargo.toml'
export const APP = appBinary('release')
export const QUICK_APP = appBinary('quick')

function treeStamp(entries) {
  let count = 0
  let latest = 0
  let bytes = 0
  const walk = (target) => {
    const info = statSync(target)
    if (info.isDirectory()) {
      for (const name of readdirSync(target)) {
        walk(path.join(target, name))
      }
      return
    }
    count += 1
    bytes += info.size
    if (info.mtimeMs > latest) {
      latest = info.mtimeMs
    }
  }
  for (const rel of entries) {
    const full = inRoot(rel)
    if (existsSync(full)) {
      walk(full)
    }
  }
  return `${count}:${bytes}:${Math.trunc(latest)}`
}

function buildHost(force) {
  const stampFile = inRoot('out/.host.stamp')
  const stamp = treeStamp(['gugugaga/host/build.mjs', 'gugugaga/host/src', 'package.json'])
  if (
    !force &&
    existsSync(inRoot('out/host/vendor/render.html')) &&
    (!IS_WIN || existsSync(inRoot('out/host/surface.js'))) &&
    existsSync(stampFile) &&
    readFileSync(stampFile, 'utf8') === stamp
  ) {
    return
  }
  run(NODE, ['gugugaga/host/build.mjs'])
  mkdirSync(inRoot('out'), { recursive: true })
  writeFileSync(stampFile, stamp)
}

export function build(args = []) {
  const quick = args.includes('--quick')
  const force = args.includes('--force')
  buildHost(force)
  gatherPlugins(force)
  const profile = quick ? ['--profile', 'quick'] : ['--release']
  run('cargo', [
    'build',
    ...profile,
    '--locked',
    '--manifest-path',
    WORKSPACE,
    '-p',
    'gugugaga-app'
  ])
}

/** 应用自带的插件：`installed` 一直装着，`offered` 列在插件市场里等用户安装。 */
function gatherPlugins(force) {
  const out = inRoot('out/plugins')
  const stampFile = inRoot('out/.plugins.stamp')
  const stamp = treeStamp(['resources/plugins/launch', 'gugugaga/plugins'])
  if (
    !force &&
    existsSync(path.join(out, 'installed')) &&
    existsSync(stampFile) &&
    readFileSync(stampFile, 'utf8') === stamp
  ) {
    return
  }
  rmSync(out, { recursive: true, force: true })
  const copyOpts = IS_WIN
    ? { recursive: true }
    : { recursive: true, mode: constants.COPYFILE_FICLONE }
  const launch = 'resources/plugins/launch'
  for (const { path: name } of JSON.parse(read(`${launch}/bundled-plugins.json`)).plugins) {
    cpSync(inRoot(launch, name), path.join(out, 'installed', name), copyOpts)
  }
  cpSync(inRoot('gugugaga/plugins'), path.join(out, 'offered'), copyOpts)
  mkdirSync(inRoot('out'), { recursive: true })
  writeFileSync(stampFile, stamp)
}

/** 直接从源码目录运行时要告诉它资源目录在哪；打包后它自己知道。 */
const appEnv = (source) => ({ ...source, GUGUGAGA_INTERFACE_ROOT: inRoot('out') })

export function dev(args = []) {
  const release = args.includes('--release')
  if (!args.includes('--no-build')) {
    build(release ? [] : ['--quick'])
  }
  const binary = release ? APP : QUICK_APP
  const profile = IS_WIN
    ? path.join(process.env.APPDATA ?? homedir(), 'gugugaga-dev')
    : path.join(homedir(), 'Library/Application Support/gugugaga-dev')
  const env = { GUGUGAGA_DEV_USER_DATA_PATH: profile, ...process.env }
  const { status } = spawnSync(binary, { cwd: ROOT, env: appEnv(env), stdio: 'inherit' })
  process.exit(status ?? 0)
}

// ---- 隐藏启动：给 AI 用，不弹窗、不碰用户的配置和剪贴板 ----
function processesUsing(folder) {
  if (IS_WIN) {
    return []
  }
  const rows = execFileSync('ps', ['-axEo', 'pid=,command='], {
    encoding: 'utf8',
    maxBuffer: 1 << 28
  })
  return rows
    .split('\n')
    .filter((row) => row.includes(folder))
    .map((row) => Number.parseInt(row, 10))
    .filter((pid) => pid !== process.pid)
}

async function stop(folder, pids = []) {
  if (IS_WIN) {
    for (const pid of pids) {
      if (pid) {
        spawnSync('taskkill', ['/F', '/T', '/PID', String(pid)], { stdio: 'ignore' })
      }
    }
    await sleep(600)
    rmSync(folder, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 })
    return
  }
  for (const signal of ['SIGTERM', 'SIGKILL']) {
    const pids = processesUsing(folder)
    if (pids.length === 0) {
      break
    }
    for (const pid of pids) {
      try {
        process.kill(pid, signal)
      } catch {}
    }
    for (let wait = 0; wait < 24 && processesUsing(folder).length > 0; wait += 1) {
      await sleep(50)
    }
  }
  rmSync(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 })
}

function ask(socketPath, route, body = '') {
  return new Promise((resolve, reject) => {
    let opts = { socketPath, path: route, method: 'POST' }
    if (IS_WIN) {
      let port
      try {
        port = Number.parseInt(readFileSync(socketPath, 'utf8').trim(), 10)
      } catch (err) {
        return reject(err)
      }
      if (!Number.isFinite(port) || port <= 0) {
        return reject(new Error('invalid control port'))
      }
      opts = { host: '127.0.0.1', port, path: route, method: 'POST' }
    }
    const call = request(opts, (response) => {
      const parts = []
      response.on('data', (part) => parts.push(part))
      response.on('end', () => {
        const answer = Buffer.concat(parts)
        if (response.statusCode === 200) {
          resolve(answer)
        } else {
          reject(new Error(answer.toString()))
        }
      })
    })
    call.on('error', reject)
    call.end(body)
  })
}

/**
 * 用全新的临时配置隐藏启动，界面就绪后调用 `visit({ tree, act, snapshot, log, folder })`，最后全部清理。
 * 用 `tree()` 看界面上有什么，用 `act({ click: '名字' })` 操作，步骤见 `native/gugugaga-app/src/desk/drive.rs`。
 * `bundle` 是打包好的应用；不给就运行源码目录里编译出来的。
 * `restart()` 像用户那样退出再打开；`restart({ computer: true })` 连终端宿主也结束，像重启了电脑，`between` 在关掉之后、打开之前运行。
 * `signedIn` 用这台电脑真正的 HOME，各家 Agent 才是登录好的；应用自己的数据仍在临时文件夹里。
 * `firstTime` 像第一次打开那样带着新手引导，平时不带。
 * `prepare(folder)` 在启动前准备好东西，`visit` 从 `prepared` 拿到它，最后调用它的 `close()`。
 */
export async function withHiddenApp(
  visit,
  { bundle, program: given, signedIn, firstTime, prepare } = {}
) {
  // Unix socket 路径有长度上限，所以用尽量短的临时目录前缀。
  const folder = mkdtempSync(IS_WIN ? path.join(tmpdir(), 'gg-') : '/tmp/gg-shot-')
  const data = path.join(folder, 'data')
  mkdirSync(path.join(data, 'state'), { recursive: true })
  if (!firstTime) {
    const seen = { flowVersion: 4, closedAt: 1, outcome: 'completed', lastCompletedStep: 5 }
    const known = JSON.stringify({ ...seen, checklist: {}, guide: 'done' })
    writeFileSync(path.join(data, 'state/onboarding.json'), known)
  }
  const control = path.join(folder, 'control')
  const logFile = path.join(folder, 'app.log')
  const inherited = Object.entries(process.env).filter(([name]) => !name.startsWith('GUGUGAGA_'))
  const clean = Object.fromEntries(inherited)
  const env = {
    ...(bundle ? clean : appEnv(clean)),
    ...(!signedIn && {
      HOME: folder,
      ...(IS_WIN ? { USERPROFILE: folder } : { CFFIXED_USER_HOME: folder })
    }),
    TMPDIR: IS_WIN ? tmpdir() : '/tmp',
    GUGUGAGA_BACKGROUND_LAUNCH: '1',
    GUGUGAGA_DEV_USER_DATA_PATH: data,
    GUGUGAGA_TEST_CONTROL: control
  }
  const output = openSync(logFile, 'a')
  const bundledBin = bundle
    ? IS_WIN
      ? path.join(bundle, 'GuguGaga.exe')
      : path.join(bundle, 'Contents/MacOS/gugugaga-app')
    : APP
  const program = given ?? bundledBin
  const log = () => readFileSync(logFile, 'utf8')
  let app = null
  const spawnedPids = []
  const start = async () => {
    rmSync(control, { force: true })
    app = spawn(program, { cwd: folder, env, stdio: ['ignore', output, output] })
    if (app.pid) {
      spawnedPids.push(app.pid)
    }
    let ready = false
    for (let attempt = 0; attempt < 300 && !ready && app.exitCode === null; attempt += 1) {
      if (attempt > 0) {
        await sleep(100)
      }
      ready = await ask(control, '/ready').then(
        (answer) => answer.toString() === 'true',
        () => false
      )
    }
    if (!ready) {
      throw new Error(`应用没有启动成功：\n${log().slice(-2000)}`)
    }
  }
  const act = async (step) => JSON.parse(await ask(control, '/do', JSON.stringify(step)))
  let prepared
  try {
    prepared = await prepare?.(folder)
    await start()
    return await visit({
      folder,
      prepared,
      log,
      program,
      pid: app.pid,
      tree: async () => (await ask(control, '/tree')).toString(),
      act,
      snapshot: () => ask(control, '/snapshot'),
      async restart({ computer, between } = {}) {
        await act({ bar: 'quit' }).catch(() => {})
        for (let attempt = 0; attempt < 100 && app.exitCode === null; attempt += 1) {
          await sleep(50)
        }
        if (app.exitCode !== 0) {
          throw new Error(`应用没有正常退出：${app.exitCode ?? app.signalCode}`)
        }
        if (computer) {
          for (const pid of processesUsing(folder)) {
            process.kill(pid, 'SIGKILL')
          }
        }
        between?.()
        await start()
      }
    })
  } finally {
    prepared?.close?.()
    await stop(folder, spawnedPids)
  }
}

function pickShotBinary(args, givenProgram) {
  if (givenProgram) {
    return path.resolve(givenProgram)
  }
  if (args.includes('--quick')) {
    return QUICK_APP
  }
  const hasQuick = existsSync(QUICK_APP)
  const hasRelease = existsSync(APP)
  if (hasQuick && (!hasRelease || statSync(QUICK_APP).mtimeMs > statSync(APP).mtimeMs)) {
    return QUICK_APP
  }
  return APP
}

export async function shot(args) {
  const option = (name) =>
    args.filter((arg) => arg.startsWith(`--${name}=`)).map((arg) => arg.slice(name.length + 3))
  const out = path.resolve(args.find((arg) => !arg.startsWith('--')) ?? 'gugugaga-shot.png')
  const [bundle] = option('app')
  const [givenProgram] = option('program')
  const program = bundle ? undefined : pickShotBinary(args, givenProgram)
  if (!bundle && !existsSync(program)) {
    fail('还没编译，先运行：node gugugaga/gugugaga.mjs build --quick')
  }
  let failure = null
  try {
    await withHiddenApp(
      async ({ act, tree, snapshot, log }) => {
        await sleep(1200)
        for (const step of option('do')) {
          console.log(JSON.stringify(await act(JSON.parse(step)).catch((error) => error.message)))
          await sleep(500)
        }
        if (args.includes('--tree')) {
          console.log(await tree())
        }
        writeFileSync(out, await snapshot())
        console.log(`✓ 截图：${out}`)
        if (args.includes('--log')) {
          console.log(log())
        }
      },
      { bundle: bundle && path.resolve(bundle), program }
    )
  } catch (error) {
    failure = error
  }
  if (failure) {
    fail(failure.message)
  }
}
