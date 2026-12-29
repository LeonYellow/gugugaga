// 设置里的两页：用量按假的对话记录算，技能按临时文件夹里的几个来。都不花额度。
import { execFileSync } from 'node:child_process'
import { mkdirSync, symlinkSync } from 'node:fs'
import path from 'node:path'
import { until, write } from './steps.mjs'

const DAY = 86_400_000
const lines = (all) => all.map((it) => JSON.stringify(it))

const varint = (v) => {
  const out = []
  let n = BigInt(v)
  while (n >= 0x80n) {
    out.push(Number((n & 0x7fn) | 0x80n))
    n >>= 7n
  }
  out.push(Number(n))
  return out
}
const tagBytes = (field, buf) => [...varint((field << 3) | 2), ...varint(buf.length), ...buf]
const tagVarint = (field, val) => [...varint(field << 3), ...varint(val)]
const toHex = (bytes) => Buffer.from(bytes).toString('hex')

/** 合成一个 Antigravity 对话库和一个 OpenCode SQLite 库，测试模型名清洗、按天统计和回退定价。 */
function extraUsageDbs(folder) {
  const nowMs = Date.now() - 60_000
  const nowSec = Math.floor(nowMs / 1000)
  const cwd = path.join(folder, 'shop')

  // Antigravity SQLite DB
  const agyDir = path.join(folder, '.gemini/antigravity-cli')
  const convDir = path.join(agyDir, 'conversations')
  mkdirSync(convDir, { recursive: true })
  const agyDb = path.join(convDir, 'cccccccc-0000-4000-8000-000000000001.db')
  const traj = tagBytes(1, tagBytes(1, Buffer.from(`file://${cwd}`)))
  const stepMeta = tagBytes(1, tagVarint(1, nowSec))
  const usageInner = [
    ...tagVarint(2, 20_000),
    ...tagVarint(3, 5_000),
    ...tagVarint(5, 25_000),
    ...tagVarint(9, 1_000)
  ]
  const f1 = [
    ...tagBytes(17, tagBytes(2, usageInner)),
    ...tagBytes(19, Buffer.from('claude-opus-5-5-high')),
    ...tagBytes(21, Buffer.from('Claude Opus 5.5 (High)'))
  ]
  const gm = [...tagBytes(2, varint(1)), ...tagBytes(1, f1)]
  execFileSync('/usr/bin/sqlite3', [
    agyDb,
    `CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB);
     CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);
     CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
     INSERT INTO trajectory_metadata_blob VALUES ('main', X'${toHex(traj)}');
     INSERT INTO steps VALUES (1, X'${toHex(stepMeta)}');
     INSERT INTO gen_metadata VALUES (0, X'${toHex(gm)}');`
  ])
  const sumDb = path.join(agyDir, 'conversation_summaries.db')
  execFileSync('/usr/bin/sqlite3', [
    sumDb,
    `CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT, workspace_uris TEXT, non_top_level INTEGER);
     INSERT INTO conversation_summaries VALUES ('cccccccc-0000-4000-8000-000000000001', 'AGY Demo', '["file://${cwd}"]', 0);`
  ])

  // OpenCode SQLite DB（session.model 是 JSON，cost 为 0，验证清洗与回退定价）
  const ocDir = path.join(folder, '.local/share/opencode')
  mkdirSync(ocDir, { recursive: true })
  const ocDb = path.join(ocDir, 'opencode.db')
  const modelJson = JSON.stringify({
    id: 'gpt-6-astra',
    providerID: 'mirasim-byok',
    variant: 'default'
  })
  const msgData = JSON.stringify({
    role: 'assistant',
    providerID: 'mirasim-byok',
    modelID: 'gpt-6-astra',
    time: { completed: nowMs },
    tokens: { input: 10_000, output: 2_000, reasoning: 0, cache: { read: 8_000, write: 0 } },
    cost: 0
  })
  execFileSync('/usr/bin/sqlite3', [
    ocDb,
    `CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, title TEXT, directory TEXT, model TEXT, time_created INTEGER, time_updated INTEGER, time_archived INTEGER, tokens_input INTEGER, tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER, tokens_cache_write INTEGER, cost REAL);
     CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
     INSERT INTO session VALUES ('oc-1', NULL, 'OC Demo', '${cwd}', '${modelJson}', ${nowMs}, ${nowMs}, NULL, 10000, 2000, 0, 8000, 0, 0);
     INSERT INTO message VALUES ('m-1', 'oc-1', ${nowMs}, ${nowMs}, '${msgData}');`
  ])
}

/** 过去几个月的记录：Claude 每三天一次（含一个跑 gpt-6.2-astra 的子智能体），Codex 每五天一次。 */
function transcripts(folder) {
  for (let ago = 0; ago < 150; ago += 1) {
    const at = new Date(Date.now() - ago * DAY - 60_000).toISOString()
    const id = String(ago).padStart(12, '0')
    const cwd = path.join(folder, 'shop')
    if (ago % 3 === 0) {
      const sessionId = `aaaaaaaa-0000-4000-8000-${id}`
      const usage = {
        input_tokens: 1000,
        output_tokens: 2000,
        cache_read_input_tokens: 90_000,
        cache_creation_input_tokens: 7000
      }
      const said = { id: `m${ago}`, role: 'assistant', content: [{ type: 'text', text: 'ok' }] }
      const row = { cwd, sessionId, timestamp: at }
      write(folder, {
        [`.claude/projects/-shop/${sessionId}.jsonl`]: lines([
          { ...row, type: 'user', message: { role: 'user', content: 'hi' } },
          {
            ...row,
            type: 'assistant',
            requestId: `r${ago}`,
            message: { ...said, model: 'claude-opus-5-6', usage }
          }
        ])
      })
      if (ago === 0) {
        write(folder, {
          [`.claude/projects/-shop/${sessionId}/subagents/agent-sub1.jsonl`]: lines([
            {
              ...row,
              type: 'assistant',
              isSidechain: true,
              requestId: 'r-sub',
              message: {
                id: 'm-sub',
                role: 'assistant',
                model: 'gpt-6.2-astra',
                content: [{ type: 'text', text: 'sub' }],
                usage: {
                  input_tokens: 10_000,
                  output_tokens: 5_000,
                  cache_read_input_tokens: 5_000,
                  cache_creation_input_tokens: 0
                }
              }
            }
          ])
        })
      }
    }
    if (ago % 5 === 0) {
      const spent = {
        input_tokens: 50_000,
        cached_input_tokens: 40_000,
        output_tokens: 5000,
        reasoning_output_tokens: 2000,
        total_tokens: 55_000
      }
      const event = (type, payload) => ({ timestamp: at, type, payload })
      const session = `bbbbbbbb-0000-4000-8000-${id}`
      const place = `.codex/sessions/${at.slice(0, 10).replaceAll('-', '/')}`
      write(folder, {
        [`${place}/rollout-${at.slice(0, 19).replaceAll(':', '-')}-${session}.jsonl`]: lines([
          event('session_meta', { id: session, cwd, source: 'cli' }),
          event('turn_context', { cwd, model: 'gpt-5-codex' }),
          event('event_msg', {
            type: 'token_count',
            info: { total_token_usage: spent, last_token_usage: spent }
          })
        ])
      })
    }
  }
  extraUsageDbs(folder)
}

const page = async ({ act, tree }, name, sign) => {
  await until(tree, (seen) => seen.includes('project Home'), '侧栏')
  await act({ press: 'cmd+,' })
  await act({ click: name })
  await until(tree, (seen) => seen.includes(sign), name, 15)
}

export async function usageFlow(app, did) {
  const { act, tree, folder } = app
  const see = (wanted, what, seconds = 15) =>
    until(
      tree,
      typeof wanted === 'string' ? (seen) => seen.includes(wanted) : wanted,
      what ?? String(wanted),
      seconds
    )
  transcripts(folder)
  await page(app, '用量', '[usage weeks]')
  // 30 天里 Claude 10 次（1.0M）+ 子智能体 20K、Codex 6 次（330K）、Antigravity 1 次（50K）、OpenCode 1 次（20K）。
  const figure = (seen, name) =>
    seen.match(new RegExp(`\\[figure ${name}[^\\]]*\\][^\\n]*\\n[^\\n]*\\n\\s*text (\\S+)`))?.[1]
  await see((seen) => figure(seen, 'Token') === '1.4M' && figure(seen, '会话') === '18', '总数')
  await act({ click: '智能体: Claude' })
  await see(
    (seen) =>
      figure(seen, 'Token') === '1.0M' &&
      figure(seen, '会话') === '10' &&
      seen.includes('[usage gpt-6.2-astra]'),
    'Claude 含子智能体且不虚增会话数'
  )
  await act({ click: '智能体: Codex' })
  await see(
    (seen) => figure(seen, 'Token') === '330K' && figure(seen, '会话') === '6',
    '只看 Codex'
  )
  await see((seen) => figure(seen, '来自缓存') === '80%', '缓存的比例')
  await act({ click: '智能体: Antigravity' })
  await see(
    (seen) =>
      figure(seen, 'Token') === '50.0K' &&
      figure(seen, '会话') === '1' &&
      figure(seen, '估算费用') !== '—' &&
      seen.includes('[usage Claude Opus 5.5]'),
    'Antigravity 统计与计价'
  )
  await act({ click: '智能体: OpenCode' })
  await see(
    (seen) =>
      figure(seen, 'Token') === '20.0K' &&
      figure(seen, '会话') === '1' &&
      figure(seen, '估算费用') !== '—' &&
      seen.includes('[usage mirasim-byok/gpt-6-astra]') &&
      !seen.includes('providerID'),
    'OpenCode 模型名清洗与回退定价'
  )
  await act({ click: '智能体: 全部' })
  await act({ menu: '时间', choose: '全部时间' })
  await see((seen) => seen.includes('每周的 Token') && figure(seen, '会话') === '82', '全部时间')
  did('用量按天、按周算，覆盖四家且能只看一家')
  await see((seen) => /\[session aaaaaaaa/.test(seen), '最近的会话')
  await act({ scroll: 'settings page', y: 6000 })
  await act({ click: 'read Codex' })
  await see('不读取', '不读 Codex')
  await act({ scroll: 'settings page', y: -6000 })
  await see((seen) => figure(seen, '会话') === '52', '只剩其余三家的')
  did('能选不读哪一家的对话记录')
}

export async function skillsFlow(app, did) {
  const { act, tree, folder } = app
  const see = (wanted, what) => until(tree, wanted, what)
  const skill = (name, about) => ({
    [`${name}/SKILL.md`]: ['---', `name: ${path.basename(name)}`, `description: ${about}`, '---']
  })
  write(folder, skill('.claude/skills/review', '看改动里的问题'))
  write(folder, skill('.agents/skills/release', '发布新版本'))
  write(folder, skill('.codex/skills/tidy', '整理代码'))
  // 同一个技能，两家都有。
  mkdirSync(path.join(folder, '.claude/skills'), { recursive: true })
  symlinkSync(path.join(folder, '.codex/skills/tidy'), path.join(folder, '.claude/skills/tidy'))
  await page(app, '技能', '[skill review]')
  const shown = (seen) =>
    [...seen.matchAll(/group \[skill (?!folders)(\w+)\]/g)].map((it) => it[1]).toSorted()
  await act({ menu: '按智能体筛选', choose: 'Claude  2' })
  await see((seen) => shown(seen).join() === 'review,tidy', '只看 Claude 的')
  await act({ menu: '按智能体筛选', choose: '共享的（.agents）  1' })
  await see((seen) => shown(seen).join() === 'release', '共享的')
  await act({ menu: '按智能体筛选', choose: '所有智能体' })
  await act({ click: 'skill tidy' })
  await see((seen) => /skills\/tidy\/SKILL\.md/.test(seen), '点开看全部')
  await act({ click: 'skill folders' })
  await see((seen) => /\[row [^\]]*claude[^\]]*\][^]*?text 2 个/i.test(seen), '每个文件夹有几个')
  did('技能按智能体筛选，点开看全部，文件夹里有几个也写着')
}
