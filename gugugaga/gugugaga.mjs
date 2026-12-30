#!/usr/bin/env node
// GuguGaga的统一开发入口。只用 Node 内置模块，任何 AI 工具或人都能直接运行。
import { build, dev, shot } from './lib/app.mjs'
import { run } from './lib/common.mjs'
import { check, writePointers } from './lib/harness.mjs'
import { memory, smoke } from './lib/native.mjs'
import { clean, pack, repack } from './lib/pack.mjs'
import { doctor, setup } from './lib/setup.mjs'

const commands = {
  setup: [setup, '安装固定版本的工具链和依赖'],
  build: [build, '编译 host/vendor/surface 资源与 Rust 原生主程序（--quick 增量快编）'],
  clean: [clean, '结束相关进程并彻底清理旧的构建与打包产物（dist/out/target）'],
  pack: [
    pack,
    '打包成可双击的应用（不签名），输出到 dist/（--clean 清旧缓存并杀进程，--quick 增量出包，--no-verify 跳过启动自检）'
  ],
  repack: [
    repack,
    '一键清理重打包：杀进程 → 清空全部旧构建与打包产物 → 重新构建打包并计时（支持 --quick / --no-verify）'
  ],
  dev: [dev, '编译并启动开发版（默认 --quick，会显示窗口）；--release / --no-build'],
  shot: [
    shot,
    '隐藏启动并截图：shot 输出.png [--quick] [--program=<二进制>] [--do=<步骤>] [--tree] [--app=<打包好的应用>] [--log]'
  ],
  smoke: [smoke, '隐藏启动，走一遍完整流程（支持 --quick / --program=）；可以只写几个流程的名字'],
  memory: [memory, '量实际占用的内存，超出上限就报错'],
  check: [check, '提交前检查；--quick 只查 harness'],
  exec: [(args) => run(args[0], args.slice(1)), '用固定工具链运行任意命令'],
  harness: [writePointers, '重新生成各工具的入口文件'],
  doctor: [doctor, '查看环境状态']
}

const [name, ...args] = process.argv.slice(2)
if (!commands[name]) {
  console.log('用法：node gugugaga/gugugaga.mjs <命令>\n')
  for (const [command, entry] of Object.entries(commands)) {
    console.log(`  ${command.padEnd(9)}${String(entry[1])}`)
  }
  process.exit(name ? 1 : 0)
}
await commands[name][0](args)
