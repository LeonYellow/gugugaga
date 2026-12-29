// Harness check: keep AI tool pointer files, docs, and formatting in sync.
import { existsSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { fail, git, gitOk, inRoot, pnpm, read, run } from './common.mjs'

const SKILLS = '.agents/skills'
const POINTERS = { 'CLAUDE.md': '@AGENTS.md\n', 'GEMINI.md': '@AGENTS.md\n' }

function skills() {
  return readdirSync(inRoot(SKILLS))
    .filter((name) => name.startsWith('gugugaga-'))
    .map((name) => {
      const file = `${SKILLS}/${name}/SKILL.md`
      const header = read(file).match(/^---\r?\n([\s\S]*?)\r?\n---/)?.[1] ?? ''
      const field = (key) => header.match(new RegExp(`^${key}: (.+)$`, 'm'))?.[1]?.trim()
      return { dir: name, file, name: field('name'), description: field('description') }
    })
}

/** Claude Code only reads .claude/skills, so write tiny pointer files there. */
function pointerFiles() {
  const files = { ...POINTERS }
  for (const skill of skills()) {
    files[`.claude/skills/${skill.dir}/SKILL.md`] =
      `---\nname: ${skill.name}\ndescription: ${skill.description}\n---\n\nRead and follow \`${skill.file}\`.\n`
  }
  return files
}

export function writePointers() {
  for (const [file, text] of Object.entries(pointerFiles())) {
    mkdirSync(path.dirname(inRoot(file)), { recursive: true })
    writeFileSync(inRoot(file), text)
  }
  console.log('已生成各工具的入口文件')
}

export function harnessProblems() {
  const problems = []
  const agents = read('AGENTS.md')
  const section = agents.match(/<!-- gugugaga:start -->([\s\S]*?)<!-- gugugaga:end -->/)?.[1]
  if (!section) {
    problems.push('AGENTS.md 缺少 gugugaga 一节（gugugaga:start / gugugaga:end）')
  } else if (section.split('\n').length > 70) {
    problems.push('AGENTS.md 的 gugugaga 一节超过 70 行，请精简')
  }
  if (Buffer.byteLength(agents) > 24_000) {
    problems.push('AGENTS.md 超过 24 KB，Antigravity 会截断它')
  }
  if (read('gugugaga/STATUS.md').split('\n').length > 80) {
    problems.push('gugugaga/STATUS.md 超过 80 行，请删掉已完成的内容')
  }
  for (const skill of skills()) {
    if (skill.name !== skill.dir || !skill.description || skill.description.length > 1024) {
      problems.push(`${skill.file} 的 name 必须等于目录名，description 必填且不超过 1024 字`)
    }
    if (!section?.includes(skill.file)) {
      problems.push(`AGENTS.md 的 gugugaga 一节没有列出 ${skill.file}`)
    }
  }
  for (const [file, text] of Object.entries(pointerFiles())) {
    if (!existsSync(inRoot(file)) || read(file) !== text) {
      problems.push(`${file} 过期，运行：node gugugaga/gugugaga.mjs harness`)
    }
  }
  return problems
}

function changedFiles() {
  const ref = gitOk('merge-base', 'origin/main', 'HEAD')
    ? 'origin/main'
    : gitOk('rev-parse', '--verify', 'HEAD')
      ? 'HEAD'
      : null
  const tracked = ref ? git('diff', '--name-only', '--diff-filter=ACMR', ref) : git('ls-files')
  const untracked = git('ls-files', '--others', '--exclude-standard')
  return [...new Set([...tracked.split('\n'), ...untracked.split('\n')])].filter(
    (file) => file && !/^native\/(?:[^/]+\/)?target\//.test(file) && existsSync(inRoot(file))
  )
}

function runChunks(files, runner) {
  let chunk = []
  let length = 0
  for (const file of files) {
    if (chunk.length > 0 && length + file.length + 1 > 24_000) {
      runner(chunk)
      chunk = []
      length = 0
    }
    chunk.push(file)
    length += file.length + 1
  }
  if (chunk.length > 0) {
    runner(chunk)
  }
}

export function check(args) {
  const problems = harnessProblems()
  if (problems.length > 0) {
    fail(problems.join('\n✗ '))
  }
  console.log('✓ harness 自检通过')
  if (args.includes('--quick')) {
    return
  }
  const files = changedFiles()
  const formatted = files.filter((file) => /\.(?:[cm]?[jt]sx?|json|html|css|md)$/.test(file))
  const linted = files.filter((file) => /\.(?:[cm]?[jt]sx?)$/.test(file))
  const rust = files.some((file) => file.endsWith('.rs'))
  runChunks(formatted, (chunk) =>
    pnpm('exec', 'oxfmt', '--check', '--no-error-on-unmatched-pattern', ...chunk)
  )
  runChunks(linted, (chunk) =>
    pnpm('exec', 'oxlint', '--quiet', '--no-error-on-unmatched-pattern', ...chunk)
  )
  if (rust) {
    run('cargo', ['fmt', '--check', '--manifest-path', 'native/Cargo.toml', '--all'])
  }
  console.log(
    `✓ 检查通过（格式 ${formatted.length} / lint ${linted.length}${rust ? ' / rustfmt' : ''}）`
  )
}
