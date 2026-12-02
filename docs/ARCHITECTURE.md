# Codly — architecture (v0.1 vertical slice)

Codly is a local-first macOS app that runs a team of coding agents — the Claude Code, Codex,
Gemini CLI and OpenCode you already have installed and signed in to — under one supervisor,
in isolated git worktrees, with two synchronized views of the same truth: a **Workspace**
(chat, timeline, board, dependency graph, diffs, terminal, inspector) and a **World** (an
animated three.js office where every motion is a real event).

Research behind every decision: `docs/research/` (8 reports, `CRITIQUE.md`, the
consolidated decision list, and four documents of Claude Code 2.1.311 recordings,
`cli-claude-stream-json-2.1.311*.md`) and `docs/research/munder/` (a source-level teardown of
Munder Difflin). Fixtures captured from the real CLIs: `docs/research/fixtures/` (the Claude Code 2.1.311
recordings in `fixtures/claude-2.1.311/`, with the scripts that made them in
`docs/research/drivers/claude-stream-json/`).

## 1. Decisions in one table

| Area | Decision | Why (evidence) |
|---|---|---|
| Shell | Tauri 2.12 + Svelte 5 + Vite 8, no SvelteKit | fine-grained updates for streaming; ~10× smaller than Electron; tauri-stack §6 |
| Core | `codly-core` crate, **no Tauri dependency** | testable with `cargo test`, daemon-ready |
| Claude Code | `claude -p --input-format stream-json --output-format stream-json` + the stdin **control protocol** (`can_use_tool` approvals, `interrupt`) | the protocol both official SDKs use; Anthropic's 2026-10-07 note: `claude -p` still draws on your plan; cli-claude-codex §2 |
| Codex | one private `codex app-server` (JSON-RPC over stdio), one thread per agent | live command output, real approvals, `turn/diff`, rate limits; §3.3 |
| Gemini, OpenCode, Cursor, Copilot | **ACP** client (own tokio transport, schema types) | one adapter for the long tail; cli-others-acp §11 |
| Inter-agent context | **Codly MCP server** given to every agent (`codly_*` tools) + a supervisor **blackboard** | typed, validated, auditable; Munder's file mailboxes and typed PTY nudges were its most fragile part (coordination.md §9) |
| Supervisor | the **Lead**: a real CLI agent (read-only) that chats with you and submits plans through `codly_submit_plan`; Codly enforces the DAG, scopes, leases, gates | Munder's supervisor rules were prompt-only and unenforced |
| Isolation | one git worktree + branch per task, branched from the plan's integration branch; **Codly commits**, agents never do | Codex sandbox makes `.git` read-only (CRITIQUE W2) |
| Merge | serial merge queue into `codly/<plan>/integration`, `git merge-tree` pre-check; Codly merges into the user's branch and pushes it only when the user presses the button; a pull request (`gh`) is opened the same way | agents-backend §6.8 |
| Storage | one SQLite (rusqlite bundled, WAL); `event` table is the source of truth; raw provider lines in `runs/<id>/raw.ndjson`, deleted 30 days after the run's last line (Settings → Storage) | replayable timeline and world |
| Retrieval | per-repo FTS5 over paths, regex symbols and contextual 60-line chunks (path + enclosing symbols prefixed) → RRF → agreement confidence → **pointer pack** (≤ 1.2k tokens) + `codly_search` | commit-replay Hit@5 0.66–0.84 on 4 real repos vs 0.25–0.32 naive grep on 3 of them (0.69 on pi-mono); `examples/bench_localize.rs` |
| Memory | scoped memories (global / project = shared, agent = private, task), FTS5; temporal knowledge triples, many derived from real events | the user's "shared + single memory, triplets, RAG" |
| World | three.js (`src/office/`: engine, reducer, sims, traits, breakroom); characters and the building are drawn in code, furniture models and sounds are third-party CC0 / CC BY assets (`public/furniture`, `public/audio`, credits in each folder); A*, DOM text overlay; frames on demand: about 30 fps while the World is on screen (agents breathe and take breaks), none when nothing moves (Reduce Motion) | design-world §9; Munder's PixiJS floor never idles and ships non-redistributable LimeZu tiles |
| Approvals | one broker: Codly rules first (balanced / strict / autonomous / full access), then you; choices are exactly what the provider offered | CRITIQUE D6 |

## 2. Processes

```
Codly.app (Tauri, one process)
├─ webview: Svelte UI ── commands ──► src-tauri ──► codly-core (tokio)
│                ◄── one ordered Channel of event batches (≈30 Hz, coalesced)
└─ codly-core
   ├─ store (SQLite WAL)          ├─ index (FTS5, per repo)     ├─ pty (portable-pty terminals)
   ├─ orchestrator: Lead, planner, scheduler, gates, merge queue, approval broker
   ├─ mcp server (Unix socket 0600, per-run tokens)
   └─ adapters (one actor per agent run)
        ├─ claude -p … stream-json   (one process per agent)
        ├─ codex app-server          (one process, N threads)
        └─ gemini --acp / opencode acp / cursor-agent acp / copilot --acp
             └─ each agent launches `<Codly exe> mcp` (stdio MCP bridge → Unix socket)
```

`codly serve` (src-tauri/src/web.rs) is the same process with its window hidden and an HTTP
server on 127.0.0.1: `POST /api/cmd/<name>` runs a command through Tauri's own IPC dispatch on
that window (same handlers, same ACL), and the two Channels become server-sent events
(`/api/events` for the UI bus, `/api/pty/<id>` for a terminal). A token, printed in the link
and kept in the data dir, is traded once for an HttpOnly cookie. Pages carry the window's
content security policy and `nosniff`, no-referrer and no-framing headers. Another `--host` is
refused without `--allow-remote` (plain HTTP, and a page can open a terminal); a served-to-the-
network run gets a token of its own that is never kept. An app that is already open serves for
a second `codly serve`, but not to the network: nobody would see the link it prints.

`/api/voice/ws` is passed
through to an optional voice relay on the same machine (`voice/relay.py`, OpenAI Realtime);
when none listens, `codly serve` runs `voice/start.sh` of the checkout it was built from, once
(a lock keeps two calls from starting two), and waits up to 20 s for it. An installed app has no
`voice/`, so its call fails with "the voice relay is not running". The relay takes a call
only from `codly serve`: it must carry the token the relay wrote for this user at its start
(`~/.config/codly/voice-<port>.token`) and no browser `Origin`.

Logs go to stdout and to `<data dir>/logs/codly.log` (src-tauri/src/logging.rs: 5 MB, one older
file kept; a panic hook writes the place and backtrace). Settings → Troubleshooting builds a
report from the shell side (src-tauri/src/diagnostics.rs), so it works when the core did not
start, and scrubs tokens, keys, emails and paths under the home folder from it (repository and
agent names stay). The file takes debug lines from Codly's own crates only (`CODLY_LOG=debug`):
a library's debug output stays on stdout.

Native notifications come from the shell (src-tauri/src/notify.rs), not the webview, which may
be suspended while hidden. `Notifier::notice` turns an event into a notice of one of eight
kinds (needs your approval, asks you a question, plan finished, plan failed or stuck, task
blocked or failed, agent stalled or held back, budget reached, a solo agent's work ready to
merge); each thing is told once. Notices of one kind within 3 s show as one notification.
Settings → Notifications (`Settings.notifications`) has a switch per kind and "only when Codly
is not in front" (on by default). The notification plugin reports no click on the desktop, so
a click is read from its effect: when the window comes to the front within 8 s of a
notification shown behind it (about as long as its banner is on screen), the shell sends
`open-notice` and the UI opens what the notification names (src/lib/state/openNotice.ts). That
is a guess, so the UI never switches office on it: for another office it shows a toast whose
Review goes there.

Long runs. Agents are children of the app, so they stop when it quits or the Mac sleeps. While
work is under way (`Core::activity`: an agent in a turn, a gate, a plan that goes on by itself;
not work that waits for you: an approval, a paused worker, a budget that is used up) the shell
holds `/usr/bin/caffeinate -i -w <pid>` (src-tauri/src/awake.rs, Settings → Long
runs, on by default): no idle sleep, and the helper ends with Codly; closing the lid still
sleeps. A quit you ask for while work is under way is questioned once (src-tauri/src/quit.rs,
same Settings section). At the next start, work that was under way when Codly closed does not
go on by itself (`orchestrator/resume.rs`, Settings → Long runs → "Resume work when Codly
opens": ask, always or never; ask is the default). Until your Resume the scheduler starts no
task, no plan runs its integration checks and no task is checked again; the app shows one
question (ask) or only the Resume work button (never). The tasks that wait are in the store:
a start you leave without an answer asks again for the same ones. The question counts the
tasks that still wait; once you cancelled them all and nothing else could start, the hold ends
by itself. A pause or a reached budget does not end it, in this run or at the next start: what
starts when they end still waits for Resume work. Each task that goes on gets a
"Resumed after restart" line in its history. A restart also keeps the fix and conflict rounds a
task has used (in the store), the files of a task that waits for your answer (while its
question is open), and what you were already told: the shell's notifier starts from the tasks
and plans that already stood (`Core::standing`).
After a restart a resumed worker's first prompt says what Codly sees in
its worktree: the branch, the uncommitted files, Codly's last commit and its last check. When an
agent's process is gone, what is left in its process group is ended (`proc::reap`). That is not
everything an agent started. Claude Code runs each shell command in a process group of its own
(recorded: docs/research/cli-claude-stream-json-2.1.311-part2.md §7), so a stop goes through the
CLI: Codly interrupts the turn (also with no turn running when a helper works in the
background: the interrupt ends every helper and starts no turn), has the CLI drop the messages
that still wait in it, asks it to stop the background commands it tracks (`stop_task`), and
closes its input only then (recorded with a helper and a command at once: cli-claude-stream-json-2.1.311-part5.md §5). With no
turn running the helpers get 1 s and the commands 2 s, so both steps end inside the 4 s the app
waits when it quits; a CLI that
does not exit gets SIGTERM, at which it ends those commands itself. Two things Codly cannot
end: a process that a command left behind with `&` (`npm run dev &`) is in no list of the CLI
and in no group Codly knows, so it runs on until it ends or you end it; and a background
command of a CLI that was killed outright (SIGKILL: an agent that did not stop within the time
Codly waits when it quits, or that ignored SIGTERM for 3 s).

Git calls have two limits (`git.rs`): 2 min for a status-sized call, 15 min for
a checkout, `add -A`, commit, merge or push; one that runs out of time is asked to stop before
it is killed, and the gate makes its commit or merge once more when the first try found a lock
file or ran out of time.

PATH: GUI apps get launchd's minimal PATH, so Codly captures the login shell env once
(`$SHELL -ilc '/usr/bin/env -0'`, 5 s timeout) and resolves each CLI on it at every spawn.
Child envs are scrubbed of variables that silently change billing or session behaviour
(`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `CLAUDE_CODE_*`…), unless the user turned on their own
API key for that vendor (`byok.rs`).

Credentials. Sign-in state comes from the CLI's own status command (`claude auth status`,
`codex login status`) or settings file (Gemini: sign-in method and email). Codly does not read the
CLIs' sign-in tokens, with one exception that is off by default: `Settings.read_claude_quota`
(Settings → Accounts, "Show Claude usage before an agent runs"). With it on, a refresh of the
accounts makes `quota.rs` read the Claude Code OAuth token (login Keychain, else the sign-in's
`.credentials.json`) and send it to `https://api.anthropic.com/api/oauth/usage`, as `/usage`
does. The token goes to curl on stdin and is not stored or logged. `detect_clis`, which the
onboarding polls, never does this. Keys the user gives Codly live in the Keychain: API keys
(`byok.rs`), the Groq key (`dictation.rs`), webhook secrets
(`inbound/secrets.rs`) and keys of agents' tool servers (`housekeeping/connections.rs`).

## 3. One event stream, two views

Every adapter normalizes its provider protocol into `EventKind` (`crates/codly-core/src/model.rs`,
mirrored to TypeScript in `src/lib/gen/`). The orchestrator adds domain events (task, plan,
decision, commit, verify, merge, memory, triple). Each event is persisted with a global id
(the UI cursor) and broadcast; streaming deltas are ephemeral (id 0). So is an agent's change
of activity or usage at each tool call: its row and the UI follow it, the log does not keep it.

- **Workspace**: chat threads (Lead + 1:1 per agent), per-agent timeline lanes, shared board +
  each agent's own todo list, task DAG, diffs, terminal, approvals inbox, inspector.
- **World** (`src/office/`): a pure reducer (`reducer.ts`) over the same events → per-agent activity →
  locomotion and poses in the three.js engine (`engine.ts`), plus `sims.ts` (needs, matchmaking),
  `traits.ts` and the break room. The building is the repo's **lot** (core `lot:{ws}`, `crate::lot`):
  walls, doors, windows, floor tiles and furniture as data; `layout.ts` finds the rooms and turns
  furniture with a job (desks, racks, shelves, the mailbox, archive cabinets) into stations. A
  repo's first lot is the Studio (`src/office/lots/studio.json`) if it has history, else the Garage.
  Honesty contract: an agent's work motion comes from a real event (≤ 250 ms from event to
  visible state) and every bubble has provenance. Ambient life is not an event: characters
  breathe and glance, and an idle agent takes breaks in the break room (`breakroom.ts`,
  `sims.ts`).
- **Inspector** (both views): what it's doing now and **why** — every fact carries a badge:
  Observed (CLI event), Inferred (Codly heuristic), Provided (Codly put it in context, with
  citations), Model-stated (the model's own words).

**The approval flow.** (1) The CLI asks: Claude Code sends a `can_use_tool` control request,
Codex a JSON-RPC request, an ACP agent `request_permission`. The adapter keeps the provider's
request id, makes a Codly approval id, adds the risks it knows (a sandbox override, a network
host) and emits `ApprovalRequested`. (2) `orchestrator/ingest.rs` stores and broadcasts the
event, so the card exists before anything is decided, and hands it to the broker. (3) The
broker denies at once when the agent's tools are blocked (`controls.rs` `control_deny`); else
it builds the policy context (mode, the trust you gave the agent as `outside.rs` limits it,
worktree, checkout, the Connections of the run) and runs `approvals::evaluate`, then the saved
rules (`approval_rules.rs` `with_saved_rules`). (4) An allow sends `allow_once` to the run,
emits `ApprovalResolved` by "policy" and writes an `approval_policy` decision; an ask writes
only a decision that says why. (5) The UI shows the card from the event (`ApprovalCard.svelte`)
and the shell a native notification (`notify.rs`). (6) Your answer goes through the
`resolve_approval` command to `workspace.rs` `resolve_approval`, which checks that the request
is still open and that the choice was offered, sends it to the run (or marks it expired when
the run is gone) and emits `ApprovalResolved` by "user"; the adapter turns it into the
provider's reply. "Always allow in this repo" saves a rule and answers the waiting requests it
covers.

## 4. Orchestration

```
you ─► Lead (read-only agent: Read/Grep/Glob + codly tools)
          │ codly_submit_plan {tasks: id, goal, acceptance, write_scope, depends_on, verify}
          ▼
       validate: schema, DAG (no cycles), overlapping write scopes → dependency edges,
                 collapse trivially-small plans to one task              → Decision rows
          ▼ (you click Run plan, or auto-run)
       integration branch codly/<plan>/integration + worktree
          ▼
       scheduler: deps merged ∧ scope lease free ∧ slots (3 total, 2 per account) → route
          ▼
       worker (worktree, branch codly/<plan>/<key>) ◄─ prompt = task brief + pointer pack
          │                                             + memory pack + dependency notes
          │ codly_submit_report (or a completed turn's end)
          ▼
       gate: Codly commits → runs verify → scope check → [reviewer, other vendor] → fix loop ≤ 2
          ▼
       merge queue (serial): merge-tree pre-check → merge → dependents become ready
          ▼
       plan done → Lead gets a status turn → summary to you → "Merge into <branch>" / keep branch
```

**Your branch stays yours.** A merge into your checkout is refused while you are in the middle
of your own merge, rebase or cherry-pick, and asks first when the checked-out branch is not the
one the plan started from. The last merge Codly made there can be taken back with "Undo merge"
(`git reset --keep` to the commit before it) while that loses nothing: the branch is still at
that merge commit, no remote branch has it, and no tracked file has uncommitted changes. The
merged work always stays on a branch: if its branch was deleted since, the undo puts it back.
Before a merge writes to the branch, Codly points `refs/codly/before-merge` at the commit the
branch is at; the ref stays until the next merge or the undo, so the branch as it was is on
record in the user's own repository also when Undo merge can no longer take the merge back.

**Try it before you merge.** A finished plan's card and a solo agent's Git tab have Run… and Open
in terminal (`preview.rs`). Run… runs a command the user typed, in the plan's integration worktree
or the solo agent's worktree, with the user's login environment and the worktree's
`CODLY_PORT_BASE`; the last command is kept per repo and shown again, never guessed, and each run
is a Decision. A task's worktree is refused: the gate commits everything in it. The command leads
its own process group, which ends on Stop, when the worktree is removed, when Codly quits, and
before a merge of that work commits anything (SIGTERM, then SIGKILL for what is left of the group
2 s later). Its output is kept in memory only. A crash of Codly leaves the command running.

Every routing, scheduling, gate and merge choice is written to the `decision` table and
emitted as an event, so "Why did Codex get this task?" always has an answer.

**Only a turn that completed is gated.** A worker turn that ends on an error or at its turn limit
is not finished work: Codly asks the same session to continue (after 15 s, then 60 s), and a third
failure in a row blocks the task with the error. If you resume the worker, or a turn that answers
a message completes, before that wait is over, the worker is asked to continue then: neither is
gated. A worker that crashes mid-turn, or that does not start, is started again after a wait (5 s,
then 30 s); its third failure in a row blocks the task, and so does, at once, a cause only you
can fix (a CLI that is not installed or not signed in). A turn the worker completes ends the row,
time does not. A session that ran out of context starts
again as a new session. A worker the circuit breaker constrains is paused
until you resume it (one you hold already reads why on your Resume); a breaker stop says so on the
task.

**Nothing is checked under work that still runs.** A worker can end its turn while a command it
started in the background still runs, or while a helper (a subagent) still works. The gate then
waits (`orchestrator/background.rs`): the task says what it waits for, and its checks start when
that work has ended. After 5 minutes Codly stops what still runs (Claude Code: `stop_task` for a
command, one interrupt for the helpers, which starts no turn), writes in the task's record what
it stopped and what it could not stop, and checks the work as it is, or first asks the worker
for its report when it gave none. The 5 minutes are one budget each time the worker hands in its work: a turn of
the worker in the middle (a test run that ended woke the CLI) does not start them again. They
are whole again when Codly sends the work back (a failed check, a file outside the scope, a
reviewer's request, a merge conflict), when you send it back from the diff, and for a retry of
the task. A worker that ended its turn
with no report is asked for one only after this wait, and the record of a stop says which comes
next: that question, or the checks. For Codex, a subagent that is still in a turn counts; that
part is built from the protocol's types and is not verified on a live run. Claude Code says its
whole list of background tasks at every change, and that list is the one record of this work
(`EventKind::BackgroundTasks`, with what left the list and how it ended): the gate waits on it,
and the agent sheet shows it, with Stop on a command. The sheet also shows the run's MCP
servers; a new run whose servers stand as the agent's last run recorded them writes no rows.

**No agent sits "running" without end.** A watchdog looks at every live run each 15 s. A turn that
gives no event for 10 minutes (60 with a tool call open that gives no sign of life;
`Settings.watchdog`) is flagged on its
task ("stalled: no output for 10 min") and you are notified. At twice that its turn is interrupted
and the agent is asked to continue, once. Silent for as long again, the run is stopped: a worker's
task goes back in line (blocked from its third start on), a Lead or a 1:1 agent resumes with your
next message. A turn that waits for your answer is not silent, and neither is a long command
under Claude Code: the CLI says every 30 s that the call still runs, and that counts as output.
That heartbeat is recorded for a command, a tool of an MCP server and the call that waits for a
helper. So a Claude run with only such calls open keeps the 10 minutes: a call that hangs is
noticed after 20 missed heartbeats, not after an hour. Any other open tool (WebFetch, WebSearch:
not recorded) and every other CLI keep the 60. A
worker that sits between turns
for 2 minutes on a task that still runs (you interrupted it) is flagged as idle; nothing is done
to it. Below that, each adapter gives Stop a limit: a turn that has not ended 8 s (Claude) or 15 s
(Codex, ACP agents) after the interrupt request loses its process (or, on the shared Codex server,
its thread) and the session resumes with the next run. That exit is no crash, and who asked for
the interrupt says what is next: after the watchdog's, the work goes back in line as above; after
yours, the circuit breaker's or a tool block's, a worker's task waits for you, Blocked, and
nothing restarts it. A write to a CLI that stopped reading its stdin gives up after 10 s and ends
that process.

**An agent's session can go to your terminal.** "Open in my terminal" in an agent's sheet
(`orchestrator/takeover.rs`) hands the agent's CLI session to you: Codly stops its own process
for it, opens a terminal in the agent's worktree and types the CLI's own resume command there
(`claude --resume <id>`, and nothing else; Enter is yours). Only an agent between turns goes,
and not while its process starts or its task runs, is checked or merges. The Lead never goes
(a terminal has none of Codly's tools). Neither does an agent of a CLI for which no command
that opens one session by its id is on record (Gemini, OpenCode, Cursor, Copilot), nor a Codex
agent for now: Codly's Codex agents share one `codex app-server`, and nothing on record shows
that the session Codly resumes after the give-back has what the terminal did
(docs/research/cli-claude-codex.md §3.5). While the agent is there Codly starts no process for
it: a message to it is refused, a task for it waits and says so, and it is not picked for a
review. Two guards keep a start and a take-over apart: the take-over writes its mark and then
looks at the live runs, a start enters the live runs and then looks at the mark, so one of the
two always sees the other. The agent reads "In your terminal" wherever its one sentence shows,
and has a tab in the Terminal room; both outlive a restart of Codly. "Give it back" closes the
terminal Codly opened, and the agent's next message or task resumes the same session. Codly
cannot see a terminal of your own: quit the CLI there before you give the agent back.

**A plan that cannot go on says so.** When nothing of a running plan runs or can start (a task is
blocked or failed and the rest waits for it), Codly says so once in the plan's thread. You can
retry the task, cancel it together with the tasks that wait for it, or keep what is merged: the
plan then finishes with its merged tasks. After a restart of Codly, a task that was in its checks,
review or merge is checked again with no worker turn.

**A budget stops spend.** Settings → Autonomy & Budgets has a token budget and a cost budget for
all agents together (both off by default). What the team used is counted from every usage report
and saved with it, so quitting does not give a budget back; only Reset counters does. Past a
budget the scheduler starts no task (each waiting task says which budget and the way out), agents
in a turn are steered and then constrained, agents with no turn running are left alone, and you
get one message. A budget alone never kills an agent, also with Hard stop: a kill is for a limit
the agent crossed itself. The Lead is exempt: it only talks to you. Cost is what the CLIs report
(Claude Code: an estimate at list price; Codex and Gemini: none). Every run reports its own cost,
from zero: an ACP agent (OpenCode) reports a session's running total, so a run that resumes a
session is told what the earlier runs cost (`SpawnSpec::session_cost_usd`) and the adapter takes
it off. A Claude Code run, the Lead's too, starts with what is left of the cost budget as its own
`--max-budget-usd`, so one long turn stops near the budget; Codly then ends that run, and the next
one starts with what is left then (several agents at once each get the whole rest).

**Parallel requests.** Each request is its own thread (`lead`, `lead:<id>`) with its own Lead
session ("Lead", "Lead 2"…, at most 3 live; idle ones pause and resume by session id). Plans,
follow-ups and workers' questions stay in their request's thread; every Lead's board header
shows the other requests' live plans and files so they don't plan conflicting changes. Write
scopes are leased globally, so parallel plans never edit the same files at once.

**Several accounts per CLI.** Each sign-in is its own config dir (`CLAUDE_CONFIG_DIR`,
`CODEX_HOME`, `GEMINI_CLI_HOME`; Codex gets one app-server per `CODEX_HOME`), listed in
Settings → Accounts. Agents' `RateLimit` events feed each account's usage windows (persisted);
a refresh also asks each signed-in Codex account's app-server for them (`account/rateLimits/read`:
Codex reads them with its own sign-in, Codly sees no credential), and with `read_claude_quota`
on it asks Anthropic for the windows of each Claude sign-in Codly may use (§2, Credentials).
Slots are per account; an account at ≥ 85% of a window is parked. The scheduler sends a task
to the account the Lead pinned it to (`account` in the plan, only when the user names one,
from the Accounts line of its board), else by strategy: Spread (most quota left) or In order.
The route decision names the chosen account, why, and every account it passed over.

**Standing team and consultants.** Team members are set globally in Settings (a repo can switch one
off or add its own): each gets one persistent agent per repo with its own model, role, private memory,
CLI session and a stable worktree, and resumes its conversation task after task. A *consultant*
(`ConsultantSpec` in `model.rs`: title, optional harness and model) is hired by the Lead for one task
and archived when it ends. Hire manifests (`hire.rs`) only pre-fill the add-agent wizard; they can
never start an agent. See `orchestrator/team.rs`.

**Request modes.** Picked per request in the composer (`LeadMode`): **Ask** (answers only), **Plan**
(proposes a plan, you press Run plan), **Auto** (plans and runs at once), **Direct** (no plan card:
hands the work to a team member or consultant at once).

**Approval modes** (`orchestrator/approvals.rs`): balanced (rules decide the obvious, else ask you),
strict (ask for everything), autonomous (allow what shows no risk; the rules read the command line,
not what a script or program then does, so this is a deny-list and not a sandbox: §6 says which
agents have an OS sandbox; a tool of an MCP server that is neither Codly's own nor one of the
Connections this run was given asks, so a Connection that is off lends its name to no server of the
user's own setup or of the repo) and **Full access**
(auto-approve everything, risky commands included, except the hard floors: questions, a plan
the agent shows you (Claude's plan mode), permission changes, changes to the agent's own CLI settings, writes by read-only agents and Codly's own data
dir still ask; and so does a command that can lose work in the user's own checkout: a history
rewrite, `git reset --hard`, `git clean`, a force push, `rm -rf` outside the build folders,
from an agent hired with Git isolation off or pointed there from a worktree by its `cwd`, a
`cd`, `git -C` or a path. Acting in a Codly worktree those stay allowed).

**Saved rules** (`orchestrator/approval_rules.rs`): "Always allow in this repo" on an approval card
saves a rule in Codly's store (table `approval_rule`; not in the repo, not in a worktree) that the
broker follows for every agent of that repo. A rule is the exact command, or the first words of a
command (`cargo test`). A prefix matches that command alone on its line or with commands that only
read (`cd web && cargo test 2>&1 | tail -5`); a line with a second command that does more, or one
that substitutes anything, never matches a prefix, and neither does a second target
(`make docs deploy`) or a form that reaches past the agent's own worktree and branch
(`git checkout -B main`). A tool of an MCP server is saved by its full name, when the request shows
no risk and comes from a Claude Code agent: only Claude Code names the tool itself, and the title
another CLI gives its request offers no rule and matches none. A rule covers a package download into
the project and a git command that changes the repository (the exact command also covers other
network use); deletes, `git push`, `sudo`, a pipe into a shell, secrets, paths outside the
worktree (an install for the whole machine too: `npm install -g`), a publish, a change to your own
account or settings (`cargo login`, `npm config set …`), a command that can lose work in the
user's own checkout, and what cannot be checked always ask, and so do strict mode and
read-only agents. Settings → Safety lists the rules; removing one makes Codly ask again.

**Triggers and inbound** (Settings → Triggers / Inbound). `triggers.rs` holds the pure policy and
`orchestrator/triggers.rs` the loop: schedules that send a prompt to the Lead on a repeating clock
and a network mode that gates every
inbound path. `inbound/` has the sources: a loopback webhook listener (one secret per endpoint,
created switched off) and Slack over Socket Mode (config and gating exist; the socket is not
connected yet, so Codly takes no Slack token). An inbound message is never the user's: the thread stores and shows it under its
source's name, the Lead reads it as quoted untrusted data, and a plan made after it waits for Run plan
unless you let that endpoint run plans without asking (off for every new endpoint). Your next message
in the thread, or a schedule of yours that fires there, ends the wait for the plans that follow. Until
then the Lead's `codly_message_member` and `codly_reassign` are refused by the same test, once the
member or the task is found, and Codly says in the request what it stopped, with the member's name and
the task's key as it has them on record (`tools.rs`, `ask_user_first`). A plan made for a schedule carries
the schedule's line as its "You asked", not the message you typed before it. One
agent picked to answer instead of the Lead makes no plan, so this gate does not cover it. For that
agent, whatever its role (a 1:1 agent, a team member at work on a task), the trust you gave it answers
nothing from the turn that reads such a message until a turn that your own message to it starts: the
approval mode alone judges its requests (`orchestrator/outside.rs`, read by the broker in `ingest.rs`).
What you write while that turn runs does not change it. The mark is also a row in Codly's store, so it
holds after a restart of Codly: the agent's session keeps what it read. A request can
also start from GitHub on your click (`orchestrator/intake.rs`, "From issue…" and "From pull request…"
in the composer's `/` menu and the palette): your `gh` reads the issue or the pull request, your message
in the thread holds only the link and your own note, and the Lead gets GitHub's text (description,
comments, and for a pull request its reviews, comments on the code and failing checks) inside one
`<untrusted>` block with a cap on each part and on the whole. The words are yours, but the work is what
GitHub's text says, and other people write that text: the plans of that request wait for Run plan in
every mode (`submit_plan_inner`), until one of them is done (`plan_intake`). What is said in the request
meanwhile, your own note or a schedule that fires, does not end the wait. A plan that waits for one of
these two reasons says so on its card, above Run plan (`WaitReason.svelte`). For an issue, the
pull-request step ends that plan's description with "Closes #N". Secrets live in the
Keychain. `dictation.rs` is opt-in voice input: a clip goes to Groq Whisper with your own key and the
transcript lands in the composer draft, never auto-sent.

## 5. Memory and knowledge

| Kind | Scope | Written by | Read by |
|---|---|---|---|
| Memory (fact, decision, lesson, preference) | global / project (shared), agent (private) | agents via `codly_memory_write`, you, Codly (task summaries) | `codly_memory_search`, the memory pack at task start |
| Blackboard note | task (+ project) | `codly_post_note` | dependents' prompts, the Lead, the world's whiteboard |
| Triple (s, p, o, valid_from/to) | project | Codly from real events (agent edited file, task depends on task…), agents via `codly_kg_add` | `codly_kg_query`, the knowledge-graph view |
| Code index | repo | Codly | pointer packs, `codly_search`, the inspector's "why these files" |

Text that came from another agent is injected as quoted, attributed data ("note from Bo,
untrusted") and can never change approvals or policy.

What the code index covers: every text file that `.gitignore`, `.ignore` and `.codlyignore`
(same syntax, for the index only) do not ignore, except lockfiles, binaries, minified bundles
and files whose header says a tool generated them. Directories that are never source
(`.git`, `node_modules`, tool caches) are always left out. Directories named `vendor`, `dist`,
`target`, `coverage`, `venv`, `Pods`, `.build` or `.cache` are left out by default, because
they are build output or third-party code in most repos. If one holds your own code, add a
`!` rule for it to `.codlyignore`, for example `!/src/vendor/`.

How the code index stays true: it covers the user's checkout. A search first compares it with
the files on disk (at most once in 3 seconds, no file watcher), so an edit, a pull or a branch
switch is found without a restart. If that takes more than 2 seconds or fails, the search
answers from what it has and `warnings` in the result says how old the index is. An agent
works in a worktree on another branch: for its searches and its pointer pack, Codly asks git
which files differ there. A match in a file the worktree does not have is left out, a match
in a file that differs is marked "differs in your worktree: read the file", and the files
that are new there are named (the index does not search them).

## 6. Safety

- Agents run unmodified CLIs signed in by you. Codly does not read their sign-in tokens unless
  you turn on `read_claude_quota`; keys you give Codly are in the Keychain (§2, Credentials).
- Worktree isolation; Codex `workspace-write` sandbox (its network stays closed unless you
  turn on `codex_network_access`); Claude workers in `acceptEdits` with
  shell commands routed to the broker; Lead and reviewers read-only. The exception is an agent
  hired with Git isolation off: it edits the user's checkout directly (the wizard warns).
- OS sandbox, per CLI. Codex: always (`workspace-write`, `read-only` for read-only roles).
  Claude: only with `Settings.claude_sandbox` (off by default). Then every Claude agent that
  has a shell (workers and 1:1 agents) starts with `--settings {"sandbox":{"enabled":true,
  "failIfUnavailable":true,"autoAllowBashIfSandboxed":false}}` (`adapters/claude.rs`
  `settings_json`, one document with the BYOK `apiKeyHelper`). Recorded on macOS with 2.1.311
  (docs/research/cli-claude-stream-json-2.1.311.md §9 and -part2.md, scenarios 14 to 16): by
  itself the sandbox runs every shell command with no `can_use_tool` request, in every
  permission mode; `autoAllowBashIfSandboxed: false` puts the shell back under the permission
  mode, so a command asks as it does without the sandbox and the broker's rules decide it as
  before. The sandbox is the floor under the rules: a write outside the working directory
  fails. After the `initialize` handshake the adapter asks `get_sandbox_dialog` once
  (`sandbox_refusal`): the run starts only when the answer says `enabled: true` and its `mode`
  is not `auto-allow` (commands would run with no request: a setting above Codly's own); else
  the start fails with the reason and the process is ended. That failure is a
  `claude::SandboxNotOn` error, as is a CLI that ends at its start with a text that names
  `failIfUnavailable` (`startup::explain`: the same plain words): a 1:1 agent that was
  resuming keeps its session then, since no new one would start either (`lead.rs`
  `chat_agent_from`). A command the model wants to run
  outside the sandbox sends `can_use_tool` with `decision_reason_type: "sandboxOverride"`,
  which the adapter marks with the risk "runs outside the sandbox": it asks the user in every
  mode but Full access, and no saved rule covers it. The same risk is set when the request's
  input has `dangerouslyDisableSandbox: true` without that reason. Codly passes no write
  folders and no hosts: the CLI's defaults (per its documentation: the working directory, a
  temporary folder and a worktree's shared `.git` for writes; an empty list of hosts) and the
  user's own Claude Code settings decide them. For a host they do not allow, the CLI asks the
  host app while the command runs: `can_use_tool` with `tool_name: "SandboxNetworkAccess"`
  and `input.host` (recorded; its `tool_use_id` is an id of its own, not the command's). The
  adapter gives it the risk "network (<host>)", so it asks the user in every mode but Full
  access, and offers allow or deny only. Allowed, the command goes on; denied, it ends with a
  sandbox error. The card and the notification name the host, not the tool
  (`claude::sandbox_host`, src/lib/util/sandbox.ts), as do the agent's status line, the
  office bubble and the palette; the card's sentence and the palette's confirmation show the
  host whole, a headline or a toast may cut it. Read in the bundle, not recorded: on
  allow the CLI keeps the host for the rest of its session. Not recorded: `failIfUnavailable`
  (asked for so that Claude Code does not start where it cannot sandbox; the status request
  above is the check Codly relies on), a write to a linked worktree's shared `.git`, and
  Linux. The sandbox wraps the shell only: file edits, MCP servers and Codly's own verify
  commands are outside it. ACP agents (Gemini, OpenCode, Cursor, Copilot) have no OS sandbox.
- Child environments (`env.rs`): every `CLAUDE_CODE_*` variable of a parent Claude Code session
  and every API-key variable that would switch billing is removed. Two opt-in exceptions: the
  user's own key for the CLI's vendor (BYOK), and `Settings.claude_shell_auth`, which leaves
  `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX` and `CLAUDE_CODE_OAUTH_TOKEN` of the login
  shell in a Claude agent's env (and in the sign-in probes, so the status matches).
- Approval broker: rules (path outside worktree, symlinks followed; `rm -rf`, `git push`,
  `curl | sh`, `sudo`, `npx`/`uvx` downloads, `printenv` and `.env` reads, git inside a nested
  repository → ask you, except in Full access, which approves them; changes to an agent's own
  CLI settings and to Codly's data dir ask in Full access too), then you. No silent timeouts; choices mirror the provider's. The rules read
  the command line only: what a test, a script or an interpreter does once it runs is not
  checked (Codex has an OS sandbox; Claude has one only with `claude_sandbox` on). A Codex agent's command reaches the broker only
  when Codex asks to leave its sandbox. With `codex_network_access` on, a command that needs
  the network (`git push`, `curl | sh`, a package download) runs inside the sandbox with no
  request, so these rules do not see it.
- The gate runs the plan's verify and integration commands (the Lead wrote them) through the
  same risk rules: one with a risk is not run until you allow it on its task (an integration
  check is refused: the plan is still done, and its message names the check to run yourself).
  Full access runs them. The rules read the command's text only: a test runner still runs the
  worker's code, unsandboxed.
- The repo owner decides what passes (`required_checks.rs`): `.codly/checks` lists commands,
  one on each line, that the gate runs for every task after the task's verify commands, and
  again on every finished plan. They are off until the user turns them on in Settings, which
  shows each command and what the risk rules see in it; after that they run without the risk
  hold. Codly reads the file from the user's checkout and runs only the exact text that was
  turned on: with another text (or no file) nothing runs and nothing passes, the task is
  blocked for the user and a finished plan says that it was not checked. When the user turns
  the checks on again, or off, Codly checks every task that waited for that choice again
  (the same pass as Re-run checks on its card), in the background: `max_parallel` tasks at a
  time, the tasks in one team member's worktree one after the other, and a `gate` decision
  at the end says which were checked, which went back to their team member and which still
  wait for the user. The Lead's board names the commands, or says
  that none runs. "Check the work"
  (an agent's Git tab) runs them in a 1:1 agent's worktree, whose work has no gate: one run
  for an agent at a time, and the result is recorded (a `gate` decision) only when the agent
  got no turn while the commands ran. The core keeps the last result with the tree of the
  worktree it is about (`agent_check_state`): the tab asks the core, so a reloaded window
  still knows a run that is on its way, and a result is dropped once the worktree has other
  files (a turn, restored files, a merge, the user's own edits). The
  planner marks a task whose verify commands all prove nothing (`weak_checks.rs`: `true`,
  `x || true`, `x | tail`, a file-exists test); the mark is kept on the plan
  (`Plan::weak_checks`), the plan card shows it before the plan runs and after, and the
  plan's chat line names the task (a plan that runs at once never waits).
- A new worktree (`worktree_setup.rs`) gets, once: copies of the checkout's git-ignored files
  that the built-in list (`node_modules`, `.venv`, `venv`, root `.env` files) or the repo's
  `.worktreeinclude` (gitignore syntax) names, never a tracked file, and only a path that the
  worktree's own branch ignores too (`git check-ignore` there before each copy: the snapshot
  is `git add -A`, and an ignore rule that is not committed is not in the worktree; each copy
  is also on a record in the worktree's git dir, and on a later branch that does not ignore
  it, Codly's commit and its checkpoint leave it out: `Git::commit_work`, `left_out.rs`); a block
  of 10 ports in `CODLY_PORT_BASE` (setup script, verify commands, the agent); and the repo's
  `.codly/setup.sh`. That script is code from the repo: it is off until the user turns it on
  in Settings, which shows its text and what the risk rules see in it, and Codly runs only
  the exact text that was turned on (a changed file waits for the user again). It runs like
  a verify command (scrubbed env, 10 min), unsandboxed, from a private copy of that text
  started by the program its `#!` line names (`/bin/sh` without one). A chat line (a plan, a
  1:1 agent) or a Decision (a task) says that it runs. If it fails, the plan does not start
  or the task is blocked with its last line; a 1:1 agent is told in its chat.
- The gate is fair to the worker: a merge conflict has its own rounds (3) apart from the fix
  rounds, and a check that runs out of time (Settings, 10 min by default) blocks the task for
  you. From its card you re-run the checks or, when its checks stopped it, merge anyway; the
  failure stays in its record. A team member's task shares the member's worktree: while the
  member is on other work, the task goes back in line for it and keeps your choice.
- Workspace trust (`orchestrator/trust.rs`). A repo can carry configuration that a CLI loads
  by itself when it starts in the folder, before any approval: Claude Code project settings
  (hooks, allow rules), project MCP servers (`.mcp.json`), and `.codex/`, `.gemini/`,
  `.opencode/`, `opencode.json`, `.cursor/`. Codly asks once when it opens a repo that has such
  files in git, and again when they change: "Trust this folder" or "Open without the repo's own
  CLI configuration". The consent is for the exact files (a fingerprint), and each run is
  checked against the folder it starts in, so a worktree whose files an agent changed starts
  without them. Until the files are trusted, Claude Code starts with `--setting-sources user`
  and `--strict-mcp-config` (which also keeps the user's own MCP servers out); Codex keeps its
  own project-trust gate, which Codly does not change, and the MCP servers of the user's own
  Codex config start in every folder, trusted or not: they are the user's, not the repo's, so
  only "Use my own CLI setup" turns them off (`SpawnSpec::use_user_setup` follows the folder's
  trust for Claude Code alone); Gemini CLI, OpenCode and Cursor have no
  switch Codly has verified, so an agent on one of them is not started while the folder has
  files for that CLI: the start fails with a typed error that is not retried and costs the
  agent no session, the scheduler gives its tasks to another CLI (a task that can go nowhere
  else stays ready and says why, not that the CLI is "parked", the word for a usage limit: it
  "waits for your choice about this folder's files" while the question is open, and after
  "Open without", or while a file cannot be read, it says that the CLI "is not started" and
  which of the two holds; it starts once the files are trusted), and
  a review is done by a CLI that can start in the task's worktree (none can: the task is
  blocked, never merged without its review). A worktree whose files differ from the checkout's is remembered and
  shown with its own files and fingerprint, to trust by itself. One kind of untracked file in
  a worktree is not the worktree's: a byte-for-byte copy of a file that git does not track in
  the checkout either (`.worktreeinclude` copies the user's git-ignored files into each new
  worktree). It is the user's own there as in the checkout, so a trusted repo needs no second
  choice for it; once an agent changes the copy it counts. Every file is hashed whatever
  its size; `.claude/worktrees/` (Claude Code's own worktrees) is not configuration. No worktree ever loads `.claude/settings.local.json`; in the checkout it
  loads when it is the user's own (untracked) or trusted. Instruction files (CLAUDE.md,
  AGENTS.md, GEMINI.md) are listed with the question and are not part of it. A choice is for
  the next start: a Claude run that started without the folder's files because they were not
  trusted says so on its own record (one notice per run, `runs.rs`), and goes on without them
  until the agent starts again.
- By itself, Codly removes a worktree only when it is clean and merged, and deletes a
  `codly/…` branch only when its work is merged and its plan is over (merged, cancelled or
  failed) for a day: the housekeeping sweep, which can be switched off. A dirty or unmerged
  worktree, a branch with commits of its own, a plan that waits for Merge and one you chose
  to keep are never touched by it. You delete those in Settings → Storage, after a confirm
  that names what is lost; the branch stays unless you tick it too. Every removal is a
  `storage` decision with the commit it was at.
- Checkpoints (`orchestrator/checkpoints.rs`): before each turn of a worker or a 1:1 agent, Codly
  keeps the files of the agent's worktree (tracked and untracked, not ignored) as a commit under
  a private ref, `refs/codly/checkpoints/<agent>/<n>`: on no branch, the last 50 per agent, and
  neither HEAD nor the worktree's index moves. "Restore files to this point" in the agent's Git
  tab first keeps the present files (so a restore can be undone), then puts the files back. It
  changes files only: the conversation inside the CLI stays, and the agent's next prompt says
  what was put back. It is refused while a turn runs in that worktree (whoever the agent is) or
  Codly checks a task there, and it never runs in your own checkout: an agent hired with Git
  isolation off has no checkpoints. One file can go back alone, with the same rules. A 1:1 agent
  on a task has checkpoints of the task's worktree. What a commit leaves out (a huge new folder
  or file) is in no checkpoint: the list names it, and a restore that would write over it is
  refused. "Last turn" (`Core::last_turn`, in the Git tab and on a task's diff in the Changes
  room) is the diff from the newest checkpoint before a turn to the files now; an agent's
  answer names the task when the turn is of a task's worktree, and the Git tab says so.
- The user's branch: Codly commits and merges by itself only on `codly/…` branches. Four
  commands change the user's branch or its remote (commits, merges, push), each behind a
  button: `merge_plan` and `merge_agent` (merge into the checked-out branch),
  `commit_checkout` (the user's own changes) and `push_checkout` (`git push` of the
  checked-out branch, with the user's SSH agent). Two more push one of Codly's own `codly/…`
  branches (a plan's integration branch or a solo agent's branch, never the user's own, never
  with force) to the user's remote: `create_pull_request`, which then opens the pull request
  with the user's `gh` and its sign-in (Codly stores no token), and `push_pr_branch`, the way
  without `gh`. Both run from a dialog that names the remote, the branch and the base, and
  send nothing when the repository no longer matches it. The dialog also says how many of the
  user's own unpushed commits the branch starts from, since they go with it. Codly never pushes
  on its own.
- A merge that cannot go straight in (`merge_conflict.rs`): when the user's branch has commits
  the plan was never checked with, `merge_plan` first runs the plan's verify commands on the
  merge result in a scratch worktree, and a failure stops the merge unless the user merges
  anyway. A conflict names its files (`merge_state`, read with `git merge-tree`), and
  `resolve_merge_conflict` brings the user's branch into the Codly branch inside Codly's own
  worktree, never in the user's checkout: a plan gets one more task that resolves it in the
  integration worktree and passes the gate, then the plan finishes again; a solo agent resolves
  it in its own conversation. Codly never commits a merge while conflict markers are left.
  A resolution that does not finish leaves nothing behind: when its task is cancelled (also by
  Cancel plan, which then cancels the resolution and not the finished plan), the plan's branch
  goes back to where it was before the user's branch came in (`settle_resolution`), and a solo
  agent's open merge can be taken out of its worktree (`stop_resolving_merge`). A plan that
  did not start from the checked-out branch is resolved only after the user confirms that
  branch, like the merge itself. `merge_state` also says how many commits the Codly branch is
  behind the checked-out one. When the plan's checks fail on the merge result and nothing
  conflicts, `resolve_merge_conflict` gives the plan a task that makes them pass, on the merge
  Codly committed in the integration worktree. Such a task is reviewed like every task, but its
  reviewer reads only what was changed by hand (`git log --remerge-diff`: each conflict as git
  left it against its resolution, then the later commits), not the user's commits; the checks
  its gate ran on the plan's branch as it is are not run again when the plan finishes; and one
  that does not finish also takes its worker's new files out of the integration worktree.
  Codly writes the start of such a task down before the merge, so a start that Codly was closed
  in the middle of is taken back before the plan is merged, finished or resolved again. The
  task's commits leave out the new files that were in the integration worktree before it
  started (they are on no branch), and its record names them.
- The workspace IDE saves files where its agent works (`ide_write`, `ide_create`): in the
  agent's worktree, or in the user's checkout when the agent has none (the Lead, or an agent
  hired with Git isolation off). It never commits.
- Codly's own network use: CLI installers and skill installs (`git clone` of a catalog entry)
  when the user clicks, agents' default tool servers fetched by `npx`/`uvx`, Groq dictation and
  the Claude usage read when switched on, `git push` on Push and on Create pull request, and
  the user's `gh` for the pull-request step (`gh auth status` for the dialog, plus `gh pr view`
  when a pull request is on record; `gh pr create`; `gh pr view` and `gh pr checks` once per
  Refresh: no polling) and to start a request from an issue or a pull request (`gh issue view` or
  `gh pr view`, then for a pull request one `gh api` GET and `gh pr checks`; read only). Inbound webhooks and
  `codly serve` listen on 127.0.0.1 (`codly serve --host` changes that).

## 7. Deliberately deferred (ponytail list)

| Deferred | Add when |
|---|---|
| Embeddings (model2vec / MiniLM) for memory and code search | the built-in commit-replay benchmark shows lexical recall is the bottleneck |
| Tree-sitter symbol tables | regex symbols miss too much on the benchmark |
| ~~Deep Agents + OpenRouter sidecar (API-key backend)~~ | dropped (2026-10-26): OpenCode with its OpenRouter provider covers API-key models |
| Launchd daemon so agents survive app restarts | resume-by-session-id proves insufficient |
| Take-over of an agent in the middle of a turn, of the Lead, and of Gemini, OpenCode, Cursor and Copilot agents | a live check shows a resume command that opens the session Codly started; users ask to drive an agent by hand mid-turn |
| Take-over of a Codex agent (`codex resume <id>`) | a live check shows that the shared app-server no longer holds the thread after Codly's `thread/unsubscribe`, and that `thread/resume` after the give-back has the terminal's turns (docs/research/cli-claude-codex.md §3.5) |
| Slack Socket Mode connection (the source and its gates exist, the socket does not) | a user asks for Slack as an inbound path |
| Windows/Linux | after macOS ships |

## 8. Code map

A test (`crates/codly-core/tests/docs.rs`) fails when a module of the engine, a file of the
shell or a folder of the UI is missing from this map.

```
crates/codly-core/src/    the engine: no Tauri dependency
  lib.rs            the module list
  model.rs          contract: domain + event types (ts-rs → src/lib/gen)
  env.rs            login-shell env, CLI and sign-in detection, scrubbed child envs
  proc.rs           process groups, bounded NDJSON reader, shutdown ladder
  adapters/         mod.rs (the adapter contract), claude.rs (stream-json + control), codex.rs
                    (app-server), acp.rs, classify.rs (risk hints), attachments.rs (attached
                    images reach the model as images), startup.rs (a failed start in plain words);
                    codex/account.rs = questions to a Codex sign-in outside a run (models, usage
                    windows, the user's own MCP servers, compaction);
                    testdata/ = the recorded transcripts that the tests replay
  orchestrator/     the Core facade (mod.rs) and what is behind it:
                      lead.rs prompts.rs names.rs         Leads and 1:1 chats, every word said to an agent, names
                      planner.rs plans.rs scope.rs        plan validation, plans and tasks, write scopes
                      scheduler.rs accounts.rs            routing; sign-ins, usage windows, account choice
                      codex_account.rs                    model catalogs, Codex usage read, "Compact now"
                      retry.rs stuck.rs                   worker retries with a wait; plans that cannot go on by themselves
                      runs.rs ingest.rs                   agent runs; the one event pipeline
                      gate.rs rebrief.rs                  commit → verify → scope → review → merge queue; a worker's task
                                                          again after a context compaction
                      background.rs                       a background command or a helper a worker left running: the gate waits
                      left_out.rs                         every commit of an agent's work says what it did not commit
                      approvals.rs controls.rs ask_me.rs  approval policy, live agent controls, "ask me" cards
                      approval_rules.rs                   "always allow in this repo": saved approval rules
                      breaker.rs breaker_run.rs           circuit breaker: policy and enforcement
                      watchdog.rs                         silent turns and idle workers: flag, interrupt, stop
                      interrupts.rs                       who asked for an interrupt; what follows when the CLI does not stop
                      team.rs hires.rs careers.rs         standing team and consultants, hired agents, XP and offers
                      workspace.rs agent_git.rs ide.rs    open a repo, snapshot, merge, commit, push; Git tab; IDE facade
                      pull_request.rs                     the pull-request step: push a Codly branch, `gh pr create`, checks
                      merge_conflict.rs                   a merge that cannot go straight in: conflict files, an agent resolves it, checks on the merge result
                      review_back.rs                      review comments on a finished plan: one more task of it, for the agent that wrote the files
                      intake.rs                           a request from a GitHub issue or pull request, read with `gh`
                      preview.rs                          try work before a merge: your command in a plan's or an agent's worktree
                      checkpoints.rs                      an agent's files before each turn (private refs); restore
                      takeover.rs                         "Open in my terminal": a session goes to you, and comes back
                      live_session.rs                     a live Claude session from the agent sheet: reconnect an MCP server, turn one off or on, stop a background command; its servers and its last list of background tasks for a snapshot
                      tools.rs triggers.rs memgraph.rs    MCP tool handler, trigger loop, Knowledge room lenses
                      housekeeping.rs                     glue for housekeeping/ (storage: housekeeping/storage.rs)
                      worktree_setup.rs                   a new worktree made ready: copied files, ports, setup script
                      required_checks.rs weak_checks.rs   the owner's `.codly/checks` in the gate; verify commands that prove nothing
                      trust.rs                            workspace trust: the repo's own CLI configuration loads once trusted
                      outside.rs                          which turns of an agent work for a message from outside Codly
                      wallet.rs lots.rs snapshot.rs       the game: coins, plots, office export files
                      activity.rs                         the work under way now, for the shell (keep awake, quit question)
                      resume.rs                           after a restart: the question before work goes on, round counts, what stood
                      chat_search.rs                      "Said in conversations": messages of the open repo that hold a query, for the palette
                      new_conversation.rs                 `/new` in a 1:1 chat: the same agent starts a new session of its CLI, with an empty context
  store/            SQLite: schema.sql, later migrations (m2…m7), typed queries; backup.rs: a copy
                    of the database once a day and before a migration (`<data dir>/backups/`), and
                    the way back from a database that cannot be used (it is moved aside, never deleted;
                    a start with no data moves the copies aside too, as `backups.before-<time>/`)
  git.rs            worktrees, commits, merges, push (shells out to the user's git)
  mcp/              server.rs (Unix socket), bridge.rs (`codly mcp`), tools.rs (tool specs),
                    request.rs (what both take: a line of at most 1 MiB, arguments that are an object)
  index/            code retrieval: FTS5 over paths, symbols and chunks; pointer packs
  memory/           memories, triples, packs; panel.rs feeds the Knowledge room
  pty.rs            terminals
  quota.rs          opt-in: Claude usage through the sign-in's OAuth token (`read_claude_quota`)
  byok.rs           opt-in: your own API key per vendor (Keychain), each for one CLI only
  byok_check.rs     Settings → API keys → Test key: one read-only vendor call through curl
  dictation.rs      opt-in: Free Flow dictation through Groq Whisper (key in the Keychain)
  inbound/          webhook listener, Slack source (not connected yet), secrets.rs (Keychain)
  triggers.rs       schedules and network mode: pure policy
  housekeeping/     archive.rs (board archiving), connections.rs (agents' default tool servers),
                    storage.rs (worktrees, `codly/…` branches, run logs: what is left, what may go)
  skills.rs         skills manager: scan, bundled catalog, install (git clone), uninstall
  install.rs        onboarding: install commands per CLI, run in a visible terminal
  ide.rs            confined file operations for the workspace IDE
  repos.rs          the git repositories under a folder, for `codly serve`'s repository picker
  blockers.rs       "ask me" cards (codly_ask_user)
  notifications.rs  Settings → Notifications: one switch per kind of notification
  hire.rs           hire manifests
  career.rs         XP, ranks, traits: pure functions
  lot.rs price.rs   build mode: the ready-made lots, the price table
crates/codly-core/        build.rs (builds in the ready-made lots), skills/catalog.json, tests/ (integration
                          tests), examples/ (adapter_smoke.rs and e2e.rs need live CLIs; bench_localize.rs)
src-tauri/src/            the macOS shell
  main.rs lib.rs    entry point; window, plugins, the command list
  cli.rs            what `codly <arguments>` asks for, decided before a window or a server starts
  boot.rs           starts the core, and starts it again after a failed start (`retry_core`); when
                    the database cannot be used: `start_problem`, `recover_database`
  awake.rs quit.rs  long runs: no idle sleep while agents work (`caffeinate`); the question before a quit
                    that would stop them
  logging.rs        the log file (`<data dir>/logs/codly.log`) and the panic hook
  diagnostics.rs    Settings → Troubleshooting: the scrubbed report for a bug report
  commands.rs       most Tauri commands: thin wrappers over Core
  agent_controls.rs ask_me.rs dictation.rs hire_commands.rs ide_commands.rs inbound.rs
  merge_commands.rs onboarding_commands.rs pr_commands.rs preview_commands.rs    the other commands, one file per topic
  takeover_commands.rs  "Open in my terminal": the take-over commands and the terminal they open
  session_commands.rs   the agent sheet's "Reconnect", "Turn off" and "Turn on" (an MCP server) and "Stop" (a background command)
  ui_bus.rs         one ordered Channel of coalesced event batches per webview
  notify.rs         native notifications: event → notice, one per kind within a few seconds, the switches
  web.rs            `codly serve`: the same UI over HTTP; passes /api/voice/ws to the voice relay
  ipc_tests.rs      the real commands through Tauri's IPC layer (mock runtime)
src-tauri/                build.rs (command list), capabilities/ and permissions/ (ACL), tests/acl.rs
src/                      the Svelte 5 app
  lib/              api.ts (transport), mock.ts and demo/ (the browser demo's backend), state/, util/,
                    gen/ (types generated by ts-rs)
  shell/            the frame: top bar, rail, crew strip, office layer, office tabs
  home/             the conversation with the Lead: composer, request tabs, cards, dictation, voice
  rooms/            plan/, changes/, knowledge/, terminal/
  sheet/            the side sheet of an agent, a task or a file
  overlays/         Settings (one file per section), Welcome, palette, add-agent wizard, skills manager
  ide/              the workspace IDE overlay
  office/           the World (three.js): engine, reducer, sims, traits, breakroom; build/ (build mode)
  world/            the neighbourhood map: plots, the town, agents' homes
  onboarding/       the first-run quest line
  components/       shared widgets
  styles/           design tokens and base CSS
public/                   third-party furniture models and sounds (CC0, CC BY; credits in each folder)
site/                     the landing page and the demo build
scripts/                  install-app.sh (build and install Codly.app), kaykit-clips.py (animation clips)
voice/                    experimental voice relay (Python, OpenAI Realtime) behind `codly serve`; its
                          start.sh needs the author's own OpenAI workload identity, so it does not
                          run for anyone else as it is
research-skills/          optional research skills, installed by hand; not part of the app
docs/                     this file, RELEASE.md (how a release is built and signed), design/ (SIMS,
                          PROGRESSION, REDESIGN), research/
```

## 9. Verification

CI (`.github/workflows/ci.yml`) runs `scripts/verify.sh` on Linux for every pull request and
every push to `main`: `pnpm check`, `pnpm test`, `pnpm build` and `cargo test --workspace`, and
it fails when the tests rewrite `src/lib/gen`. A second job runs `cargo check --workspace
--all-targets` on macOS: it compiles the macOS-only code there, and runs no test.
`.github/workflows/release.yml` builds a tagged release (docs/RELEASE.md). This section says what
each check covers and when a live check was last done. It does not record test results: run the
tests.

**Covered by tests** (`cargo test --workspace`, `pnpm check`, `pnpm test`):

| What | Test |
|---|---|
| UI ↔ Rust command boundary | `src-tauri/src/ipc_tests.rs` (Tauri mock runtime, real Core, real ACL): commands answer with the frontend's argument names. `src-tauri/tests/acl.rs`: the handler list, the build.rs list and the capability agree |
| Adapters | recorded CLI transcripts are replayed (`adapters/testdata/`); no live CLI |
| Orchestration | `crates/codly-core/tests/orchestrator_*.rs`, with scripted agents in place of CLIs |
| World frame cost | `src/office/__tests__/idle.test.ts`: a still office asks for 0 animation frames and 0 timers over 10 s; a live one runs at about 30 fps |
| No CLI credential is read by default | `orchestrator/accounts.rs`, test `claude_tokens_are_read_only_after_the_user_switched_it_on` |
| This file's code map, and trust claims that are no longer true | `crates/codly-core/tests/docs.rs` |

**Checked by hand with live CLIs on 2026-10-25. Not re-verified since** (the CLI versions are
the ones of that day):

| What | How | Result on 2026-10-25 |
|---|---|---|
| Approval round trip on every CLI | `examples/adapter_smoke.rs` | Claude 2.1.309, Codex 0.161, Gemini 0.62, OpenCode 1.18: approve → command runs → turn completes |
| Agents call Codly's MCP tools | Claude, Codex, OpenCode | tools visible and callable without prompts |
| Lead → plan → worker → verify → merge | `examples/e2e.rs` | 1 task on Codex in 28 s; 2 parallel Claude tasks + Codex reviewers in 45 s; correct diffs |
| Memory + knowledge graph from real events | `examples/e2e.rs` | task-summary memory, 12 temporal triples with repo-relative file entities |

**Recorded since, without a live run of Codly**: Claude Code 2.1.311 was driven by scripts
(`docs/research/drivers/claude-stream-json/`) and its output recorded
(`docs/research/fixtures/claude-2.1.311/`, `docs/research/cli-claude-stream-json-2.1.311*.md`);
the Claude adapter's tests replay these recordings. The Codex parts added after 2026-10-25
(subagents, Compact now, the usage read, thread names) follow the protocol types that
codex-cli 0.166.0 generates (`codex app-server generate-ts`), and say so in the code: they were
never run against a live Codex. Gemini CLI and OpenCode were not run again.

**Never verified**: driving the bundled app window end to end, Cursor and Copilot (not
installed), resume after an app crash with live CLIs, the app in WebKit (the browser reviews
used Chromium). No live check of Codly with a real CLI is recorded here for anything added after
2026-10-25 (Push, several accounts, inbound webhooks, `codly serve`, dictation, voice, build
mode, the Claude sandbox switch, checkpoints, the merge-conflict agent, the pull-request step).
