#!/usr/bin/env bash
set -euo pipefail

APP_DIR="/opt/llm-wiki"
APP_BIN="${APP_DIR}/llm-wiki"
APPDATA_DIR="/root/.local/share/com.llmwiki.app"
PROJECTS_DIR="/data/projects"
DISPLAY_NUM="${DISPLAY:-:99}"
INTERNAL_API_PORT="${LLM_WIKI_INTERNAL_API_PORT:-19828}"
FORWARD_PORT="${LLM_WIKI_FORWARD_PORT:-29828}"

if [[ $# -gt 0 ]]; then
  exec "$@"
fi

mkdir -p "${APPDATA_DIR}" "${PROJECTS_DIR}"

export DISPLAY="${DISPLAY_NUM}"
export PDFIUM_DYNAMIC_LIB_PATH="${PDFIUM_DYNAMIC_LIB_PATH:-${APP_DIR}/libpdfium.so}"

cleanup() {
  local code=$?
  for pid in "${SOCAT_PID:-}" "${APP_PID:-}" "${XVFB_PID:-}"; do
    if [[ -n "${pid}" ]] && kill -0 "${pid}" 2>/dev/null; then
      kill "${pid}" 2>/dev/null || true
    fi
  done
  wait || true
  exit "${code}"
}

trap cleanup EXIT INT TERM

Xvfb "${DISPLAY}" -screen 0 1280x800x24 -nolisten tcp &
XVFB_PID=$!

"${APP_BIN}" &
APP_PID=$!

socat TCP-LISTEN:"${FORWARD_PORT}",fork,reuseaddr TCP:127.0.0.1:"${INTERNAL_API_PORT}" &
SOCAT_PID=$!

wait -n "${APP_PID}" "${SOCAT_PID}" "${XVFB_PID}"
