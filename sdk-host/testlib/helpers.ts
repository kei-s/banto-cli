// Test helpers: a fake query, a fake BANTO_BIN, HTTP over the unix socket and a throwaway root.
// The real claude and bnt are never started, and HOME is throwaway. Nothing waits for a fixed time.
import { mkdirSync, mkdtempSync, writeFileSync, chmodSync, readFileSync, existsSync, rmSync, realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import http from 'node:http';
import type { SDKUserMessage } from '@anthropic-ai/claude-agent-sdk';
import { Host } from '../src/host.ts';
import type { EventLine, HostOptions, HostQuery, QueryParams } from '../src/host.ts';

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

export const SESSION_ID = '11111111-2222-4333-8444-555555555555';

export const MAX_ACCOUNT = { email: 'x@example.invalid', subscriptionType: 'Claude Max', apiProvider: 'firstParty' };

/** The fake query a test drives. It has only what the host uses: accountInfo, initializationResult, interrupt, close
 *  and the message iterator. */
class FakeQuery implements HostQuery {
  params: QueryParams;
  account = deferred<Record<string, unknown>>();
  init = deferred<Record<string, unknown>>();
  interrupts = 0;
  closed = false;
  received: SDKUserMessage[] = [];
  private queue: unknown[] = [];
  private waiter: Deferred<void> | null = null;
  private ended = false;
  private input: AsyncIterator<SDKUserMessage>;

  constructor(params: QueryParams) {
    this.params = params;
    this.input = params.prompt[Symbol.asyncIterator]();
  }
  /** Finishes the start with a subscription login (Max, firstParty by default) */
  ready(account: Record<string, unknown> = MAX_ACCOUNT): void {
    this.account.resolve(account);
    this.init.resolve({ account, claude_code_version: '2.1.327' });
  }
  /** Takes one input from the prompt iterator, as the SDK does when it passes it to claude */
  async pull(): Promise<SDKUserMessage> {
    const r = await this.input.next();
    if (r.done) throw new Error('the prompt iterator ended');
    this.received.push(r.value);
    return r.value;
  }
  emit(m: unknown): void {
    this.queue.push(m);
    this.waiter?.resolve();
  }
  end(): void {
    this.ended = true;
    this.waiter?.resolve();
  }
  accountInfo(): Promise<Record<string, unknown>> {
    return this.account.promise;
  }
  initializationResult(): Promise<Record<string, unknown>> {
    return this.init.promise;
  }
  async interrupt(): Promise<unknown> {
    this.interrupts += 1;
    return { still_queued: [] };
  }
  close(): void {
    this.closed = true;
    this.end();
  }
  [Symbol.asyncIterator](): AsyncIterator<unknown> {
    return {
      next: async () => {
        for (;;) {
          if (this.queue.length > 0) return { done: false, value: this.queue.shift() };
          if (this.ended) return { done: true, value: undefined };
          this.waiter = deferred<void>();
          await this.waiter.promise;
          this.waiter = null;
        }
      },
    };
  }
}

type Rig = {
  dir: string;
  home: string;
  root: string;
  cwd: string;
  host: Host;
  done: Promise<number>;
  queried: Promise<FakeQuery>;
  bntCalls: () => string[];
  cleanup: () => Promise<void>;
};

type RigOptions = {
  role?: string;
  env?: Record<string, string>;
  lingerMs?: number;
  history?: HostOptions['getSessionMessages'];
  /** host arguments before `--` */
  args?: string[];
  /** claude arguments after `--` and the path of claude */
  claudeArgs?: string[];
  /** continue the conversation (--resume) instead of starting it (--session-id) */
  resume?: boolean;
  now?: () => number;
};

/** Starts a host with a fake query and a fake BANTO_BIN in a throwaway root */
export function rig(opts: RigOptions = {}): Rig {
  // a unix socket path on macOS is at most 104 bytes, so the root is short
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'bnt-sdk-')));
  const home = join(dir, 'home');
  const root = join(dir, 'root');
  const cwd = join(dir, 'cwd');
  for (const d of [home, root, cwd]) mkdirSync(d, { recursive: true });
  const bnt = join(dir, 'bnt');
  // the fake bnt appends its arguments as one line to `calls` next to itself (no sandbox path inside the script)
  writeFileSync(bnt, '#!/bin/sh\nprintf \'%s\\n\' "$*" >>"$(dirname "$0")/calls"\n');
  chmodSync(bnt, 0o755);
  const queried = deferred<FakeQuery>();
  const host = new Host({
    argv: [
      '--term', 't1', '--role', opts.role ?? 'banto', '--epoch', '3', '--cwd', cwd,
      opts.resume ? '--resume' : '--session-id', SESSION_ID, ...(opts.args ?? []), '--', '/opt/fake/claude', ...(opts.claudeArgs ?? ['--model', 'opus']),
    ],
    env: { HOME: home, PATH: process.env.PATH ?? '/usr/bin:/bin', BANTO_ROOT: root, BANTO_BIN: bnt, ...(opts.env ?? {}) },
    query: (params) => {
      const fq = new FakeQuery(params);
      queried.resolve(fq);
      return fq;
    },
    getSessionMessages: opts.history ?? (async () => []),
    lingerMs: opts.lingerMs ?? 0,
    ...(opts.now ? { now: opts.now } : {}),
  });
  const done = host.run();
  // A host that ends before it calls query fails the tests that wait for the query instead of leaving them waiting
  // (a resolved queried does not change).
  void done.then((code) => queried.reject(new Error(`the host ended (exit ${code}) before query`)));
  queried.promise.catch(() => {});
  return {
    dir, home, root, cwd, host, done,
    queried: queried.promise,
    bntCalls: () => (existsSync(join(dir, 'calls')) ? readFileSync(join(dir, 'calls'), 'utf8').trim().split('\n') : []),
    cleanup: async () => {
      host.shutdown();
      await done.catch(() => 1);
      rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** `json<T>()` reads the body as the type the route answers with (the test names it) */
type Resp = { status: number; body: string; json: <T>() => T };

export function request(socketPath: string, method: string, path: string, body?: unknown): Promise<Resp> {
  return new Promise((resolve, reject) => {
    const data = body === undefined ? undefined : JSON.stringify(body);
    const call = http.request(
      { socketPath, method, path, headers: data ? { 'content-type': 'application/json', 'content-length': Buffer.byteLength(data) } : {} },
      (res) => {
        let buf = '';
        res.setEncoding('utf8');
        res.on('data', (c) => (buf += c));
        res.on('end', () => resolve({ status: res.statusCode ?? 0, body: buf, json: <T>() => JSON.parse(buf) as T }));
      },
    );
    call.on('error', reject);
    if (data) call.write(data);
    call.end();
  });
}

/** Reads GET /events?after=<after> and stops at the first line for which until is true; returns the lines up to it */
export function eventsUntil(socketPath: string, after: number, until: (e: EventLine) => boolean): Promise<EventLine[]> {
  return new Promise((resolve, reject) => {
    const got: EventLine[] = [];
    const call = http.request({ socketPath, method: 'GET', path: `/events?after=${after}` }, (res) => {
      let buf = '';
      res.setEncoding('utf8');
      res.on('data', (c) => {
        buf += c;
        let i: number;
        while ((i = buf.indexOf('\n')) >= 0) {
          const line = buf.slice(0, i);
          buf = buf.slice(i + 1);
          if (!line) continue;
          const e = JSON.parse(line) as EventLine;
          got.push(e);
          if (until(e)) {
            call.destroy();
            resolve(got);
            return;
          }
        }
      });
      res.on('end', () => reject(new Error(`events ended before the condition: ${JSON.stringify(got)}`)));
    });
    call.on('error', (e) => {
      if (!(e as NodeJS.ErrnoException).code?.includes('ECONNRESET')) reject(e);
    });
    call.end();
  });
}

/** GET /events?after=<after>&follow=0 (only the lines there now) */
export async function eventsNow(socketPath: string, after: number): Promise<EventLine[]> {
  const r = await request(socketPath, 'GET', `/events?after=${after}&follow=0`);
  return r.body
    .split('\n')
    .filter((l) => l)
    .map((l) => JSON.parse(l) as EventLine);
}

/** The last line of one kind (fails when there is none) */
export function lastEvent<K extends EventLine['event']>(evs: EventLine[], kind: K): Extract<EventLine, { event: K }> {
  const e = evs.findLast((x) => x.event === kind);
  if (!e) throw new Error(`no ${kind} event in ${JSON.stringify(evs)}`);
  return e as Extract<EventLine, { event: K }>;
}

/** Waits until the state is idle (the guard passed) */
export async function untilIdle(r: Rig): Promise<void> {
  await r.host.listening;
  await eventsUntil(r.host.socketPath, 0, (e) => e.event === 'state' && e.state === 'idle');
}

/** Whether the promise is settled after a few turns of the event loop */
export async function settled(p: Promise<unknown>): Promise<boolean> {
  let done = false;
  p.then(() => (done = true), () => (done = true));
  for (let i = 0; i < 10; i++) await new Promise((r) => setImmediate(r));
  return done;
}

export function result(): Record<string, unknown> {
  return { type: 'result', subtype: 'success', is_error: false, result: 'ok', session_id: 's' };
}

export function initMessage(apiKeySource: string): Record<string, unknown> {
  return { type: 'system', subtype: 'init', apiKeySource, claude_code_version: '2.1.327', session_id: SESSION_ID };
}
