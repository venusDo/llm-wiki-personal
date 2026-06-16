# 2026-06-16 aaron admin config and auto review

## Summary

This change set adds a minimal but self-consistent admin surface for headless / Linux-style operation, and removes the manual `Create Page` approval hop during ingest.

Scope:

- add `/admin` frontend route and admin page
- expose settings + project management over the local API
- show live vs persisted config state clearly
- support create/register/select project from `/admin`
- auto-create wiki pages for ingest review items that say `Create Page`

## Why

Two gaps were blocking real use:

1. `/admin` could edit a few fields but did not explain current effective config, did not expose the desktop preset state, and could not create/register projects when the project list was empty.
2. Ingest review items with `Create Page` still required a manual approval step even when the requested action was deterministic and low-risk.

## Backend

Added Rust settings endpoints and helpers:

- `src-tauri/src/settings_api.rs`
- `src-tauri/src/api_server.rs`

New API behavior:

- `GET /api/v1/settings`
  - returns:
    - `settings.llmConfig`
    - `settings.providerConfigs`
    - `settings.activePresetId`
    - `settings.apiConfig`
- `POST /api/v1/settings`
  - persists the same config groups back into `app-state.json`
- `POST /api/v1/projects/current/select`
  - selects current project and persists it to recent/last project state
- `POST /api/v1/projects`
  - `mode=create`
    - creates a new wiki project, registers it, sets current
  - `mode=register`
    - validates an existing wiki project directory, registers it, sets current

Notes:

- the admin page now reads the same persisted `activePresetId` / `providerConfigs` state that the desktop settings UI uses
- this fixes the earlier mismatch where `/admin` only displayed final `llmConfig` and not the preset-driven client state behind it

## Frontend

Files:

- `src/main.tsx`
- `src/admin/admin-app.tsx`

What `/admin` now supports:

- reload and inspect local API status
- see persisted vs live `allowUnauthenticated` consistency
- see current project and known project list
- create new project
- register existing project
- select current project
- inspect current effective LLM transport logic
- inspect active desktop preset id + override payload
- inspect raw `llmConfig` and preset config JSON
- edit:
  - `provider`
  - `model`
  - `apiKey`
  - `ollamaUrl`
  - `customEndpoint`
  - `apiMode`
  - `azureApiVersion`
  - `azureModelFamily`
  - `maxContextSize`
  - `reasoning.mode`
  - `localCliIsolation`
  - `codexCliTimeoutMinutes`
  - API/MCP auth flags

The page intentionally stays config-first. It is not trying to replicate the full desktop workflow.

## Review Auto-Create

Files:

- `src/lib/review-page-actions.ts`
- `src/lib/ingest.ts`
- `src/components/review/review-view.tsx`

Behavior change:

- ingest review items of type:
  - `missing-page`
  - `suggestion`
- with an action that looks like `Create Page`

are now materialized immediately during ingest instead of being queued for manual review.

The shared helper:

- creates the page
- updates `wiki/index.md`
- appends `wiki/log.md`
- refreshes the file tree

If auto-create fails, the item falls back to the pending review queue instead of being dropped.

## Tests

Updated:

- `src/lib/ingest-source-path-collision.test.ts`
- `src/test-helpers/scenarios/ingest-scenarios.ts`

Verified during this work:

- `npx vitest run src/lib/ingest-source-path-collision.test.ts`
- `npx vitest run src/lib/ingest.scenarios.test.ts --testNamePattern 'generates-review-items'`
- `npm run typecheck`
- `cargo check` with rustup toolchain on PATH

## Important Environment Note

On this machine, plain `cargo` may still resolve to Homebrew Rust 1.90 if `PATH` is not adjusted.

Working command used here:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo check
```

Without that, crates in the Lance stack fail because they require Rust 1.91+.
