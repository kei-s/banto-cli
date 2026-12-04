# Wait up to 180 seconds for MCP servers by default

Date: 2026-12-04. PR: #TBD

## Context

For an `--mcp` job, `bnt mcp check` waits for the MCP servers to load, up to `MCP_WAIT_S_DEFAULT` seconds (90). A slow MCP server took 1-2 minutes to load. The check timed out twice while the server was still loading, so the job was reported as failed when the server would have worked.

## Decision

The default limit is now 180 seconds (`MCP_WAIT_S_DEFAULT` in `src/config.rs`). The order does not change: the environment variable `BANTO_MCP_WAIT_S`, then `[mcp] wait_s` in the config file, then the default. `share/config.example.toml` says the new default.

## Options not chosen

- Leave the default at 90 and set `[mcp] wait_s` in the user's own config. Rejected: every user with a slow MCP server would meet the same timeout first and have to find the setting.

## Unverified

- Whether 180 seconds is enough for every slow MCP server. It covers the 1-2 minutes seen so far.
- The check returns as soon as the servers are loaded, so a fast server does not wait longer; a server that never loads now takes up to 90 seconds more to be reported.
