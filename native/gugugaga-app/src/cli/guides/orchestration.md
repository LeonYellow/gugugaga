# Working with other agents

Start another agent when the user asks for one, when work should go on in a workspace of its own, or when
several independent parts can be done at once. Small searches and edits are faster done by yourself.

```
gugugaga agent installed
gugugaga agent launch --agent codex --name fix-login --prompt '…' --report
gugugaga agent list
gugugaga agent show <id>
gugugaga agent send <id> 'Also cover the empty password.'
gugugaga agent wait --ids <id1,id2> [--any] --timeout-ms 600000
gugugaga agent stop <id>

gugugaga chat list [--query 'login']
gugugaga chat read <chat-id> --limit 40
gugugaga chat create --agent codex --prompt '…' [--new-worktree fix-auth] --report
gugugaga chat fork <chat-id> [--new-worktree alt-approach --carry-changes] --prompt '…'
gugugaga chat send <chat-id> 'Follow-up instruction'
gugugaga chat wait --ids <id1,id2> [--any]
gugugaga chat open <chat-id>
```

- `chat list` and `chat read` inspect any live or cold structured chat directly from disk without spawning or waking its agent process. Only pass flat `<chat-id>` identifiers returned by `chat list` or `chat create`.
- `chat fork --new-worktree <name> --carry-changes` branches off an existing chat into an isolated worktree while carrying over staged, unstaged, and untracked changes without touching the original folder.
- `--name` (or `--new-worktree`) makes a new workspace with a branch for the agent. Without it the agent works in yours, so give it files you do not touch yourself.
- `--report` lets the app tell you when the agent finishes its turn or waits for an answer: you get a
  message that starts with `[GuguGaga]`. So start everything that can run at the same time, then end
  your turn. Do not poll. Use `agent wait` only when you have to go on in the same turn.
- Without `--report` you hand the work over: say so to the user, and do not wait.
- The prompt has to stand on its own: the goal, the files, what must not change, how to check the result,
  and what to answer. Put long text in a file and pass `--prompt-file <path>`.
- Start at most about four at once. Pass `--model` only when the user named one.
- `send` reaches an agent at once when it is idle, and otherwise when its turn ends.
- When an agent waits for an answer (`state=waiting`), tell the user, unless your task gives you the answer.
  Never approve its permission questions.
- When they are done, check what they changed yourself before you report: `git -C <folder> diff`. Say what
  was done, what was checked, and what is still open.
