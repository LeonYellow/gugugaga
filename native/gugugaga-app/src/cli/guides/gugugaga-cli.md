# The `gugugaga` command

It works on the GuguGaga app that is running: its workspaces, terminals and agents. Use it
when those matter; for everything else use ordinary shell tools. `gugugaga help` lists every command,
`gugugaga <command> --help` its flags. Add `--json` to read results with a program.

## Workspaces

A workspace is a git worktree with a branch of its own, or a plain folder. Commands are about the one you
run them in, unless you pass `--worktree` with `id:<id>`, `path:<folder>`, `branch:<branch>` or
`name:<name>`.

```
gugugaga worktree list
gugugaga worktree create --name fix-login
gugugaga worktree set --comment 'Reproduced; writing the fix' --workspace-status in-progress
gugugaga worktree rm --worktree branch:fix-login
```

- Keep your workspace's comment short and true: after a cause is found, a fix, a check, or when you are stuck.
- `worktree rm` ends the agents in it. When it refuses because of work that is not committed, tell the
  user; `--force` throws that work away.

## Terminals

```
gugugaga terminal create --command 'npm run dev' --title server
gugugaga terminal read term_… --lines 100
gugugaga terminal send term_… --text 'npm test' --enter
gugugaga terminal wait term_… --for text --text 'Listening' --timeout-ms 30000
```

- `create` prints the handle; keep it. `read --screen` shows only what is on the screen, which is what you
  want for programs that redraw it.
- Type only into terminals you opened. Talk to agents with `gugugaga agent send`, never by typing, and
  never answer another agent's permission question: that is the user's to answer.

## Other agents & structured chats

`gugugaga skills get orchestration` explains how to start agents or structured chat sessions, read cold chat
history without waking processes, fork sessions into isolated worktrees, wait for completion and hand work over.

## Showing things to the user

`gugugaga file open <path> --line <n>` opens a file in the editor, `gugugaga terminal focus <handle>` a
terminal. Both change what the user sees, so do it only when they asked.

## When something fails

Messages start with a code, such as `terminal_not_found: …`, and say what to do. `runtime_unavailable` means
the app is not running, or is just starting: wait a few seconds and try again. Before you repeat a command
that changes something, look whether it already did.
