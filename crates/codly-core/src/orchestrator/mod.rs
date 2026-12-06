//! The Core facade: the only API the Tauri shell calls. It owns the store, the agent
//! actors, the Lead (supervisor), the scheduler, the gates and the approval broker.
//!
//! CONTRACT: the public method signatures of `Core` below are fixed (src-tauri is written
//! against them). Implementations live in sibling modules:
//! - `ingest`   the one event pipeline: persist, project agents, react (gates, approvals, chat)
//! - `runs`     spawning agent runs (the `Spawner` seam), prompts, the live-run table
//! - `lead`     the supervisors: one Lead per request thread (≤ 3 live), board header, follow-ups
//! - `plans`    submit/run/cancel plans, the scheduler loop, starting workers
//! - `retry`    a worker that failed starts again after a wait; what blocks instead
//! - `stuck`    plans that cannot go on by themselves: the notice, keep what is merged
//! - `gate`     commit → verify → scope → review → merge queue → done
//! - `background` work a run left behind its turn (a background command, a helper): the gate waits for it
//! - `tools`    the MCP `ToolHandler` (codly_* tools)
//! - `workspace` open a repo + index, snapshot, solo agents, approvals, diffs, merge_plan
//! - `preview`  try the work before a merge: your command in a plan's or an agent's worktree
//! - `approval_rules` "always allow in this repo": saved rules the approval broker follows
//! - `accounts` the sign-in registry (several accounts per CLI), usage windows, account choice
//! - `triggers` schedules and context rules run on a clock (policy: `crate::triggers`)
//! - `housekeeping` board archiving sweep, default MCP servers for new agents
//! - `team`     standing team members (per-repo agents, stable worktrees) and consultants
//! - `breaker_run` circuit breaker enforcement (policy in `breaker`): steer, constrain, stop
//! - `watchdog` a turn that gives no output, a worker idle on a running task: flag, interrupt, stop
//! - `interrupts` who asked for an interrupt, and what follows when the CLI does not stop
//! - `wallet`   the player's coins (🪙) across every repo, Build/Buy, developer grants
//! - `worktree_setup` a new worktree made ready: copied ignored files, a port block, the setup script
//! - `checkpoints` an agent's files before each turn (private refs), "Restore files to this point"
//! - `takeover` "Open in my terminal": an idle agent's CLI session goes to you, and comes back
//! - `merge_conflict` a conflict at the final merge: its files, an agent that resolves it, checks on the merge result
//! - `required_checks` the repo owner's `.codly/checks`: run by the gate for every task and plan
//! - `trust`    workspace trust: the repo's own CLI configuration loads only once you trusted it
//! - pure, unit-tested policy: `planner`, `scheduler`, `approvals`, `scope`, `names`, `prompts`,
//!   `weak_checks` (a verify command that proves nothing)

pub mod accounts;
pub mod approvals;
mod approval_rules;
pub mod agent_git;
pub mod checkpoints;
pub mod breaker;
mod breaker_run;
mod careers;
pub mod codex_account;
pub use breaker_run::{AgentBreaker, BreakerStatus};
mod controls;
mod ask_me;
mod gate;
mod left_out;
mod ide;
mod hires;
pub mod housekeeping;
mod ingest;
pub mod intake;
mod lead;
mod live_session;
mod lots;
pub mod merge_conflict;
pub mod names;
pub mod planner;
mod plans;
pub mod prompts;
pub mod preview;
mod retry;
pub mod pull_request;
mod runs;
pub mod scheduler;
pub mod scope;
mod snapshot;
mod stuck;
mod team;
mod tools;
mod triggers;
pub mod wallet;
mod workspace;
mod memgraph;
pub mod watchdog;
mod interrupts;
mod rebrief;
pub mod worktree_setup;
pub mod activity;
pub mod takeover;
pub mod required_checks;
mod weak_checks;
pub mod trust;
mod background;
mod outside;
pub mod resume;
mod chat_search;
mod review_back;
mod new_conversation;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use rusqlite::OptionalExtension;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{Notify, broadcast, mpsc};

use crate::adapters::{AdapterEvent, AgentHandle, SpawnSpec};
use crate::git::Git;
use crate::index::Index;
use crate::mcp::McpServer;
use crate::memory::{self, MemoryView};
use crate::model::*;
use crate::store::{self, Store};

#[derive(Debug, Clone)]
pub struct CoreConfig {
    /// App data dir: codly.sqlite, runs/<run_id>/raw.ndjson, worktrees/, index/, mcp.sock.
    pub data_dir: PathBuf,
    /// Path of the running Codly executable (agents launch `<exe> mcp` as their MCP server).
    pub app_exe: PathBuf,
}

pub type SpawnFuture = Pin<Box<dyn Future<Output = anyhow::Result<AgentHandle>> + Send>>;

/// Starts agent runs. The app uses the real CLI adapters; tests substitute fake agents.
pub trait Spawner: Send + Sync + 'static {
    fn spawn(&self, spec: SpawnSpec, events: mpsc::UnboundedSender<AdapterEvent>) -> SpawnFuture;
}

struct CliSpawner;

impl Spawner for CliSpawner {
    fn spawn(&self, spec: SpawnSpec, events: mpsc::UnboundedSender<AdapterEvent>) -> SpawnFuture {
        Box::pin(crate::adapters::spawn(spec, events))
    }
}

/// Seams for `Core::start_with` (tests, tools). `Core::start` = real env, CLIs and index.
#[derive(Default)]
pub struct StartOptions {
    /// None = the real adapters.
    pub spawner: Option<Arc<dyn Spawner>>,
    /// Child base environment. None = capture the login shell env (5 s timeout).
    pub env: Option<HashMap<String, String>>,
    /// CLI detection result. None = detect; Some = fixed (redetect returns it unchanged).
    pub clis: Option<Vec<CliInfo>>,
    /// Build and use the code index for opened workspaces.
    pub index: bool,
}

pub struct Core {
    inner: Arc<Inner>,
}

/// The index synchronizes itself (separate reader and writer connections), so searches
/// never wait behind a refresh.
type SharedIndex = Arc<Index>;

/// One running agent process (an adapter actor).
struct Live {
    handle: AgentHandle,
    run_id: Id,
    role: Role,
    provider: Provider,
    /// The model it was started with (the agent row holds the one the CLI reports).
    model: Option<String>,
    /// `AccountInfo::id` it runs on (None = no account detected for its CLI).
    account: Option<String>,
    task_id: Option<Id>,
    workspace_id: Option<Id>,
    cwd: PathBuf,
    /// Lead, reviewers and between-task chats: never auto-approve anything that writes.
    read_only: bool,
    token: String,
    /// Between TurnStarted and TurnCompleted.
    turn_active: bool,
    /// Prompts sent that no `TurnStarted` (a turn of its own) or `PromptSteered` (the CLI put
    /// it into the running turn) has accounted for yet.
    queued: u32,
    /// Some while the CLI is still in its handshake (`spawn_run` holds the agent's place, with
    /// a `handle` nobody listens to): the prompts sent meanwhile, in order.
    starting: Option<Vec<String>>,
    /// Those prompts once the CLI is up, until the run's first prompt (the one it was started
    /// for) goes out: they follow it.
    waited: Vec<String>,
    /// Codly asked it to shut down (task done, user stop, app exit).
    stopping: bool,
    /// Turns completed in this run (the gate checks no turn ended while it ran).
    turns: u64,
    /// Last assistant message of the current or last turn.
    last_text: Option<String>,
    turn_messages: u32,
    /// First line of the latest user message (solo commit messages).
    last_prompt: Option<String>,
    /// A prompt of this run carried the agent's career block (`with_briefing`): once in a run.
    briefed: bool,
    /// Lead messages (codly_message_member) whose answer goes back to that Lead.
    answers: Vec<Answer>,
    /// Started only to answer the Lead: shut down once every answer went out.
    answer_only: bool,
    /// Turns in a row that ended on an error or at the turn limit; a completed turn resets it.
    failed_turns: u32,
    /// The last error the CLI reported in the current or last turn.
    last_error: Option<String>,
    /// The continue prompt a failed turn still owes this worker. It goes out after the retry
    /// wait, when another turn completes or when you resume the worker, whichever is first.
    continue_owed: Option<String>,
    /// When its last event came, and what the watchdog did about a silence (watchdog.rs).
    watch: watchdog::Watch,
    /// Who asked its turn to stop, and whether its adapter gave that turn up (interrupts.rs).
    interrupt: interrupts::Interrupt,
    /// The turn that runs, or ran last, took no prompt: the CLI started it by itself.
    self_started: bool,
    /// What it has at work beside its own turns, and the gate's wait for it (background.rs).
    background: background::Background,
    /// Its MCP servers and its last list of background tasks, for a snapshot (live_session.rs).
    session_rows: live_session::SessionRows,
}

/// A member's reply the Lead of `thread` waits for: the reply of turn number `due`.
struct Answer {
    due: u64,
    ws_id: Id,
    thread: String,
}

struct Inner {
    cfg: CoreConfig,
    store: Store,
    bus: broadcast::Sender<EventRow>,
    events_tx: mpsc::UnboundedSender<AdapterEvent>,
    spawner: Arc<dyn Spawner>,
    mcp: OnceLock<Arc<McpServer>>,
    git: Git,
    base_env: HashMap<String, String>,
    clis: RwLock<Vec<CliInfo>>,
    fixed_clis: bool,
    settings: RwLock<Settings>,
    ws: RwLock<Option<Workspace>>,
    /// The code indexes that are loaded, by office: the open one's and those of offices with work.
    index: RwLock<HashMap<Id, SharedIndex>>,
    use_index: bool,
    live: Mutex<HashMap<Id, Live>>,
    /// Per-agent live controls (block tools, stop after this step, held notes); see controls.rs.
    controls: Mutex<HashMap<Id, controls::AgentControl>>,
    /// Serializes git mutations of the repository (worktrees, refs, commits, merges).
    repo_lock: tokio::sync::Mutex<()>,
    /// The merge queue: one merge into an integration branch at a time.
    merge_lock: tokio::sync::Mutex<()>,
    sched_lock: tokio::sync::Mutex<()>,
    /// Serializes Lead creation, spawning, eviction and delivery of queued Lead turns.
    lead_lock: tokio::sync::Mutex<()>,
    kick: Notify,
    /// Tasks whose gate is running (one per task at a time) → "run it again when done"
    /// (a worker turn ended while it ran).
    gating: Mutex<HashMap<Id, bool>>,
    /// Rounds used per task: fix rounds (verify, scope, review feedback) and, apart, merge
    /// conflict rounds; a user retry resets them. Kept in the store too (`resume.rs`).
    fix_rounds: Mutex<HashMap<Id, gate::Rounds>>,
    /// Reminders sent to a run that ended without what the gate needs from it, by run: a
    /// reviewer's verdict, a worker's report.
    nudges: Mutex<HashMap<Id, u32>>,
    /// The request threads' Leads: per-Lead turn queues (codly_ask_lead forwarding), LRU
    /// use, and turns waiting for a free Lead slot.
    leads: Mutex<lead::LeadPool>,
    shutting_down: AtomicBool,
    /// How many runs the last `shutdown` gave up waiting for (`Core::runs_given_up`).
    runs_given_up: std::sync::atomic::AtomicUsize,
    /// Agent names and task keys by id, for readable knowledge-graph entities. An agent's goes
    /// when it is let go, a task's when it is done or cancelled, or its plan is closed.
    labels: Mutex<HashMap<Id, String>>,
    /// Every sign-in of every installed CLI, in your order (`limits` empty: see `quota`).
    accounts: RwLock<Vec<AccountInfo>>,
    /// Latest usage windows per account id (from RateLimit events; persisted in `kv`).
    quota: Mutex<HashMap<String, Vec<UsageWindow>>>,
    /// Artifact files already announced (absolute path + size), so rewrites re-announce, by the
    /// agent whose event named them (None: an event of no agent). An agent's go when it is let go.
    artifacts_seen: Mutex<HashMap<Option<Id>, HashSet<String>>>,
    /// Files to copy into `artifacts/` and announce (`ingest::copy_artifacts` does it, so a
    /// copy never runs on the ingest task).
    artifact_copies: mpsc::UnboundedSender<ingest::ArtifactCopy>,
    /// Open (and just-closed) job offers, by task.
    offers: Mutex<HashMap<Id, JobOffer>>,
    /// How long a job offer stays up (ms); 0 = hire at once (the default, and in tests).
    hiring_window_ms: std::sync::atomic::AtomicU64,
    /// Model names per CLI (`Inner::cli_model_names`), for the Lead's consultant choices.
    models: Mutex<HashMap<Provider, Vec<String>>>,
    /// A refresh of the accounts also reads each Codex sign-in's usage (`pull_codex_limits`).
    /// On; `Core::set_codex_usage_reads` switches it off for tests beside a real Codex.
    codex_usage_reads: AtomicBool,
    /// Circuit breaker: its settings and the per-agent signals.
    breaker: Mutex<breaker_run::Runtime>,
    /// How long Codly waits before it asks a worker whose turn failed to continue: one wait
    /// per retry, then the task is blocked (`ingest::TURN_RETRY_WAITS`; tests shorten them).
    turn_retry_waits: RwLock<Vec<Duration>>,
    /// How long the gate waits for a worker's background work before Codly stops it
    /// (`background::WAIT`; tests shorten it).
    background_wait: RwLock<Duration>,
    /// Where each agent's MCP servers stood in their last rows on record (`live_session.rs`).
    mcp_recorded: Mutex<live_session::McpRecorded>,
    /// Workers that failed lately: failures in a row per task, and when each starts again.
    retries: Mutex<retry::Retries>,
    /// The stuck plans Codly told you about: plan → the tasks that stopped it (`stuck.rs`).
    stuck_told: Mutex<HashMap<Id, String>>,
    /// The last look for plans merged outside Codly, per office.
    merge_looks: Mutex<HashMap<Id, plans::MergeLook>>,
    /// 1:1 agents whose work "Check the work" checks now: one run for an agent at a time.
    checking: Mutex<HashSet<Id>>,
    /// Agents that a message from outside Codly reached: which of their turns work for it
    /// (`outside.rs`).
    outside_turns: Mutex<HashMap<Id, outside::Turns>>,
    /// One choice about the required checks at a time re-checks the tasks that waited for it
    /// (`required_checks.rs`): a second choice waits for the first one's tasks.
    rechecks: tokio::sync::Mutex<()>,
    /// Work was under way when Codly last closed, and it waits for your Resume (`resume.rs`).
    held_work: Mutex<Option<resume::Hold>>,
}

// ───────────── poison-tolerant locks: a panic elsewhere must not wedge the core ─────────────

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn read<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|e| e.into_inner())
}
fn write<T>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|e| e.into_inner())
}

/// Panic boundary for the index, memory and env modules: a panic there becomes an error
/// instead of escaping into the orchestrator.
fn guard<T>(what: &str, f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            Err(anyhow!("{what} unavailable ({msg})"))
        }
    }
}

fn row(agent: Option<&str>, task: Option<&str>, run: Option<&str>, kind: EventKind) -> EventRow {
    EventRow {
        id: 0,
        ts: now_ms(),
        agent_id: agent.map(String::from),
        task_id: task.map(String::from),
        run_id: run.map(String::from),
        workspace_id: None,
        kind,
    }
}

/// The event of one chat message, not yet written (`Inner::chat`).
fn chat_row(thread: &str, author: &str, text: &str, attachment: Option<Value>, item_id: Option<String>) -> EventRow {
    let message = ChatMessage { id: new_id(), thread: thread.into(), author: author.into(), text: text.into(), attachment, ts: now_ms(), item_id };
    // Attributed to the agent of a 1:1 thread, or to the agent who wrote it (the Lead).
    let agent = thread.strip_prefix("agent:").or((author != "user" && author != "codly").then_some(author));
    row(agent, None, None, EventKind::Chat { message })
}

async fn capture_env() -> HashMap<String, String> {
    let job = tokio::task::spawn_blocking(|| crate::env::capture_login_env(Duration::from_secs(5)));
    let captured = match tokio::time::timeout(Duration::from_secs(6), job).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            tracing::warn!("login env capture unavailable: {e}");
            None
        }
        Err(_) => {
            tracing::warn!("login env capture timed out");
            None
        }
    };
    guard("env::base_env", || Ok(crate::env::base_env(captured))).unwrap_or_else(|e| {
        tracing::warn!("{e}; using the process environment");
        std::env::vars().collect()
    })
}

async fn detect_clis(base: &HashMap<String, String>, shell_auth: bool) -> Vec<CliInfo> {
    let base = base.clone();
    let job = tokio::spawn(async move { crate::env::detect_all(&base, shell_auth).await });
    match tokio::time::timeout(Duration::from_secs(30), job).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            tracing::warn!("CLI detection unavailable: {e}");
            vec![]
        }
        Err(_) => {
            tracing::warn!("CLI detection timed out");
            vec![]
        }
    }
}

/// Settings' accounts as ids will see them: homes absolute (`~` expanded, no trailing slash;
/// empty = the default sign-in), none for CLIs without an account variable, labels trimmed,
/// one entry per sign-in (the first wins).
fn normalize_accounts(list: Vec<AccountConfig>, base: &HashMap<String, String>) -> anyhow::Result<Vec<AccountConfig>> {
    let mut out: Vec<AccountConfig> = vec![];
    for mut a in list {
        a.home = match a.home.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
            _ if crate::env::account_var(a.provider).is_none() => None,
            None => None,
            Some(h) => Some(
                crate::env::normalize_home(h, base)
                    .ok_or_else(|| anyhow!("the {} folder '{h}' must be an absolute path or start with ~/", a.provider.label()))?,
            ),
        };
        a.label = a.label.map(|l| l.trim().to_string()).filter(|l| !l.is_empty());
        if !out.iter().any(|x| x.provider == a.provider && x.home == a.home) {
            out.push(a);
        }
    }
    Ok(out)
}

impl Core {
    /// Open the DB (migrate), capture the login env, detect CLIs, start the MCP server,
    /// reconcile runs left over from a crash, reopen the last workspace if any.
    pub async fn start(cfg: CoreConfig) -> anyhow::Result<Arc<Core>> {
        Core::start_with(cfg, StartOptions { index: true, ..Default::default() }).await
    }

    /// `start` with injectable seams (fake agents, fixed env and CLIs, no index).
    pub async fn start_with(cfg: CoreConfig, opts: StartOptions) -> anyhow::Result<Arc<Core>> {
        for d in ["runs", "worktrees", "index"] {
            std::fs::create_dir_all(cfg.data_dir.join(d)).with_context(|| format!("create {}", cfg.data_dir.join(d).display()))?;
        }
        // Other runs' MCP tokens and transcripts: owner-only, and never an agent's to read.
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(cfg.data_dir.join("runs"), std::fs::Permissions::from_mode(0o700))?;
        }
        approvals::protect_dir(&cfg.data_dir);
        let store = Store::open(&cfg.data_dir.join(store::FILE))?;
        let settings = store.settings()?;
        let base_env = match opts.env {
            Some(e) => e,
            None => capture_env().await,
        };
        let git = Git::detect(base_env.clone());
        let fixed_clis = opts.clis.is_some();
        let clis = match opts.clis {
            Some(c) => c,
            None => detect_clis(&base_env, settings.claude_shell_auth).await,
        };
        // Fixed CLIs (tests) are not probed: every account takes its CLI's state.
        let accounts =
            accounts::detect(&base_env, &clis, &settings.accounts, !fixed_clis, None, settings.claude_shell_auth).await.unwrap_or_default();
        let quota = accounts::stored_limits(&store);
        let rounds = resume::stored_rounds(&store);
        let outside_turns = outside::stored(&store)?;
        let breaker = Mutex::new(breaker_run::Runtime::load(&store));
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (artifact_copies, artifact_jobs) = mpsc::unbounded_channel();
        let (bus, _) = broadcast::channel(4096);
        let inner = Arc::new(Inner {
            cfg: cfg.clone(),
            store,
            bus,
            events_tx,
            spawner: opts.spawner.unwrap_or_else(|| Arc::new(CliSpawner)),
            mcp: OnceLock::new(),
            git,
            base_env,
            clis: RwLock::new(clis),
            fixed_clis,
            settings: RwLock::new(settings),
            ws: RwLock::new(None),
            index: RwLock::new(HashMap::new()),
            use_index: opts.index,
            live: Mutex::new(HashMap::new()),
            controls: Mutex::new(HashMap::new()),
            repo_lock: tokio::sync::Mutex::new(()),
            merge_lock: tokio::sync::Mutex::new(()),
            sched_lock: tokio::sync::Mutex::new(()),
            lead_lock: tokio::sync::Mutex::new(()),
            kick: Notify::new(),
            gating: Mutex::new(HashMap::new()),
            fix_rounds: Mutex::new(rounds),
            nudges: Mutex::new(HashMap::new()),
            leads: Mutex::new(lead::LeadPool::default()),
            shutting_down: AtomicBool::new(false),
            runs_given_up: std::sync::atomic::AtomicUsize::new(0),
            labels: Mutex::new(HashMap::new()),
            accounts: RwLock::new(accounts),
            quota: Mutex::new(quota),
            artifacts_seen: Mutex::new(HashMap::new()),
            artifact_copies,
            offers: Mutex::new(HashMap::new()),
            hiring_window_ms: std::sync::atomic::AtomicU64::new(0),
            models: Mutex::new(HashMap::new()),
            codex_usage_reads: AtomicBool::new(true),
            breaker,
            turn_retry_waits: RwLock::new(ingest::TURN_RETRY_WAITS.to_vec()),
            background_wait: RwLock::new(background::WAIT),
            mcp_recorded: Mutex::new(HashMap::new()),
            retries: Mutex::new(retry::Retries::default()),
            stuck_told: Mutex::new(HashMap::new()),
            merge_looks: Mutex::new(HashMap::new()),
            checking: Mutex::new(HashSet::new()),
            outside_turns: Mutex::new(outside_turns),
            rechecks: tokio::sync::Mutex::new(()),
            held_work: Mutex::new(None),
        });
        let mcp = McpServer::start(cfg.data_dir.join("mcp.sock"), tools::handler(Arc::downgrade(&inner))).await?;
        let _ = inner.mcp.set(mcp);
        inner.recover().await;
        tokio::spawn(ingest::run(inner.clone(), events_rx));
        tokio::spawn(ingest::copy_artifacts(inner.clone(), artifact_jobs));
        tokio::spawn(plans::scheduler_loop(inner.clone()));
        tokio::spawn(triggers::run(inner.clone()));
        tokio::spawn(breaker_run::beat_loop(inner.clone()));
        tokio::spawn(housekeeping::sweeper(inner.clone()));
        tokio::spawn(watchdog::run(inner.clone()));
        match inner.store.last_workspace() {
            Ok(Some(ws)) => {
                if let Err(e) = inner.open_workspace(&ws.repo_path).await {
                    tracing::warn!("could not reopen {}: {e}", ws.repo_path);
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("reading the last workspace failed: {e}"),
        }
        Ok(Arc::new(Core { inner }))
    }

    /// Live stream of every event: persisted rows (id > 0), and with id = 0 the ephemeral
    /// deltas and an agent's live changes (its activity and usage: `update_agent`).
    pub fn subscribe(&self) -> broadcast::Receiver<EventRow> {
        self.inner.bus.subscribe()
    }

    /// Full state for a (re)connecting UI. `as_of` = last persisted event id.
    pub async fn snapshot(&self) -> anyhow::Result<Snapshot> {
        self.inner.snapshot().await
    }

    /// Look for the CLIs again and ask each who is signed in. The onboarding polls this, so it
    /// never asks for a quota (`Inner::pull_quota` reads a credential).
    pub async fn redetect_clis(&self) -> anyhow::Result<Vec<CliInfo>> {
        let i = &self.inner;
        if !i.fixed_clis {
            let clis = detect_clis(&i.base_env, i.settings().claude_shell_auth).await;
            *write(&i.clis) = clis;
        }
        i.redetect_accounts(false).await;
        Ok(i.clis())
    }

    /// Every sign-in of every installed CLI, in your order, with the usage windows its agents
    /// last reported (`limits`). `refresh` = ask each CLI again who is signed in, ask each Codex
    /// sign-in's app-server for its usage windows (≤ 15 s) and, only with
    /// `Settings.read_claude_quota` on, ask Anthropic for each Claude sign-in's quota (≤ 10 s).
    pub async fn accounts(&self, refresh: bool) -> anyhow::Result<Vec<AccountInfo>> {
        if refresh {
            self.inner.redetect_accounts(false).await;
            tokio::join!(self.inner.pull_quota(), self.inner.pull_codex_limits());
        }
        Ok(self.inner.accounts())
    }

    pub async fn recent_workspaces(&self) -> anyhow::Result<Vec<RecentWorkspace>> {
        self.inner.store.recent_workspaces(20)
    }

    /// Open (or create) the workspace for a git repo. Starts the Lead agent lazily on
    /// first chat; indexes the repo in the background.
    pub async fn open_workspace(&self, repo_path: &str) -> anyhow::Result<Workspace> {
        self.inner.open_workspace(repo_path).await
    }

    /// The current settings (what `update_settings` last saved).
    pub fn settings(&self) -> Settings {
        self.inner.settings()
    }

    pub async fn update_settings(&self, settings: Settings) -> anyhow::Result<Settings> {
        let mut s = settings;
        s.max_parallel = s.max_parallel.clamp(1, 8);
        s.max_per_provider = s.max_per_provider.clamp(1, s.max_parallel);
        s.verify_timeout_secs = s.verify_timeout_secs.clamp(1, 24 * 3600); // 0 would stop every check at once
        let mut seen = HashSet::new();
        s.worker_providers.retain(|p| seen.insert(*p));
        s.accounts = normalize_accounts(std::mem::take(&mut s.accounts), &self.inner.base_env)?;
        s.lead_account = s.lead_account.filter(|a| !a.trim().is_empty());
        let repo_members = self.inner.workspace().map(|w| self.inner.store.workspace_team(&w.id)).transpose()?.unwrap_or_default().members;
        s.team = team::normalize_team(std::mem::take(&mut s.team), &repo_members)?;
        let accounts_changed = self.inner.settings().accounts != s.accounts;
        let team_changed = self.inner.settings().team != s.team;
        let to_always = self.inner.settings().resume_on_launch != ResumeOnLaunch::Always && s.resume_on_launch == ResumeOnLaunch::Always;
        self.inner.store.save_settings(&s)?;
        *write(&self.inner.settings) = s.clone();
        if accounts_changed {
            self.inner.redetect_accounts(true).await; // only a newly listed home is probed
        }
        if team_changed && let Some(ws) = self.inner.workspace() {
            self.inner.sync_team(&ws)?;
        }
        if to_always {
            // The work that waits for your Resume since the restart goes on now (`resume.rs`).
            self.inner.resume_for_always().await;
        }
        self.inner.kick();
        self.inner.permissions_changed().await;
        Ok(s)
    }

    /// A request thread's own mode, permissions and Lead model (None fields = Settings defaults).
    pub async fn set_request_prefs(&self, thread: &str, prefs: RequestPrefs) -> anyhow::Result<RequestPrefs> {
        let prefs = self.inner.set_request_prefs(thread, prefs)?;
        self.inner.permissions_changed().await;
        Ok(prefs)
    }

    /// The open repo's changes to the global team (switch members off, add its own).
    pub async fn set_workspace_team(&self, team: WorkspaceTeam) -> anyhow::Result<WorkspaceTeam> {
        self.inner.set_workspace_team(team)
    }

    /// thread = "lead" or "lead:<id>" → a turn for that request thread's own Lead (spawned
    /// on demand; at most 3 Leads live, a 4th waits for a free slot);
    /// thread = "agent:<id>" → a 1:1 turn for that agent (personal chat).
    /// Returns once the message is recorded and handed over, never after the agent's turn.
    pub async fn send_chat(&self, thread: &str, text: &str) -> anyhow::Result<()> {
        let text = text.trim();
        if text.is_empty() {
            bail!("empty message");
        }
        if is_lead_thread(thread) {
            if thread.strip_prefix("lead:").is_some_and(|id| id.trim().is_empty()) {
                bail!("unknown thread {thread}");
            }
            return self.inner.chat_lead(thread, text).await;
        }
        let Some(agent_id) = thread.strip_prefix("agent:") else { bail!("unknown thread {thread}") };
        self.inner.chat_agent(agent_id, text).await
    }

    /// Approve a plan the Lead submitted: create the integration branch and start scheduling.
    pub async fn run_plan(&self, plan_id: &str) -> anyhow::Result<()> {
        self.inner.run_plan(plan_id).await
    }

    pub async fn cancel_plan(&self, plan_id: &str) -> anyhow::Result<()> {
        self.inner.cancel_plan(plan_id).await
    }

    /// Close a request thread: its Lead stops, its unfinished plans are cancelled and it leaves
    /// the tabs (archived as "closed:<thread>:<ms>", nothing deleted). Reload the snapshot after.
    pub async fn close_thread(&self, thread: &str) -> anyhow::Result<()> {
        self.inner.close_thread(thread).await
    }

    /// The requests closed in the open repo, newest first (at most `store::CLOSED_LISTED`).
    pub async fn closed_requests(&self) -> anyhow::Result<Vec<ClosedRequest>> {
        let ws = self.inner.require_ws()?;
        self.inner.store.closed_requests(&ws.id, store::CLOSED_LISTED)
    }

    /// One closed request of the open repo, to read again: `thread` is its archive thread, from
    /// `closed_requests`. Open conversations are not read this way (the snapshot has them).
    pub async fn closed_request(&self, thread: &str) -> anyhow::Result<ClosedTranscript> {
        if !thread.starts_with("closed:") {
            bail!("{thread} is not a closed request");
        }
        let ws = self.inner.require_ws()?;
        self.inner.store.closed_transcript(&ws.id, thread, store::CLOSED_MESSAGES)
    }

    pub async fn resolve_approval(&self, approval_id: &str, decision: ApprovalDecision) -> anyhow::Result<()> {
        self.inner.answer_approval(approval_id, decision).await
    }

    pub async fn interrupt_agent(&self, agent_id: &str) -> anyhow::Result<()> {
        let mut live = lock(&self.inner.live);
        let l = live.get_mut(agent_id).ok_or_else(|| anyhow!("that agent is not running"))?;
        if !l.send_interrupt(interrupts::Asker::You) {
            bail!("that agent's process is gone");
        }
        Ok(())
    }

    pub async fn stop_agent(&self, agent_id: &str) -> anyhow::Result<()> {
        self.inner.stop_agent(agent_id).await
    }

    /// How long a job offer stays up in the office before the Lead's pick is hired
    /// (the app sets 30 s; 0, the default, hires at once). Offers are posted only with the
    /// office rules on (`Settings::game_rules`).
    pub fn set_hiring_window(&self, d: std::time::Duration) {
        self.inner.set_hiring_window(d);
    }

    /// You pick who gets the job (an index into the offer's applicants).
    pub fn pick_applicant(&self, offer_id: &str, index: usize) -> anyhow::Result<()> {
        let ws = self.inner.require_ws()?;
        if !self.inner.close_offer(&ws.id, offer_id, Some(index)) {
            bail!("that job offer is closed");
        }
        Ok(())
    }

    /// Applicants for the add-agent wizard (names and colors free in the open repo).
    pub fn applicants(&self, n: usize) -> anyhow::Result<Vec<Applicant>> {
        let ws = self.inner.require_ws()?;
        let agents = self.inner.store.agents(&ws.id)?;
        let names: Vec<String> = agents.iter().map(|a| a.name.clone()).collect();
        let colors: Vec<i64> = agents.iter().map(|a| a.color).collect();
        Ok(crate::career::applicants(n.min(5), now_ms() as u64, &names, &colors))
    }

    /// Workers let go in the open repo, who keep their career: the office's ghosts.
    pub fn ghosts(&self) -> anyhow::Result<Vec<Agent>> {
        let ws = self.inner.require_ws()?;
        self.inner.ghosts(&ws.id)
    }

    /// Bring a ghost back as a regular worker (same name, look, career and memory).
    pub fn bring_back(&self, agent_id: &str) -> anyhow::Result<Agent> {
        let ws = self.inner.require_ws()?;
        let a = self.inner.bring_back(&ws.id, agent_id)?;
        self.inner.decide(Some(&ws.id), None, "staff", format!("brought {} back", a.name), serde_json::json!({ "agent": a.id }))?;
        self.inner.kick();
        Ok(a)
    }

    /// Let go an agent you hired: it becomes a ghost you can bring back. Refused mid-task, for
    /// the Lead and for team members.
    pub async fn let_go(&self, agent_id: &str) -> anyhow::Result<Agent> {
        let ws = self.inner.require_ws()?;
        let a = self.inner.let_go(&ws, agent_id).await?;
        self.inner.kick();
        Ok(a)
    }

    /// Your other offices (repos opened before, still on disk), with their crews: where an agent
    /// can transfer to. The open repo is not one of them.
    pub fn offices(&self) -> anyhow::Result<Vec<Office>> {
        let ws = self.inner.workspace();
        self.inner.offices(ws.as_ref().map(|w| w.id.as_str()))
    }

    /// The names of an office and of an agent, for a notification that says who needs you where.
    pub fn names_for(&self, ws: Option<&str>, agent: Option<&str>) -> (Option<String>, Option<String>) {
        let store = &self.inner.store;
        let office = ws.and_then(|id| store.workspace(id).ok().flatten()).map(|w| w.name);
        (office, agent.and_then(|id| store.agent(id).ok().flatten()).map(|a| a.name))
    }

    /// Transfer an agent from the open repo to another of your offices (`offices`): same id,
    /// career, traits, stamina, look and memory; trust, friends, mentor and its CLI session stay
    /// behind. Refused for the Lead, a team member, mid-task or mid-turn, and when someone with
    /// its name already works there.
    pub async fn transfer_agent(&self, agent_id: &str, to_workspace_id: &str) -> anyhow::Result<Agent> {
        let ws = self.inner.require_ws()?;
        let a = self.inner.transfer_agent(&ws, agent_id, to_workspace_id).await?;
        self.inner.kick();
        Ok(a)
    }

    /// Set how much you trust an agent (`career::trust_allows`): any level at any time, whatever
    /// its rank; Intern takes it all back. A change is recorded as a decision.
    pub fn trust_agent(&self, agent_id: &str, level: Rank) -> anyhow::Result<Agent> {
        let ws = self.inner.require_ws()?;
        self.inner.set_trust(&ws, agent_id, level)
    }

    /// The office sends an agent home to rest until `until` (ms), or calls it back (None). With
    /// the office rules on (`Settings::game_rules`) the Lead gives an agent at home no new work;
    /// otherwise it is only shown. Nothing else changes (its conversation and session stay as
    /// they are). The Lead never goes home: you talk to it.
    pub fn set_agent_home(&self, agent_id: &str, until: Option<i64>) -> anyhow::Result<Agent> {
        if until.is_some() && self.inner.agent(agent_id)?.role == Role::Lead {
            anyhow::bail!("the Lead never goes home");
        }
        let now = now_ms();
        let a = self.inner.update_agent(agent_id, |a| {
            // It left now, unless it was already at home (its stay only moved).
            let home = a.away_until.is_some_and(|t| t > now);
            a.away_since = until.and(if home { a.away_since } else { Some(now) });
            a.away_until = until;
            if until.is_some() {
                a.tired_since = None; // it rests at home
            }
        })?;
        // Back: a task that waited for it starts now, not at the next tick.
        self.inner.kick();
        Ok(a)
    }

    /// The office reports that an agent is tired (its energy fell under 30%) or rested again.
    /// With the office rules on, a hint for the Lead's board and the scheduler's tiebreaks:
    /// nobody is refused work.
    pub fn set_agent_tired(&self, agent_id: &str, tired: bool) -> anyhow::Result<Agent> {
        let a = self.inner.agent(agent_id)?;
        if a.tired_since.is_some() == tired {
            return Ok(a);
        }
        self.inner.update_agent(agent_id, |a| a.tired_since = tired.then(now_ms))
    }

    /// The office reports a shift the agent worked and rested from, or a sickness (its stamina
    /// grows with shifts and drops a little with each sickness).
    pub fn note_rest(&self, agent_id: &str, sick: bool) -> anyhow::Result<Agent> {
        self.inner.update_agent(agent_id, |a| crate::career::rest(&mut a.career, sick))
    }

    /// The office reports two agents who spent a break together (a game, a coffee): friends.
    pub fn note_hangout(&self, a: &str, b: &str) {
        self.inner.together(&a.to_string(), &b.to_string());
    }

    /// What the office did since `since` (ms), for the daily edition and the morning standup.
    pub fn digest(&self, since: i64) -> anyhow::Result<Digest> {
        let ws = self.inner.require_ws()?;
        self.inner.digest(&ws.id, since)
    }

    /// The player's coins, across every repo (no repo needs to be open).
    pub fn wallet(&self) -> anyhow::Result<Wallet> {
        wallet::wallet(&self.inner.store)
    }

    /// Build/Buy: the wallet and an office's furniture (`ws`; None: the open repo's).
    pub fn shop(&self, ws: Option<&str>) -> anyhow::Result<Shop> {
        wallet::shop(&self.inner.store, &self.office(ws)?)
    }

    /// Buy a piece of furniture and put it down (if the wallet has the coins), or move one
    /// already bought (same `uid`).
    pub fn place(&self, ws: Option<&str>, piece: Placed) -> anyhow::Result<Shop> {
        wallet::place(&self.inner.store, &self.office(ws)?, piece)
    }

    /// Sell a piece of furniture back for the full price.
    pub fn sell(&self, ws: Option<&str>, uid: &str) -> anyhow::Result<Shop> {
        wallet::sell(&self.inner.store, &self.office(ws)?, uid)
    }

    /// Developer panel: give coins. Flags the wallet for good.
    pub fn dev_grant(&self, amount: i64) -> anyhow::Result<Wallet> {
        self.inner.developer()?;
        if !(1..=1_000_000).contains(&amount) {
            bail!("grant between 1 and 1,000,000 coins");
        }
        let w = wallet::grant(&self.inner.store, amount, wallet::CHEAT)?;
        let ws = self.inner.workspace();
        self.inner.decide(ws.as_ref().map(|w| w.id.as_str()), None, "developer", format!("cheat: +{amount} coins"), serde_json::json!({ "coins": amount }))?;
        Ok(w)
    }

    /// Developer panel: give an agent XP, through its career (a promotion follows, noted as a
    /// "Cheat" milestone). Its XP is coins too, so it flags the wallet for good.
    pub fn dev_give_xp(&self, agent_id: &str, xp: i64) -> anyhow::Result<Agent> {
        self.inner.developer()?;
        if !(1..=100_000).contains(&xp) {
            bail!("give between 1 and 100,000 XP");
        }
        if self.inner.agent(agent_id)?.role == Role::Lead {
            bail!("the Lead has no career");
        }
        wallet::mark_cheated(&self.inner.store)?;
        let now = now_ms();
        let a = self.inner.update_agent(agent_id, |a| {
            crate::career::credit(&mut a.career, crate::career::Credit::Cheat(xp), now);
        })?;
        let ws = self.inner.workspace();
        self.inner.decide(ws.as_ref().map(|w| w.id.as_str()), None, "developer", format!("cheat: +{xp} XP for {}", a.name), serde_json::json!({ "agent": a.id, "xp": xp }))?;
        Ok(a)
    }

    /// Developer panel: the open repo's lot back to a gift Garage (what stood there sells back).
    pub fn dev_reset_office(&self) -> anyhow::Result<Shop> {
        self.inner.developer()?;
        let ws = self.inner.require_ws()?;
        let shop = wallet::reset_office(&self.inner.store, &ws.id)?;
        self.inner.decide(Some(&ws.id), None, "developer", "reset the office", serde_json::json!({}))?;
        Ok(shop)
    }

    /// Build mode: an office's lot (`ws`; None: the open repo's), made on the first read (the
    /// Studio for a repo with history, the Garage for a new one).
    pub fn lot(&self, ws: Option<&str>) -> anyhow::Result<Lot> {
        self.inner.lot(&self.office(ws)?)
    }

    /// Build mode: check, price and store an office's lot (refused if the wallet can't pay
    /// for what changed); returns it as stored, the wallet and the cost.
    pub fn save_lot(&self, ws: Option<&str>, lot: Lot) -> anyhow::Result<LotSaved> {
        self.inner.save_lot(&self.office(ws)?, lot)
    }

    /// The office a Build/Buy call is for. The UI names it: by the time a save lands (Build mode
    /// saves as it closes, which a switch of office does), the open repo can be another one, and
    /// its lot must not get this office's walls and furniture.
    fn office(&self, ws: Option<&str>) -> anyhow::Result<String> {
        match ws {
            Some(id) => Ok(id.to_string()),
            None => Ok(self.inner.require_ws()?.id),
        }
    }

    /// The neighbourhood: every plot, yours and for sale, with the repo on each (no repo needs to
    /// be open).
    pub fn lots(&self) -> anyhow::Result<Vec<LotSlot>> {
        lots::list(&self.inner.store)
    }

    /// A plot's lot, for drawing it from outside (a bare plot if it isn't yours).
    pub fn lot_on(&self, slot_id: &str) -> anyhow::Result<Lot> {
        lots::lot_on(&self.inner.store, slot_id)
    }

    /// Buy a plot, bare or with a ready-made design (`template`) on it, at the plot's price plus
    /// the design's at build prices; or put a design on a bare plot of yours.
    pub fn buy_lot(&self, slot_id: &str, template: Option<&str>) -> anyhow::Result<Wallet> {
        lots::buy(&self.inner.store, slot_id, template)
    }

    /// Sell a plot (no office on it): 80% of the land, its contents at their sell-back rates,
    /// gifts for nothing.
    pub fn sell_lot(&self, slot_id: &str) -> anyhow::Result<Wallet> {
        lots::sell(&self.inner.store, slot_id)
    }

    /// Move a repo's office to another plot of yours with none on it: its furniture comes along
    /// (what doesn't fit goes to storage), the building stays. Returns the neighbourhood.
    pub fn move_office(&self, workspace_id: &str, slot_id: &str) -> anyhow::Result<Vec<LotSlot>> {
        lots::move_office(&self.inner.store, workspace_id, slot_id)
    }

    /// Close an office: the repo leaves Codly and its plot is freed; nothing is deleted, and opening
    /// the repo again brings it back. Returns the neighbourhood.
    pub async fn close_office(&self, workspace_id: &str) -> anyhow::Result<Vec<LotSlot>> {
        self.inner.close_office(workspace_id).await?;
        self.inner.kick();
        lots::list(&self.inner.store)
    }

    /// An agent as a `codly/agent@1` file (see `hires.rs`).
    pub fn export_agent(&self, agent_id: &str) -> anyhow::Result<String> {
        self.inner.export_agent(agent_id)
    }

    /// The open repo's office as a `codly/office@1` file: its lot and its crew's names, looks,
    /// ranks and public stats; no code, paths or prompts (see `snapshot.rs`).
    pub fn export_office(&self) -> anyhow::Result<String> {
        self.inner.export_office()
    }

    /// Create a Solo agent for 1:1 chat ("hire").
    /// `title`: one of `ROLE_TITLES` (its badge), or None.
    pub async fn hire_agent(&self, provider: Provider, model: Option<String>, title: Option<String>) -> anyhow::Result<Agent> {
        self.inner.hire_agent(provider, model, title).await
    }

    /// "Generate with AI": a manifest draft from Claude, forced into the hire schema (nothing is started).
    pub async fn hire_draft(&self, brief: &str) -> anyhow::Result<crate::hire::HireReview> {
        self.inner.hire_draft(brief).await
    }

    /// Start the 1:1 agent a reviewed hire manifest describes (the add-agent wizard's last step).
    /// Re-validates everything; `confirm_shell` = the person accepted shell metacharacters in a custom command.
    pub async fn hire_from_manifest(&self, manifest: crate::hire::HireManifest, confirm_shell: bool) -> anyhow::Result<Agent> {
        self.inner.hire_from_manifest(manifest, confirm_shell).await
    }

    /// Change how an agent looks in the office: its `look_seed` (a seed, plus the picks made in
    /// the office's look editor after a `#`). Only the office reads it.
    pub async fn set_agent_look(&self, agent_id: &str, look_seed: &str) -> anyhow::Result<Agent> {
        let s = look_seed.trim();
        if s.is_empty() || s.len() > 200 || s.chars().any(char::is_control) {
            anyhow::bail!("not a valid look");
        }
        self.inner.update_agent(agent_id, |a| a.look_seed = s.to_string())
    }

    /// Switch a 1:1 agent to another model (None = the CLI's default).
    pub async fn set_agent_model(&self, agent_id: &str, model: Option<String>) -> anyhow::Result<Agent> {
        self.inner.set_agent_model(agent_id, model).await
    }

    /// Asks the vendor whether it takes the credential its CLI would get: a fresh token from the
    /// token command, else the saved key (also while the vendor is off, to test it first). Every
    /// outcome is a `ByokCheck` for the screen; it never carries the credential.
    pub async fn byok_test(&self, vendor: crate::byok::Vendor) -> anyhow::Result<crate::byok_check::ByokCheck> {
        use crate::byok::ByokSource;
        use crate::byok_check::{ByokCheck, check};
        let credential = match self.inner.settings().byok.get(vendor).clone() {
            ByokSource::Command { command } => match crate::byok::mint(&command, &self.inner.base_env).await {
                Ok(token) => token,
                Err(e) => return Ok(ByokCheck::failed(format!("The token command failed: {e:#}"))),
            },
            ByokSource::Off | ByokSource::Key => match tokio::task::spawn_blocking(move || crate::byok::global().key(vendor)).await? {
                Some(key) => key,
                None => return Ok(ByokCheck::failed(format!("No {} key is saved.", vendor.label()))),
            },
        };
        Ok(check(vendor, &credential).await)
    }

    /// A BYOK key or source changed: forget the model lists of the CLIs it concerns and ask them
    /// again, so the Lead's model choices follow (the start-agent picker asks every time).
    pub fn byok_changed(&self) {
        {
            let mut models = lock(&self.inner.models);
            for v in crate::byok::Vendor::ALL {
                models.remove(&v.cli());
            }
        }
        self.inner.warm_models();
    }

    /// The model of its CLI with the biggest context window, when bigger than the agent's own
    /// (what a new Legend is offered). None: nothing bigger, or a CLI that does not say.
    pub async fn bigger_model(&self, agent_id: &str) -> anyhow::Result<Option<ModelOffer>> {
        let a = self.inner.agent(agent_id)?;
        let windows = crate::env::model_windows(a.provider, &self.inner.base_env).await.map_err(|e| anyhow::anyhow!(e))?;
        let best = crate::env::bigger_window(&windows, a.model.as_deref(), a.usage.context_window);
        Ok(best.map(|(model, context_window)| ModelOffer { model, context_window }))
    }

    /// Ad-hoc task on the shared board (no plan). Runs when moved to Ready or assigned.
    pub async fn create_task(&self, title: &str, goal: &str) -> anyhow::Result<Task> {
        self.inner.create_task(title, goal)
    }

    /// Kanban drag-and-drop. Only user-legal transitions (e.g. backlog ↔ ready, cancel, retry).
    pub async fn move_task(&self, task_id: &str, status: TaskStatus) -> anyhow::Result<Task> {
        self.inner.move_task(task_id, status).await
    }

    /// Re-run checks, from the card of a blocked or failed task: the gate runs again with no
    /// worker turn. `allow` names the task's risky verify commands you OK'd. Returns the
    /// commands that still need your OK (then nothing ran); empty = the checks are running, or
    /// the task is Ready again for a team member that is on other work in the same worktree.
    pub async fn recheck_task(&self, task_id: &str, allow: Vec<String>) -> anyhow::Result<Vec<HeldCheck>> {
        self.inner.recheck_task(task_id, allow, gate::Rerun::You).await
    }

    /// Merge anyway, from the card of a task that its checks stopped (one failed its last fix
    /// round, ran out of time, or waits for your OK): it goes on to the scope check, the review
    /// and the merge without its verify commands. Your decision and the check that failed
    /// last stay in the task's record.
    pub async fn accept_task(&self, task_id: &str) -> anyhow::Result<Task> {
        self.inner.accept_task(task_id).await
    }

    /// Drag an agent onto a task (or None to unassign).
    pub async fn assign_task(&self, task_id: &str, agent_id: Option<&str>) -> anyhow::Result<Task> {
        self.inner.assign_task(task_id, agent_id)
    }

    /// Unified diff of a task branch against its base.
    pub async fn task_diff(&self, task_id: &str) -> anyhow::Result<String> {
        self.inner.task_diff(task_id).await
    }

    /// Unified diff of the plan's integration branch against the plan base.
    pub async fn plan_diff(&self, plan_id: &str) -> anyhow::Result<String> {
        self.inner.plan_diff(plan_id).await
    }

    /// Send back, from a task's diff: your review comments (one message: for each, the file
    /// and line, the quoted line, the comment) go to the agent that did the work. A worker
    /// still on the task reads them after its current turn and the gate checks its work again;
    /// a blocked or failed task starts again with them. Refused for a done task: its work is
    /// merged into its plan, so the comments go on the plan (`send_back_plan`), or, once the
    /// plan is in your branch, into a new request.
    pub async fn send_back_task(&self, task_id: &str, comments: &str) -> anyhow::Result<Task> {
        self.inner.send_back_task(task_id, comments).await
    }

    /// Send back, from a finished plan's diff: your review comments (`comments`, the one
    /// message Send back builds; `files`, the files they are on) become one more task of the
    /// plan, for the agent that wrote most of those files. It works on the plan's own branch,
    /// in the plan's worktree, and the plan finishes again with its checks; if it does not
    /// finish, the plan is as it was. Refused for a plan that is merged, still running, or has
    /// an open pull request: those comments are a new request, and the refusal says so.
    pub async fn send_back_plan(&self, plan_id: &str, comments: &str, files: &[String]) -> anyhow::Result<Task> {
        self.inner.send_back_plan(plan_id, comments, files).await
    }

    /// Merge the plan's integration branch into the user's current branch (refuses if the
    /// main checkout is dirty, or is not on the branch the plan started from). Returns the new
    /// HEAD sha.
    pub async fn merge_plan(&self, plan_id: &str) -> anyhow::Result<String> {
        self.inner.merge_plan(plan_id, None, false).await
    }

    /// What to tell the user before merging the plan, when the checked-out branch is not the
    /// one the plan started from (None: nothing to confirm).
    pub async fn merge_plan_warning(&self, plan_id: &str) -> anyhow::Result<Option<MergeWarning>> {
        self.inner.merge_plan_warning(plan_id).await
    }

    /// `merge_plan` after the user saw `merge_plan_warning` and chose to go on: merges into
    /// `branch`, and only if that is still the checked-out branch.
    pub async fn merge_plan_into(&self, plan_id: &str, branch: &str) -> anyhow::Result<String> {
        self.inner.merge_plan(plan_id, Some(branch), false).await
    }

    /// Undo the last merge Codly made into the user's branch, named by its commit `sha` (from
    /// `repo_sync`). Only while that is safe; otherwise the error says why not.
    pub async fn undo_merge(&self, sha: &str) -> anyhow::Result<RepoSync> {
        self.inner.undo_merge(sha).await
    }

    /// Merge a solo agent's branch into the user's current branch (same dirty-checkout rule as a
    /// plan). Returns the new HEAD sha.
    pub async fn merge_agent(&self, agent_id: &str) -> anyhow::Result<String> {
        self.inner.merge_agent(agent_id).await
    }

    /// The checkout against its upstream: ahead/behind and uncommitted tracked files.
    pub async fn repo_sync(&self) -> anyhow::Result<RepoSync> {
        self.inner.repo_sync().await
    }

    /// Commit the user's changes to tracked files in their checkout. Returns the new sha.
    pub async fn commit_checkout(&self, message: &str) -> anyhow::Result<String> {
        self.inner.commit_checkout(message).await
    }

    /// Push the user's checked-out branch to its remote.
    pub async fn push_checkout(&self) -> anyhow::Result<RepoSync> {
        self.inner.push_checkout().await
    }

    /// The user keeps the plan's integration branch instead of merging it.
    pub async fn keep_plan(&self, plan_id: &str) -> anyhow::Result<Plan> {
        self.inner.update_plan(plan_id, |p| {
            p.kept = true;
            Ok(())
        })
    }

    /// Pin or unpin a memory (pinned memories always make the memory pack).
    pub async fn pin_memory(&self, id: &str, pinned: bool) -> anyhow::Result<()> {
        self.inner.store.with(|db| guard("memory", || memory::set_pinned(db, id, pinned)))
    }

    /// Paged history (newest first) for the timeline / inspector.
    pub async fn events(&self, agent_id: Option<&str>, before: Option<i64>, limit: i64) -> anyhow::Result<Vec<EventRow>> {
        let ws = self.inner.workspace().map(|w| w.id);
        self.inner.store.events(ws.as_deref(), agent_id, before, limit)
    }

    /// Paged history (newest first) of one conversation of the open repo: `owner` is the agent
    /// the thread belongs to, if it has one yet (see `Store::thread_events`).
    pub async fn thread_events(&self, thread: &str, owner: Option<&str>, before: Option<i64>, limit: i64) -> anyhow::Result<Vec<EventRow>> {
        let ws = self.inner.require_ws()?;
        self.inner.store.thread_events(&ws.id, thread, owner, before, limit)
    }

    /// Code search over the workspace index (the same engine as the codly_search tool).
    pub async fn search(&self, query: &str) -> anyhow::Result<SearchResult> {
        self.inner.search(None, None, query, 12).await
    }

    pub async fn memories(&self, query: Option<&str>, scope: Option<MemoryScope>) -> anyhow::Result<Vec<Memory>> {
        let ws = self.inner.workspace().map(|w| w.id);
        let view = MemoryView { workspace_id: ws.as_deref(), agent_id: None, task_ids: &[] };
        self.inner.store.with(|db| {
            guard("memory", || match query.map(str::trim).filter(|q| !q.is_empty()) {
                Some(q) => memory::search_memories(db, &view, q, scope, 100),
                None => memory::list_memories(db, &view, scope, 200),
            })
        })
    }

    pub async fn add_memory(&self, text: &str, scope: MemoryScope, kind: MemoryKind, meta: MemoryMeta) -> anyhow::Result<Memory> {
        let ws = self.inner.workspace().map(|w| w.id);
        self.inner.add_memory_meta(ws.as_deref(), scope, None, kind, text, "user", None, 0.7, meta)
    }

    pub async fn delete_memory(&self, id: &str) -> anyhow::Result<()> {
        self.inner.store.with(|db| guard("memory", || memory::delete_memory(db, id)))
    }

    pub async fn triples(&self, entity: Option<&str>) -> anyhow::Result<Vec<Triple>> {
        let ws = self.inner.workspace().map(|w| w.id);
        self.inner.store.with(|db| guard("knowledge graph", || memory::query_triples(db, ws.as_deref(), entity, None, 500)))
    }

    /// Files of the open workspace for the 3D codebase city and the composer's `@` menu (from
    /// the code index, brought up to date with the files on disk first, like a search).
    pub async fn repo_map(&self) -> anyhow::Result<Vec<RepoFile>> {
        match self.inner.index_of(None) {
            Some(ix) => {
                self.inner.freshen(&ix).await;
                tokio::task::spawn_blocking(move || ix.files()).await?
            }
            None => Ok(Vec::new()),
        }
    }

    /// Bytes and MIME type of a recorded artifact. Only files Codly announced in an
    /// `artifact_added` event can be read, so the UI cannot be used to read arbitrary files.
    pub async fn read_artifact(&self, id: &str) -> anyhow::Result<(Vec<u8>, String)> {
        let a = self.inner.store.artifact(id)?.ok_or_else(|| anyhow!("unknown artifact {id}"))?;
        let bytes = tokio::fs::read(&a.abs_path).await.with_context(|| format!("reading {}", a.path))?;
        Ok((bytes, a.mime))
    }

    /// Save a pasted or dropped file where the Lead can read it and return its absolute path:
    /// `<repo>/.codly/attachments/<id>/<name>`. Inside the repo because agents may not read
    /// Codly's data dir; `.codly/` ignores itself, so git never sees it (except the repo's
    /// setup script, `.codly/setup.sh`, which you can commit).
    pub async fn save_attachment(&self, name: &str, bytes: Vec<u8>) -> anyhow::Result<String> {
        const MAX: usize = 25 * 1024 * 1024;
        if bytes.is_empty() {
            bail!("that file is empty");
        }
        if bytes.len() > MAX {
            bail!("that file is over {} MB", MAX >> 20);
        }
        let root = PathBuf::from(self.inner.require_ws()?.repo_path).join(".codly");
        let attachments = root.join("attachments");
        // ponytail: folders older than 7 days are removed on each save; no size cap.
        sweep_attachments(&attachments, std::time::Duration::from_secs(7 * 24 * 3600)).await;
        let dir = attachments.join(new_id());
        tokio::fs::create_dir_all(&dir).await.context("create the attachments folder")?;
        tokio::fs::write(root.join(".gitignore"), worktree_setup::CODLY_IGNORE).await.context("write .codly/.gitignore")?;
        let path = dir.join(attachment_name(name));
        tokio::fs::write(&path, bytes).await.context("save the file")?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// Stop every agent (shutdown ladder) and flush the store. Called on app exit.
    pub async fn shutdown(&self) {
        self.inner.shutdown().await
    }

    /// How many runs the last `shutdown` gave up waiting for: still up at the end of its grace,
    /// so it killed the agent process groups that were left and marked those runs lost. For
    /// diagnostics and tests (a fake agent that ignores the stop fails its own test, not the
    /// tests beside it); 0 before any shutdown.
    pub fn runs_given_up(&self) -> usize {
        self.inner.runs_given_up.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Stamina and the Legend title follow its record and its days on the crew (`career::refresh`).
fn refresh_career(a: &mut Agent) {
    let hired = crate::career::hired_at(&a.career, a.created_at);
    crate::career::refresh(&mut a.career, hired, now_ms());
}

/// Agent fields that follow every tool call: what it is doing right now, and its usage.
/// `update_agent` shows a change to these alone live and keeps it out of the event log.
const LIVE_AGENT_FIELDS: [&str; 3] = ["activity", "activity_label", "usage"];

/// An agent (as JSON) without its live fields: the part whose changes the event log records.
fn without_live_fields(mut agent: Value) -> Value {
    if let Some(fields) = agent.as_object_mut() {
        for name in LIVE_AGENT_FIELDS {
            fields.remove(name);
        }
    }
    agent
}

/// Whether an agent is at home now, and until when ("14:05", your local clock).
pub(crate) fn at_home(a: &Agent, now: i64) -> Option<String> {
    let until = a.away_until.filter(|t| *t > now)?;
    let local = chrono::DateTime::from_timestamp_millis(until)?.with_timezone(&chrono::Local);
    Some(local.format("%H:%M").to_string())
}

/// At home and, with the office rules on (`Settings::game_rules`), kept from new work until then.
/// Off (the default): home is only shown in the office, never a reason to hold or refuse work.
pub(crate) fn kept_home(rules: bool, a: &Agent, now: i64) -> Option<String> {
    if !rules {
        return None;
    }
    at_home(a, now)
}

/// Tired (the office said so) and not at home, with the office rules on: the Lead and the
/// scheduler prefer someone rested.
pub(crate) fn tired(rules: bool, a: &Agent, now: i64) -> bool {
    rules && a.tired_since.is_some() && at_home(a, now).is_none()
}

impl Inner {
    fn kick(&self) {
        self.kick.notify_one();
    }

    /// BYOK (byok.rs) for one spawn of `provider`: the key for its env, or the token command it
    /// runs itself (Claude, Codex). OpenCode cannot run a command, so Codly runs it once here.
    /// (None, None) = subscription only. The store read is a subprocess, so it runs off the async
    /// threads; a failing token command fails the spawn rather than falling back to the plan.
    pub(super) async fn byok_for(&self, provider: Provider) -> anyhow::Result<(Option<crate::inbound::secrets::Secret>, Option<String>)> {
        use crate::byok::{Credential, Vendor};
        let Some(vendor) = Vendor::of(provider) else { return Ok((None, None)) };
        let settings = self.settings().byok;
        let cred = tokio::task::spawn_blocking(move || crate::byok::global().credential(&settings, vendor)).await?;
        Ok(match cred {
            None => (None, None),
            Some(Credential::Key(key)) => (Some(key), None),
            Some(Credential::Command(cmd)) if matches!(provider, Provider::Claude | Provider::Codex) => (None, Some(cmd)),
            Some(Credential::Command(cmd)) => {
                let key = crate::byok::mint(&cmd, &self.base_env).await.with_context(|| format!("{} token command", vendor.label()))?;
                (Some(key), None)
            }
        })
    }

    /// Why `provider` gets no API-key credential although its vendor is on (`byok::Byok::missing`).
    pub(super) async fn byok_missing(&self, provider: Provider) -> anyhow::Result<Option<String>> {
        let Some(vendor) = crate::byok::Vendor::of(provider) else { return Ok(None) };
        let settings = self.settings().byok;
        Ok(tokio::task::spawn_blocking(move || crate::byok::global().missing(&settings, vendor)).await?)
    }

    fn settings(&self) -> Settings {
        read(&self.settings).clone()
    }

    /// The detected CLIs, with a BYOK badge ("Anthropic API · your key") on each CLI that uses one.
    fn clis(&self) -> Vec<CliInfo> {
        let mut clis = read(&self.clis).clone();
        let byok = self.settings().byok;
        let active = crate::byok::global().active(&byok);
        crate::byok::decorate(&mut clis, &byok, &active);
        clis
    }

    fn workspace(&self) -> Option<Workspace> {
        read(&self.ws).clone()
    }

    fn require_ws(&self) -> anyhow::Result<Workspace> {
        self.workspace().ok_or_else(|| anyhow!("open a repository first"))
    }

    /// The developer panel's cheats only work in Developer mode.
    fn developer(&self) -> anyhow::Result<()> {
        if !self.settings().developer_mode {
            bail!("turn on Developer mode in Settings first");
        }
        Ok(())
    }

    /// An office's code index (None = the open office's), if it is loaded.
    fn index_of(&self, ws_id: Option<&str>) -> Option<SharedIndex> {
        let open = self.workspace().map(|w| w.id);
        read(&self.index).get(ws_id.or(open.as_deref())?).cloned()
    }

    fn is_live(&self, agent_id: &str) -> bool {
        lock(&self.live).contains_key(agent_id)
    }

    fn data(&self, rel: &str) -> PathBuf {
        self.cfg.data_dir.join(rel)
    }

    /// `<data>/worktrees/<workspace>/` — outside the repo, so the repo watcher and agents'
    /// globbing never see other worktrees.
    fn worktree_root(&self, ws: &Workspace) -> PathBuf {
        let short = &ws.id[ws.id.len().saturating_sub(6)..];
        self.data("worktrees").join(format!("{}-{short}", names::slug(&ws.name, 24)))
    }

    // ───────────── events ─────────────

    /// Persist (unless ephemeral) and broadcast one event.
    fn emit(&self, ws: Option<&str>, mut ev: EventRow) -> anyhow::Result<EventRow> {
        if !ev.kind.is_ephemeral() {
            ev.id = self.store.append_event(ws, &ev)?;
        }
        self.publish(ws, &ev);
        Ok(ev)
    }

    fn decide(&self, ws: Option<&str>, task_id: Option<&str>, kind: &str, summary: impl Into<String>, detail: Value) -> anyhow::Result<Id> {
        self.decide_by(ws, task_id, kind, "rule", summary, detail)
    }

    fn decide_by(
        &self,
        ws: Option<&str>,
        task_id: Option<&str>,
        kind: &str,
        method: &str,
        summary: impl Into<String>,
        detail: Value,
    ) -> anyhow::Result<Id> {
        let id = new_id();
        let kind =
            EventKind::Decision { id: id.clone(), decision_type: kind.into(), method: method.into(), summary: summary.into(), detail };
        self.emit(ws, row(None, task_id, None, kind))?;
        Ok(id)
    }

    fn chat(&self, ws: Option<&str>, thread: &str, author: &str, text: &str, attachment: Option<Value>) -> anyhow::Result<EventRow> {
        self.post_chat(ws, thread, author, text, attachment, None)
    }

    /// The chat row of a message an agent said (`EventKind::Message`). It carries the message's
    /// item id, so the conversation shows the two as one without comparing their words. A
    /// message whose CLI gave it no id gets a row without one.
    fn chat_of_message(&self, ws: Option<&str>, thread: &str, author: &str, item_id: &str, text: &str, attachment: Option<Value>) -> anyhow::Result<EventRow> {
        self.post_chat(ws, thread, author, text, attachment, Some(item_id).filter(|id| !id.is_empty()).map(String::from))
    }

    fn post_chat(&self, ws: Option<&str>, thread: &str, author: &str, text: &str, attachment: Option<Value>, item_id: Option<String>) -> anyhow::Result<EventRow> {
        self.emit(ws, chat_row(thread, author, text, attachment, item_id))
    }

    /// Load-modify-save one JSON projection row atomically (one store transaction), emitting
    /// the change event only if something changed.
    fn update_row<T: Serialize + DeserializeOwned>(
        &self,
        table: &str,
        id: &str,
        f: impl FnOnce(&mut T) -> anyhow::Result<()>,
        wrap: impl FnOnce(&T) -> EventRow,
        touch: impl FnOnce(&mut T),
    ) -> anyhow::Result<T> {
        let (value, ev) = self.store.tx(|tx| {
            let (json, ws): (String, Option<String>) = tx
                .query_row(&format!("SELECT json, workspace_id FROM {table} WHERE id = ?1"), [id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
                .ok_or_else(|| anyhow!("unknown {table} {id}"))?;
            let mut v: T = serde_json::from_str(&json)?;
            let before = serde_json::to_value(&v)?;
            f(&mut v)?;
            if serde_json::to_value(&v)? == before {
                return Ok((v, None));
            }
            touch(&mut v);
            let mut ev = wrap(&v);
            ev.id = store::insert_event(tx, ws.as_deref(), &ev)?;
            Ok((v, Some((ev, ws))))
        })?;
        if let Some((ev, ws)) = ev {
            self.publish(ws.as_deref(), &ev);
        }
        Ok(value)
    }

    /// Codly's own task transitions. A cancelled, done or blocked task is final for Codly: an
    /// in-flight gate or run can never bring it back. Only the user can (`by_user`): a board
    /// move, Cancel plan, the answer to a worker's question.
    fn update_task(&self, id: &str, f: impl FnOnce(&mut Task) -> anyhow::Result<()>) -> anyhow::Result<Task> {
        self.update_task_as(id, false, f)
    }

    fn update_task_as(&self, id: &str, by_user: bool, f: impl FnOnce(&mut Task) -> anyhow::Result<()>) -> anyhow::Result<Task> {
        let mut over = false;
        let task = self.update_row(
            "task",
            id,
            |t: &mut Task| {
                let was = t.status;
                f(t)?;
                if !by_user && t.status != was && matches!(was, TaskStatus::Cancelled | TaskStatus::Done | TaskStatus::Blocked) {
                    bail!("task {} is {}", t.key, store::enum_str(&was));
                }
                over = t.status != was && matches!(t.status, TaskStatus::Cancelled | TaskStatus::Done);
                Ok(())
            },
            |t: &Task| row(t.assignee.as_deref(), Some(&t.id), None, EventKind::TaskChanged { task: t.clone() }),
            |t| t.updated_at = now_ms(),
        )?;
        if over {
            lock(&self.labels).remove(id);
        }
        Ok(task)
    }

    /// Load-modify-save an agent atomically, like `update_row`. A change to `LIVE_AGENT_FIELDS`
    /// only (every tool call makes two) is saved on the agent row and broadcast with id 0, but
    /// adds no `agent_changed` row to the event log: the tool and usage events that caused it
    /// are already there, and a full Agent per tool call would bury them.
    fn update_agent(&self, id: &str, f: impl FnOnce(&mut Agent)) -> anyhow::Result<Agent> {
        let mut let_go = false;
        let (agent, ev, ws) = self.store.tx(|tx| {
            let (json, ws): (String, Option<String>) = tx
                .query_row("SELECT json, workspace_id FROM agent WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
                .ok_or_else(|| anyhow!("unknown agent {id}"))?;
            let mut a: Agent = serde_json::from_str(&json)?;
            let before = serde_json::to_value(&a)?;
            let was_archived = a.archived;
            f(&mut a);
            let_go = a.archived && !was_archived;
            refresh_career(&mut a);
            let after = serde_json::to_value(&a)?;
            if after == before {
                return Ok((a, None, ws));
            }
            // Strictly later than the last change, so the UI can tell which of two is newer.
            a.updated_at = now_ms().max(a.updated_at + 1);
            let mut ev = row(Some(&a.id), a.task_id.as_deref(), a.run_id.as_deref(), EventKind::AgentChanged { agent: a.clone() });
            if without_live_fields(after) == without_live_fields(before) {
                store::save_live_agent(tx, &a)?;
            } else {
                ev.id = store::insert_event(tx, ws.as_deref(), &ev)?;
            }
            Ok((a, Some(ev), ws))
        })?;
        if let Some(ev) = ev {
            self.publish(ws.as_deref(), &ev);
        }
        if let_go {
            self.forget_agent_in_memory(&agent.id);
        }
        Ok(agent)
    }

    fn update_plan(&self, id: &str, f: impl FnOnce(&mut Plan) -> anyhow::Result<()>) -> anyhow::Result<Plan> {
        let closed = |p: &Plan| matches!(p.status, PlanStatus::Done | PlanStatus::Failed | PlanStatus::Cancelled);
        let mut closes = false;
        let plan = self.update_row(
            "plan",
            id,
            |p: &mut Plan| {
                let was = closed(p);
                f(p)?;
                closes = !was && closed(p);
                Ok(())
            },
            |p: &Plan| row(None, None, None, EventKind::PlanChanged { plan: p.clone() }),
            |p| p.updated_at = now_ms(),
        )?;
        if closes {
            self.forget_plan_in_memory(&plan.id);
        }
        Ok(plan)
    }

    fn task(&self, id: &str) -> anyhow::Result<Task> {
        self.store.task(id)?.ok_or_else(|| anyhow!("unknown task {id}"))
    }

    fn agent(&self, id: &str) -> anyhow::Result<Agent> {
        self.store.agent(id)?.ok_or_else(|| anyhow!("unknown agent {id}"))
    }

    fn plan(&self, id: &str) -> anyhow::Result<Plan> {
        self.store.plan(id)?.ok_or_else(|| anyhow!("unknown plan {id}"))
    }

    /// A new agent character (persisted with an AgentChanged event).
    fn create_agent(
        &self,
        ws: &str,
        name: &str,
        provider: Provider,
        role: Role,
        color: i64,
        model: Option<String>,
    ) -> anyhow::Result<Agent> {
        self.insert_agent(ws, self.new_agent(name, provider, role, color, model))
    }

    fn insert_agent(&self, ws: &str, mut agent: Agent) -> anyhow::Result<Agent> {
        refresh_career(&mut agent);
        self.emit(Some(ws), row(Some(&agent.id), None, None, EventKind::AgentChanged { agent: agent.clone() }))?;
        Ok(agent)
    }

    /// An agent row not persisted yet (`insert_agent` persists it). Its account (and billing
    /// badge) is set when a run starts.
    fn new_agent(&self, name: &str, provider: Provider, role: Role, color: i64, model: Option<String>) -> Agent {
        let billing = self.clis().iter().find(|c| c.provider == provider).map_or(Billing::Unknown, |c| c.billing);
        let id = new_id();
        let now = now_ms();
        let mut career = Career::default();
        if role != Role::Lead {
            crate::career::note(&mut career, now, "Joined the team".into());
        }
        Agent {
            id: id.clone(),
            name: name.into(),
            provider,
            model,
            role,
            status: AgentStatus::Idle,
            activity: None,
            activity_label: None,
            task_id: None,
            run_id: None,
            session_id: None,
            worktree: None,
            billing,
            account: None,
            color,
            look_seed: id.clone(),
            thread: None,
            member: None,
            title: None,
            consultant: false,
            kept: false,
            archived: false,
            usage: Usage::default(),
            career,
            away_until: None,
            away_since: None,
            tired_since: None,
            permission_mode: None,
            created_at: now,
            updated_at: now,
        }
    }

    // ───────────── memory (through crate::memory) ─────────────

    #[allow(clippy::too_many_arguments)]
    fn add_memory(
        &self,
        ws: Option<&str>,
        scope: MemoryScope,
        scope_id: Option<&str>,
        kind: MemoryKind,
        text: &str,
        author: &str,
        source_event: Option<i64>,
        importance: f64,
    ) -> anyhow::Result<Memory> {
        self.add_memory_meta(ws, scope, scope_id, kind, text, author, source_event, importance, MemoryMeta::default())
    }

    #[allow(clippy::too_many_arguments)]
    fn add_memory_meta(
        &self,
        ws: Option<&str>,
        scope: MemoryScope,
        scope_id: Option<&str>,
        kind: MemoryKind,
        text: &str,
        author: &str,
        source_event: Option<i64>,
        importance: f64,
        meta: MemoryMeta,
    ) -> anyhow::Result<Memory> {
        let text = text.trim();
        if text.is_empty() {
            bail!("memory text is empty");
        }
        let m = Memory {
            id: new_id(),
            workspace_id: if scope == MemoryScope::Global { None } else { ws.map(String::from) },
            scope,
            scope_id: scope_id.map(String::from),
            kind,
            text: prompts::clip(text, 2000),
            title: prompts::clip(meta.title.trim(), 120),
            tags: meta.tags,
            refs: meta.refs,
            author: author.into(),
            source_event,
            importance,
            pinned: false,
            superseded_by: None,
            created_at: now_ms(),
            accessed_at: now_ms(),
        };
        let agent = (author != "user" && author != "codly").then_some(author);
        let ev = row(agent, if scope == MemoryScope::Task { scope_id } else { None }, None, EventKind::MemoryAdded { memory: m.clone() });
        let ev = self.store.tx(|tx| {
            // The event is the record; the memory module's table is its searchable projection.
            guard("memory", || memory::add_memory(tx, &m))?;
            let mut ev = ev;
            ev.id = store::insert_event(tx, ws, &ev)?;
            Ok(ev)
        })?;
        self.publish(ws, &ev);
        Ok(m)
    }

    fn add_triple(&self, ws: Option<&str>, mut t: Triple, agent: Option<&str>) -> anyhow::Result<Option<Triple>> {
        if t.id.is_empty() {
            t.id = new_id();
        }
        if t.valid_from == 0 {
            t.valid_from = now_ms();
        }
        if t.workspace_id.is_none() {
            t.workspace_id = ws.map(String::from);
        }
        let ev = self.store.tx(|tx| {
            let Some(added) = guard("knowledge graph", || memory::add_triple(tx, &t))? else { return Ok(None) };
            let mut ev = row(agent, None, None, EventKind::TripleAdded { triple: added.clone() });
            ev.id = store::insert_event(tx, ws, &ev)?;
            Ok(Some((added, ev)))
        })?;
        Ok(ev.map(|(t, ev)| {
            self.publish(ws, &ev);
            t
        }))
    }
}

/// Remove attachment folders last modified more than `max_age` ago. Errors are ignored.
async fn sweep_attachments(dir: &std::path::Path, max_age: std::time::Duration) {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else { return };
    while let Ok(Some(e)) = entries.next_entry().await {
        let old = e.metadata().await.and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > max_age);
        if old {
            let _ = tokio::fs::remove_dir_all(e.path()).await;
        }
    }
}

/// A safe file name for an attachment: no directories, no odd characters, at most 80 chars.
fn attachment_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' }).collect();
    let clean = clean.trim().trim_start_matches('.');
    if clean.is_empty() { "file".into() } else { clean.chars().take(80).collect() }
}

#[cfg(test)]
mod attachment_tests {
    use super::{attachment_name, sweep_attachments};

    #[tokio::test]
    async fn sweep_removes_only_old_folders() {
        let root = std::env::temp_dir().join(format!("codly-sweep-{}", std::process::id()));
        let (old, new) = (root.join("old"), root.join("new"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 3600);
        std::fs::File::open(&old).unwrap().set_modified(t).unwrap();
        sweep_attachments(&root, std::time::Duration::from_secs(7 * 24 * 3600)).await;
        assert!(!old.exists() && new.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(attachment_name("../../etc/passwd"), "passwd");
        assert_eq!(attachment_name("C:\\tmp\\shot 1.png"), "shot 1.png");
        assert_eq!(attachment_name(".env"), "env");
        assert_eq!(attachment_name(""), "file");
        assert_eq!(attachment_name("a$b`c.txt"), "a_b_c.txt");
    }
}

#[cfg(test)]
mod live_agent_tests {
    use super::*;

    /// The newest `agent_changed` of `id` waiting on the bus: (event id, the agent it carries).
    fn changed(bus: &mut broadcast::Receiver<EventRow>, id: &str) -> Option<(i64, Agent)> {
        let mut last = None;
        while let Ok(ev) = bus.try_recv() {
            if let EventKind::AgentChanged { agent } = ev.kind
                && agent.id == id
            {
                last = Some((ev.id, agent));
            }
        }
        last
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tool_call_changes_the_agent_without_a_row_in_the_log() {
        let root = tempfile::tempdir().unwrap();
        let opts = StartOptions { env: Some(std::env::vars().collect()), clis: Some(vec![]), ..Default::default() };
        let core = Core::start_with(CoreConfig { data_dir: root.path().join("data"), app_exe: "/usr/bin/true".into() }, opts).await.unwrap();
        let inner = &core.inner;
        let ws = Workspace {
            id: new_id(),
            repo_path: "/tmp/repo".into(),
            name: "repo".into(),
            default_branch: "main".into(),
            current_branch: None,
            head: None,
            dirty: false,
            created_at: now_ms(),
        };
        inner.store.upsert_workspace(&ws).unwrap();
        let hired = inner.create_agent(&ws.id, "Ada", Provider::Claude, Role::Worker, 0, None).unwrap();
        let agent_rows = || {
            let events = inner.store.events(Some(&ws.id), Some(&hired.id), None, 100).unwrap();
            events.iter().filter(|e| e.kind.type_name() == "agent_changed").count()
        };
        assert_eq!(agent_rows(), 1, "the hire is on record");
        let mut bus = core.subscribe();

        // What a tool call and a usage report do: the screen follows, the log does not grow.
        inner
            .update_agent(&hired.id, |a| {
                a.activity = Some(ActivityKind::Edit);
                a.activity_label = Some("app.ts".into());
                a.usage.input_tokens = 9;
            })
            .unwrap();
        assert_eq!(agent_rows(), 1);
        let saved = inner.store.agent(&hired.id).unwrap().unwrap();
        assert_eq!((saved.activity_label.as_deref(), saved.usage.input_tokens), (Some("app.ts"), 9));
        assert!(saved.updated_at > hired.updated_at);
        let (id, shown) = changed(&mut bus, &hired.id).expect("the change is broadcast");
        assert_eq!((id, shown.activity_label.as_deref(), shown.updated_at), (0, Some("app.ts"), saved.updated_at));

        // Nothing changed: nothing saved, nothing sent.
        inner.update_agent(&hired.id, |_| {}).unwrap();
        assert_eq!(inner.store.agent(&hired.id).unwrap().unwrap().updated_at, saved.updated_at);
        assert!(changed(&mut bus, &hired.id).is_none());

        // A status is on record, and its row carries the live fields as they are now.
        inner.update_agent(&hired.id, |a| a.status = AgentStatus::Working).unwrap();
        assert_eq!(agent_rows(), 2);
        let (id, shown) = changed(&mut bus, &hired.id).unwrap();
        assert!(id > 0);
        assert_eq!((shown.status, shown.activity_label.as_deref()), (AgentStatus::Working, Some("app.ts")));
        assert!(shown.updated_at > saved.updated_at);
        core.shutdown().await;
    }
}
