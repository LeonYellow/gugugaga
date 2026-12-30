// Assemble GuguGaga.app: the Rust native executable plus offline viewer assets and bundled plugins.
import { execFileSync } from 'node:child_process'
import {
  constants,
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync
} from 'node:fs'
import path from 'node:path'
import { appBinary, inRoot } from './common.mjs'

/** 界面、菜单和系统对话框会用到的语言。 */
const LANGUAGES = ['en', 'zh-Hans', 'zh-Hant', 'ja', 'ko', 'es', 'fr']
const { version } = JSON.parse(readFileSync(inRoot('package.json'), 'utf8'))

const MANIFEST = {
  appId: 'com.leonyellow.gugugaga',
  productName: '咕咕嘎嘎',
  executableName: 'gugugaga-app',
  protocols: [{ name: 'GuguGaga', schemes: ['gugugaga'] }],
  mac: {
    icon: 'resources/build/icon.icns',
    entitlements: 'resources/build/entitlements.mac.plist',
    minimumSystemVersion: '13.4',
    fileAssociations: [
      ...['md', 'markdown', 'mdx'].map((ext) => ({
        ext,
        name: 'Markdown Document',
        role: 'Editor',
        rank: 'Alternate'
      })),
      ...['csv', 'tsv'].map((ext) => ({
        ext,
        name: `${ext.toUpperCase()} Document`,
        role: 'Editor',
        rank: 'Alternate'
      }))
    ],
    extendInfo: {
      NSAppleEventsUsageDescription:
        'GuguGaga allows terminal-launched developer tools to automate local apps when you request it.',
      NSBluetoothAlwaysUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access Bluetooth devices when you request it.',
      NSBluetoothPeripheralUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access Bluetooth devices when you request it.',
      NSCalendarsUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access your calendars when you request it.',
      NSCalendarsFullAccessUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access your calendars when you request it.',
      NSCameraUsageDescription: "Application requests access to the device's camera.",
      NSContactsUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access your contacts when you request it.',
      NSLocationUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access location when you request it.',
      NSLocalNetworkUsageDescription:
        'GuguGaga allows terminal-launched developer tools to discover and connect to local development servers when you request it.',
      NSMicrophoneUsageDescription: "Application requests access to the device's microphone.",
      NSRemindersUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access your reminders when you request it.',
      NSRemindersFullAccessUsageDescription:
        'GuguGaga allows terminal-launched developer tools to access your reminders when you request it.',
      NSAudioCaptureUsageDescription:
        'GuguGaga allows terminal-launched developer tools to capture desktop audio when you request it.',
      NSBonjourServices: ['_http._tcp', '_https._tcp'],
      NSDesktopFolderUsageDescription:
        "GuguGaga allows terminal tools to access the user's Desktop folder when requested.",
      NSDocumentsFolderUsageDescription:
        "GuguGaga allows terminal tools to access the user's Documents folder when requested.",
      NSDownloadsFolderUsageDescription:
        "GuguGaga allows terminal tools to access the user's Downloads folder when requested."
    }
  }
}

const info = ({ appId, productName, executableName, mac, protocols }) => ({
  CFBundleIdentifier: appId,
  CFBundleName: productName,
  CFBundleDisplayName: productName,
  CFBundleExecutable: executableName,
  CFBundleIconFile: 'icon.icns',
  CFBundlePackageType: 'APPL',
  CFBundleInfoDictionaryVersion: '6.0',
  CFBundleShortVersionString: version,
  CFBundleVersion: version,
  CFBundleDevelopmentRegion: 'en',
  CFBundleLocalizations: LANGUAGES,
  CFBundleDocumentTypes: mac.fileAssociations.map(({ ext, name, role, rank }) => ({
    CFBundleTypeExtensions: [ext],
    CFBundleTypeIconFile: 'icon.icns',
    CFBundleTypeName: name,
    CFBundleTypeRole: role,
    LSHandlerRank: rank
  })),
  CFBundleURLTypes: protocols.map(({ name, schemes }) => ({
    CFBundleTypeRole: 'Editor',
    CFBundleURLName: name,
    CFBundleURLSchemes: schemes
  })),
  LSApplicationCategoryType: 'public.app-category.developer-tools',
  LSMinimumSystemVersion: mac.minimumSystemVersion,
  // Allow localhost/LAN media and local preview rendering.
  NSAppTransportSecurity: { NSAllowsArbitraryLoads: true, NSAllowsLocalNetworking: true },
  NSHighResolutionCapable: true,
  NSSupportsAutomaticGraphicsSwitching: true,
  ...mac.extendInfo
})

export function bundle(app, { binary = appBinary('release') } = {}) {
  const { productName, executableName, mac } = MANIFEST
  const parent = path.dirname(app)
  const staging = path.join(parent, `.${path.basename(app)}.staging`)
  const backup = path.join(parent, `.${path.basename(app)}.old`)
  const contents = path.join(staging, 'Contents')
  const resources = path.join(contents, 'Resources')
  rmSync(staging, { recursive: true, force: true })
  rmSync(backup, { recursive: true, force: true })
  mkdirSync(path.join(contents, 'MacOS'), { recursive: true })
  mkdirSync(resources)
  for (const lang of ['en', 'zh-Hans']) {
    mkdirSync(path.join(resources, `${lang}.lproj`), { recursive: true })
  }
  // 同一块 APFS 磁盘上的副本不额外占空间。
  const mode = constants.COPYFILE_FICLONE
  const hostOut = path.join(resources, 'interface/host')
  mkdirSync(hostOut, { recursive: true })
  cpSync(inRoot('out/host/vendor'), path.join(hostOut, 'vendor'), { recursive: true, mode })
  cpSync(inRoot('out/plugins'), path.join(resources, 'interface/plugins'), {
    recursive: true,
    mode
  })
  copyFileSync(inRoot('LICENSE'), path.join(resources, 'LICENSE'), mode)
  copyFileSync(inRoot(mac.icon), path.join(resources, 'icon.icns'), mode)
  copyFileSync(binary, path.join(contents, 'MacOS', executableName), mode)
  const infoFile = path.join(contents, 'Info.plist')
  writeFileSync(infoFile, JSON.stringify(info(MANIFEST)))
  execFileSync('/usr/bin/plutil', ['-convert', 'xml1', infoFile])
  writeFileSync(path.join(contents, 'PkgInfo'), 'APPL????')
  const entitlements = inRoot(mac.entitlements)
  const sign = ['--force', '--sign', '-', '--entitlements', entitlements, staging]
  execFileSync('/usr/bin/codesign', sign, { stdio: ['ignore', 'inherit', 'pipe'] })
  execFileSync('/usr/bin/codesign', ['--verify', '--strict', staging], { stdio: 'inherit' })
  // 原子替换，避免打包中途报错或覆盖正在运行的 .app 时把旧包删空。
  if (existsSync(app)) {
    renameSync(app, backup)
  }
  try {
    renameSync(staging, app)
  } catch (error) {
    if (existsSync(backup) && !existsSync(app)) {
      renameSync(backup, app)
    }
    throw error
  }
  rmSync(backup, { recursive: true, force: true })
  const size = execFileSync('du', ['-sm', app], { encoding: 'utf8' }).split('\t')[0]
  console.log(`已组装 ${productName} ${version}，${size} MB`)
}

function dirSizeBytes(dir) {
  let total = 0
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      total += dirSizeBytes(full)
    } else if (entry.isFile()) {
      total += statSync(full).size
    }
  }
  return total
}

/** 组装 Windows 绿色便携版目录（dist/GuguGaga-win64/）。 */
export function bundleWin(dir, { binary = appBinary('release') } = {}) {
  const resources = path.join(dir, 'resources')
  const hostOut = path.join(resources, 'interface', 'host')
  rmSync(dir, { recursive: true, force: true })
  mkdirSync(hostOut, { recursive: true })
  for (const item of ['vendor', 'surface.html', 'surface.js']) {
    cpSync(inRoot('out/host', item), path.join(hostOut, item), { recursive: true })
  }
  cpSync(inRoot('out/plugins'), path.join(resources, 'interface', 'plugins'), {
    recursive: true
  })
  copyFileSync(inRoot('LICENSE'), path.join(dir, 'LICENSE'))
  copyFileSync(binary, path.join(dir, 'GuguGaga.exe'))
  const mb = (dirSizeBytes(dir) / (1024 * 1024)).toFixed(1)
  console.log(`已组装 咕咕嘎嘎 ${version} (Windows 便携版)，${mb} MB`)
}

/** 将 Windows 便携版目录压缩成 zip。 */
export function zipWin(dir, zipPath) {
  rmSync(zipPath, { force: true })
  const parent = path.dirname(dir)
  const folder = path.basename(dir)
  execFileSync('tar', ['-a', '-cf', zipPath, '-C', parent, folder], { stdio: 'inherit' })
  const mb = (statSync(zipPath).size / (1024 * 1024)).toFixed(1)
  console.log(`已压缩 ${path.basename(zipPath)}，${mb} MB`)
}
