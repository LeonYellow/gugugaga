# GuguGaga Harness

AI-tool-agnostic development harness for GuguGaga. All rules, commands, and checks are plain files and Node scripts with no vendor lock-in.

| File                           | Role                                        |
| ------------------------------ | ------------------------------------------- |
| `AGENTS.md` (`gugugaga` block) | Single source of truth for repository rules |
| `CLAUDE.md`, `GEMINI.md`       | Single-line pointers to `AGENTS.md`         |
| `.agents/skills/gugugaga-*`    | Skill bodies                                |
| `.claude/skills/gugugaga-*`    | Generated pointers for Claude Code          |
| `gugugaga/STATUS.md`           | Concise handoff notes across sessions       |
| `gugugaga/gugugaga.mjs`        | Unified command runner                      |
| `gugugaga/base.json`           | Pinned Node version                         |
| `.husky/pre-commit`            | Pre-commit harness check                    |

After updating rules or skills, run `node gugugaga/gugugaga.mjs harness` followed by `node gugugaga/gugugaga.mjs check --quick`.

## Tool Discovery

| Tool                                                           | Rules       | Skills           |
| -------------------------------------------------------------- | ----------- | ---------------- |
| Codex, opencode, Antigravity, Cursor, Copilot, Qwen, Droid, Pi | `AGENTS.md` | `.agents/skills` |
| Claude Code                                                    | `CLAUDE.md` | `.claude/skills` |
| Gemini CLI                                                     | `GEMINI.md` | `.agents/skills` |
