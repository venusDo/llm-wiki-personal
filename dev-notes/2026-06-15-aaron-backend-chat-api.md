# Aaron Backend Chat API Notes

Date: 2026-06-15

## Scope

This note records the local backend `/api/v1/projects/{id}/chat` work that mirrors the desktop UI wiki-chat pipeline, plus the debugging steps used to align API behavior with the UI.

## Files Added Or Changed

- `src-tauri/src/aaron_chat_api.rs`
- `src-tauri/src/api_server.rs`
- `src-tauri/src/lib.rs`
- `src/lib/api-server.real-llm.test.ts`
- `src/i18n/en.json`
- `src/i18n/zh.json`
- `README.md`
- `README_CN.md`

Committed in:

- `6bc29a9` — `Add backend mirrored wiki chat API`

## What Was Implemented

### New API route

Added:

- `POST /api/v1/projects/{id}/chat`

Response shape:

- `answer`
- `references`
- `citedReferences`
- optional `aaronDebug`

### Backend pipeline mirrored from UI

The Rust path now mirrors the core UI flow:

1. Read current project and app LLM config.
2. Run wiki search.
3. Build retrieval graph and add graph-based expansion pages.
4. Assemble prompt with:
   - purpose
   - trimmed index
   - numbered wiki pages
   - output-language instructions
5. Trim conversation history.
6. Call HTTP-based providers.
7. Parse cited references back out of the response.

### Supported providers

- `openai`
- `anthropic`
- `google`
- `azure`
- `ollama`
- `custom`
- `minimax`

### Explicitly not mirrored yet

- `useWebSearch`
- `useAnyTxtSearch`
- CLI providers:
  - `claude-code`
  - `codex-cli`

## Debugging Summary

The main issue reported by the user was:

- UI and API gave different retrieval/reference sets for the same chat question.

### Symptom

For the first “助推” question:

- UI conversation showed `13` references.
- API initially returned only `10`.

### Root causes found

#### 1. Rust frontmatter parsing missed inline `sources` arrays

UI graph code correctly parsed:

```yaml
sources: ["some.pdf"]
```

Rust graph code originally only handled block-style:

```yaml
sources:
  - some.pdf
```

Effect:

- many pages lost their `sources` metadata in Rust
- graph relevance lost the `source overlap` signal
- expansion pages such as `双系统理论`, `Opower`, and `Tally` were not selected

Fix:

- added inline-array parsing in `extract_aaron_frontmatter`

#### 2. Rust budgeting used UTF-8 byte length instead of character count

UI budget math is character-based.
Rust originally used `String::len()`, which is byte-based.

Effect:

- Chinese content looked much larger in the Rust path
- page budget could be consumed earlier than in the UI

Fix:

- switched Rust prompt-budget accounting to `chars().count()`

#### 3. History trimming order did not fully match UI

UI behavior:

- append current user turn
- then trim to `maxHistoryMessages`

Rust originally:

- trimmed existing history first
- then appended current user turn

Fix:

- Rust now appends current turn first, then trims

#### 4. Cited references were too dependent on the hidden comment

Originally `citedReferences` only trusted:

```html
<!-- cited: 1, 3, 5 -->
```

Fix:

- fallback parsing now also reads inline numeric markers like `[1]`, `[2]`

## Verification Performed

### Build / unit verification

Ran:

- `cargo check --manifest-path src-tauri/Cargo.toml`
- `cargo test --manifest-path src-tauri/Cargo.toml aaron_chat_api`

### Live API verification

Tested against local project:

- `/Users/aaron_do/wiki_test/Research-wiki-test`

Representative questions:

1. `总结一下这个 wiki 里关于助推的核心观点`
2. `这个 wiki 里提到的作者是谁，他们的主要观点是什么？`
3. `那这些观点和行为经济学有什么关系？`

Observed after fixes:

- Q1 now returns `13` `references`, matching the UI retrieval set more closely.
- multi-turn follow-up is stable when real history is passed.

## Important Local-Only Observations

Two local changes were intentionally left out of the commit because they are unrelated to the backend chat API work:

- `package-lock.json`
- `src-tauri/src/commands/codex_cli.rs`

At the time of writing, they remain uncommitted local changes and should be reviewed separately.

## Recommended Follow-up

1. Add a repeatable “UI vs API parity” test harness for a fixed project and fixed prompts.
2. Compare:
   - `relevantPages`
   - `references`
   - `citedReferences`
3. Keep future backend mirror notes in `dev-notes/`.

