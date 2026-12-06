// The Agent SDK host: one process per conversation. It starts claude through the Agent SDK query() (streaming
// input) and serves read, send, answer, run and stop over HTTP on a unix socket.
// node runs this file by type stripping, so use only syntax that becomes JavaScript when the types are removed (no
// enum, no namespace, no constructor parameter properties).
import http from 'node:http';
import type { IncomingMessage, ServerResponse } from 'node:http';
import net from 'node:net';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { chmodSync, lstatSync, mkdirSync, readFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import type { Options, SDKUserMessage, CanUseTool, PermissionResult, SpawnOptions, SpawnedProcess } from '@anthropic-ai/claude-agent-sdk';

// ---- names (the same values as src/names.rs and src/limits.rs) ----

/** SDK_HOST_SUBSCRIPTIONS_ARG: the allowed subscription types, comma-separated. Absent or empty means any type. */
const SUBSCRIPTIONS_ARG = '--subscriptions';
const HOLD_ARG = '--hold';
const HOLD_TTL_ARG = '--hold-ttl-ms';
/** The period in ms of `bnt sdk tick` while the banto host is idle (absent or 0: no timer) */
const TICK_ARG = '--tick-ms';
/** The state root (BANTO_ROOT, else $HOME/<STATE_ROOT_REL>) and the socket under it */
const ROOT_ENV = 'BANTO_ROOT';
const STATE_ROOT_REL = '.local/state/banto';
const SDK_DIR = 'sdk';
const SDK_SOCK_EXT = '.sock';
/** The bnt the host runs (BANTO_BIN, else $HOME/<BIN_LINK_REL>) */
const BIN_ENV = 'BANTO_BIN';
const BIN_LINK_REL = '.local/share/banto/bin/bnt';
/** The mark in the env of claude that it runs on the SDK */
const SURFACE_ENV = 'BANTO_SURFACE';
const SURFACE_SDK = 'sdk';
/** Turns off the Claude Code nudge after silent turns (unofficial). A value the caller set is kept. */
const SILENT_TURN_REMINDER_ENV = 'CLAUDE_CODE_SILENT_TURN_REMINDER';
const SILENT_TURN_REMINDER_OFF = '0';
/** Stops Claude Code from killing idle background shells under memory pressure. A value the caller set is kept. */
const BG_SHELL_PRESSURE_REAP_ENV = 'CLAUDE_CODE_DISABLE_BG_SHELL_PRESSURE_REAP';
const BG_SHELL_PRESSURE_REAP_OFF = '1';
/** The role that may use POST /run and gets the tick timer */
const RUN_ROLE = 'banto';
/** The `error` of an SDK assistant message on the usage limit (SDKAssistantMessageError, as in the StopFailure hook) */
const LIMIT_ERROR = 'rate_limit';
/** The `--why` of `bnt sdk state … lost` when the conversation of --session-id already exists */
const WHY_STALE_RELAUNCH = 'stale-relaunch';

/** Removed from the env of claude so that it can only use the subscription login */
const DROP_ENV: readonly string[] = [
  'ANTHROPIC_API_KEY',
  'ANTHROPIC_AUTH_TOKEN',
  'CLAUDE_CODE_OAUTH_TOKEN',
  'ANTHROPIC_BASE_URL',
  'CLAUDE_CODE_USE_BEDROCK',
  'CLAUDE_CODE_USE_VERTEX',
  'CLAUDE_CODE_USE_FOUNDRY',
];
const RUN_TIMEOUT_DEFAULT_S = 120;
const RUN_TIMEOUT_MAX_S = 600;
/** How much /run output goes to claude (the first and the last half) */
const RUN_OUTPUT_MAX = 64 * 1024;
/** How many lines /events keeps; older ones are still in /history */
const EVENTS_MAX = 20000;
const BODY_MAX = 1024 * 1024;
const HISTORY_LIMIT_DEFAULT = 50;
const HISTORY_LIMIT_MAX = 1000;
/** The error of the SDK and claude when the --session-id conversation already exists */
const SESSION_EXISTS = /already (in use|exists)/i;
/** How long to wait for an old socket to answer; only a socket that does not answer is removed */
const STALE_PROBE_MS = 2000;
/** The longest delay setTimeout takes; a later `until` is measured again when the timer fires */
const TIMER_MAX_MS = 2 ** 31 - 1;

/** The installed SDK version (from node_modules, else the pinned version in package.json) */
const SDK_VERSION: string = (() => {
  for (const rel of ['../node_modules/@anthropic-ai/claude-agent-sdk/package.json', '../package.json']) {
    try {
      const pj = JSON.parse(readFileSync(new URL(rel, import.meta.url), 'utf8'));
      const v = pj.peerDependencies?.['@anthropic-ai/claude-agent-sdk'] ?? (pj.name === '@anthropic-ai/claude-agent-sdk' ? pj.version : undefined);
      if (typeof v === 'string') return v;
    } catch {
      // try the next file
    }
  }
  return 'unknown';
})();

// ---- types ----

export type Env = Record<string, string | undefined>;
export type QueryParams = { prompt: AsyncIterable<SDKUserMessage>; options: Options };
type AccountLike = { subscriptionType?: string; apiProvider?: string; apiKeySource?: string; tokenSource?: string };
/** The part of the SDK Query the host uses (tests pass a fake) */
export interface HostQuery extends AsyncIterable<unknown> {
  accountInfo(): Promise<AccountLike>;
  initializationResult(): Promise<{ account?: AccountLike; claude_code_version?: string }>;
  interrupt(): Promise<unknown>;
  close(): void;
}
export type HostOptions = {
  argv: string[];
  env: Env;
  query: (p: QueryParams) => HostQuery;
  getSessionMessages: (sessionId: string, o: { dir?: string }) => Promise<Array<{ uuid?: string }>>;
  /** How long the socket stays open after the end, so the UI can read the last lines (default 0) */
  lingerMs?: number;
  /** The UNIX time in ms (the hold's since, until and expiry; tests pass a fake clock). Default Date.now */
  now?: () => number;
};
type HoldReason = 'handoff';
const HOLD_REASONS: readonly HoldReason[] = ['handoff'];
type HostArgs = {
  term: string;
  role: string;
  epoch: string;
  cwd: string;
  /** --session-id starts a new conversation with this id, --resume continues one */
  session: { id: string; resume: boolean };
  /** Empty: any subscription type */
  subscriptions: string[];
  claude: string;
  claudeArgs: string[];
  /** Held from the start (--hold <reason> --hold-ttl-ms <n>) */
  hold?: { reason: HoldReason; ttlMs: number };
  /** 0 is off */
  tickMs: number;
};
/** While held, new POST /input and /run get 409 with the reason */
export type Hold = { reason: HoldReason; since: number; until: number };
type State = 'starting' | 'idle' | 'working' | 'closed' | 'lost';
type Pending = {
  request_id: string;
  toolName: string;
  input: Record<string, unknown>;
  at: string;
  tool_use_id: string;
  title?: string;
  displayName?: string;
  description?: string;
  decisionReason?: string;
  blockedPath?: string;
  agentID?: string;
};
/** The lines of GET /events (each also gets `seq`) */
export type HostEvent =
  | { event: 'state'; state: State }
  | { event: 'sdk'; message: unknown }
  | { event: 'input_passed'; input_id: string }
  | { event: 'pending'; request: Pending }
  | { event: 'cancelled'; request_id: string }
  | { event: 'answered'; request_id: string; behavior: PermissionResult['behavior'] }
  | { event: 'hold'; hold: Hold }
  | { event: 'hold_released'; reason: HoldReason; why: 'release' | 'expired' }
  | { event: 'limit_hold' }
  | { event: 'limit_released'; why: LimitRelease }
  | { event: 'run_started'; run_id: string }
  | { event: 'run_finished'; run_id: string; exit: number | null; timed_out: boolean };
export type EventLine = HostEvent & { seq: number };
/** The body of GET /state */
export type StateJson = {
  term: string;
  role: string;
  session_id: string;
  epoch: string;
  state: State;
  pending: Pending[];
  queued: number;
  running: boolean;
  pid: number;
  apiKeySource: string | null;
  subscriptionType: string | null;
  claude_code_version: string | null;
  sdk_version: string;
  last_seq: number;
  hold: Hold | null;
  /** True while the host holds its queue after a turn that ended on the usage limit */
  limit_hold: boolean;
  /** The current turn (null before any input was passed) */
  turn: Turn | null;
};
/** The assistant message uuids of the current turn: the last top-level one, and the last top-level one with text */
export type Turn = { input_id: string; assistant_uuid: string | null; text_uuid: string | null };
/** What ended the usage limit hold: an accepted POST /input, a finished POST /run, or a result without error */
type LimitRelease = 'input' | 'run' | 'result';
type Outgoing = { text: string; input_id: string; composed: boolean };
type Unprocessed = { input_id: string; text: string };
/** What the host reads from one SDK message (the whole message still goes to /events) */
type SdkSignal =
  | { kind: 'init'; sessionId?: string; ccVersion?: string; apiKeySource: string | null }
  /** top: a top-level message (no parent_tool_use_id) with a string uuid; null for a sub-agent or no uuid */
  /** limited: a top-level message whose error is the usage limit */
  | { kind: 'assistant'; top: { uuid: string; hasText: boolean } | null; limited: boolean }
  /** error: is_error of the result */
  | { kind: 'result'; error: boolean }
  | { kind: 'other' };

const USAGE =
  'Usage: bnt-sdk-host --term <terminal> --role <role> --epoch <epoch> --cwd <dir> (--session-id <UUID> | --resume <UUID>) [--subscriptions <type,…>] [--hold <reason> --hold-ttl-ms <ms>] [--tick-ms <ms>] -- <absolute path of claude> <claude args…>';

// ---- arguments, env and SDK messages ----

function parseArgs(argv: string[]): HostArgs {
  const v: Record<string, string> = {};
  let i = 0;
  for (; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--') break;
    const name = ['--term', '--role', '--epoch', '--cwd', '--session-id', '--resume', SUBSCRIPTIONS_ARG, HOLD_ARG, HOLD_TTL_ARG, TICK_ARG].find((n) => n === a);
    if (!name || i + 1 >= argv.length) throw new Error(`cannot read the argument: ${a}\n${USAGE}`);
    v[name] = argv[++i];
  }
  if (argv[i] !== '--' || i + 1 >= argv.length) throw new Error(`the absolute path of claude is required after --\n${USAGE}`);
  const claude = argv[i + 1];
  for (const n of ['--term', '--role', '--epoch', '--cwd']) if (!v[n]) throw new Error(`${n} is required\n${USAGE}`);
  const sessionId = v['--session-id'];
  const resume = v['--resume'];
  if (!!sessionId === !!resume) throw new Error(`exactly one of --session-id and --resume is required\n${USAGE}`);
  if (!/^[A-Za-z0-9_][A-Za-z0-9._-]*$/.test(v['--term'])) throw new Error(`not a valid terminal name: ${v['--term']}`);
  if (!claude.startsWith('/')) throw new Error(`pass claude as an absolute path: ${claude}`);
  if (!v['--cwd'].startsWith('/')) throw new Error(`pass --cwd as an absolute path: ${v['--cwd']}`);
  let hold: HostArgs['hold'];
  const holdReason = v[HOLD_ARG];
  if ((holdReason === undefined) !== (v[HOLD_TTL_ARG] === undefined)) throw new Error(`pass ${HOLD_ARG} and ${HOLD_TTL_ARG} together\n${USAGE}`);
  if (holdReason !== undefined) {
    if (!isHoldReason(holdReason)) throw new Error(`${HOLD_ARG} word not allowed: ${holdReason} (${HOLD_REASONS.join(', ')})`);
    const ttl = Number(v[HOLD_TTL_ARG]);
    if (!isPositiveInt(ttl)) throw new Error(`${HOLD_TTL_ARG} must be a positive integer: ${v[HOLD_TTL_ARG]}`);
    hold = { reason: holdReason, ttlMs: ttl };
  }
  const tickMs = v[TICK_ARG] === undefined ? 0 : Number(v[TICK_ARG]);
  if (!Number.isSafeInteger(tickMs) || tickMs < 0) throw new Error(`${TICK_ARG} must be a non-negative integer: ${v[TICK_ARG]}`);
  return {
    term: v['--term'],
    role: v['--role'],
    epoch: v['--epoch'],
    cwd: v['--cwd'],
    session: sessionId ? { id: sessionId, resume: false } : { id: resume, resume: true },
    subscriptions: (v[SUBSCRIPTIONS_ARG] ?? '')
      .split(',')
      .map((x) => x.trim())
      .filter((x) => x !== ''),
    claude,
    claudeArgs: argv.slice(i + 2),
    hold,
    tickMs,
  };
}

function isPositiveInt(n: unknown): n is number {
  return typeof n === 'number' && Number.isSafeInteger(n) && n > 0;
}

function isHoldReason(s: unknown): s is HoldReason {
  return typeof s === 'string' && (HOLD_REASONS as readonly string[]).includes(s);
}

/** Maps the claude arguments to options. The rest go to extraArgs (`--name` → name: value or null). */
function mapClaudeArgs(args: string[]): Partial<Options> {
  const out: Partial<Options> = {};
  const extra: Record<string, string | null> = {};
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (!a.startsWith('--')) throw new Error(`cannot read the claude argument (it does not start with --name): ${a}`);
    const eq = a.indexOf('=');
    const name = eq >= 0 ? a.slice(0, eq) : a;
    const inline = eq >= 0 ? a.slice(eq + 1) : undefined;
    const one = (): string => {
      if (inline !== undefined) return inline;
      if (i + 1 >= args.length) throw new Error(`${name} needs a value`);
      return args[++i];
    };
    const many = (): string[] => {
      const vs = inline !== undefined ? [inline] : [];
      while (i + 1 < args.length && !args[i + 1].startsWith('-')) vs.push(args[++i]);
      if (vs.length === 0) throw new Error(`${name} needs a value`);
      return vs;
    };
    switch (name) {
      case '--settings':
        out.settings = one();
        break;
      case '--plugin-dir':
        // the SDK takes plugins as options, not as a claude argument
        out.plugins = [...(out.plugins ?? []), { type: 'local', path: one() }];
        break;
      case '--model':
        out.model = one();
        break;
      case '--permission-mode':
        out.permissionMode = one() as Options['permissionMode'];
        break;
      case '--disallowedTools':
      case '--disallowed-tools':
        out.disallowedTools = [...(out.disallowedTools ?? []), ...many()];
        break;
      case '--tools':
        // bnt passes the allowlist as one `--tools=A,B` argument
        out.tools = many()
          .flatMap((v) => v.split(','))
          .map((x) => x.trim())
          .filter((x) => x !== '');
        break;
      case '--add-dir':
        out.additionalDirectories = [...(out.additionalDirectories ?? []), ...many()];
        break;
      default: {
        const key = name.slice('--'.length);
        if (inline !== undefined) extra[key] = inline;
        else if (i + 1 < args.length && !args[i + 1].startsWith('-')) extra[key] = args[++i];
        else extra[key] = null;
      }
    }
  }
  if (Object.keys(extra).length > 0) out.extraArgs = extra;
  return out;
}

/** The env of claude: the caller's env without API keys and cloud routes, with the surface mark */
function buildEnv(env: Env): Env {
  const out: Env = { ...env };
  for (const k of DROP_ENV) delete out[k];
  out[SURFACE_ENV] = SURFACE_SDK;
  if (!out[SILENT_TURN_REMINDER_ENV]) out[SILENT_TURN_REMINDER_ENV] = SILENT_TURN_REMINDER_OFF;
  if (!out[BG_SHELL_PRESSURE_REAP_ENV]) out[BG_SHELL_PRESSURE_REAP_ENV] = BG_SHELL_PRESSURE_REAP_OFF;
  return out;
}

function socketPathFor(env: Env, term: string): string {
  const root = env[ROOT_ENV] || join(env.HOME ?? '', STATE_ROOT_REL);
  if (!root.startsWith('/')) throw new Error(`the state root is not an absolute path: ${root} (check HOME or ${ROOT_ENV})`);
  return join(root, SDK_DIR, `${term}${SDK_SOCK_EXT}`);
}

function optString(v: unknown): string | undefined {
  return typeof v === 'string' ? v : undefined;
}

function readSdkMessage(m: unknown): SdkSignal {
  if (m === null || typeof m !== 'object') return { kind: 'other' };
  const o = m as Record<string, unknown>;
  if (o.type === 'system' && o.subtype === 'init') {
    return { kind: 'init', sessionId: optString(o.session_id), ccVersion: optString(o.claude_code_version), apiKeySource: optString(o.apiKeySource) ?? null };
  }
  if (o.type === 'assistant') {
    const uuid = optString(o.uuid);
    const isTop = (o.parent_tool_use_id ?? null) === null;
    const top = isTop && uuid !== undefined ? { uuid, hasText: hasText(o.message) } : null;
    return { kind: 'assistant', top, limited: isTop && o.error === LIMIT_ERROR };
  }
  if (o.type === 'result') return { kind: 'result', error: o.is_error === true };
  return { kind: 'other' };
}

/** Whether the message content has a text block with non-blank text */
function hasText(message: unknown): boolean {
  if (message === null || typeof message !== 'object') return false;
  const content = (message as Record<string, unknown>).content;
  if (!Array.isArray(content)) return false;
  return content.some((b) => {
    if (b === null || typeof b !== 'object') return false;
    const o = b as Record<string, unknown>;
    return o.type === 'text' && typeof o.text === 'string' && o.text.trim() !== '';
  });
}

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

// ---- small helpers ----

type Deferred<T> = { promise: Promise<T>; resolve: (v: T) => void; reject: (e: unknown) => void };
function deferred<T>(): Deferred<T> {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function send(res: ServerResponse, status: number, body: unknown): void {
  const s = JSON.stringify(body);
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'content-length': Buffer.byteLength(s) });
  res.end(s);
}

class HttpError extends Error {
  status: number;
  /** Why a 409 refused (the hold reason); added to the body */
  reason?: string;
  constructor(status: number, message: string, reason?: string) {
    super(message);
    this.status = status;
    if (reason !== undefined) this.reason = reason;
  }
}

function readJson(incoming: IncomingMessage): Promise<Record<string, unknown>> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    let n = 0;
    incoming.on('data', (c: Buffer) => {
      n += c.length;
      if (n > BODY_MAX) {
        reject(new HttpError(413, 'body too large'));
        incoming.destroy();
        return;
      }
      chunks.push(c);
    });
    incoming.on('end', () => {
      const s = Buffer.concat(chunks).toString('utf8');
      if (s.trim() === '') return resolve({});
      try {
        const v = JSON.parse(s);
        if (v === null || typeof v !== 'object' || Array.isArray(v)) throw new Error('not an object');
        resolve(v);
      } catch {
        reject(new HttpError(400, 'body is not a JSON object'));
      }
    });
    incoming.on('error', reject);
  });
}

/** A fence of backticks longer than any run of backticks inside s */
function fence(s: string, min: number): string {
  let longest = 0;
  for (const m of s.matchAll(/`+/g)) longest = Math.max(longest, m[0].length);
  return '`'.repeat(Math.max(min, longest + 1));
}

/** Keeps the first and the last max/2 bytes of the output */
class Capture {
  head: Buffer[] = [];
  headLen = 0;
  tail: Buffer[] = [];
  tailLen = 0;
  total = 0;
  half: number;
  constructor(max: number) {
    this.half = Math.floor(max / 2);
  }
  push(c: Buffer): void {
    this.total += c.length;
    if (this.headLen < this.half) {
      const take = c.subarray(0, this.half - this.headLen);
      this.head.push(take);
      this.headLen += take.length;
      c = c.subarray(take.length);
    }
    if (c.length === 0) return;
    this.tail.push(c);
    this.tailLen += c.length;
    while (this.tailLen - this.tail[0].length >= this.half) {
      this.tailLen -= this.tail[0].length;
      this.tail.shift();
    }
  }
  text(): string {
    const head = Buffer.concat(this.head).toString('utf8');
    let tail = Buffer.concat(this.tail);
    if (tail.length > this.half) tail = tail.subarray(tail.length - this.half);
    const kept = this.headLen + tail.length;
    if (kept >= this.total) return head + tail.toString('utf8');
    return `${head}\n… (only the first and last ${kept} bytes of ${this.total} bytes of output) …\n${tail.toString('utf8')}`;
  }
}

// ---- the host ----

export class Host {
  readonly args: HostArgs;
  readonly socketPath: string;
  /** Resolves when the socket listens; rejects when the start stopped */
  readonly listening: Promise<void>;
  private listeningD = deferred<void>();
  private opts: HostOptions;
  private env: Env;
  private events: EventLine[] = [];
  private seq = 0;
  private subscribers = new Set<ServerResponse>();
  private state: State = 'starting';
  private pending = new Map<string, Pending & { resolve: (r: PermissionResult) => void; reject: (e: unknown) => void }>();
  private outbox: Outgoing[] = [];
  private ready = false;
  private ended = false;
  private closing = false;
  private running = false;
  private wake: (() => void) | null = null;
  private q: HostQuery | null = null;
  private server: http.Server | null = null;
  private ownSocket = false;
  private finish = deferred<number>();
  private linger = deferred<void>();
  private sessionId: string;
  private apiKeySource: string | null = null;
  private subscriptionType: string | null = null;
  private ccVersion: string | null = null;
  /** The pid of the claude spawnClaudeCodeProcess started (null before it or when unknown) */
  private claudePid: number | null = null;
  /** The last `<state>/<pending>` sent to bnt, so only changes are sent */
  private reported: string | null = null;
  /** Runs the bnt calls one after another, so state reports never arrive out of order */
  private chain: Promise<unknown> = Promise.resolve();
  private now: () => number;
  private hold: Hold | null = null;
  private holdTimer: ReturnType<typeof setTimeout> | null = null;
  private tickTimer: ReturnType<typeof setInterval> | null = null;
  private ticking = false;
  /** Inputs passed to claude (input_passed) with no assistant or result after them yet */
  private passed: Unprocessed[] = [];
  /** The current turn for /state (null before any input was passed) */
  private turn: Turn | null = null;
  /** The current turn got the usage limit error (set at its assistant message, read at its result) */
  private turnLimited = false;
  /** After a turn that ended on the usage limit, prompts() passes nothing until a sign that the limit ended */
  private limitHold = false;
  /** Fixed by the first /close, so a second /close returns the same */
  private unprocessed: Unprocessed[] | null = null;

  constructor(opts: HostOptions) {
    this.opts = opts;
    this.args = parseArgs(opts.argv);
    this.env = buildEnv(opts.env);
    this.socketPath = socketPathFor(opts.env, this.args.term);
    this.sessionId = this.args.session.id;
    this.listening = this.listeningD.promise;
    this.listening.catch(() => {});
    this.now = opts.now ?? Date.now;
    if (this.args.hold) this.setHold(this.args.hold.reason, this.args.hold.ttlMs);
  }

  private log(line: string): void {
    process.stderr.write(`bnt-sdk-host[${this.args.term}]: ${line}\n`);
  }

  /** Runs until the end. Returns the exit code (0 closed, 1 lost or the start stopped). */
  async run(): Promise<number> {
    try {
      await this.listen();
    } catch (e) {
      this.log(`stopped the launch: ${errorText(e)}`);
      this.listeningD.reject(e);
      return 1;
    }
    this.listeningD.resolve();
    this.emit({ event: 'state', state: this.state });
    // A terminal host (hc) may type the pane command again after a restart. The host never starts claude again for
    // a conversation that exists; it reports lost instead.
    const { id, resume } = this.args.session;
    if (!resume && (await this.sessionExists(id))) {
      await this.lost(WHY_STALE_RELAUNCH, new Error(`conversation ${id} already exists`));
      return this.end();
    }
    let q: HostQuery;
    try {
      q = this.opts.query({ prompt: this.prompts(), options: this.options() });
    } catch (e) {
      void this.lost('version', e);
      return this.end();
    }
    this.q = q;
    void this.pump(q);
    void this.guard(q);
    return this.end();
  }

  /** Unreadable records count as no conversation */
  private async sessionExists(id: string): Promise<boolean> {
    try {
      const m = await this.opts.getSessionMessages(id, { dir: this.args.cwd });
      return m.length > 0;
    } catch {
      return false;
    }
  }

  /** Stops from outside (a signal, the cleanup of a test), without the linger */
  shutdown(): void {
    if (!this.ended) {
      this.ended = true;
      this.outbox = [];
      this.kick();
      this.q?.close();
      this.finish.resolve(0);
    }
    this.linger.resolve();
  }

  private async end(): Promise<number> {
    const code = await this.finish.promise;
    this.clearHoldTimer();
    this.clearTick();
    // let a running bnt call (a state report, lost) finish before closing
    await this.chain;
    const ms = this.opts.lingerMs ?? 0;
    if (ms > 0) {
      const t = setTimeout(() => this.linger.resolve(), ms);
      await this.linger.promise;
      clearTimeout(t);
    }
    for (const r of this.subscribers) r.end();
    this.subscribers.clear();
    await new Promise<void>((res) => {
      if (!this.server) return res();
      this.server.close(() => res());
      this.server.closeAllConnections();
    });
    if (this.ownSocket) {
      try {
        unlinkSync(this.socketPath);
      } catch {
        // server.close removed it
      }
    }
    return code;
  }

  // ---- socket ----

  private async listen(): Promise<void> {
    mkdirSync(join(this.socketPath, '..'), { recursive: true, mode: 0o700 });
    await this.removeStale();
    const server = http.createServer((incoming, res) => {
      this.handle(incoming, res).catch((e) => {
        const status = e instanceof HttpError ? e.status : 500;
        if (!res.headersSent) send(res, status, e instanceof HttpError && e.reason !== undefined ? { error: e.message, reason: e.reason } : { error: errorText(e) });
        else res.end();
      });
    });
    const old = process.umask(0o177);
    try {
      await new Promise<void>((res, rej) => {
        server.once('error', rej);
        server.listen(this.socketPath, () => {
          server.off('error', rej);
          res();
        });
      });
    } finally {
      process.umask(old);
    }
    this.ownSocket = true;
    chmodSync(this.socketPath, 0o600);
    this.server = server;
  }

  /** Removes an old socket at the same path only when nothing answers on it; an answer means another host is there */
  private async removeStale(): Promise<void> {
    let st;
    try {
      st = lstatSync(this.socketPath);
    } catch {
      return;
    }
    if (!st.isSocket()) throw new Error(`something that is not a socket is there: ${this.socketPath}`);
    const alive = await new Promise<boolean>((res) => {
      const c = net.connect(this.socketPath);
      const t = setTimeout(() => {
        c.destroy();
        res(true); // it may only be slow, so keep it
      }, STALE_PROBE_MS);
      c.once('connect', () => {
        clearTimeout(t);
        c.destroy();
        res(true);
      });
      c.once('error', () => {
        clearTimeout(t);
        res(false);
      });
    });
    if (alive) throw new Error(`another host is there: ${this.socketPath}`);
    unlinkSync(this.socketPath);
    this.log(`removed the old socket: ${this.socketPath}`);
  }

  // ---- query ----

  private options(): Options {
    const mapped = mapClaudeArgs(this.args.claudeArgs);
    const o: Options = {
      ...mapped,
      // Without systemPrompt the SDK sends an empty custom prompt and the Claude Code default is lost. settingSources
      // is left out: then the SDK reads user, project and local, like the CLI.
      systemPrompt: { type: 'preset', preset: 'claude_code' },
      cwd: this.args.cwd,
      pathToClaudeCodeExecutable: this.args.claude,
      includePartialMessages: true,
      env: this.env,
      canUseTool: this.canUseTool,
      stderr: (d: string) => {
        for (const line of d.split('\n')) if (line) this.log(`claude: ${line}`);
      },
      spawnClaudeCodeProcess: this.spawnClaude,
    };
    const { id, resume } = this.args.session;
    if (resume) o.resume = id;
    else o.sessionId = id;
    return o;
  }

  /** Starts claude like the SDK does (same stdio and signal), to learn its pid for the claim */
  private spawnClaude = (o: SpawnOptions): SpawnedProcess => {
    const c = spawn(o.command, o.args, { cwd: o.cwd, env: o.env, signal: o.signal, stdio: ['pipe', 'pipe', 'pipe'] });
    if (c.pid !== undefined) this.claudePid = c.pid;
    c.stderr?.setEncoding('utf8');
    c.stderr?.on('data', (d: string) => {
      for (const line of d.split('\n')) if (line) this.log(`claude: ${line}`);
    });
    return c as unknown as SpawnedProcess;
  };

  /** Passes one input at a time, only after the guard, while idle (input_passed when passed) */
  private async *prompts(): AsyncGenerator<SDKUserMessage, void> {
    for (;;) {
      while (!(this.ready && !this.ended && this.state === 'idle' && !this.limitHold && this.outbox.length > 0)) {
        if (this.ended) return;
        await new Promise<void>((r) => (this.wake = r));
      }
      const item = this.outbox.shift() as Outgoing;
      this.passed.push({ input_id: item.input_id, text: item.text });
      this.setState('working');
      this.turn = { input_id: item.input_id, assistant_uuid: null, text_uuid: null };
      this.emit({ event: 'input_passed', input_id: item.input_id });
      const m: SDKUserMessage = {
        type: 'user',
        message: { role: 'user', content: item.text },
        parent_tool_use_id: null,
        origin: { kind: 'human' },
      };
      if (item.composed) m.client_composed = true;
      yield m;
    }
  }

  private kick(): void {
    const w = this.wake;
    this.wake = null;
    w?.();
  }

  private setState(s: State): void {
    if (this.state === s) return;
    this.state = s;
    this.emit({ event: 'state', state: s });
    this.kick();
    this.sync();
  }

  /** Reports the state to bnt (`sdk state <term> idle|working|blocked --pending n --epoch <epoch>`): only after the
   *  claim and only on a change. On idle, bnt delivers the waiting messages to this host's /input. */
  private sync(): void {
    if (!this.ready || this.ended) return;
    const n = this.pending.size;
    const s = n > 0 ? 'blocked' : this.state === 'idle' ? 'idle' : this.state === 'working' ? 'working' : null;
    if (s === null) return;
    const key = `${s}/${n}`;
    if (this.reported === key) return;
    this.reported = key;
    // skipped when the host ended before its turn, so no idle is written after lost or closed
    void this.bntInOrder(['sdk', 'state', this.args.term, s, '--pending', String(n), '--epoch', this.args.epoch], true);
  }

  /** Runs bnt after the calls before it. skipIfEnded: do not run when the host ended before its turn. */
  private bntInOrder(args: string[], skipIfEnded = false): Promise<number> {
    const p = this.chain.then(() => (skipIfEnded && this.ended ? 0 : this.runBnt(args)));
    this.chain = p.catch(() => 1);
    return p;
  }

  /** The login guard, part 1: before the first input, accountInfo and initializationResult must show a
   *  subscription login. Then claim and go idle. */
  private async guard(q: HostQuery): Promise<void> {
    let account: AccountLike;
    let init: { account?: AccountLike; claude_code_version?: string };
    try {
      [account, init] = await Promise.all([q.accountInfo(), q.initializationResult()]);
    } catch (e) {
      return this.lost(SESSION_EXISTS.test(errorText(e)) ? WHY_STALE_RELAUNCH : 'version', e);
    }
    if (this.ended) return;
    const acc: AccountLike = { ...(init?.account ?? {}), ...(account ?? {}) };
    const keySource = acc.apiKeySource ?? init?.account?.apiKeySource;
    this.subscriptionType = acc.subscriptionType ?? null;
    if (keySource !== undefined) this.apiKeySource = keySource;
    const bad: string[] = [];
    const subs = this.args.subscriptions;
    if (!acc.subscriptionType || (subs.length > 0 && !subs.includes(acc.subscriptionType))) bad.push(`subscriptionType=${acc.subscriptionType ?? 'none'}`);
    if (acc.apiProvider !== 'firstParty') bad.push(`apiProvider=${acc.apiProvider ?? 'none'}`);
    if (keySource !== undefined && keySource !== 'none') bad.push(`apiKeySource=${keySource}`);
    if (bad.length > 0) return this.lost('api-key', new Error(`not a subscription login: ${bad.join(', ')}`));
    if (init?.claude_code_version) this.ccVersion = init.claude_code_version;
    // Without the claude pid, the host's own pid: claude ends within a second after the host dies.
    const pid = String(this.claudePid ?? process.pid);
    const code = await this.bntInOrder(['sdk', 'claim', this.args.term, '--epoch', this.args.epoch, '--pid', pid, '--cc-version', this.ccVersion ?? 'unknown']);
    if (this.ended) return;
    if (code !== 0) {
      // bnt does not accept this host as the owner (an old epoch, for example): stop without reporting lost
      this.log(`bnt sdk claim refused (exit ${code}); stopping without sending messages`);
      this.stopWith(1, 'lost');
      return;
    }
    this.ready = true;
    this.armTick();
    // The claim writes idle but does not deliver (no input can pass during the claim). Reporting idle here delivers.
    this.setState('idle');
  }

  private async pump(q: HostQuery): Promise<void> {
    try {
      for await (const m of q) this.onMessage(m);
    } catch (e) {
      if (!this.ended) await this.lost(this.ready ? 'exited' : SESSION_EXISTS.test(errorText(e)) ? WHY_STALE_RELAUNCH : 'version', e);
      return;
    }
    if (!this.ended) await this.lost(this.ready ? 'exited' : 'version', new Error('claude ended'));
  }

  private onMessage(message: unknown): void {
    if (this.ended) return;
    this.emit({ event: 'sdk', message });
    const m = readSdkMessage(message);
    switch (m.kind) {
      case 'init':
        if (m.sessionId !== undefined) this.sessionId = m.sessionId;
        if (m.ccVersion !== undefined) this.ccVersion = m.ccVersion;
        this.apiKeySource = m.apiKeySource;
        // the login guard, part 2: an API key at init stops claude before any answer
        if (m.apiKeySource !== 'none') {
          this.q?.interrupt().catch(() => {});
          void this.lost('api-key', new Error(`apiKeySource=${m.apiKeySource} at init`));
        }
        return;
      case 'assistant':
        // an answer means the passed inputs were handled, so /close does not return them
        this.passed = [];
        if (m.limited) this.turnLimited = true;
        if (m.top !== null && this.turn !== null) {
          this.turn.assistant_uuid = m.top.uuid;
          if (m.top.hasText) this.turn.text_uuid = m.top.uuid;
        }
        return;
      case 'result':
        this.passed = [];
        // set before idle, so the queue does not pass on the way
        if (this.turnLimited) this.setLimitHold();
        else if (!m.error) this.releaseLimitHold('result');
        this.turnLimited = false;
        if (this.state === 'working') this.setState('idle');
        return;
      case 'other':
        return;
    }
  }

  private stopWith(code: number, state: State): void {
    this.ended = true;
    this.clearTick();
    this.outbox = [];
    this.setState(state);
    this.kick();
    this.q?.close();
    this.finish.resolve(code);
  }

  /** Stops claude, reports lost to bnt and ends */
  private async lost(why: string, err?: unknown): Promise<void> {
    if (this.ended) return;
    this.ended = true;
    this.clearTick();
    this.log(`lost (${why}): ${err === undefined ? '' : errorText(err)}`);
    this.outbox = [];
    this.setState('lost');
    this.kick();
    try {
      this.q?.close();
    } catch {
      // already closed
    }
    await this.bntInOrder(['sdk', 'state', this.args.term, 'lost', '--why', why, '--epoch', this.args.epoch]);
    this.finish.resolve(1);
  }

  /** Runs bnt and returns its exit code */
  private runBnt(args: string[]): Promise<number> {
    const bin = this.env[BIN_ENV] || join(this.env.HOME ?? '', BIN_LINK_REL);
    return new Promise((resolve) => {
      const c = spawn(bin, args, { env: this.env, stdio: ['ignore', 'ignore', 'inherit'] });
      c.once('error', (e) => {
        this.log(`cannot run bnt: ${e.message}`);
        resolve(127);
      });
      c.once('exit', (code) => resolve(code ?? 1));
    });
  }

  // ---- permissions ----

  private canUseTool: CanUseTool = (toolName, input, o) =>
    new Promise<PermissionResult>((resolve, reject) => {
      if (o.signal.aborted) return reject(new Error('aborted'));
      const request_id = randomUUID();
      const p: Pending = { request_id, toolName, input, at: new Date().toISOString(), tool_use_id: o.toolUseID };
      for (const k of ['title', 'displayName', 'description', 'decisionReason', 'blockedPath', 'agentID'] as const) {
        if (o[k] !== undefined) p[k] = o[k];
      }
      this.pending.set(request_id, { ...p, resolve, reject });
      this.emit({ event: 'pending', request: p });
      this.sync();
      o.signal.addEventListener(
        'abort',
        () => {
          if (!this.pending.delete(request_id)) return;
          this.emit({ event: 'cancelled', request_id });
          this.sync();
          reject(new Error('aborted'));
        },
        { once: true },
      );
    });

  private pendingList(): Pending[] {
    return [...this.pending.values()].map(({ resolve: _r, reject: _j, ...p }) => p);
  }

  // ---- events ----

  private emit(e: HostEvent): void {
    this.seq += 1;
    const ev: EventLine = { seq: this.seq, ...e };
    this.events.push(ev);
    if (this.events.length > EVENTS_MAX) this.events.splice(0, this.events.length - EVENTS_MAX);
    const line = `${JSON.stringify(ev)}\n`;
    for (const r of this.subscribers) r.write(line);
  }

  // ---- hold ----

  /** Holds from now for ttlMs (replaces a hold that is there) */
  private setHold(reason: HoldReason, ttlMs: number): void {
    const since = this.now();
    this.hold = { reason, since, until: since + ttlMs };
    this.emit({ event: 'hold', hold: { ...this.hold } });
    this.armHoldTimer();
  }

  private releaseHold(why: 'release' | 'expired'): void {
    const h = this.hold;
    if (!h) return;
    this.hold = null;
    this.clearHoldTimer();
    this.emit({ event: 'hold_released', reason: h.reason, why });
    this.kick();
  }

  private setLimitHold(): void {
    if (this.limitHold) return;
    this.limitHold = true;
    this.emit({ event: 'limit_hold' });
  }

  /** Ends the usage limit hold; the queue passes in order (the held inputs first) */
  private releaseLimitHold(why: LimitRelease): void {
    if (!this.limitHold) return;
    this.limitHold = false;
    this.emit({ event: 'limit_released', why });
    this.kick();
  }

  /** The hold now (released first when its until has passed) */
  private currentHold(): Hold | null {
    if (this.hold && this.now() >= this.hold.until) this.releaseHold('expired');
    return this.hold ? { ...this.hold } : null;
  }

  private armHoldTimer(): void {
    this.clearHoldTimer();
    if (!this.hold) return;
    const ms = Math.min(TIMER_MAX_MS, Math.max(0, this.hold.until - this.now()));
    this.holdTimer = setTimeout(() => {
      this.holdTimer = null;
      // the clock may not have reached until yet: measure again
      if (this.currentHold()) this.armHoldTimer();
    }, ms);
    this.holdTimer.unref?.();
  }

  /** The banto's timer for `bnt sdk tick` (the ask rewake, the stale notice, the free-slot wake); after the claim */
  private armTick(): void {
    if (this.args.role !== RUN_ROLE || this.tickTimer) return;
    const ms = this.args.tickMs;
    if (ms === 0) return;
    this.tickTimer = setInterval(() => this.tick(), Math.min(ms, TIMER_MAX_MS));
    this.tickTimer.unref?.();
  }

  /** Only while idle with no pending permission, and never two at once. bnt decides what to deliver. */
  private tick(): void {
    if (!(this.ready && !this.ended && this.state === 'idle' && this.pending.size === 0) || this.ticking) return;
    this.ticking = true;
    void this.bntInOrder(['sdk', 'tick', this.args.term, '--epoch', this.args.epoch], true).finally(() => {
      this.ticking = false;
    });
  }

  private clearTick(): void {
    if (this.tickTimer) clearInterval(this.tickTimer);
    this.tickTimer = null;
  }

  private clearHoldTimer(): void {
    if (this.holdTimer) clearTimeout(this.holdTimer);
    this.holdTimer = null;
  }

  private refuseIfHeld(): void {
    const h = this.currentHold();
    if (h) throw new HttpError(409, `not accepted during the banto handoff (until ${new Date(h.until).toISOString()})`, h.reason);
  }

  /** POST /hold: {"reason", "ttl_ms"} holds, {"release": true} releases */
  private holdRoute(b: Record<string, unknown>): unknown {
    this.refuseIfClosed();
    if (b.release !== undefined) {
      if (b.release !== true) throw new HttpError(400, 'release must be true');
      this.releaseHold('release');
    } else {
      if (!isHoldReason(b.reason)) throw new HttpError(400, `reason must be ${HOLD_REASONS.join(', ')}`);
      if (!isPositiveInt(b.ttl_ms)) throw new HttpError(400, 'ttl_ms (positive integer) is required');
      this.setHold(b.reason, b.ttl_ms);
    }
    return { hold: this.currentHold() };
  }

  // ---- HTTP ----

  private async handle(incoming: IncomingMessage, res: ServerResponse): Promise<void> {
    const url = new URL(incoming.url ?? '/', 'http://bnt-sdk-host');
    const route = `${incoming.method} ${url.pathname}`;
    switch (route) {
      case 'GET /events':
        return this.getEvents(url, incoming, res);
      case 'GET /history':
        return send(res, 200, await this.history(url));
      case 'GET /state':
        return send(res, 200, this.stateJson());
      case 'POST /input':
        return send(res, 202, this.input(await readJson(incoming)));
      case 'POST /interrupt':
        return send(res, 200, await this.interrupt());
      case 'POST /answer':
        return send(res, 200, this.answer(await readJson(incoming)));
      case 'POST /run':
        return send(res, 202, this.runCommand(await readJson(incoming)));
      case 'POST /close':
        return send(res, 200, this.close());
      case 'POST /hold':
        return send(res, 200, this.holdRoute(await readJson(incoming)));
      default:
        throw new HttpError(404, `no such route: ${route}`);
    }
  }

  private getEvents(url: URL, incoming: IncomingMessage, res: ServerResponse): void {
    const after = Number(url.searchParams.get('after') ?? '0');
    if (!Number.isInteger(after) || after < 0) throw new HttpError(400, 'after must be an integer of 0 or more');
    const follow = url.searchParams.get('follow') !== '0';
    res.writeHead(200, { 'content-type': 'application/x-ndjson; charset=utf-8' });
    for (const e of this.events) if (e.seq > after) res.write(`${JSON.stringify(e)}\n`);
    if (!follow || this.server === null) return void res.end();
    this.subscribers.add(res);
    incoming.on('close', () => this.subscribers.delete(res));
  }

  private async history(url: URL): Promise<unknown> {
    const before = url.searchParams.get('before');
    const limit = Number(url.searchParams.get('limit') ?? HISTORY_LIMIT_DEFAULT);
    if (!Number.isInteger(limit) || limit < 1 || limit > HISTORY_LIMIT_MAX) throw new HttpError(400, `limit must be 1 to ${HISTORY_LIMIT_MAX}`);
    // the SDK has only limit and offset, so cut the whole list (oldest first) at the uuid
    const all = await this.opts.getSessionMessages(this.sessionId, { dir: this.args.cwd });
    let end = all.length;
    if (before) {
      end = all.findIndex((m) => m.uuid === before);
      if (end < 0) throw new HttpError(404, `no such uuid: ${before}`);
    }
    const start = Math.max(0, end - limit);
    return { messages: all.slice(start, end), has_more: start > 0 };
  }

  private stateJson(): StateJson {
    return {
      term: this.args.term,
      role: this.args.role,
      session_id: this.sessionId,
      epoch: this.args.epoch,
      state: this.state,
      pending: this.pendingList(),
      queued: this.outbox.length,
      running: this.running,
      pid: process.pid,
      apiKeySource: this.apiKeySource,
      subscriptionType: this.subscriptionType,
      claude_code_version: this.ccVersion,
      sdk_version: SDK_VERSION,
      last_seq: this.seq,
      hold: this.currentHold(),
      limit_hold: this.limitHold,
      turn: this.turn === null ? null : { ...this.turn },
    };
  }

  private refuseIfClosed(): void {
    if (this.closing || this.ended) throw new HttpError(409, 'not accepted after close');
  }

  private input(b: Record<string, unknown>): unknown {
    this.refuseIfClosed();
    // bnt's own start prompt and carried-over inputs pass the hold (through_hold: true)
    if (b.through_hold !== true) this.refuseIfHeld();
    if (typeof b.text !== 'string' || b.text === '') throw new HttpError(400, 'text (non-empty string) is required');
    if (typeof b.input_id !== 'string' || b.input_id === '') throw new HttpError(400, 'input_id (non-empty string) is required');
    this.outbox.push({ text: b.text, input_id: b.input_id, composed: false });
    this.releaseLimitHold('input');
    this.kick();
    return { input_id: b.input_id, queued: this.outbox.length };
  }

  private async interrupt(): Promise<unknown> {
    if (this.closing || this.ended || !this.q) throw new HttpError(409, 'no claude to stop');
    const receipt = await this.q.interrupt();
    return { ok: true, receipt: receipt ?? null };
  }

  private answer(b: Record<string, unknown>): unknown {
    this.refuseIfClosed();
    if (typeof b.request_id !== 'string') throw new HttpError(400, 'request_id is required');
    const p = this.pending.get(b.request_id);
    if (!p) throw new HttpError(404, `that request is not pending: ${b.request_id}`);
    let r: PermissionResult;
    if (b.behavior === 'allow') {
      const updated = b.updatedInput;
      if (updated !== undefined && (updated === null || typeof updated !== 'object' || Array.isArray(updated))) {
        throw new HttpError(400, 'updatedInput must be an object');
      }
      r = { behavior: 'allow', updatedInput: (updated as Record<string, unknown> | undefined) ?? p.input };
    } else if (b.behavior === 'deny') {
      if (b.message !== undefined && typeof b.message !== 'string') throw new HttpError(400, 'message must be a string');
      r = { behavior: 'deny', message: b.message ?? 'the user denied it' };
    } else {
      throw new HttpError(400, 'behavior must be allow or deny');
    }
    this.pending.delete(b.request_id);
    this.emit({ event: 'answered', request_id: b.request_id, behavior: r.behavior });
    this.sync();
    p.resolve(r);
    return { ok: true };
  }

  /** POST /run (the banto only): runs sh -c in --cwd and passes the result as an input that says the user ran it */
  private runCommand(b: Record<string, unknown>): unknown {
    if (this.args.role !== RUN_ROLE) throw new HttpError(403, `only ${RUN_ROLE} can run commands`);
    this.refuseIfClosed();
    this.refuseIfHeld();
    if (this.pending.size > 0) throw new HttpError(409, 'a permission is pending');
    if (this.running) throw new HttpError(409, 'another run is in progress');
    if (typeof b.command !== 'string' || b.command.trim() === '') throw new HttpError(400, 'command (non-empty string) is required');
    const timeout = b.timeout_s === undefined ? RUN_TIMEOUT_DEFAULT_S : Number(b.timeout_s);
    if (!Number.isFinite(timeout) || timeout <= 0 || timeout > RUN_TIMEOUT_MAX_S) {
      throw new HttpError(400, `timeout_s must be over 0 and at most ${RUN_TIMEOUT_MAX_S}`);
    }
    const command = b.command;
    const run_id = randomUUID();
    this.running = true;
    this.emit({ event: 'run_started', run_id });
    // the command and its output never go to the log
    const out = new Capture(RUN_OUTPUT_MAX);
    let timedOut = false;
    const c = spawn('/bin/sh', ['-c', command], { cwd: this.args.cwd, env: this.env, detached: true, stdio: ['ignore', 'pipe', 'pipe'] });
    c.stdout.on('data', (d: Buffer) => out.push(d));
    c.stderr.on('data', (d: Buffer) => out.push(d));
    const timer = setTimeout(() => {
      timedOut = true;
      try {
        if (c.pid) process.kill(-c.pid, 'SIGKILL');
      } catch {
        // already ended
      }
    }, timeout * 1000);
    let done = false;
    const finish = (exit: number | null, spawnErr?: Error): void => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      this.running = false;
      this.emit({ event: 'run_finished', run_id, exit, timed_out: timedOut });
      if (this.ended || this.closing) return;
      const text = out.text();
      const f = fence(text, 3);
      const cf = command.includes('`') ? fence(command, 1) : '`';
      const pad = cf.length > 1 ? ' ' : '';
      const status = spawnErr
        ? `none (cannot start: ${spawnErr.message})`
        : timedOut
          ? `none (stopped after ${timeout} s)`
          : String(exit);
      const msg = `The user ran: ${cf}${pad}${command}${pad}${cf}\nExit code: ${status}\nOutput:\n${f}\n${text}${text.endsWith('\n') || text === '' ? '' : '\n'}${f}\n`;
      this.outbox.push({ text: msg, input_id: `run-${run_id}`, composed: true });
      this.releaseLimitHold('run');
      this.kick();
    };
    c.once('error', (e) => finish(null, e));
    c.once('close', (code) => finish(timedOut ? null : code));
    return { run_id };
  }

  /** POST /close: closes and returns the inputs the conversation did not handle (passed with no answer, or still in
   *  the outbox) */
  private close(): unknown {
    if (!this.closing) {
      this.closing = true;
      this.unprocessed = [...this.passed, ...this.outbox.map((o) => ({ input_id: o.input_id, text: o.text }))];
      for (const [id, p] of this.pending) {
        this.pending.delete(id);
        this.emit({ event: 'cancelled', request_id: id });
        p.reject(new Error('closed'));
      }
      if (!this.ended) this.stopWith(0, 'closed');
    }
    return { ok: true, unprocessed: this.unprocessed ?? [] };
  }
}
