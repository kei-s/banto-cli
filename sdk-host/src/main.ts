// The entry of bnt-sdk-host (bin/bnt-sdk-host runs it with node's type stripping). The host is in host.ts.
import { query, getSessionMessages } from '@anthropic-ai/claude-agent-sdk';
import { Host } from './host.ts';

/** How long the socket stays open after closed or lost, so the UI can read the last lines */
const LINGER_MS_DEFAULT = 1000;
const LINGER_MS_ENV = 'BANTO_SDK_LINGER_MS';

function lingerMs(raw: string | undefined): number {
  const n = Number(raw ?? LINGER_MS_DEFAULT);
  return Number.isFinite(n) && n >= 0 ? n : LINGER_MS_DEFAULT;
}

let host: Host;
try {
  host = new Host({
    argv: process.argv.slice(2),
    env: { ...process.env },
    query,
    getSessionMessages,
    lingerMs: lingerMs(process.env[LINGER_MS_ENV]),
  });
} catch (e) {
  process.stderr.write(`bnt-sdk-host: ${e instanceof Error ? e.message : String(e)}\n`);
  process.exit(2);
}
for (const sig of ['SIGTERM', 'SIGINT', 'SIGHUP'] as const) process.on(sig, () => host.shutdown());
process.exit(await host.run());
