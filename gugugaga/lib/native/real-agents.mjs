// 自动测试用的是这台电脑上真的 Agent，会花一点额度，所以挑便宜的模型、说很短的话。
// 它们只在 PLACE 里干活；测完把各家 CLI 里留下的测试会话清掉，别的会话一概不碰。
import { execFileSync, spawnSync } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync
} from 'node:fs'
import { homedir } from 'node:os'
import path from 'node:path'
import { deflateSync, crc32 } from 'node:zlib'

mkdirSync('/tmp/ts-real', { recursive: true })
export const PLACE = realpathSync('/tmp/ts-real')

/** 最省的一句话。 */
export const SHORT = '只回答两个字：收到'

const home = (...parts) => path.join(homedir(), ...parts)
const list = (folder) => (existsSync(folder) ? readdirSync(folder) : [])
const text = (file) => (existsSync(file) ? readFileSync(file, 'utf8') : '')

/** 一个有一次提交的新仓库。文件夹是固定的，各家 CLI 只需要认识它一次。 */
export function repository(name) {
  const at = path.join(PLACE, name)
  for (const old of [at, path.join(PLACE, 'workspaces', name)]) {
    rmSync(old, { recursive: true, force: true })
  }
  mkdirSync(path.join(at, 'src'), { recursive: true })
  const git = (...args) =>
    execFileSync('git', ['-c', 'user.name=demo', '-c', 'user.email=demo@localhost', ...args], {
      cwd: at
    })
  git('init', '-q', '-b', 'main')
  writeFileSync(path.join(at, 'README.md'), '# 天气小工具\n\n查今天的天气。\n')
  writeFileSync(path.join(at, 'src/main.rs'), 'fn main() {}\n')
  git('add', '-A')
  git('commit', '-qm', 'first')
  return at
}

/** 一张纯色的 PNG，问得出颜色就说明图片真的送到了。 */
export function redPicture(file, side = 64) {
  const [width, height] = [side, side]
  const part = (name, data) => {
    const body = Buffer.concat([Buffer.from(name), data])
    const [size, sum] = [Buffer.alloc(4), Buffer.alloc(4)]
    size.writeUInt32BE(data.length)
    sum.writeUInt32BE(crc32(body))
    return Buffer.concat([size, body, sum])
  }
  const head = Buffer.alloc(13)
  head.writeUInt32BE(width, 0)
  head.writeUInt32BE(height, 4)
  head.set([8, 2, 0, 0, 0], 8)
  const line = Buffer.from([0, ...Array.from({ length: width }, () => [220, 20, 20]).flat()])
  const pixels = deflateSync(Buffer.concat(Array.from({ length: height }, () => line)))
  const start = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
  writeFileSync(
    file,
    Buffer.concat([start, part('IHDR', head), part('IDAT', pixels), part('IEND', Buffer.alloc(0))])
  )
  return file
}

/** 应用记下的会话编号。要在应用的数据文件夹删掉之前读。 */
export function sessionsIn(folder) {
  const known = text(path.join(folder, 'data/state/chats.json'))
  const ids = known.match(/"(?:session|resume)":\s*"[^"]+"/g) ?? []
  return ids.map((it) => it.split('"').at(-2))
}

function forgetClaude(sessions) {
  const slug = PLACE.replaceAll(/[^A-Za-z0-9]/g, '-')
  // Bot 在应用的临时文件夹里干活，别的测试可能同时在跑，所以按会话编号认。
  const isBot = (name) =>
    /^-(private-)?tmp-ts-shot-\w+--gugugaga-bots-/.test(name) &&
    list(home('.claude/projects', name)).some((it) => sessions.includes(path.parse(it).name))
  for (const name of list(home('.claude/projects'))) {
    if (name === slug || name.startsWith(`${slug}-`) || isBot(name)) {
      rmSync(home('.claude/projects', name), { recursive: true, force: true })
    }
  }
}

function forgetCodex() {
  const [today, yesterday] = [0, 1].map((ago) => new Date(Date.now() - ago * 86_400_000))
  for (const day of [today, yesterday]) {
    const parts = [day.getFullYear(), day.getMonth() + 1, day.getDate()]
    const folder = home('.codex/sessions', ...parts.map((it) => String(it).padStart(2, '0')))
    for (const name of list(folder).filter((it) => it.endsWith('.jsonl'))) {
      const first = text(path.join(folder, name)).split('\n', 1)[0]
      if (first.includes(`"cwd":"${PLACE}/`)) {
        rmSync(path.join(folder, name), { force: true })
      }
    }
  }
  // Codex 会把干活的文件夹记成可信的。
  const config = home('.codex/config.toml')
  const before = text(config)
  const own = `\\[projects\\."${PLACE}/[^"]*"\\]\\ntrust_level = "trusted"\\n+`
  const after = before.replaceAll(new RegExp(own, 'g'), '')
  if (after !== before) {
    writeFileSync(config, after)
  }
}

function forgetAntigravity(sessions) {
  const own = home('.gemini/antigravity-cli')
  for (const id of sessions.filter((it) => /^[0-9a-f-]{36}$/.test(it))) {
    if (!existsSync(path.join(own, `conversations/${id}.db`))) {
      continue
    }
    for (const ending of ['.db', '.db-wal', '.db-shm']) {
      rmSync(path.join(own, `conversations/${id}${ending}`), { force: true })
    }
    rmSync(path.join(own, `implicit/${id}.pb`), { force: true })
    const summaries = path.join(own, 'conversation_summaries.db')
    const statement = `delete from conversation_summaries where conversation_id='${id}'`
    spawnSync('sqlite3', ['-cmd', '.timeout 3000', summaries, statement])
  }
}

/** 清掉这些测试在各家 CLI 里留下的会话。 */
export function forgetSessions(sessions) {
  forgetClaude(sessions)
  forgetCodex()
  forgetAntigravity(sessions)
  const opencode = home('.opencode/bin/opencode')
  for (const id of sessions.filter((it) => it.startsWith('ses_') && existsSync(opencode))) {
    spawnSync(opencode, ['session', 'delete', id])
  }
}
