// MockTransport: the browser-only backend used by `pnpm dev` (no Tauri). A scripted session on
// a virtual clock (demo/story.ts) that also answers every command, so each panel is demonstrable
// without the Rust core. Never loaded inside the Tauri app (see api.ts).
//
// ponytail: one scripted story (dark-mode toggle on acme/web); any repo path replays it, but
// billing-api's: that is the demo's second office, with its own Sim and a small script (`open`).
// URL knobs (dev only): ?speed=2 (script speed), ?skip=90 (fast-forward N seconds of script),
// ?autoplay=1 (auto "Run plan" and auto-approve), ?ws=1 (open acme/web immediately; always on in
// the public site demo). More parameters start the demo in a state the script does not reach
// (a merge conflict, a running preview, the intake dialog, a kind of request, work that waits
// for your Resume…): demo/states.ts, docs/DEMO.md.
// Also answers `repo_map` (a ~300-file acme/web) and `read_artifact` (the bytes agents produced).
import { isSiteDemo, type Transport, type UiBatch } from './api';
import type { ApprovalRuleKind } from './gen/ApprovalRuleKind';
import type { BreakerConfig } from './gen/BreakerConfig';
import type { ChatMessage } from './gen/ChatMessage';
import type { CliInfo } from './gen/CliInfo';
import type { ClosedRequest } from './gen/ClosedRequest';
import type { ClosedTranscript } from './gen/ClosedTranscript';
import type { Placed } from './gen/Placed';
import type { Rank } from './gen/Rank';
import type { InstallHint } from './gen/InstallHint';
import type { InstallRung } from './gen/InstallRung';
import type { ByokSource } from './gen/ByokSource';
import type { ByokStatus } from './gen/ByokStatus';
import type { Vendor } from './gen/Vendor';
import type { MemoryKind } from './gen/MemoryKind';
import type { MemoryScope } from './gen/MemoryScope';
import type { PermissionMode } from './gen/PermissionMode';
import type { Provider } from './gen/Provider';
import type { SearchResult } from './gen/SearchResult';
import type { Settings } from './gen/Settings';
import type { Snapshot } from './gen/Snapshot';
import type { TaskStatus } from './gen/TaskStatus';
import type { TeamMember } from './gen/TeamMember';
import type { WorkspaceTeam } from './gen/WorkspaceTeam';
import type { RequestPrefs } from './gen/RequestPrefs';
import type { LastMerge } from './gen/LastMerge';
import type { PrSource } from './gen/PrSource';
import type { RepoSync } from './gen/RepoSync';
import type { Workspace } from './gen/Workspace';
import { mockAgentDiff, mockAgentGit } from './demo/agentgit';
import { setWallHour } from './demo/clock';
import { BILLING, demoCloseOffice, demoMovedTo, demoPlays } from './demo/office';
import { MergeConflictDemo } from './demo/mergeConflict';
import { sendBackPlanDemo } from './demo/reviewTask';
import { demoStates, opensRepo, type DemoStates } from './demo/states';
import { seedLongThread } from './demo/longThread';
import { intakeUi } from './state/intake.svelte';
import { PullRequestDemo } from './demo/pullrequest';
import { demoIntake } from './demo/intake';
import { PreviewDemo } from './demo/preview';
import { DemoCheckpoints } from './demo/checkpoints';
import type { TurnSource } from './gen/TurnSource';
import { MockAskMe } from './demo/askme';
import type { HireManifest } from './gen/HireManifest';
import { demoDraft, exportDemoAgent, hireFromManifest, launchPreview, reviewHire } from './demo/hire';
import { makeApplicants } from './util/career';
import { demoBiggerModel, demoBringBack, demoBuyLot, demoLetGo, demoDigest, demoExportOffice, demoGhosts, demoGiveXp, demoGrant, demoHangout, demoHome, demoLook, demoLot, demoLotOf, demoLots, demoMoveOffice, demoOffices, demoPlace, demoResetOffice, demoRest, demoSaveLot, demoSell, demoSellLot, demoShop, demoTired, demoTransfer, demoTrust, demoWallet } from './demo/office';
import type { Lot } from './gen/Lot';
import { HousekeepingDemo } from './demo/housekeeping';
import { WorktreeDemo } from './demo/worktree';
import type { SetupChoice } from './gen/SetupChoice';
import { ChecksDemo } from './demo/checks';
import type { ChecksChoice } from './gen/ChecksChoice';
import { checksLine } from './util/checks';
import { WorkspaceTrustDemo } from './demo/workspaceTrust';
import type { TrustChoice } from './gen/TrustChoice';
import { REPO_LS } from './demo/repo';
import { MockBreaker } from './demo/breaker';
import type { MockApprovalRules } from './demo/approvalRules';
import { repoMap } from './demo/repomap';
import { searchDemoChats } from './demo/chatSearch';
import { HOME, REPO, Sim } from './demo/sim';
import { MockControls } from './demo/controls';
import { demoCatalog } from './demo/models';
import { DemoTakeovers } from './demo/takeover';
import { Story } from './demo/story';
import { saveTriggers, seedTriggers } from './demo/triggers';
import type { TriggersConfig } from './gen/TriggersConfig';
import { skillsMock } from './demo/skillsMock';
import { mockIde } from '../ide/mockFs';
import { buildMessageGraph, exactSearch } from './demo/memgraph';
import type { MemoryFile } from './gen/MemoryFile';

/** The demo's per-agent memory files (the core keeps them in <data>/memory/<agent id>.md). */
const memoryFiles = new Map<string, MemoryFile>();
import { inboundMock } from './demo/inbound';

/** The demo Mac has npm, and every installed CLI is new enough. */
const HERE = { npm_available: true, update_to: null };
/** The core's trusted install table (crates/codly-core/src/install.rs), for the browser demo. */
const INSTALL: Record<Provider, InstallHint> = {
  claude: { npm: 'npm install -g @anthropic-ai/claude-code', native: 'curl -fsSL https://claude.ai/install.sh | bash', login: 'claude auth login', docs: 'https://docs.claude.com/en/docs/claude-code/setup', update: 'claude update', ...HERE },
  codex: { npm: 'npm install -g @openai/codex', native: null, login: 'codex login', docs: 'https://github.com/openai/codex', update: 'npm install -g @openai/codex@latest', ...HERE },
  gemini: { npm: 'npm install -g @google/gemini-cli', native: null, login: 'gemini', docs: 'https://github.com/google-gemini/gemini-cli', update: 'npm install -g @google/gemini-cli@latest', ...HERE },
  opencode: { npm: 'npm install -g opencode-ai@latest', native: 'curl -fsSL https://opencode.ai/install | bash', login: null, docs: 'https://opencode.ai/docs', update: 'opencode upgrade', ...HERE },
  cursor: { npm: null, native: 'curl https://cursor.com/install -fsS | bash', login: null, docs: 'https://cursor.com/cli', update: null, ...HERE },
  copilot: { npm: 'npm install -g @github/copilot', native: null, login: null, docs: 'https://github.com/github/copilot-cli', update: null, ...HERE },
};

/** `?onboard=1`: a machine with none of the CLIs installed, so the quest has something to do. */
const fresh = (c: CliInfo): CliInfo => ({ ...c, path: null, version: null, logged_in: null, billing: 'unknown', plan: null, problem: `Not found on PATH: install \`${c.provider}\`.` });

const CLIS: CliInfo[] = [
  { provider: 'claude', path: '/opt/homebrew/bin/claude', version: '2.1.309', logged_in: true, billing: 'subscription', plan: 'Team', problem: null, transport: 'stream-json', install: INSTALL.claude, default_model: null },
  { provider: 'codex', path: '/opt/homebrew/bin/codex', version: '0.161.0', logged_in: true, billing: 'subscription', plan: 'Plus', problem: null, transport: 'app-server', install: INSTALL.codex, default_model: null },
  { provider: 'gemini', path: '/opt/homebrew/bin/gemini', version: '0.62.0', logged_in: true, billing: 'subscription', plan: 'Google AI Pro', problem: null, transport: 'acp', install: INSTALL.gemini, default_model: null },
  { provider: 'opencode', path: `${HOME}/.opencode/bin/opencode`, version: '1.18.31', logged_in: null, billing: 'third_party', plan: 'OpenRouter', problem: null, transport: 'acp', install: INSTALL.opencode, default_model: null },
  { provider: 'copilot', path: '/opt/homebrew/bin/copilot', version: '1.4.2', logged_in: false, billing: 'unknown', plan: null, problem: 'Not signed in: run `copilot` once and use /login.', transport: 'acp', install: INSTALL.copilot, default_model: null },
  { provider: 'cursor', path: null, version: null, logged_in: null, billing: 'unknown', plan: null, problem: 'Not found on PATH. Install Cursor’s CLI (`cursor-agent`) to use it here.', transport: 'acp', install: INSTALL.cursor, default_model: null },
];

const SETTINGS: Settings = {
  lead_provider: 'claude',
  lead_model: null,
  worker_providers: ['claude', 'codex', 'gemini', 'opencode'],
  max_parallel: 3,
  max_per_provider: 2,
  // Two Claude subscriptions (your terminal's and a work one) and a Codex one not signed in yet.
  accounts: [
    { provider: 'claude', home: null, label: null, enabled: true },
    { provider: 'claude', home: '~/.claude-work', label: null, enabled: true },
    { provider: 'codex', home: null, label: null, enabled: true },
    { provider: 'codex', home: '~/.codex-perso', label: null, enabled: true },
  ],
  account_strategy: 'spread',
  lead_account: null,
  read_claude_quota: false,
  approval_mode: 'balanced',
  auto_run_plans: false,
  review_gate: false,
  lead_followups: true,
  use_my_claude_setup: true,
  codex_network_access: false,
  paused: false,
  paused_offices: [],
  game_rules: false,
  developer_mode: false,
  verify_timeout_secs: 600,
  watchdog: { quiet_secs: 600, quiet_tool_secs: 3600, idle_secs: 120 },
  notifications: { approval: true, question: true, plan_done: true, plan_failed: true, task_blocked: true, agent_stalled: true, budget: true, merge_ready: true, only_in_background: true },
  keep_awake: true,
  confirm_quit: true,
  claude_sandbox: false,
  claude_shell_auth: false,
  resume_on_launch: 'ask',
  world_ambient: false,
  theme: 'system',
  team: [],
  byok: { anthropic: { kind: 'off' }, openai: { kind: 'off' }, openrouter: { kind: 'off' } },
};

const BYOK_VENDORS: Vendor[] = ['anthropic', 'openai', 'openrouter'];
const BYOK_CLI: Record<Vendor, string> = { anthropic: 'claude', openai: 'codex', openrouter: 'opencode' };

/** Like the core: a member without an id gets "<slug>-<4 hex>". */
const withIds = (team: TeamMember[]): TeamMember[] =>
  team.map((m) => (m.id ? m : { ...m, id: `${m.name.toLowerCase().replace(/[^a-z0-9]+/g, '-').slice(0, 12)}-${Math.random().toString(16).slice(2, 6)}` }));

const params = () => new URLSearchParams(typeof location !== 'undefined' ? location.search : '');
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/**
 * What belongs to one office of the demo: its Sim, its story, and the demo state of its repo.
 * The demo has two offices: acme/web, and billing-api once you open it. The machine (settings,
 * CLIs, sign-ins, recent repositories) is one for both (`Sim.sameMachineAs`).
 */
type Desk = {
  sim: Sim;
  story: Story;
  ctl: MockControls;
  breaker: MockBreaker;
  askMe: MockAskMe;
  /** What stands between a plan's branch and yours (`?merge=conflict`). */
  conflicts: MergeConflictDemo;
  /** The commands "run" to try a plan's or an agent's work. */
  previews: PreviewDemo;
  checks: ChecksDemo;
  workspaceTrust: WorkspaceTrustDemo;
  /** The pull requests "opened" from the app. */
  pullRequests: PullRequestDemo;
  checkpoints: DemoCheckpoints;
  takeovers: DemoTakeovers;
  worktrees: WorktreeDemo;
  hk: HousekeepingDemo | undefined;
  /** Whether Push was clicked. */
  pushed: boolean;
  /** The commits on main that are not on origin/main yet: the merges since the last push bring them. */
  ahead: number;
  /** The requests closed in the demo, newest first, with what was said in each. */
  closed: { thread: string; closed_at: number; messages: ChatMessage[]; authors: Record<string, string> }[];
  /** The last merge into main, until it is undone. */
  merge: Omit<LastMerge, 'blocked' | 'kept'> | null;
  /** How many commits the last merge brought onto main (an undo takes them away again). */
  mergeCommits: number;
};

/** An office around its Sim. `states`: what the URL turned on (docs/DEMO.md), for acme/web; billing-api starts with nothing turned on. */
function makeDesk(sim: Sim, states: DemoStates, billing = false): Desk {
  const checks = new ChecksDemo(states.checksOn);
  const story = new Story(sim, {
    checks, slowHelper: states.slowHelper, planMode: states.planMode, yourRequestFirst: states.intake !== null, ask: states.approval, billing,
    resumeAsk: states.resumeAsk, background: states.background, failFirstTurn: states.turnFailed, twoRequests: states.twoRequests, threeCards: states.threeCards,
  });
  const trouble = states.mergeConflict ? 'conflict' : states.mergeChecks ? 'checks' : null;
  const workspaceTrust = new WorkspaceTrustDemo(states.trustAsk);
  // Like the core (runs.rs `without_folder_config`): a Claude run leaves out the repo's own configuration while you have not trusted it, also while you
  // have not been asked yet (`?trust=ask`: the Lead starts before your answer), unless "Use my own CLI setup" is off.
  sim.withoutFolderConfig = () => sim.settings.use_my_claude_setup && workspaceTrust.trust(null).state !== 'trusted';
  return {
    sim, story, checks,
    ctl: new MockControls(sim), breaker: new MockBreaker(sim), askMe: new MockAskMe(sim, !billing),
    conflicts: new MergeConflictDemo(trouble, sim, story), previews: new PreviewDemo(states.previewRunning),
    workspaceTrust, pullRequests: new PullRequestDemo(states.prOpen), checkpoints: new DemoCheckpoints(sim),
    takeovers: new DemoTakeovers(), worktrees: new WorktreeDemo(), hk: undefined, pushed: false, ahead: 0, closed: [], merge: null, mergeCommits: 0,
  };
}

export class MockTransport implements Transport {
  async upload(_cmd: string, name: string): Promise<string> {
    return `/demo/acme-web/.codly/attachments/${Math.random().toString(36).slice(2, 8)}/${name}`;
  }
  /** acme/web's office, there from the start. */
  private first: Desk;
  /** billing-api's office, from the first time you open it. */
  private billing: Desk | null = null;
  /** The open office: every command is answered by it. */
  private desk: Desk;
  /** The UI's callback for events, from its last `subscribe`. */
  private sink: ((b: UiBatch) => void) | null = null;
  private get sim() { return this.desk.sim; }
  private get story() { return this.desk.story; }
  private get ctl() { return this.desk.ctl; }
  private get breaker() { return this.desk.breaker; }
  private get approvalRules(): MockApprovalRules { return this.desk.story.rules; }
  private get askMe() { return this.desk.askMe; }
  private get conflicts() { return this.desk.conflicts; }
  private get previews() { return this.desk.previews; }
  private get checks() { return this.desk.checks; }
  private get workspaceTrust() { return this.desk.workspaceTrust; }
  private get pullRequests() { return this.desk.pullRequests; }
  private get checkpoints() { return this.desk.checkpoints; }
  private get takeovers() { return this.desk.takeovers; }
  private get worktrees() { return this.desk.worktrees; }
  private ptys = new Map<string, FakeShell>();
  private ptySeq = 0;
  /** Free Flow demo state: on with a key saved, so the composer's mic shows. */
  private dictation = { enabled: true, model: 'whisper-large-v3-turbo', models: ['whisper-large-v3-turbo', 'whisper-large-v3'], key_saved: true, secure_storage: true };
  /** The demo repo: a clean checkout, with the commits of the merges since your last push not on origin yet (the real one runs git). */
  private demoSync(): RepoSync {
    const { pushed, merge, ahead } = this.desk;
    const last_merge = merge && { ...merge, blocked: pushed ? 'the merge is already on origin/main' : null, kept: 'refs/codly/before-merge' };
    return { branch: 'main', upstream: 'origin/main', ahead, behind: 0, dirty: [], last_merge };
  }

  /** A merge into main: the last one, the commits it brings, and nothing of it is on origin yet. */
  private merged(merge: Omit<LastMerge, 'blocked' | 'kept'>, commits: number) {
    this.desk.merge = merge;
    this.desk.mergeCommits = commits;
    this.desk.ahead += commits;
    this.desk.pushed = false;
  }
  /** Search fails (`?search=fail`): every code search ends with this reason. */
  private searchFails = false;
  /** BYOK demo state. Keys are never stored, only whether one was "saved". */
  private byokSaved: Record<Vendor, boolean> = { anthropic: false, openai: false, openrouter: false };
  private triggers: TriggersConfig | null = null;

  constructor() {
    const p = params();
    // The states a URL parameter starts the demo in (docs/DEMO.md).
    const states = demoStates(p);
    this.searchFails = states.searchFails;
    // `?hour=13`: before the first clock is made, so every time of the demo follows.
    if (states.hour !== null) setWallHour(states.hour);
    const theme = (() => {
      try {
        return localStorage.getItem('codly.theme') ?? 'system';
      } catch {
        return 'system';
      }
    })();
    const sim = new Sim(
      { speed: Number(p.get('speed') ?? 1) || 1, skipMs: (Number(p.get('skip') ?? 0) || 0) * 1000, autoplay: p.get('autoplay') === '1' },
      // `?intake=…`: "Run plans at once" is on, so the plan of a request from GitHub is one that waits although its request runs plans at once: its card says why.
      { ...SETTINGS, theme, auto_run_plans: states.intake !== null },
    );
    this.first = this.desk = makeDesk(sim, states);
    const now = this.sim.now();
    this.sim.clis = p.get('onboard') === '1' ? CLIS.map(fresh) : CLIS;
    this.sim.recent = [
      { repo_path: REPO, name: 'acme/web', opened_at: now - 2 * 3_600_000 },
      { repo_path: `${HOME}/Code/billing-service`, name: 'billing-service', opened_at: now - 26 * 3_600_000 },
      { repo_path: `${HOME}/dotfiles`, name: 'dotfiles', opened_at: now - 6 * 86_400_000 },
    ];
    // Let the UI's relative times follow the virtual clock (dev only).
    (globalThis as { __codlyNow?: () => number }).__codlyNow = () => this.sim.now();
    if (p.get('ws') === '1' || p.get('skip') || isSiteDemo() || opensRepo(states)) this.story.openWorkspace(REPO);
    if (states.longThread) seedLongThread(this.story, this.sim, states.longThread);
    // `?intake=issue` / `?intake=pr`: that dialog is open when the demo starts.
    if (states.intake) intakeUi.dialog = states.intake;
  }

  async subscribe(onBatch: (b: UiBatch) => void): Promise<Snapshot> {
    this.sim.flush();
    this.sink = onBatch;
    this.wire();
    await wait(40);
    return this.sim.snapshot();
  }

  private desks(): Desk[] {
    return this.billing ? [this.first, this.billing] : [this.first];
  }

  /** The Sims of the offices you are not looking at: they keep working. */
  private rest(): Sim[] {
    return this.desks().filter((d) => d !== this.desk).map((d) => d.sim);
  }

  /**
   * Where each office's events go. The open office's go to the UI as they are. Another
   * office's persisted events go there too, each with the id of its office, as on the core's
   * live stream: the UI does not apply them, it tells you what waits for you there. After a
   * switch the UI subscribes again: until then (`sink` is null) the open office's events wait
   * in its Sim, and the other's are dropped.
   */
  private wire() {
    const out = this.sink;
    for (const d of this.desks()) {
      if (d === this.desk) d.sim.sink = out;
      else {
        d.sim.sink = (b) => {
          const workspace_id = d.sim.workspace?.id;
          if (!out || !workspace_id) return;
          const events = b.events.filter((e) => e.id !== 0).map((e) => ({ ...e, workspace_id }));
          if (events.length) out({ events });
        };
      }
    }
  }

  /**
   * `open_workspace`. billing-api is an office of its own: the first time, a second Sim starts
   * with its script (story.ts `openBilling`). From then on, opening one office or the other
   * only changes which one the UI looks at. The first office is its own path, and any path
   * while it has no repo yet (one story for every repo). Another path opens nothing: the open
   * office answers, as before.
   */
  private open(path: string): Workspace {
    const firstPath = this.first.sim.workspace?.repo_path;
    const next = path === BILLING.repo_path ? (this.billing ??= this.second()) : !firstPath || path === firstPath ? this.first : this.desk;
    if (next !== this.desk) {
      this.desk = next;
      this.sink = null;
      this.wire();
    }
    return next.story.openWorkspace(path);
  }

  /** billing-api's office: a Sim of its own on the same machine, at the first one's speed, with nothing of the URL turned on. */
  private second(): Desk {
    const sim = new Sim({ ...this.first.sim.opts, skipMs: 0 }, this.first.sim.settings);
    sim.sameMachineAs(this.first.sim);
    demoPlays(sim, BILLING.id);
    // Who you moved there before you opened it is in its crew.
    for (const a of demoMovedTo(BILLING.id)) sim.agents.set(a.id, a);
    return makeDesk(sim, demoStates(new URLSearchParams()), true);
  }

  async attachPty(ptyId: string, onData: (bytes: Uint8Array) => void): Promise<void> {
    const sh = this.ptys.get(ptyId);
    if (!sh) throw new Error(`No terminal ${ptyId}`);
    sh.attach(onData);
  }

  async call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
    // A little latency makes loading states honest; terminals stay instant.
    if (!cmd.startsWith('pty_')) await wait(60 + Math.random() * 80);
    // Re-probing sign-ins runs each CLI's status command: it takes a moment.
    if (cmd === 'list_accounts' && args.refresh) await wait(900);
    const skills = await skillsMock(cmd, args);
    if (skills !== undefined) return skills as T;
    return this.dispatch(cmd, args) as T;
  }

  private byokStatus(): ByokStatus {
    const b = this.sim.settings.byok;
    return { vendors: BYOK_VENDORS.map((v) => ({ vendor: v, source: b[v], key_saved: this.byokSaved[v] })) };
  }

  private dispatch(cmd: string, a: Record<string, unknown>): unknown {
    const sim = this.sim;
    const story = this.story;
    switch (cmd) {
      case 'ui_set_visible':
      case 'retry_core': // the demo's core never fails to start
      case 'start_problem':
      case 'recover_database':
        return null;
      case 'detect_clis':
        // Like the core: a CLI's badge says so while its vendor's own credential is in use.
        return sim.clis.map((c) => {
          const v = BYOK_VENDORS.find((x) => BYOK_CLI[x] === c.provider);
          const src = v ? sim.settings.byok[v] : null;
          if (!v || !src || src.kind === 'off' || (src.kind === 'key' && !this.byokSaved[v])) return c;
          const label = { anthropic: 'Anthropic', openai: 'OpenAI', openrouter: 'OpenRouter' }[v];
          return { ...c, billing: v === 'openrouter' ? ('third_party' as const) : ('api_key' as const), plan: `${label} API · ${src.kind === 'command' ? 'token command' : 'your key'}` };
        });
      case 'list_accounts':
        return sim.signIns.list(sim.settings, sim.clis);
      case 'recent_workspaces':
        return sim.recent;
      case 'list_repos':
        return sim.recent.map((r) => ({ name: r.name, path: r.repo_path, modified_ms: r.opened_at }));
      case 'open_workspace':
        return this.open(String(a.repoPath ?? REPO));
      case 'update_settings': {
        const next = sim.signIns.normalize(a.settings as Settings);
        next.max_parallel = Math.min(8, Math.max(1, next.max_parallel));
        next.max_per_provider = Math.min(next.max_parallel, Math.max(1, next.max_per_provider));
        next.verify_timeout_secs = Math.min(24 * 3600, Math.max(1, next.verify_timeout_secs));
        next.team = withIds(next.team ?? []);
        sim.settings = next;
        // The team is the machine's: its members are in every office.
        for (const d of this.desks()) d.story.syncTeam();
        return sim.settings;
      }
      case 'set_request_prefs':
        sim.requestPrefs[String(a.thread)] = a.prefs as RequestPrefs;
        return a.prefs;
      case 'set_workspace_team': {
        const t = a.team as WorkspaceTeam;
        sim.workspaceTeam = { off: t.off, members: withIds(t.members) };
        story.syncTeam();
        return sim.workspaceTeam;
      }
      case 'send_chat': {
        if (!sim.workspace) throw new Error('Open a repository first.');
        const to = sim.agents.get(String(a.thread).replace(/^agent:/, ''));
        if (to && this.takeovers.has(to.id)) throw new Error(`${to.name} is in your terminal: give it back first`);
        story.userChat(String(a.thread), String(a.text));
        return null;
      }
      case 'run_plan':
        story.runPlan(String(a.planId));
        return null;
      case 'cancel_plan':
        story.cancelPlan(String(a.planId));
        return null;
      case 'close_thread': {
        const thread = String(a.thread);
        const messages = sim.chats.filter((c) => c.thread === thread);
        const authors = Object.fromEntries(messages.flatMap((m) => (sim.agents.has(m.author) ? [[m.author, sim.agents.get(m.author)!.name]] : [])));
        story.closeThread(thread);
        // Like the core: what was said stays, to read again.
        const at = sim.now();
        if (messages.length) this.desk.closed.unshift({ thread: `closed:${thread}:${at}`, closed_at: at, messages, authors });
        return null;
      }
      case 'closed_requests':
        return this.desk.closed.map((c): ClosedRequest => ({ thread: c.thread, title: (c.messages.find((m) => m.author === 'user')?.text ?? '').slice(0, 300), closed_at: c.closed_at, messages: c.messages.length }));
      case 'closed_request': {
        const c = this.desk.closed.find((x) => x.thread === String(a.thread));
        return { messages: c?.messages ?? [], total: c?.messages.length ?? 0, authors: c?.authors ?? {} } satisfies ClosedTranscript;
      }
      case 'merge_plan': {
        const planId = String(a.planId);
        // Like the core: a plan that cannot be merged is refused before its checks run.
        story.mergeable(planId);
        this.conflicts.refuse(planId, a.unchecked === true);
        const sha = story.mergePlan(planId);
        // The commit of each finished task, and the merge commit.
        const done = [...sim.tasks.values()].filter((t) => t.plan_id === planId && t.status === 'done').length;
        this.merged({ sha, branch: 'main', plan_id: planId, agent_id: null }, done + 1);
        return sha;
      }
      case 'merge_plan_warning':
        return null; // the demo repo stays on main, where every plan starts
      case 'merge_state':
        return this.conflicts.state(a.source as PrSource);
      case 'resolve_merge_conflict':
        return this.conflicts.resolve(a.source as PrSource);
      case 'stop_resolving_merge':
        throw new Error(`${sim.agents.get(String(a.agentId))?.name ?? 'This agent'} is not resolving a merge`); // only a plan's task resolves one in the demo
      case 'merge_agent': {
        const sha = Math.random().toString(16).slice(2, 12).padEnd(10, '0');
        // The agent's own commits, and the merge commit (a branch with none brings nothing).
        const agent = sim.agents.get(String(a.agentId));
        const own = agent ? mockAgentGit(agent, sim.now()).log.filter((c) => c.author === agent.name).length : 0;
        this.merged({ sha, branch: 'main', plan_id: null, agent_id: String(a.agentId) }, own ? own + 1 : 0);
        return sha;
      }
      case 'undo_merge': {
        const m = this.desk.merge;
        if (!m || m.sha !== a.sha) throw new Error('That is not the last merge Codly made into your branch.');
        if (this.desk.pushed) throw new Error('The merge cannot be undone: the merge is already on origin/main.');
        if (m.plan_id) story.undoMerge(m.plan_id);
        this.desk.merge = null;
        this.desk.ahead -= this.desk.mergeCommits;
        this.desk.mergeCommits = 0;
        return this.demoSync();
      }
      case 'repo_sync':
        return this.demoSync();
      case 'commit_checkout':
        return Math.random().toString(16).slice(2, 12).padEnd(10, '0');
      case 'push_checkout':
        this.desk.pushed = true;
        this.desk.ahead = 0;
        return this.demoSync();
      case 'pull_request':
      case 'draft_pull_request':
      case 'create_pull_request':
      case 'push_pr_branch':
      case 'refresh_pull_request':
        return this.pullRequests.handle(cmd, a, sim);
      case 'start_from_github':
        if (!sim.workspace) throw new Error('Open a repository first.');
        return demoIntake(a, (thread, text, source) => story.userChat(thread, text, { intake: source }));
      case 'preview':
        return this.previews.handle(a, sim);
      case 'keep_plan':
        return story.keepPlan(String(a.planId));
      case 'pin_memory':
        return null; // ponytail: the mock keeps this as UI state only
      case 'resolve_approval': {
        const d = a.decision as { choice: string; message: string | null; answers: unknown };
        story.resolveApproval(String(a.approvalId), d.choice, d.message, d.answers);
        return null;
      }
      case 'approval_rule_offer':
        return this.approvalRules.offer(String(a.approvalId));
      case 'add_approval_rule':
        return this.approvalRules.add(String(a.approvalId), a.kind as ApprovalRuleKind);
      case 'approval_rules':
        return this.approvalRules.list();
      case 'remove_approval_rule':
        this.approvalRules.remove(String(a.ruleId));
        return null;
      case 'breaker_config':
        return this.breaker.cfg;
      case 'set_breaker_config':
        return this.breaker.set(a.config as BreakerConfig);
      case 'breaker_status':
        return this.breaker.status();
      case 'reset_breaker':
        this.breaker.reset();
        return null;
      case 'plan_spent':
        return this.breaker.planSpent(String(a.planId));
      case 'interrupt_agent':
        story.interrupt(String(a.agentId));
        return null;
      case 'stop_agent':
        story.interrupt(String(a.agentId), true);
        this.ctl.clear(String(a.agentId));
        return null;
      case 'set_agent_block_tools':
        return this.ctl.setBlockTools(String(a.agentId), !!a.on);
      case 'stop_agent_after_step':
        return this.ctl.stopAfterStep(String(a.agentId));
      case 'resume_agent':
        return this.ctl.resume(String(a.agentId));
      case 'steer_agent':
        return this.ctl.steer(String(a.agentId), String(a.text ?? ''));
      case 'set_agent_permission_mode':
        return this.ctl.setMode(String(a.agentId), a.mode as PermissionMode);
      case 'compact_agent':
        return this.ctl.compact(String(a.agentId));
      case 'new_conversation': {
        // As the core (orchestrator/new_conversation.rs): a 1:1 agent off a task and between
        // turns starts again with an empty context, and its thread says so.
        const ag = sim.agents.get(String(a.agentId));
        if (!ag) throw new Error(`unknown agent ${String(a.agentId)}`);
        if (ag.role !== 'solo') throw new Error('only a 1:1 agent can start a new conversation');
        if (ag.task_id) throw new Error(`${ag.name} is on ${sim.tasks.get(ag.task_id)?.key ?? 'a task'}: start a new conversation when the task is done`);
        if (sim.actor(ag.id).inTurn) throw new Error(`${ag.name} is still working: stop its turn first`);
        sim.patchAgent(ag.id, { session_id: null, usage: { ...ag.usage, context_used: null } });
        sim.chat(`agent:${ag.id}`, 'codly', `New conversation. ${ag.name} starts without what was said above. Files and checkpoints are as they are.`);
        return null;
      }
      case 'agent_context_usage':
        return this.ctl.contextUsage(String(a.agentId));
      case 'reconnect_agent_mcp':
        return this.ctl.reconnectMcp(String(a.agentId), String(a.server ?? ''));
      case 'set_agent_mcp_enabled':
        return this.ctl.setMcpEnabled(String(a.agentId), String(a.server ?? ''), a.enabled === true);
      case 'stop_agent_task':
        return this.ctl.stopTask(String(a.agentId), String(a.taskId ?? ''));
      case 'agent_takeover':
        return this.takeovers.state(sim.agents.get(String(a.agentId)), [...sim.tasks.values()], sim.workspace?.repo_path ?? REPO);
      case 'list_takeovers':
        return this.takeovers.list([...sim.agents.values()], [...sim.tasks.values()], sim.workspace?.repo_path ?? REPO);
      case 'take_over_agent':
        return this.takeovers.take(sim.agents.get(String(a.agentId)), [...sim.tasks.values()], sim.workspace?.repo_path ?? REPO, sim.now());
      case 'open_takeover_terminal': {
        const t = this.takeovers.state(sim.agents.get(String(a.agentId)), [...sim.tasks.values()], sim.workspace?.repo_path ?? REPO).takeover;
        if (!t) throw new Error('this agent is not in your terminal: open it in your terminal first');
        const id = `pty-${++this.ptySeq}`;
        this.ptys.set(id, new FakeShell(t.cwd, sim, this.aheadOf(), t.command));
        return id;
      }
      case 'give_back_agent':
        return this.takeovers.giveBack(sim.agents.get(String(a.agentId)), [...sim.tasks.values()], sim.workspace?.repo_path ?? REPO);
      case 'model_catalog':
        return demoCatalog(a.provider as Provider);
      case 'hire_review':
        return reviewHire(String(a.raw));
      case 'hire_launch_preview':
        return launchPreview(String(a.provider), (a.model as string | null) ?? null, (a.command as string | null) ?? null);
      case 'hire_draft':
        return reviewHire(demoDraft(String(a.brief)));
      case 'hire_from_manifest':
        return hireFromManifest(sim, story, a.manifest as HireManifest, Boolean(a.confirmShell));
      case 'hire_applicants': {
        const all = [...sim.agents.values()].filter((x) => !x.archived);
        return makeApplicants(Number(a.n ?? 3), all.map((x) => x.name), all.map((x) => x.color));
      }
      case 'pick_applicant':
        return null;
      case 'export_agent':
        return exportDemoAgent(sim, String(a.agentId));
      case 'export_office':
        return demoExportOffice(sim);
      case 'office_digest':
        return demoDigest(sim, Number(a.since));
      case 'set_agent_look':
        return demoLook(sim, String(a.agentId), String(a.lookSeed));
      case 'trust_agent':
        return demoTrust(sim, String(a.agentId), a.rank as Rank);
      case 'set_agent_home':
        return demoHome(sim, String(a.agentId), (a.until as number | null) ?? null);
      case 'note_rest':
        return demoRest(sim, String(a.agentId), Boolean(a.sick));
      case 'note_hangout':
        return demoHangout(sim, String(a.a), String(a.b));
      case 'set_agent_tired':
        return demoTired(sim, String(a.agentId), Boolean(a.tired));
      case 'bigger_model':
        return demoBiggerModel(sim, String(a.agentId));
      case 'ghosts':
        return demoGhosts(sim);
      case 'bring_back':
        return demoBringBack(sim, String(a.agentId));
      case 'let_go':
        return demoLetGo(sim, String(a.agentId));
      case 'offices':
        return demoOffices(sim, this.rest());
      case 'transfer_agent':
        return demoTransfer(sim, String(a.agentId), String(a.toWorkspaceId), this.rest());
      case 'office_shop':
        return demoShop(sim);
      case 'office_place':
        return demoPlace(sim, a.piece as Placed);
      case 'office_sell':
        return demoSell(sim, String(a.uid));
      case 'wallet':
        return demoWallet(sim);
      case 'dev_grant':
        return demoGrant(sim, Number(a.amount));
      case 'dev_give_xp':
        return demoGiveXp(sim, String(a.agentId), Number(a.xp));
      case 'dev_reset_office':
        return demoResetOffice(sim);
      case 'office_lot':
        return demoLot(sim);
      case 'office_save_lot':
        return demoSaveLot(sim, a.lot as Lot);
      case 'lots':
        return demoLots(sim, this.rest());
      case 'lot_of':
        return demoLotOf(String(a.slotId));
      case 'buy_lot':
        return demoBuyLot(sim, String(a.slotId), (a.template as string | null) ?? null);
      case 'sell_lot':
        return demoSellLot(sim, String(a.slotId), this.rest());
      case 'move_office':
        return demoMoveOffice(sim, String(a.workspaceId), String(a.slotId), this.rest());
      case 'close_office':
        return demoCloseOffice(sim, String(a.workspaceId), this.rest());
      case 'set_agent_model':
        return this.ctl.setModel(String(a.agentId), (a.model as string | null) ?? null);
      case 'create_task':
        return story.createTask(String(a.title), String(a.goal ?? ''));
      case 'move_task':
        return story.moveTask(String(a.taskId), a.status as TaskStatus);
      case 'cancel_task_tree':
        return story.cancelTaskTree(String(a.taskId));
      case 'finish_plan':
        return story.finishPlan(String(a.planId));
      case 'recheck_task':
        return story.recheckTask(String(a.taskId));
      case 'accept_task':
        return story.acceptTask(String(a.taskId));
      case 'assign_task':
        return story.assignTask(String(a.taskId), (a.agentId as string | null) ?? null);
      case 'task_diff':
        return story.taskDiff(String(a.taskId));
      case 'plan_diff':
        return story.planDiff(String(a.planId));
      case 'send_back_task':
        return story.sendBackTask(String(a.taskId), String(a.comments));
      case 'send_back_plan':
        return sendBackPlanDemo(sim, String(a.planId), String(a.comments), (a.files as string[]) ?? []);
      case 'get_events': {
        const agentId = a.agentId as string | null;
        const thread = (a.thread as string | null) ?? null;
        const before = a.before as number | null;
        const limit = Number(a.limit ?? 500);
        // A conversation's page: its agent's events and its messages.
        return sim.log
          .filter((e) => (thread ? e.agent_id === agentId || (e.kind.type === 'chat' && e.kind.message.thread === thread) : !agentId || e.agent_id === agentId))
          .filter((e) => before == null || e.id < before)
          .slice(-limit)
          .reverse();
      }
      case 'search_code':
        if (this.searchFails) throw new Error('the code index could not be read');
        return this.search(String(a.query ?? ''));
      case 'list_memories': {
        const q = (a.query as string | null)?.toLowerCase() ?? '';
        const scope = a.scope as MemoryScope | null;
        return [...sim.memories.values()].filter((m) => (!scope || m.scope === scope) && (!q || m.text.toLowerCase().includes(q)));
      }
      case 'add_memory':
        return Object.assign(sim.memory(String(a.text), a.scope as MemoryScope, a.kind as MemoryKind, 'user', { importance: 0.7 }), { title: String(a.title ?? ''), tags: (a.tags as string[] | null) ?? [] });
      case 'delete_memory':
        sim.memories.delete(String(a.id));
        return null;
      case 'repo_map':
        return sim.workspace ? repoMap(sim.committedKeys) : [];
      case 'read_artifact': {
        const bytes = sim.artifactBytes.get(String(a.artifactId));
        if (!bytes) throw new Error(`Unknown artifact ${String(a.artifactId)}`);
        return bytes.slice(0);
      }
      case 'exact_search':
        return exactSearch(String(a.query ?? ''), [...sim.tasks.values()], [...sim.memories.values()]);
      case 'search_chats':
        if (!sim.workspace) throw new Error('open a repository first');
        // A closed request's messages are under its archive thread, as in the core.
        return searchDemoChats([...this.desk.closed.flatMap((c) => c.messages.map((m) => ({ ...m, thread: c.thread }))), ...sim.chats], String(a.query ?? ''));
      case 'message_graph':
        return buildMessageGraph([...sim.agents.values()], sim.chats, [...sim.memories.values()], [...sim.tasks.values()]);
      case 'memory_file':
      case 'save_memory_file': {
        const agent = sim.agents.get(String(a.agentId));
        if (!agent || !/^[A-Za-z0-9_-]{1,64}$/.test(String(a.agentId))) throw new Error('unknown agent');
        const prev = memoryFiles.get(agent.id);
        if (cmd === 'memory_file' && prev) return prev;
        const text = cmd === 'save_memory_file' ? String(a.text) : `# ${agent.name}: memory\n\nWhat ${agent.name} should always know. Codly adds this file to ${agent.name}'s brief at the start of every task.\n\n- \n`;
        const f: MemoryFile = { agent_id: agent.id, path: `memory/${agent.id}.md`, text, exists: cmd === 'save_memory_file', modified_at: cmd === 'save_memory_file' ? sim.now() : null };
        if (cmd === 'save_memory_file') memoryFiles.set(agent.id, f);
        return f;
      }
      case 'list_triples': {
        const e = a.entity as string | null;
        return sim.triples.filter((t) => !e || t.subject === e || t.object === e);
      }
      case 'pty_open': {
        const id = `pty-${++this.ptySeq}`;
        this.ptys.set(id, new FakeShell(String(a.cwd ?? sim.workspace?.repo_path ?? REPO), sim, this.aheadOf()));
        return id;
      }
      case 'pty_write':
        this.ptys.get(String(a.ptyId))?.input(String(a.data));
        return null;
      case 'pty_resize':
        return null;
      case 'pty_close':
        this.ptys.get(String(a.ptyId))?.close();
        this.ptys.delete(String(a.ptyId));
        return null;
      case 'dictation_status':
        return { ...this.dictation };
      case 'dictation_configure':
        if (typeof a.enabled === 'boolean') this.dictation.enabled = a.enabled;
        if (typeof a.model === 'string') this.dictation.model = a.model;
        return { ...this.dictation };
      case 'dictation_save_key':
        if (!/^gsk_[\w-]{8,}$/.test(String(a.key).trim())) throw new Error('that does not look like a Groq API key (it starts with gsk_)');
        this.dictation.key_saved = true;
        return { ...this.dictation };
      case 'dictation_clear_key':
        this.dictation.key_saved = false;
        return { ...this.dictation };
      case 'dictation_transcribe':
        return 'Add retry with backoff to the sync worker, and cover it with a test.';
      case 'install_cli': {
        // Only the table's constants run, chosen by (provider, rung), as in the core.
        const hint = INSTALL[a.provider as Provider];
        const rung = a.rung as InstallRung;
        const command = rung === 'npm' || rung === 'native' || rung === 'update' ? hint?.[rung] : undefined;
        if (!command) throw new Error(`there is no ${String(a.rung)} installer for ${String(a.provider)}`);
        const id = `pty-${++this.ptySeq}`;
        this.ptys.set(id, new FakeShell(HOME, sim, this.aheadOf()));
        // The demo "finishes" the install after a moment, then the sign-in a little later.
        const real = CLIS.find((c) => c.provider === a.provider);
        const idx = sim.clis.findIndex((c) => c.provider === a.provider);
        if (real && idx >= 0 && !sim.clis[idx].path) {
          setTimeout(() => (sim.clis = sim.clis.map((c) => (c.provider === a.provider ? { ...real, logged_in: false, billing: 'unknown', plan: null, problem: `Not signed in: run \`${a.provider}\` and sign in.` } : c))), 2500);
          setTimeout(() => (sim.clis = sim.clis.map((c) => (c.provider === a.provider ? real : c))), 8000);
        }
        return { pty_id: id, command };
      }
      case 'byok_status':
        return this.byokStatus();
      case 'byok_configure': {
        const v = a.vendor as Vendor;
        let src = a.source as ByokSource;
        if (src.kind === 'key' && !this.byokSaved[v]) throw new Error('save a key first');
        if (src.kind === 'command') {
          const command = src.command.trim();
          if (!command) throw new Error('the command is empty');
          src = { kind: 'command', command };
        }
        sim.settings = { ...sim.settings, byok: { ...sim.settings.byok, [v]: src } };
        return this.byokStatus();
      }
      case 'byok_save_key':
        if (!/^[\w.-]{1,256}$/.test(String(a.key).trim())) throw new Error('the key may only contain letters, digits, - _ and .');
        this.byokSaved[a.vendor as Vendor] = true;
        return this.byokStatus();
      case 'byok_clear_key': {
        const v = a.vendor as Vendor;
        this.byokSaved[v] = false;
        if (sim.settings.byok[v].kind === 'key') sim.settings = { ...sim.settings, byok: { ...sim.settings.byok, [v]: { kind: 'off' } } };
        return this.byokStatus();
      }
      case 'byok_test': {
        // The demo calls no vendor: a saved key or a command is taken as it is.
        const v = a.vendor as Vendor;
        const label = { anthropic: 'Anthropic', openai: 'OpenAI', openrouter: 'OpenRouter' }[v];
        if (sim.settings.byok[v].kind === 'command') return { ok: true, detail: `${label} accepted the token.` };
        return this.byokSaved[v] ? { ok: true, detail: `${label} accepted the key.` } : { ok: false, detail: `No ${label} key is saved.` };
      }
      case 'agent_git':
        return mockAgentGit(sim.agents.get(String(a.agentId)), sim.now(), sim.log);
      case 'agent_diff': {
        // A worker on a task: the files it wrote for the task, with their text as the task's diff has it.
        const agent = sim.agents.get(String(a.agentId));
        const task = agent?.task_id ? sim.tasks.get(agent.task_id) : undefined;
        return mockAgentDiff(agent, sim.log, task ? { key: task.key, files: story.taskFiles(task) } : null);
      }
      case 'agent_checkpoints':
        return this.checkpoints.list(sim.agents.get(String(a.agentId)), sim.now());
      case 'restore_checkpoint':
        return this.checkpoints.restore(sim.agents.get(String(a.agentId)), Number(a.checkpoint), sim.now(), (a.path as string | null) ?? null);
      case 'last_turn_diff': {
        // A task's last turn is the one of the agent that works on it.
        const source = a.source as TurnSource;
        const agentId = source.kind === 'agent' ? source.id : sim.tasks.get(source.id)?.assignee;
        return this.checkpoints.lastTurn(agentId ? sim.agents.get(agentId) : undefined, sim.now());
      }
      case 'get_triggers':
        return (this.triggers ??= seedTriggers());
      case 'set_triggers':
        return (this.triggers = saveTriggers((this.triggers ??= seedTriggers()), a.config as TriggersConfig));
      case 'ide_info':
      case 'ide_list':
      case 'ide_read':
      case 'ide_write':
      case 'ide_create':
      case 'ide_search':
      case 'ide_changes':
      case 'ide_diff':
        return mockIde(cmd, a);
      case 'list_blockers':
        return this.askMe.list();
      case 'answer_blocker':
        return this.askMe.close(String(a.blockerId), 'answered', String(a.answer ?? ''));
      case 'dismiss_blocker':
        return this.askMe.close(String(a.blockerId), 'dismissed', null);
      case 'inbound_state':
      case 'inbound_create_webhook':
      case 'inbound_set_webhook':
      case 'inbound_revoke_webhook':
      case 'inbound_set_settings':
      case 'inbound_set_slack':
        return inboundMock(cmd, a);
      case 'board_policy':
      case 'board_sweep':
      case 'board_archive':
      case 'list_connections':
      case 'update_connection':
      case 'storage_report':
      case 'storage_policy':
      case 'storage_clean':
      case 'storage_delete_worktree':
      case 'storage_delete_branch':
      case 'storage_delete_backup':
        return (this.desk.hk ??= new HousekeepingDemo(sim.now())).handle(cmd, a, sim.tasks.values(), sim.now());
      case 'worktree_setup':
        return this.worktrees.setup((a.set as SetupChoice | null) ?? null);
      case 'required_checks':
        return this.checks.status((a.set as ChecksChoice | null) ?? null);
      case 'check_agent': {
        // Like the core: the result is also on record, as a decision.
        const results = this.checks.run(String(a.agentId), sim.now());
        const name = sim.agents.get(String(a.agentId))?.name ?? 'the agent';
        sim.decision('gate', 'human', `you checked ${name}'s work: ${checksLine(results)}`, { agent_id: String(a.agentId), checks: results });
        return results;
      }
      case 'agent_check_state': {
        const status = sim.agents.get(String(a.agentId))?.status;
        return this.checks.state(String(a.agentId), status !== undefined && !['idle', 'done', 'failed', 'offline'].includes(status));
      }
      case 'workspace_trust':
        return this.workspaceTrust.trust((a.set as TrustChoice | null) ?? null);
      case 'resume_work': {
        // One hold for every office, as in the core. The demo starts new each time, so no work
        // of an earlier run waits, unless it starts with `?resume=ask`: then acme/web's does,
        // whichever office is open.
        const held = this.first.story;
        if (a.go) held.resumeWork();
        return held.resumeOffer();
      }
      case 'diagnostics':
        // The shape of the app's report (src-tauri/src/diagnostics.rs), about the scripted session.
        return {
          version: 'demo',
          log_file: null,
          report: [
            'Codly demo',
            'System: your browser',
            'Core: scripted demo session',
            '',
            'Agent CLIs',
            ...sim.clis.map((c) => (c.path ? `- ${c.provider} ${c.version ?? 'version unknown'} (${c.transport})` : `- ${c.provider}: not installed`)),
            '',
            'No log file: the demo has no app behind it.',
          ].join('\n'),
        };
      default:
        throw new Error(`Mock backend: unknown command “${cmd}”`);
    }
  }

  /** How far the open office's main is ahead of origin/main, for its terminals (`git status`). */
  private aheadOf(): () => number {
    const desk = this.desk;
    return () => desk.ahead;
  }

  private search(query: string): SearchResult {
    const terms = query.toLowerCase().split(/[^a-z0-9_.-]+/).filter((t) => t.length > 1);
    const scored = this.story
      .searchIndex()
      .map((e) => {
        let score = 0;
        const why: string[] = [];
        const path = e.path.toLowerCase();
        const sym = (e.symbol ?? '').toLowerCase();
        for (const t of terms) {
          if (sym && sym === t) { score += 8; why.push(`symbol: ${e.symbol}`); }
          else if (sym.includes(t)) { score += 5; why.push(`symbol: ${e.symbol}`); }
          if (path.includes(t)) { score += 3; why.push(`path: ${t}`); }
          if (e.text.includes(t)) { score += 1.2; why.push(`text: ${t}`); }
        }
        return { e, score: Math.round(score * 10) / 10, why: [...new Set(why)].slice(0, 3) };
      })
      .filter((x) => x.score > 0)
      .sort((x, y) => y.score - x.score)
      .slice(0, 8);
    const top = scored[0]?.score ?? 0;
    const exact = scored.some((x) => x.e.symbol && terms.includes(x.e.symbol.toLowerCase()));
    const confidence = exact ? 'exact' : top >= 9 ? 'high' : top >= 5 ? 'medium' : 'low';
    return {
      query,
      confidence,
      citations: scored.map((x, i) => ({ id: `C${i + 1}`, path: x.e.path, start_line: x.e.start, end_line: x.e.end, symbol: x.e.symbol, why: x.why, score: x.score })),
      fallback_rg: confidence === 'low' && terms.length ? [`rg -n "${terms.join('|')}" src`] : [],
      took_ms: 4 + Math.round(Math.random() * 14),
    };
  }
}

// ───────────── a tiny fake shell for the Terminal panel ─────────────

const enc = new TextEncoder();
const C = { dim: '\x1b[2m', reset: '\x1b[0m', blue: '\x1b[38;5;110m', green: '\x1b[32m', red: '\x1b[31m', grey: '\x1b[38;5;245m', bold: '\x1b[1m' };

class FakeShell {
  private out: ((b: Uint8Array) => void) | null = null;
  private line = '';
  private pending = '';
  /** `ahead`: how many commits main has that origin/main has not. `typed`: a line that is at the prompt when the terminal opens, typed and not run. */
  constructor(private cwd: string, private sim: Sim, private ahead: () => number, private typed = '') {}

  private write(s: string) {
    if (this.out) this.out(enc.encode(s));
    else this.pending += s;
  }

  private get prompt() {
    const dir = this.cwd.replace(/^\/Users\/[^/]+/, '~');
    const branch = this.cwd.includes('.codly/worktrees') ? `codly/${this.cwd.split('/').pop()}` : 'main';
    return `${C.grey}${dir}${C.reset} ${C.blue}${branch}${C.reset} ❯ `;
  }

  attach(out: (b: Uint8Array) => void) {
    this.out = out;
    this.write(`${C.dim}Codly mock terminal — the browser has no shell. Try: ls, git status, git log, npm test, help${C.reset}\r\n\r\n`);
    if (this.pending) {
      const p = this.pending;
      this.pending = '';
      this.write(p);
    }
    this.write(this.prompt);
    this.input(this.typed);
    this.typed = '';
  }

  close() {
    this.out = null;
  }

  input(data: string) {
    for (const ch of data) {
      if (ch === '\r') {
        this.write('\r\n');
        this.run(this.line.trim());
        this.line = '';
      } else if (ch === '\x7f') {
        if (this.line) {
          this.line = this.line.slice(0, -1);
          this.write('\b \b');
        }
      } else if (ch === '\x03') {
        this.line = '';
        this.write('^C\r\n' + this.prompt);
      } else if (ch === '\x0c') {
        this.write('\x1b[2J\x1b[H' + this.prompt + this.line);
      } else if (ch >= ' ' && ch !== '\x1b' && ch.length === 1) {
        this.line += ch;
        this.write(ch);
      }
    }
  }

  private run(cmd: string) {
    const say = (s: string) => this.write(s.replace(/\n/g, '\r\n') + '\r\n');
    const [bin, ...rest] = cmd.split(/\s+/);
    const done = () => this.write(this.prompt);
    if (!cmd) return done();
    switch (bin) {
      case 'help':
        say('ls · pwd · whoami · git status · git log · git branch · npm test · clear · echo');
        break;
      case 'ls':
        say(REPO_LS.map((f) => (/\./.test(f) ? f : `${C.blue}${f}${C.reset}`)).join('  '));
        break;
      case 'pwd':
        say(this.cwd);
        break;
      case 'whoami':
        say('demo');
        break;
      case 'echo':
        say(rest.join(' '));
        break;
      case 'clear':
        this.write('\x1b[2J\x1b[H');
        break;
      case 'git': {
        const sub = rest[0];
        const tasks = [...this.sim.tasks.values()];
        if (sub === 'status') {
          const n = this.ahead();
          const upstream = n
            ? `Your branch is ahead of 'origin/main' by ${n} commit${n === 1 ? '' : 's'}.\n  (use "git push" to publish your local commits)`
            : "Your branch is up to date with 'origin/main'.";
          say(`On branch main\n${upstream}\n\nnothing to commit, working tree clean`);
        }
        else if (sub === 'log')
          say(`${C.bold}4e1c9a2${C.reset} chore: bump next to 16.1.2\n${C.bold}b81d07e${C.reset} fix(checkout): retry stripe webhook once\n${C.bold}9a0c3f1${C.reset} feat(settings): weekly digest switch\n${C.bold}61e2d48${C.reset} refactor(auth): requireUser helper`);
        else if (sub === 'branch')
          say(['* main', ...tasks.filter((t) => t.branch).map((t) => `  ${t.branch}`), ...[...this.sim.plans.values()].filter((p) => p.integration_branch).map((p) => `  ${p.integration_branch}`)].join('\n'));
        else say(`${C.dim}(mock) git ${rest.join(' ')}${C.reset}`);
        break;
      }
      case 'npm':
      case 'pnpm':
        if (rest[0] === 'test' || rest[0] === 't') {
          say(`\n> acme-web@2.4.0 test\n> vitest run\n\n ${C.green}✓${C.reset} src/server/settings/route.test.ts (4 tests) 61ms\n ${C.green}✓${C.reset} src/theme/ThemeProvider.test.tsx (6 tests) 40ms\n\n ${C.green}Test Files  9 passed (9)${C.reset}\n      Tests  41 passed (41)\n   Duration  2.98s`);
        } else say(`${C.dim}(mock) ${cmd}${C.reset}`);
        break;
      case 'exit':
        say('logout');
        this.close();
        return;
      case 'claude':
        say(`${C.dim}(mock) the demo has no ${bin} to run. In the app, this opens the agent’s session in ${bin}’s own terminal UI.${C.reset}`);
        break;
      default:
        say(`zsh: command not found: ${bin}`);
    }
    done();
  }
}
