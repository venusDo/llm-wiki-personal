# 2026-06-16 aaron intranet docker runbook

## Goal

This note records the pragmatic intranet deployment path for `llm_wiki` when we do **not** need the full desktop client experience.

Target outcome:

- run on a Linux host through Docker
- expose the local API so other tools / scripts / agents can call it
- keep project data on mounted host directories
- ingest internal files by copying them into the mounted project folder and triggering a rescan

This is **not** a model training pipeline. It is a:

- source ingest pipeline
- wiki compilation pipeline
- optional embedding / vector index pipeline
- retrieval + answer pipeline

## Current Reality

The codebase is still fundamentally a Tauri desktop app, but it already contains useful backend pieces:

- built-in HTTP API in `src-tauri/src/api_server.rs`
- project creation / open logic in `src-tauri/src/commands/project.rs`
- settings API in `src-tauri/src/settings_api.rs`
- review queue persisted inside each project
- source rescan endpoint
- backend chat endpoint that mirrors the core UI retrieval flow

Important constraint:

- the API server binds to `127.0.0.1:19828`, not `0.0.0.0`

That means container port publishing alone is not enough if other machines on the intranet need to call the API.

## Recommended Deployment Shape

Use a container that runs:

1. the Linux `llm-wiki` binary
2. a virtual display such as `Xvfb`
3. a TCP forwarder such as `socat`

The service model is:

- `llm-wiki` keeps listening on `127.0.0.1:19828` inside the container
- `socat` listens on `0.0.0.0:29828` inside the container
- `socat` forwards traffic to `127.0.0.1:19828`
- Docker publishes host `19828 -> container 29828`

This avoids code changes while still making the API callable from other intranet machines.

## Host Directory Layout

Recommended host paths:

```text
/srv/llm-wiki/
  appdata/
  projects/
```

### `appdata`

Persistent Tauri application state.

Important file:

- `app-state.json`

This file stores:

- `llmConfig`
- `providerConfigs`
- `activePresetId`
- `apiConfig`
- project registry / current project metadata

Code reference:

- `app.path().app_data_dir()/app-state.json` in `src-tauri/src/api_server.rs`

### `projects`

Contains one or more wiki project folders.

Each project follows the structure created by `create_project` in `src-tauri/src/commands/project.rs`:

```text
<project>/
  purpose.md
  schema.md
  raw/
    sources/
    assets/
  wiki/
    index.md
    overview.md
    log.md
    entities/
    concepts/
    sources/
    queries/
    comparisons/
    synthesis/
  .llm-wiki/
```

Important project-local runtime data:

- `.llm-wiki/review.json`
- `.llm-wiki/lancedb/`
- `.llm-wiki/file-snapshot.json`
- `.llm-wiki/file-change-queue.json`

## What `purpose.md` Is

`purpose.md` is not a hard blocker for deployment.

It is a project-level context document that helps:

- ingest classification
- page organization
- retrieval / answer context

If missing from a manually assembled folder, create a minimal placeholder.

If the project is created through the API, a template `purpose.md` is generated automatically by `create_project`.

## Minimal Docker Strategy

Keep this separate from the older `llm-wiki-claude-code` container.

Implemented files:

- `docker-compose.llm-wiki.yml`
- `docker/llm-wiki/Dockerfile`
- `docker/llm-wiki/entrypoint.sh`
- `docker/llm-wiki/README.md`

### Compose responsibilities

- mount app state directory
- mount project directory root
- publish API port
- restart automatically

Suggested shape:

```yaml
services:
  llm-wiki:
    image: llm-wiki:0.4.23
    container_name: llm-wiki
    restart: unless-stopped
    ports:
      - "19828:29828"
    volumes:
      - /srv/llm-wiki/appdata:/root/.local/share/com.llmwiki.app
      - /srv/llm-wiki/projects:/data/projects
```

Notes:

- the exact Tauri data path should be confirmed in the target Linux image, but `/root/.local/share/com.llmwiki.app` is the expected mount target for this app identifier
- do not reuse the MySQL service from `docker-compose.claude-code.yml`; it is unrelated to LLM Wiki itself

### Container entrypoint responsibilities

1. start `Xvfb`
2. start `llm-wiki`
3. start `socat TCP-LISTEN:29828 -> 127.0.0.1:19828`
4. keep the container alive on the main process

## Intranet Image Delivery

Recommended offline flow:

1. build image on a connected machine
2. export image with `docker save`
3. transfer tarball into the intranet
4. import with `docker load`
5. start with compose on the intranet host

Typical flow:

```bash
docker build -t llm-wiki:0.4.23 -f docker/llm-wiki/Dockerfile .
docker save llm-wiki:0.4.23 | gzip > llm-wiki-0.4.23.tar.gz
```

On the intranet host:

```bash
gzip -dc llm-wiki-0.4.23.tar.gz | docker load
docker compose -f docker-compose.llm-wiki.yml up -d
```

## Project Lifecycle In Docker

### Create a project

Use the HTTP API instead of manually building the directory.

Endpoint:

- `POST /api/v1/projects`

Request:

```json
{
  "mode": "create",
  "name": "medical-wiki",
  "parentDir": "/data/projects"
}
```

This creates:

- `purpose.md`
- `schema.md`
- `wiki/index.md`
- `wiki/overview.md`
- `wiki/log.md`
- `.llm-wiki/`
- `raw/sources/`

### Register an existing project

If the folder already exists:

```json
{
  "mode": "register",
  "path": "/data/projects/medical-wiki"
}
```

### Select current project

Endpoint:

- `POST /api/v1/projects/current/select`

Useful when multiple projects are mounted.

## Internal File Ingest Workflow

For intranet use, the intended practical flow is:

1. create or register a project
2. copy documents into `<project>/raw/sources/`
3. trigger `POST /api/v1/projects/current/sources/rescan`
4. wait for ingest to finish
5. inspect reviews if needed
6. use chat / search

This is the replacement for desktop drag-and-drop or file picker usage.

### Why this works

The app already supports:

- folder-based source ingestion
- source watch / source rescan
- review queue persistence
- backend chat over the compiled wiki

### What this is not

This is not model fine-tuning.

The system:

- parses source files
- writes structured wiki pages
- optionally computes embeddings
- answers later queries against the built wiki

## Recommended First-Batch Files

Good first batch:

- Markdown
- PDF
- DOCX
- PPTX
- XLSX

Less predictable in strict intranet conditions:

- features that require external web access
- Deep Research
- cloud OCR / MinerU

For intranet-first deployment, start with:

- local document parsing only
- no web research
- no cloud-only enrichment

## Review Queue Behavior

Review items are stored inside each project:

- `.llm-wiki/review.json`

Relevant endpoint:

- `GET /api/v1/projects/{id}/reviews?status=unresolved`

Current practical meaning:

- ingest may raise items needing human judgment
- the queue can be inspected through API or tooling
- create-page items have recently been made more automatic, but review handling still matters for incomplete or ambiguous material

## API Endpoints We Care About In Intranet Mode

Minimum useful endpoints:

- `GET /api/v1/health`
- `GET /api/v1/settings`
- `POST /api/v1/settings`
- `GET /api/v1/projects`
- `POST /api/v1/projects`
- `POST /api/v1/projects/current/select`
- `POST /api/v1/projects/current/sources/rescan`
- `GET /api/v1/projects/{id}/reviews`
- `POST /api/v1/projects/{id}/search`
- `POST /api/v1/projects/{id}/chat`

## Configuration Strategy

There are two workable ways to configure the service:

1. edit `app-state.json` directly in mounted `appdata`
2. use `GET/POST /api/v1/settings`

Recommended practice:

- use API for normal changes
- keep `app-state.json` as the backup / last-resort manual override

Config groups already exposed by the settings API:

- `llmConfig`
- `providerConfigs`
- `activePresetId`
- `apiConfig`

## LLM Provider Guidance For Intranet

Prefer providers that do not depend on public internet access.

Best fit:

- local OpenAI-compatible endpoint
- local Ollama endpoint
- internal gateway exposed as `custom`

Avoid depending on:

- public DeepSeek / OpenAI / Anthropic endpoints
- web-research-only workflows

## Operational Validation Checklist

After the container starts, verify in this order:

1. health

```bash
curl http://<host>:19828/api/v1/health
```

2. settings

```bash
curl http://<host>:19828/api/v1/settings
```

3. create or register project

4. confirm project list

```bash
curl http://<host>:19828/api/v1/projects
```

5. copy one or two files into `raw/sources/`

6. trigger rescan

```bash
curl -H 'Content-Type: application/json' \
  -X POST \
  http://<host>:19828/api/v1/projects/current/sources/rescan \
  -d '{}'
```

7. inspect reviews

```bash
curl http://<host>:19828/api/v1/projects/current/reviews?status=unresolved
```

8. test chat

```bash
curl -H 'Content-Type: application/json' \
  -X POST \
  http://<host>:19828/api/v1/projects/current/chat \
  -d '{
    "message": "总结一下这个 wiki 的核心内容",
    "includeDebug": true
  }'
```

## Known Gaps

These are the main limitations of the current no-more-major-refactor approach:

1. the app is still a desktop binary, not a true standalone backend daemon
2. the API bind address is localhost-only, so forwarding is required
3. file input is directory-based, not browser-upload-based
4. some richer desktop workflows do not translate cleanly into headless use
5. web-dependent features are not a good fit for isolated intranet deployment

## Decision

For the current project phase, the recommended path is:

- do not keep expanding the desktop app
- do not wait for a full browser-native admin / upload system
- ship a pragmatic Docker deployment
- treat source ingest as:
  - host file copy into `raw/sources/`
  - API-triggered rescan
  - API-inspected review
  - API-driven chat/search

This is sufficient for intranet operation as long as the team accepts directory-based file delivery.
