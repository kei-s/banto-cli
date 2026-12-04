# The time limit of the integration VERIFY of sync can be set

Date: 2026-12-04. PR: #<n>

## Context

`bnt sync` (and `bnt land`, which runs sync) starts the integration VERIFY with the fixed limit `verify::TIMEOUT_S`
(1200 s). A project whose full check takes longer on a slow or busy machine always hits the limit, and the lead has no
way to raise it: `bnt verify --timeout` exists, but sync does not take that flag.

## Decision

- The limit comes from `BANTO_VERIFY_TIMEOUT_S` > config `[limits] verify_timeout_s` (integer >= 1) > `verify::TIMEOUT_S`,
  in one method `Config::verify_timeout_s`, the same way as `setup_timeout_s`.
- Only the `verify::Plan` that sync builds uses it. `bnt verify --timeout` keeps its own flag.
- The env suffix and the key are constants in `src/names.rs`; the config template and `share/config.example.toml` show
  the key next to `setup_timeout_s`.

## Options not chosen

- A `--timeout` flag on `bnt sync`: the lead would have to remember it on every sync and on `bnt land`; a machine or
  project setting fits a config value better.
- Using the same value for every VERIFY (task VERIFY and `bnt verify`): a larger change with more callers; no caller
  needs it now.

## Unverified

- `bnt land` was not run with the new key; it reaches the limit through the same sync code path.
