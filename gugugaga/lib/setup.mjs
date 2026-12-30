// 安装固定版本的工具链和依赖，以及查看环境状态。
import { execFileSync, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs'
import path from 'node:path'
import {
  appBinary,
  base,
  fail,
  inRoot,
  IS_WIN,
  NODE,
  NODE_DIR,
  NPM_CLI,
  PM_DIR,
  pnpm,
  pnpmVersion,
  run,
  TOOLS,
  toolsReady
} from './common.mjs'
import { harnessProblems, writePointers } from './harness.mjs'

function installNode() {
  if (existsSync(NODE)) {
    return
  }
  const file = IS_WIN
    ? `node-v${base.node}-win-${process.arch}.zip`
    : `node-v${base.node}-darwin-${process.arch}.tar.gz`
  const url = `https://nodejs.org/dist/v${base.node}`
  const archive = path.join(TOOLS, file)
  mkdirSync(NODE_DIR, { recursive: true })
  console.log(`下载 ${file}`)
  const sums = execFileSync('curl', ['-fsSL', `${url}/SHASUMS256.txt`], { encoding: 'utf8' })
  execFileSync('curl', ['-fsSL', '-o', archive, `${url}/${file}`], { stdio: 'inherit' })
  const expected = sums
    .split('\n')
    .find((line) => line.endsWith(`  ${file}`))
    ?.split(' ')[0]
  if (createHash('sha256').update(readFileSync(archive)).digest('hex') !== expected) {
    rmSync(archive, { force: true })
    fail(`${file} 校验失败`)
  }
  execFileSync('tar', ['-xf', archive, '-C', NODE_DIR, '--strip-components', '1'])
  rmSync(archive)
}

const version = (command) => {
  const result = spawnSync(command, ['--version'], {
    encoding: 'utf8',
    shell: IS_WIN
  })
  return result.status === 0 ? result.stdout.trim().split('\n')[0] : null
}

export function setup() {
  if (process.platform !== 'darwin' && process.platform !== 'win32') {
    fail('咕咕嘎嘎目前支持 macOS 与 Windows')
  }
  installNode()
  if (!toolsReady()) {
    run(NODE, [
      NPM_CLI,
      'install',
      '--prefix',
      PM_DIR,
      '--no-audit',
      '--no-fund',
      `pnpm@${pnpmVersion}`
    ])
  }
  pnpm('install', '--frozen-lockfile')
  writePointers()
  if (!version('cargo')) {
    fail('还缺 Rust，到 https://rustup.rs 安装后就能编译')
  }
}

export function doctor() {
  const state = (ready, yes, no) => (ready ? yes : no)
  console.log(
    `工具链      ${state(toolsReady(), `Node ${base.node} / pnpm ${pnpmVersion}`, '未安装，运行 setup')}`
  )
  console.log(`Rust        ${version('cargo') ?? '未安装，见 https://rustup.rs'}`)
  console.log(
    `依赖        ${state(existsSync(inRoot('node_modules')), '已安装', '未安装，运行 setup')}`
  )
  const built =
    existsSync(inRoot('out/host/vendor/render.html')) &&
    (!IS_WIN || existsSync(inRoot('out/host/surface.js'))) &&
    (existsSync(appBinary('release')) || existsSync(appBinary('quick')))
  console.log(`编译产物    ${state(built, '有', '没有，运行 build')}`)
  for (const cli of [
    'claude',
    'codex',
    'opencode',
    'agy',
    'cursor-agent',
    'grok',
    'kimi',
    'qwen'
  ]) {
    const found = version(cli)
    if (found) {
      console.log(`${cli.padEnd(12)}${found}`)
    }
  }
  const problems = harnessProblems()
  console.log(problems.length === 0 ? '✓ harness 自检通过' : `✗ ${problems.join('\n✗ ')}`)
}
