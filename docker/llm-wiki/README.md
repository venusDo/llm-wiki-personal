# LLM Wiki Intranet Docker

This image is for the pragmatic intranet path:

- run `llm-wiki` on a Linux host
- expose the local API to other machines
- keep project data on mounted directories
- ingest files by copying them into `raw/sources/` and triggering a rescan

It does **not** aim to preserve the full desktop workflow.

## What the container does

- runs the Linux `llm-wiki` binary
- starts `Xvfb` so the Tauri app can boot in a headless environment
- forwards container `0.0.0.0:29828` to the app's internal `127.0.0.1:19828`

Docker then publishes host `19828 -> container 29828`.

## Build

```bash
docker compose -f docker-compose.llm-wiki.yml build
```

## Export for intranet

```bash
docker save -o llm-wiki-0.4.23.tar llm-wiki:0.4.23
```

## Import on intranet host

```bash
docker load -i llm-wiki-0.4.23.tar
docker compose -f docker-compose.llm-wiki.yml up -d
```

## Mounted directories

- `/root/.local/share/com.llmwiki.app`
  - persistent app state
  - contains `app-state.json`
- `/data/projects`
  - contains wiki projects

Host defaults from compose:

- `/srv/llm-wiki/appdata`
- `/srv/llm-wiki/projects`

## Create a project through API

```bash
curl -H 'Content-Type: application/json' \
  -X POST \
  http://127.0.0.1:19828/api/v1/projects \
  -d '{
    "mode": "create",
    "name": "medical-wiki",
    "parentDir": "/data/projects"
  }'
```

## Copy files and rescan

Put files into:

```text
/srv/llm-wiki/projects/medical-wiki/raw/sources/
```

Then trigger:

```bash
curl -H 'Content-Type: application/json' \
  -X POST \
  http://127.0.0.1:19828/api/v1/projects/current/sources/rescan \
  -d '{}'
```

## Health check

```bash
curl http://127.0.0.1:19828/api/v1/health
```

If calling from another intranet machine, replace `127.0.0.1` with the host IP.
