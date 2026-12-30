// 各个命令共用的部分：路径、git、固定版本的工具链。只用 Node 内置模块。
import { execFileSync, spawnSync } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'
import path from 'node:path'

export const IS_WIN = process.platform === 'win32'
export const ROOT = path.resolve(import.meta.dirname, '../..')
export const inRoot = (...parts) => path.join(ROOT, ...parts)
export const read = (file) => readFileSync(inRoot(file), 'utf8')
export const git = (...args) =>
  execFileSync('git', args, { cwd: ROOT, encoding: 'utf8', maxBuffer: 1 << 28 }).trim()
export const gitOk = (...args) =>
  spawnSync('git', args, { cwd: ROOT, stdio: 'ignore' }).status === 0
export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

export function fail(message) {
  console.error(`✗ ${message}`)
  process.exit(1)
}

export const base = JSON.parse(read('gugugaga/base.json'))
export const pnpmVersion = JSON.parse(read('package.json')).packageManager.match(
  /^pnpm@([\d.]+)/
)[1]

// 工具链与共享 Rust 编译目录放在 git 公共目录里，所有 worktree 共用，不碰系统里的版本。
export const GIT_COMMON_DIR = path.resolve(ROOT, git('rev-parse', '--git-common-dir'))
export const TOOLS = path.join(GIT_COMMON_DIR, 'gugugaga-tools')
export const CARGO_TARGET_DIR =
  process.env.CARGO_TARGET_DIR || path.join(GIT_COMMON_DIR, 'gugugaga-target')
export const appBinary = (profile = 'release') =>
  path.join(CARGO_TARGET_DIR, profile, IS_WIN ? 'gugugaga-app.exe' : 'gugugaga-app')
export const NODE_DIR = path.join(TOOLS, `node-v${base.node}`)
export const NODE = path.join(NODE_DIR, IS_WIN ? 'node.exe' : 'bin/node')
export const NPM_CLI = path.join(
  NODE_DIR,
  IS_WIN ? 'node_modules/npm/bin/npm-cli.js' : 'lib/node_modules/npm/bin/npm-cli.js'
)
export const PM_DIR = path.join(TOOLS, `pnpm-${pnpmVersion}`)
export const PNPM = path.join(
  PM_DIR,
  IS_WIN ? 'node_modules/.bin/pnpm.cmd' : 'node_modules/.bin/pnpm'
)
const PNPM_ENTRY = () =>
  ['node_modules/pnpm/bin/pnpm.mjs', 'node_modules/pnpm/bin/pnpm.cjs']
    .map((rel) => path.join(PM_DIR, rel))
    .find((file) => existsSync(file))

export const toolsReady = () => existsSync(NODE) && (existsSync(PNPM) || Boolean(PNPM_ENTRY()))

export function toolEnv(source = process.env) {
  const env = {
    ...source,
    GUGUGAGA_PNPM_GLOBAL_VIRTUAL_STORE: '0',
    CARGO_TARGET_DIR: source.CARGO_TARGET_DIR || CARGO_TARGET_DIR
  }
  // 从 VS Code 等宿主里启动时会继承到它，子进程会认错自己的身份。
  delete env.ELECTRON_RUN_AS_NODE
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === 'path') ?? 'PATH'
  const prepend = [path.dirname(NODE), path.join(PM_DIR, 'node_modules/.bin')]
  if (env[pathKey]) {
    prepend.push(env[pathKey])
  }
  env[pathKey] = prepend.join(path.delimiter)
  return env
}

export function run(command, args, options = {}) {
  const { status, error } = spawnSync(command, args, {
    cwd: ROOT,
    env: toolEnv(),
    stdio: 'inherit',
    ...options
  })
  if (error?.code === 'ENOENT') {
    fail(`找不到命令 ${command}`)
  }
  if (status !== 0) {
    process.exit(status ?? 1)
  }
}

export function pnpm(...args) {
  if (!toolsReady()) {
    fail('工具链还没装，先运行：node gugugaga/gugugaga.mjs setup')
  }
  const entry = PNPM_ENTRY()
  if (entry) {
    run(NODE, [entry, ...args])
  } else {
    run(PNPM, args, { shell: IS_WIN })
  }
}
