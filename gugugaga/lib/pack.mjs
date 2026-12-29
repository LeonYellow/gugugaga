// 打包成可双击的 macOS 应用：编译、组装，最后隐藏启动一次确认原生主界面与内置资源齐全。
import { existsSync } from 'node:fs'
import path from 'node:path'
import { build, withHiddenApp } from './app.mjs'
import { bundle } from './bundle.mjs'
import { appBinary, fail, inRoot } from './common.mjs'
import { until } from './native/steps.mjs'

const BUNDLE = inRoot('dist/咕咕嘎嘎.app')

export async function pack(args = []) {
  const quick = args.includes('--quick')
  if (!args.includes('--no-build')) {
    const buildArgs = [
      ...(quick ? ['--quick'] : []),
      ...(args.includes('--force') ? ['--force'] : [])
    ]
    build(buildArgs)
  }
  bundle(BUNDLE, { binary: appBinary(quick ? 'quick' : 'release') })
  const shouldVerify = (!quick && !args.includes('--no-verify')) || args.includes('--verify')
  if (shouldVerify) {
    await tryOut(BUNDLE)
  }
  console.log(`✓ ${path.relative(process.cwd(), BUNDLE)}`)
}

/** 有些问题只有打包后才暴露：路径不对、少带文件、签名不被接受。 */
export async function tryOut(appPath = BUNDLE) {
  const resources = path.join(appPath, 'Contents/Resources/interface')
  if (existsSync(path.join(resources, 'renderer'))) {
    fail('打包产物里仍包含旧界面 interface/renderer')
  }
  for (const rel of ['host/vendor/render.html', 'host/vendor/pdf.html', 'host/vendor/media.html']) {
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
