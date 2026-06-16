import { useEffect, useMemo, useState } from "react"
import { API_SERVER_BASE_URL } from "@/lib/api-server-constants"
import { LLM_PRESETS } from "@/components/settings/llm-presets"
import { resolveConfig } from "@/components/settings/preset-resolver"
import { hasUsableLlm } from "@/lib/has-usable-llm"
import type { LlmConfig, AzureModelFamily, CustomApiMode, ReasoningMode } from "@/stores/wiki-store"

interface ApiEnvelope {
  ok?: boolean
  error?: string
  [key: string]: unknown
}

interface ProjectEntry {
  id: string
  name: string
  path: string
  current: boolean
}

interface SettingsPayload {
  llmConfig?: {
    provider?: LlmConfig["provider"]
    apiKey?: string
    model?: string
    ollamaUrl?: string
    customEndpoint?: string
    maxContextSize?: number
    apiMode?: CustomApiMode
    azureApiVersion?: string
    azureModelFamily?: AzureModelFamily
    reasoning?: {
      mode?: ReasoningMode
      budgetTokens?: number
    }
    localCliIsolation?: boolean
    codexCliTimeoutMinutes?: number
  }
  providerConfigs?: Record<string, Record<string, unknown>>
  activePresetId?: string | null
  apiConfig?: {
    enabled?: boolean
    allowUnauthenticated?: boolean
    mcpEnabled?: boolean
    token?: string
  }
}

interface HealthPayload extends ApiEnvelope {
  status?: string
  enabled?: boolean
  authRequired?: boolean
  allowUnauthenticated?: boolean
  mcpEnabled?: boolean
}

const ACCESS_TOKEN_KEY = "llm-wiki-admin-access-token"
const EMPTY_LLM_CONFIG: LlmConfig = {
  provider: "openai",
  apiKey: "",
  model: "",
  ollamaUrl: "http://localhost:11434",
  customEndpoint: "",
  azureApiVersion: "2024-10-21",
  azureModelFamily: "auto",
  maxContextSize: 204800,
  apiMode: "chat_completions",
  reasoning: { mode: "auto" },
  localCliIsolation: false,
}

function dedupeStrings(values: Array<string | undefined>): string[] {
  return Array.from(new Set(values.filter((value): value is string => !!value && value.trim().length > 0)))
}

function fieldsUsedByProvider(provider: LlmConfig["provider"]): string[] {
  switch (provider) {
    case "openai":
    case "anthropic":
    case "google":
      return ["provider", "model", "apiKey", "maxContextSize", "reasoning.mode"]
    case "azure":
      return [
        "provider",
        "model (deployment name)",
        "apiKey",
        "customEndpoint",
        "azureApiVersion",
        "azureModelFamily",
        "maxContextSize",
        "reasoning.mode",
      ]
    case "ollama":
      return ["provider", "model", "ollamaUrl", "maxContextSize", "reasoning.mode"]
    case "minimax":
      return ["provider", "model", "apiKey", "customEndpoint", "maxContextSize", "reasoning.mode"]
    case "custom":
      return [
        "provider",
        "model",
        "customEndpoint",
        "apiMode",
        "apiKey (optional)",
        "maxContextSize",
        "reasoning.mode",
      ]
    case "claude-code":
      return [
        "provider",
        "model",
        "maxContextSize",
        "reasoning.mode",
        "localCliIsolation",
      ]
    case "codex-cli":
      return [
        "provider",
        "model",
        "maxContextSize",
        "reasoning.mode",
        "localCliIsolation",
        "codexCliTimeoutMinutes",
      ]
    default:
      return ["provider", "model", "apiKey", "maxContextSize"]
  }
}

function describeTransport(config: LlmConfig) {
  switch (config.provider) {
    case "openai":
      return {
        label: "OpenAI chat/completions",
        endpoint: "https://api.openai.com/v1/chat/completions",
        auth: "Bearer API key",
      }
    case "anthropic":
      return {
        label: "Anthropic messages",
        endpoint: "https://api.anthropic.com/v1/messages",
        auth: "x-api-key / Anthropic headers",
      }
    case "google":
      return {
        label: "Google Gemini native API",
        endpoint: `https://generativelanguage.googleapis.com/v1beta/models/${config.model || "<model>"}:streamGenerateContent`,
        auth: "x-goog-api-key",
      }
    case "azure":
      return {
        label: "Azure OpenAI chat/completions",
        endpoint: `${config.customEndpoint || "<azure-endpoint>"}/openai/deployments/${config.model || "<deployment>"}/chat/completions?api-version=${config.azureApiVersion || "2024-10-21"}`,
        auth: "api-key header",
      }
    case "ollama":
      return {
        label: "OpenAI-compatible local Ollama",
        endpoint: `${(config.ollamaUrl || "http://localhost:11434").replace(/\/+$/, "").replace(/\/v1$/i, "")}/v1/chat/completions`,
        auth: "No key by default",
      }
    case "minimax":
      return {
        label: "Anthropic-compatible MiniMax",
        endpoint: `${config.customEndpoint || "https://api.minimax.io/anthropic"}/v1/messages`,
        auth: "Bearer API key",
      }
    case "custom":
      return {
        label: config.apiMode === "anthropic_messages" ? "Custom Anthropic-compatible" : "Custom OpenAI-compatible",
        endpoint:
          config.apiMode === "anthropic_messages"
            ? `${config.customEndpoint || "<custom-endpoint>"}/v1/messages`
            : `${config.customEndpoint || "<custom-endpoint>"}/chat/completions`,
        auth: config.apiKey ? "Optional API key configured" : "No key configured",
      }
    case "claude-code":
      return {
        label: "Local Claude Code subprocess",
        endpoint: "No HTTP endpoint; uses local `claude` CLI",
        auth: "Local Claude login",
      }
    case "codex-cli":
      return {
        label: "Local Codex subprocess",
        endpoint: "No HTTP endpoint; uses local `codex` CLI",
        auth: "Local Codex / ChatGPT login",
      }
    default:
      return {
        label: config.provider,
        endpoint: "Unknown",
        auth: "Unknown",
      }
  }
}

function buildHeaders(accessToken: string, hasBody = false): HeadersInit {
  return {
    ...(hasBody ? { "Content-Type": "application/json" } : {}),
    ...(accessToken ? { Authorization: `Bearer ${accessToken}` } : {}),
  }
}

export default function AdminApp() {
  const [accessToken, setAccessToken] = useState("")
  const [health, setHealth] = useState<HealthPayload | null>(null)
  const [projects, setProjects] = useState<ProjectEntry[]>([])
  const [selectedProjectId, setSelectedProjectId] = useState("")
  const [newProjectName, setNewProjectName] = useState("")
  const [newProjectParentDir, setNewProjectParentDir] = useState("")
  const [existingProjectPath, setExistingProjectPath] = useState("")
  const [selectedPresetId, setSelectedPresetId] = useState("")
  const [activePresetId, setActivePresetId] = useState<string | null>(null)
  const [providerConfigs, setProviderConfigs] = useState<Record<string, Record<string, unknown>>>({})
  const [llmConfig, setLlmConfig] = useState({
    provider: EMPTY_LLM_CONFIG.provider,
    apiKey: "",
    model: "",
    ollamaUrl: EMPTY_LLM_CONFIG.ollamaUrl,
    customEndpoint: "",
    maxContextSize: EMPTY_LLM_CONFIG.maxContextSize,
    apiMode: EMPTY_LLM_CONFIG.apiMode,
    azureApiVersion: EMPTY_LLM_CONFIG.azureApiVersion,
    azureModelFamily: EMPTY_LLM_CONFIG.azureModelFamily,
    reasoning: { mode: "auto" as ReasoningMode },
    localCliIsolation: false,
    codexCliTimeoutMinutes: 10,
  })
  const [apiConfig, setApiConfig] = useState({
    enabled: true,
    allowUnauthenticated: false,
    mcpEnabled: false,
    token: "",
  })
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [message, setMessage] = useState("")

  const currentProject = useMemo(
    () => projects.find((project) => project.current) ?? null,
    [projects],
  )
  const activePreset = useMemo(
    () => LLM_PRESETS.find((preset) => preset.id === activePresetId) ?? null,
    [activePresetId],
  )
  const activePresetOverride = useMemo(
    () => (activePresetId ? providerConfigs[activePresetId] ?? null : null),
    [activePresetId, providerConfigs],
  )
  const matchingPresets = useMemo(
    () => LLM_PRESETS.filter((preset) => preset.provider === llmConfig.provider),
    [llmConfig.provider],
  )
  const suggestedModels = useMemo(
    () => dedupeStrings(matchingPresets.flatMap((preset) => preset.suggestedModels ?? [])),
    [matchingPresets],
  )
  const currentTransport = useMemo(
    () => describeTransport(llmConfig as LlmConfig),
    [llmConfig],
  )
  const usableLlm = useMemo(
    () => hasUsableLlm({ provider: llmConfig.provider, apiKey: llmConfig.apiKey }),
    [llmConfig.apiKey, llmConfig.provider],
  )

  async function request<T extends ApiEnvelope>(path: string, init: RequestInit = {}): Promise<T> {
    const response = await fetch(`${API_SERVER_BASE_URL}${path}`, {
      ...init,
      headers: {
        ...buildHeaders(accessToken, !!init.body),
        ...(init.headers ?? {}),
      },
    })
    const body = (await response.json()) as T
    if (!response.ok || body.ok === false) {
      throw new Error(body.error || `HTTP ${response.status}`)
    }
    return body
  }

  async function loadHealth() {
    const response = await fetch(`${API_SERVER_BASE_URL}/api/v1/health`)
    const body = (await response.json()) as HealthPayload
    setHealth(body)
  }

  async function loadProtectedData() {
    const [settingsResp, projectsResp] = await Promise.all([
      request<{ ok: true; settings?: SettingsPayload }>("/api/v1/settings"),
      request<{ ok: true; projects: ProjectEntry[]; currentProject?: ProjectEntry | null }>("/api/v1/projects"),
    ])

    const nextLlm = settingsResp.settings?.llmConfig ?? {}
    const nextApi = settingsResp.settings?.apiConfig ?? {}
    setProviderConfigs(settingsResp.settings?.providerConfigs ?? {})
    setActivePresetId(settingsResp.settings?.activePresetId ?? null)
    setSelectedPresetId(settingsResp.settings?.activePresetId ?? "")
    setLlmConfig({
      provider: nextLlm.provider ?? EMPTY_LLM_CONFIG.provider,
      apiKey: nextLlm.apiKey ?? "",
      model: nextLlm.model ?? "",
      ollamaUrl: nextLlm.ollamaUrl ?? EMPTY_LLM_CONFIG.ollamaUrl,
      customEndpoint: nextLlm.customEndpoint ?? "",
      maxContextSize:
        typeof nextLlm.maxContextSize === "number" && Number.isFinite(nextLlm.maxContextSize)
          ? nextLlm.maxContextSize
          : EMPTY_LLM_CONFIG.maxContextSize,
      apiMode: nextLlm.apiMode ?? EMPTY_LLM_CONFIG.apiMode,
      azureApiVersion: nextLlm.azureApiVersion ?? EMPTY_LLM_CONFIG.azureApiVersion,
      azureModelFamily: nextLlm.azureModelFamily ?? EMPTY_LLM_CONFIG.azureModelFamily,
      reasoning: {
        mode: nextLlm.reasoning?.mode ?? "auto",
        ...(typeof nextLlm.reasoning?.budgetTokens === "number"
          ? { budgetTokens: nextLlm.reasoning?.budgetTokens }
          : {}),
      },
      localCliIsolation: nextLlm.localCliIsolation ?? false,
      codexCliTimeoutMinutes:
        typeof nextLlm.codexCliTimeoutMinutes === "number" && Number.isFinite(nextLlm.codexCliTimeoutMinutes)
          ? nextLlm.codexCliTimeoutMinutes
          : 10,
    })
    setApiConfig({
      enabled: nextApi.enabled ?? true,
      allowUnauthenticated: nextApi.allowUnauthenticated ?? false,
      mcpEnabled: nextApi.mcpEnabled ?? false,
      token: nextApi.token ?? "",
    })
    setProjects(projectsResp.projects ?? [])
    setSelectedProjectId(projectsResp.currentProject?.id ?? projectsResp.projects?.[0]?.id ?? "")
  }

  async function reloadAll() {
    setLoading(true)
    setMessage("")
    try {
      await loadHealth()
      await loadProtectedData()
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    const savedToken = window.localStorage.getItem(ACCESS_TOKEN_KEY) ?? ""
    if (savedToken) {
      setAccessToken(savedToken)
    }
  }, [])

  useEffect(() => {
    window.localStorage.setItem(ACCESS_TOKEN_KEY, accessToken)
  }, [accessToken])

  useEffect(() => {
    reloadAll().catch(() => {})
  }, [accessToken])

  async function handleSave() {
    setSaving(true)
    setMessage("")
    try {
      await request<{ ok: true; settings: SettingsPayload }>("/api/v1/settings", {
        method: "POST",
        body: JSON.stringify({
          llmConfig: {
            provider: llmConfig.provider,
            apiKey: llmConfig.apiKey,
            model: llmConfig.model,
            ollamaUrl: llmConfig.ollamaUrl,
            customEndpoint: llmConfig.customEndpoint,
            maxContextSize: llmConfig.maxContextSize,
            apiMode: llmConfig.apiMode,
            azureApiVersion: llmConfig.azureApiVersion,
            azureModelFamily: llmConfig.azureModelFamily,
            reasoning: llmConfig.reasoning,
            localCliIsolation: llmConfig.localCliIsolation,
            codexCliTimeoutMinutes: llmConfig.codexCliTimeoutMinutes,
          },
          providerConfigs,
          activePresetId,
          apiConfig: {
            enabled: apiConfig.enabled,
            allowUnauthenticated: apiConfig.allowUnauthenticated,
            mcpEnabled: apiConfig.mcpEnabled,
            token: apiConfig.token,
          },
        }),
      })
      if (!accessToken && apiConfig.token) {
        setAccessToken(apiConfig.token)
      }
      await reloadAll()
      setMessage("Saved settings.")
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error))
    } finally {
      setSaving(false)
    }
  }

  function handleApplyPreset() {
    if (!selectedPresetId) return
    const preset = LLM_PRESETS.find((item) => item.id === selectedPresetId)
    if (!preset) return
    const resolved = resolveConfig(preset, undefined, llmConfig as LlmConfig)
    setLlmConfig((prev) => ({
      ...prev,
      provider: resolved.provider,
      apiKey: resolved.apiKey || prev.apiKey,
      model: resolved.model,
      ollamaUrl: resolved.ollamaUrl,
      customEndpoint: resolved.customEndpoint,
      maxContextSize: resolved.maxContextSize,
      apiMode: resolved.apiMode ?? prev.apiMode,
      azureApiVersion: resolved.azureApiVersion ?? prev.azureApiVersion,
      azureModelFamily: resolved.azureModelFamily ?? prev.azureModelFamily,
      reasoning: resolved.reasoning ?? prev.reasoning,
      localCliIsolation: resolved.localCliIsolation ?? false,
      codexCliTimeoutMinutes: resolved.codexCliTimeoutMinutes ?? prev.codexCliTimeoutMinutes,
    }))
    setMessage(`Applied preset: ${preset.label}`)
  }

  async function handleSelectProject() {
    if (!selectedProjectId) return
    setSaving(true)
    setMessage("")
    try {
      await request<{ ok: true; currentProject: ProjectEntry }>("/api/v1/projects/current/select", {
        method: "POST",
        body: JSON.stringify({ projectId: selectedProjectId }),
      })
      await reloadAll()
      setMessage("Switched current project.")
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error))
    } finally {
      setSaving(false)
    }
  }

  async function handleCreateProject() {
    if (!newProjectName.trim() || !newProjectParentDir.trim()) {
      setMessage("Project name and parent directory are required.")
      return
    }
    setSaving(true)
    setMessage("")
    try {
      const response = await request<{
        ok: true
        currentProject: ProjectEntry
        projects: ProjectEntry[]
      }>("/api/v1/projects", {
        method: "POST",
        body: JSON.stringify({
          mode: "create",
          name: newProjectName.trim(),
          parentDir: newProjectParentDir.trim(),
        }),
      })
      setProjects(response.projects ?? [])
      setSelectedProjectId(response.currentProject?.id ?? "")
      setNewProjectName("")
      setMessage(`Created project: ${response.currentProject.name}`)
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error))
    } finally {
      setSaving(false)
    }
  }

  async function handleRegisterProject() {
    if (!existingProjectPath.trim()) {
      setMessage("Existing project path is required.")
      return
    }
    setSaving(true)
    setMessage("")
    try {
      const response = await request<{
        ok: true
        currentProject: ProjectEntry
        projects: ProjectEntry[]
      }>("/api/v1/projects", {
        method: "POST",
        body: JSON.stringify({
          mode: "register",
          path: existingProjectPath.trim(),
        }),
      })
      setProjects(response.projects ?? [])
      setSelectedProjectId(response.currentProject?.id ?? "")
      setExistingProjectPath("")
      setMessage(`Registered project: ${response.currentProject.name}`)
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error))
    } finally {
      setSaving(false)
    }
  }

  return (
    <div className="min-h-screen bg-zinc-950 text-zinc-100">
      <div className="mx-auto flex max-w-6xl flex-col gap-6 px-6 py-8">
        <div className="flex flex-col gap-2">
          <h1 className="text-3xl font-semibold tracking-tight">LLM Wiki Admin</h1>
          <p className="text-sm text-zinc-400">
            API base: <code>{API_SERVER_BASE_URL}</code>
          </p>
          <p className="text-sm text-zinc-400">
            Route: <code>/#/admin</code> or <code>/admin</code>
          </p>
        </div>

        <section className="rounded-2xl border border-zinc-800 bg-zinc-900/80 p-5">
          <div className="grid gap-4 md:grid-cols-2">
            <label className="flex flex-col gap-2">
              <span className="text-sm font-medium text-zinc-300">Access token for this page</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={accessToken}
                onChange={(event) => setAccessToken(event.target.value)}
                placeholder="Optional bearer token for reading / saving settings"
              />
            </label>
            <div className="flex items-end gap-3">
              <button
                className="rounded-lg bg-amber-500 px-4 py-2 text-sm font-medium text-black disabled:opacity-50"
                disabled={loading}
                onClick={() => reloadAll()}
              >
                {loading ? "Reloading..." : "Reload"}
              </button>
            </div>
          </div>

          <div className="mt-4 grid gap-3 text-sm text-zinc-300 md:grid-cols-4">
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">Server</div>
              <div>{health?.status ?? "unknown"}</div>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">API enabled</div>
              <div>{String(health?.enabled ?? false)}</div>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">Allow no token</div>
              <div>{String(health?.allowUnauthenticated ?? false)}</div>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">MCP enabled</div>
              <div>{String(health?.mcpEnabled ?? false)}</div>
            </div>
          </div>
          <div className="mt-4 rounded-xl border border-zinc-800 bg-zinc-950/40 p-4 text-sm text-zinc-300">
            <div className="font-medium text-zinc-100">Consistency check</div>
            <div className="mt-2">
              Persisted allowUnauthenticated: <code>{String(apiConfig.allowUnauthenticated)}</code>
            </div>
            <div className="mt-1">
              Live backend allowUnauthenticated: <code>{String(health?.allowUnauthenticated ?? false)}</code>
            </div>
            <div className="mt-1">
              Result: <code>{apiConfig.allowUnauthenticated === (health?.allowUnauthenticated ?? false) ? "consistent" : "mismatch"}</code>
            </div>
          </div>
        </section>

        <section className="rounded-2xl border border-zinc-800 bg-zinc-900/80 p-5">
          <div className="mb-4">
            <h2 className="text-lg font-semibold">Current project</h2>
            <p className="text-sm text-zinc-400">
              Current: {currentProject ? `${currentProject.name} (${currentProject.path})` : "none"}
            </p>
            <p className="mt-1 text-sm text-zinc-500">
              This page only knows projects already stored in app state or previously opened. If the list is empty, create a project or register an existing one below.
            </p>
          </div>
          <div className="flex flex-col gap-3 md:flex-row">
            <select
              className="min-w-0 flex-1 rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
              value={selectedProjectId}
              onChange={(event) => setSelectedProjectId(event.target.value)}
            >
              <option value="">Select a project</option>
              {projects.map((project) => (
                <option key={project.id} value={project.id}>
                  {project.name} | {project.path}
                </option>
              ))}
            </select>
            <button
              className="rounded-lg bg-zinc-100 px-4 py-2 text-sm font-medium text-zinc-950 disabled:opacity-50"
              disabled={saving || !selectedProjectId}
              onClick={() => handleSelectProject()}
            >
              Set current project
            </button>
          </div>

          <div className="mt-5 grid gap-4 md:grid-cols-2">
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/40 p-4">
              <h3 className="mb-3 text-sm font-semibold text-zinc-200">Create new project</h3>
              <div className="grid gap-3">
                <label className="flex flex-col gap-2">
                  <span className="text-sm text-zinc-300">Project name</span>
                  <input
                    className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                    value={newProjectName}
                    onChange={(event) => setNewProjectName(event.target.value)}
                    placeholder="Research-wiki-test"
                  />
                </label>
                <label className="flex flex-col gap-2">
                  <span className="text-sm text-zinc-300">Parent directory</span>
                  <input
                    className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                    value={newProjectParentDir}
                    onChange={(event) => setNewProjectParentDir(event.target.value)}
                    placeholder="/Users/aaron_do/wiki_test"
                  />
                </label>
                <button
                  className="rounded-lg bg-sky-300 px-4 py-2 text-sm font-medium text-black disabled:opacity-50"
                  disabled={saving || !newProjectName.trim() || !newProjectParentDir.trim()}
                  onClick={() => handleCreateProject()}
                >
                  Create and select
                </button>
              </div>
            </div>

            <div className="rounded-xl border border-zinc-800 bg-zinc-950/40 p-4">
              <h3 className="mb-3 text-sm font-semibold text-zinc-200">Register existing project</h3>
              <div className="grid gap-3">
                <label className="flex flex-col gap-2">
                  <span className="text-sm text-zinc-300">Existing project path</span>
                  <input
                    className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                    value={existingProjectPath}
                    onChange={(event) => setExistingProjectPath(event.target.value)}
                    placeholder="/Users/aaron_do/wiki_test/Research-wiki-test"
                  />
                </label>
                <button
                  className="rounded-lg bg-zinc-100 px-4 py-2 text-sm font-medium text-zinc-950 disabled:opacity-50"
                  disabled={saving || !existingProjectPath.trim()}
                  onClick={() => handleRegisterProject()}
                >
                  Register and select
                </button>
              </div>
            </div>
          </div>
        </section>

        <section className="rounded-2xl border border-zinc-800 bg-zinc-900/80 p-5">
          <h2 className="mb-4 text-lg font-semibold">LLM config</h2>
          <p className="mb-4 text-sm text-zinc-500">
            These inputs show the current persisted values from app state. Blank means the field is not currently set, not that loading failed.
          </p>
          <div className="mb-5 rounded-xl border border-zinc-800 bg-zinc-950/40 p-4 text-sm text-zinc-300">
            <div className="font-medium text-zinc-100">Desktop preset state</div>
            <div className="mt-2">
              Active preset id: <code>{activePresetId ?? "none"}</code>
            </div>
            <div className="mt-1">
              Active preset label: <code>{activePreset?.label ?? "none"}</code>
            </div>
            <div className="mt-1">
              Persisted override keys: <code>{activePresetOverride ? Object.keys(activePresetOverride).join(", ") || "(empty override)" : "none"}</code>
            </div>
          </div>
          <div className="mb-5 grid gap-4 md:grid-cols-2">
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Quick preset</span>
              <select
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={selectedPresetId}
                onChange={(event) => setSelectedPresetId(event.target.value)}
              >
                <option value="">Choose a preset to prefill fields</option>
                {LLM_PRESETS.map((preset) => (
                  <option key={preset.id} value={preset.id}>
                    {preset.label} | {preset.hint ?? preset.provider}
                  </option>
                ))}
              </select>
            </label>
            <div className="flex items-end">
              <button
                className="rounded-lg bg-sky-300 px-4 py-2 text-sm font-medium text-black disabled:opacity-50"
                disabled={!selectedPresetId}
                onClick={() => handleApplyPreset()}
              >
                Apply preset
              </button>
            </div>
          </div>

          <div className="mb-5 grid gap-3 md:grid-cols-4 text-sm text-zinc-300">
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">Usable now</div>
              <div>{usableLlm ? "yes" : "no"}</div>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">Transport</div>
              <div>{currentTransport.label}</div>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">Auth</div>
              <div>{currentTransport.auth}</div>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
              <div className="text-zinc-500">Fields in use</div>
              <div>{fieldsUsedByProvider(llmConfig.provider).length}</div>
            </div>
          </div>

          <div className="mb-5 rounded-xl border border-zinc-800 bg-zinc-950/40 p-4 text-sm text-zinc-300">
            <div className="font-medium text-zinc-100">Current effective logic</div>
            <div className="mt-2">Provider dispatch: <code>{llmConfig.provider}</code></div>
            <div className="mt-1">Endpoint / transport: <code>{currentTransport.endpoint}</code></div>
            <div className="mt-1">Model meaning: {llmConfig.provider === "azure" ? "the model field is the Azure deployment name" : "the model field is sent as the target model id"}</div>
            <div className="mt-1">Fields actually used: {fieldsUsedByProvider(llmConfig.provider).join(", ")}</div>
          </div>

          <div className="grid gap-4 md:grid-cols-2">
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Provider</span>
              <select
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.provider}
                onChange={(event) =>
                  setLlmConfig((prev) => ({
                    ...prev,
                    provider: event.target.value as LlmConfig["provider"],
                  }))
                }
              >
                {dedupeStrings(LLM_PRESETS.map((preset) => preset.provider)).map((provider) => (
                  <option key={provider} value={provider}>
                    {provider}
                  </option>
                ))}
              </select>
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Model</span>
              <input
                list="admin-llm-model-suggestions"
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.model}
                onChange={(event) => setLlmConfig((prev) => ({ ...prev, model: event.target.value }))}
              />
              <datalist id="admin-llm-model-suggestions">
                {suggestedModels.map((model) => (
                  <option key={model} value={model} />
                ))}
              </datalist>
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">API key</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.apiKey}
                onChange={(event) => setLlmConfig((prev) => ({ ...prev, apiKey: event.target.value }))}
              />
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Ollama URL</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.ollamaUrl}
                onChange={(event) => setLlmConfig((prev) => ({ ...prev, ollamaUrl: event.target.value }))}
              />
            </label>
            <label className="flex flex-col gap-2 md:col-span-2">
              <span className="text-sm text-zinc-300">Custom endpoint</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.customEndpoint}
                onChange={(event) =>
                  setLlmConfig((prev) => ({ ...prev, customEndpoint: event.target.value }))
                }
              />
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Custom API mode</span>
              <select
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.apiMode ?? "chat_completions"}
                onChange={(event) =>
                  setLlmConfig((prev) => ({
                    ...prev,
                    apiMode: event.target.value as CustomApiMode,
                  }))
                }
              >
                <option value="chat_completions">chat_completions</option>
                <option value="anthropic_messages">anthropic_messages</option>
              </select>
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Azure API version</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.azureApiVersion ?? ""}
                onChange={(event) =>
                  setLlmConfig((prev) => ({ ...prev, azureApiVersion: event.target.value }))
                }
              />
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Azure model family</span>
              <select
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.azureModelFamily ?? "auto"}
                onChange={(event) =>
                  setLlmConfig((prev) => ({
                    ...prev,
                    azureModelFamily: event.target.value as AzureModelFamily,
                  }))
                }
              >
                <option value="auto">auto</option>
                <option value="gpt5">gpt5</option>
              </select>
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Max context size</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                type="number"
                min={1}
                value={llmConfig.maxContextSize}
                onChange={(event) =>
                  setLlmConfig((prev) => ({
                    ...prev,
                    maxContextSize: Math.max(1, Number(event.target.value) || 1),
                  }))
                }
              />
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Reasoning mode</span>
              <select
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={llmConfig.reasoning?.mode ?? "auto"}
                onChange={(event) =>
                  setLlmConfig((prev) => ({
                    ...prev,
                    reasoning: {
                      ...prev.reasoning,
                      mode: event.target.value as ReasoningMode,
                    },
                  }))
                }
              >
                <option value="auto">auto</option>
                <option value="off">off</option>
                <option value="low">low</option>
                <option value="medium">medium</option>
                <option value="high">high</option>
                <option value="max">max</option>
                <option value="custom">custom</option>
              </select>
            </label>
            <label className="flex items-center gap-3 rounded-lg border border-zinc-800 bg-zinc-950/60 px-3 py-3 text-sm">
              <input
                type="checkbox"
                checked={llmConfig.localCliIsolation ?? false}
                onChange={(event) =>
                  setLlmConfig((prev) => ({
                    ...prev,
                    localCliIsolation: event.target.checked,
                  }))
                }
              />
              Local CLI isolation
            </label>
            <label className="flex flex-col gap-2">
              <span className="text-sm text-zinc-300">Codex CLI timeout (minutes)</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                type="number"
                min={1}
                max={240}
                value={llmConfig.codexCliTimeoutMinutes ?? 10}
                onChange={(event) =>
                  setLlmConfig((prev) => ({
                    ...prev,
                    codexCliTimeoutMinutes: Math.max(1, Number(event.target.value) || 1),
                  }))
                }
              />
            </label>
          </div>
          {suggestedModels.length > 0 ? (
            <div className="mt-4 rounded-xl border border-zinc-800 bg-zinc-950/40 p-4">
              <div className="mb-2 text-sm font-medium text-zinc-100">Suggested models for this provider</div>
              <div className="flex flex-wrap gap-2">
                {suggestedModels.slice(0, 18).map((model) => (
                  <button
                    key={model}
                    type="button"
                    className="rounded-full border border-zinc-700 px-3 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
                    onClick={() => setLlmConfig((prev) => ({ ...prev, model }))}
                  >
                    {model}
                  </button>
                ))}
              </div>
            </div>
          ) : null}
          <details className="mt-4 rounded-xl border border-zinc-800 bg-zinc-950/40 p-4">
            <summary className="cursor-pointer text-sm font-medium text-zinc-100">Current raw LLM config</summary>
            <pre className="mt-3 overflow-x-auto text-xs text-zinc-300">
              {JSON.stringify(llmConfig, null, 2)}
            </pre>
          </details>
          <details className="mt-4 rounded-xl border border-zinc-800 bg-zinc-950/40 p-4">
            <summary className="cursor-pointer text-sm font-medium text-zinc-100">Current raw preset config</summary>
            <pre className="mt-3 overflow-x-auto text-xs text-zinc-300">
              {JSON.stringify({ activePresetId, activePresetOverride, providerConfigs }, null, 2)}
            </pre>
          </details>
        </section>

        <section className="rounded-2xl border border-zinc-800 bg-zinc-900/80 p-5">
          <h2 className="mb-4 text-lg font-semibold">API + MCP config</h2>
          <div className="grid gap-4 md:grid-cols-2">
            <label className="flex items-center gap-3 rounded-lg border border-zinc-800 bg-zinc-950/60 px-3 py-3 text-sm">
              <input
                type="checkbox"
                checked={apiConfig.enabled}
                onChange={(event) =>
                  setApiConfig((prev) => ({ ...prev, enabled: event.target.checked }))
                }
              />
              API enabled
            </label>
            <label className="flex items-center gap-3 rounded-lg border border-zinc-800 bg-zinc-950/60 px-3 py-3 text-sm">
              <input
                type="checkbox"
                checked={apiConfig.allowUnauthenticated}
                onChange={(event) =>
                  setApiConfig((prev) => ({
                    ...prev,
                    allowUnauthenticated: event.target.checked,
                  }))
                }
              />
              Allow unauthenticated API access
            </label>
            <label className="flex items-center gap-3 rounded-lg border border-zinc-800 bg-zinc-950/60 px-3 py-3 text-sm">
              <input
                type="checkbox"
                checked={apiConfig.mcpEnabled}
                onChange={(event) =>
                  setApiConfig((prev) => ({ ...prev, mcpEnabled: event.target.checked }))
                }
              />
              Enable MCP
            </label>
            <label className="flex flex-col gap-2 md:col-span-2">
              <span className="text-sm text-zinc-300">Stored API token</span>
              <input
                className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm outline-none"
                value={apiConfig.token}
                onChange={(event) => setApiConfig((prev) => ({ ...prev, token: event.target.value }))}
              />
            </label>
          </div>

          <div className="mt-5 flex flex-wrap gap-3">
            <button
              className="rounded-lg bg-emerald-400 px-4 py-2 text-sm font-medium text-black disabled:opacity-50"
              disabled={saving}
              onClick={() => handleSave()}
            >
              {saving ? "Saving..." : "Save config"}
            </button>
          </div>
        </section>

        {message ? (
          <section className="rounded-2xl border border-zinc-800 bg-zinc-900/80 p-5 text-sm text-zinc-300">
            {message}
          </section>
        ) : null}
      </div>
    </div>
  )
}
