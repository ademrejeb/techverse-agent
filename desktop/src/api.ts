export interface AgentStatus {
  version: string;
  default_profile: string;
  /** False when the API was started without --allow-writes. */
  allow_writes?: boolean;
  providers: {
    name: string;
    kind: string;
    base_url: string;
    enabled: boolean;
    api_key_env?: string | null;
    key_present?: boolean | null;
    model_count?: number;
  }[];
  roles?: Record<string, string>;
  models: ModelConfig[];
  integrations: { name: string; available: boolean; detail: string }[];
  memory: number | null;
  runs: number | null;
}

export interface ModelConfig {
  provider: string;
  id: string;
  context_window: number;
  max_output_tokens: number;
  local: boolean;
  tools: boolean;
  reasoning?: boolean;
}

export interface Session {
  id: string;
  workspace: string;
  profile: string;
  status: string;
  created_at: string;
  updated_at: string;
  messages: Message[];
}

export interface Message {
  role: "system" | "user" | "assistant" | "tool";
  content: string;
  tool_calls?: { id: string; name: string; arguments: unknown }[];
  tool_call_id?: string | null;
}

export interface PlanTask {
  id: string;
  title: string;
  description: string;
  acceptance: string[];
  dependencies: string[];
  agent?: string | null;
  files: string[];
  status: "pending" | "in-progress" | "blocked" | "completed" | "abandoned";
  notes: string;
}

export interface Plan {
  id: string;
  session_id: string;
  workspace: string;
  goal: string;
  status: "draft" | "active" | "completed" | "abandoned";
  revision: number;
  tasks: PlanTask[];
  created_at: string;
  updated_at: string;
}

export interface RunReport {
  run_id: string;
  session_id: string;
  status: string;
  mode: string;
  task: string;
  answer: string;
  model: string;
  provider: string;
  usage: { input_tokens: number; output_tokens: number; cost_usd?: number | null };
  iterations: number;
  tool_calls: number;
  tool_names: string[];
  states: string[];
  plan_id?: string | null;
  warnings: string[];
  verification: { command: string; success: boolean; exit_code?: number | null; output: string }[];
  context: { used_tokens: number; budget_tokens: number; dropped_messages: number };
  error?: string | null;
}

export interface Metrics {
  summary: {
    runs: number;
    input_tokens: number;
    output_tokens: number;
    cost_usd: number;
    iterations: number;
    tool_calls: number;
  } | null;
  models: {
    model: string;
    provider: string;
    runs: number;
    input_tokens: number;
    output_tokens: number;
    cost_usd: number;
  }[] | null;
  schema_version: number | null;
}

export interface ToolDefinition {
  name: string;
  description: string;
  parameters: unknown;
}

export interface StreamEvent {
  type: string;
  [key: string]: unknown;
}

export interface Connection {
  base: string;
  token: string;
}

const STORAGE_BASE = "tv.desktop.base";
const STORAGE_TOKEN = "tv.desktop.token";

export function loadConnection(): Connection {
  return {
    base: localStorage.getItem(STORAGE_BASE) || "http://127.0.0.1:8787",
    token: localStorage.getItem(STORAGE_TOKEN) || "",
  };
}

export function saveConnection(connection: Connection) {
  localStorage.setItem(STORAGE_BASE, connection.base.replace(/\/+$/, ""));
  localStorage.setItem(STORAGE_TOKEN, connection.token);
}

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export async function api<T>(
  connection: Connection,
  path: string,
  init: RequestInit = {},
): Promise<T> {
  const response = await fetch(`${connection.base}${path}`, {
    ...init,
    headers: {
      "content-type": "application/json",
      ...(connection.token ? { authorization: `Bearer ${connection.token}` } : {}),
      ...(init.headers || {}),
    },
  });
  const text = await response.text();
  let payload: unknown = null;
  try {
    payload = text ? JSON.parse(text) : null;
  } catch {
    payload = text;
  }
  if (!response.ok) {
    const message =
      payload && typeof payload === "object" && "error" in payload
        ? String((payload as { error: unknown }).error)
        : `HTTP ${response.status}`;
    throw new ApiError(response.status, message);
  }
  return payload as T;
}

export interface RunRequest {
  task: string;
  profile?: string;
  mode?: string;
  session_id?: string;
  resume?: string;
  model?: string;
  max_iterations?: number;
  workspace?: string;
}

export async function streamRun(
  connection: Connection,
  body: RunRequest,
  onEvent: (event: string, data: unknown) => void,
  signal?: AbortSignal,
): Promise<void> {
  const response = await fetch(`${connection.base}/v1/run/stream`, {
    method: "POST",
    signal,
    headers: {
      "content-type": "application/json",
      ...(connection.token ? { authorization: `Bearer ${connection.token}` } : {}),
    },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    const text = await response.text();
    throw new ApiError(response.status, text || `HTTP ${response.status}`);
  }
  if (!response.body) {
    throw new ApiError(500, "streaming response has no body");
  }
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let boundary = buffer.indexOf("\n\n");
    while (boundary >= 0) {
      const chunk = buffer.slice(0, boundary);
      buffer = buffer.slice(boundary + 2);
      let event = "message";
      let data = "";
      for (const line of chunk.split(/\r?\n/)) {
        if (line.startsWith("event:")) event = line.slice(6).trim();
        else if (line.startsWith("data:")) data += line.slice(5).trim();
      }
      if (data) {
        try {
          onEvent(event, JSON.parse(data));
        } catch {
          onEvent(event, data);
        }
      }
      boundary = buffer.indexOf("\n\n");
    }
  }
}

export interface ApprovalView {
  id: string;
  request: {
    tool: string;
    summary: string;
    risk: string;
    command?: string | null;
    path?: string | null;
  };
  age_seconds: number;
}

export interface FileChange {
  id: string;
  run_id: string;
  session_id: string;
  path: string;
  kind: string;
  before_exists: boolean;
  before_sha256?: string | null;
  after_sha256?: string | null;
  before_size: number;
  has_content: boolean;
  created_at: string;
}

export interface ChangesResponse {
  run_id: string | null;
  changes: FileChange[];
}

export interface ReplayRecording {
  run_id: string;
  bytes: number;
  modified_unix: number;
  events: number;
}

export interface ReplayEvent {
  seq?: number;
  timestamp?: string;
  type?: string;
  [key: string]: unknown;
}

export interface ProviderRow {
  name: string;
  kind: string;
  base_url: string;
  enabled: boolean;
  api_key_env?: string | null;
  key_present?: boolean | null;
  model_count: number;
  models: string[];
}

export interface ProviderPreset {
  id: string;
  name: string;
  kind: string;
  base_url: string;
  api_key_env?: string | null;
  local: boolean;
  notes: string;
}

export interface ProvidersResponse {
  providers: ProviderRow[];
  presets: ProviderPreset[];
}

export interface RoleInfo {
  model: string | null;
  role?: string | null;
  mode?: string;
  planner_model?: string | null;
}

export interface RolesResponse {
  roles: Record<string, string>;
  effective: Record<string, string | null>;
  known_roles: string[];
  profiles: Record<string, RoleInfo>;
}
