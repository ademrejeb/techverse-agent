import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  Alert,
  Badge,
  Button,
  Card,
  CodeBlock,
  Collapsible,
  CopyButton,
  DescriptionList,
  EmptyState,
  FormField,
  Input,
  List,
  Modal,
  PasswordInput,
  SearchInput,
  Select,
  Spinner,
  StatCard,
  Table,
  Textarea,
  ThemeToggle,
  useConfirm,
  useToast,
} from "@adem.rejeb/ui";
import {
  BarChart3,
  Blocks,
  FolderOpen,
  GitCompare,
  History,
  LayoutDashboard,
  ListChecks,
  MessageSquare,
  Plug,
  Route,
  Settings as SettingsIcon,
  SquarePen,
  Video,
  Wrench,
} from "lucide-react";

import {
  api,
  ApiError,
  loadConnection,
  saveConnection,
  streamRun,
  type AgentStatus,
  type ApprovalView,
  type ChangesResponse,
  type Connection,
  type Metrics,
  type Plan,
  type ProvidersResponse,
  type ReplayEvent,
  type ReplayRecording,
  type RolesResponse,
  type RunReport,
  type Session,
  type StreamEvent,
  type ToolDefinition,
} from "./api";
import { Markdown } from "./Markdown";

type AgentInfo = { mode?: string; model?: string | null; tools?: string[] };
type Skill = { name: string; description: string; path: string; source?: string };
type McpServer = {
  name: string;
  transport: string;
  enabled: boolean;
  command?: string | null;
  url?: string | null;
};
type MemoryRecord = {
  id: string;
  kind: string;
  content: string;
  confidence: number;
  source: string;
};

const SCREENS = {
  chat: { label: "New task", icon: SquarePen, group: "Work" },
  home: { label: "Overview", icon: LayoutDashboard, group: "Work" },
  sessions: { label: "Sessions", icon: MessageSquare, group: "Work" },
  plan: { label: "Plans", icon: ListChecks, group: "Work" },
  changes: { label: "Changes", icon: GitCompare, group: "Work" },
  replay: { label: "Recordings", icon: Video, group: "Work" },
  metrics: { label: "Usage", icon: BarChart3, group: "Work" },
  providers: { label: "Providers", icon: Plug, group: "Set up" },
  routing: { label: "Models", icon: Route, group: "Set up" },
  tools: { label: "Tools", icon: Wrench, group: "Set up" },
  catalog: { label: "Agents and skills", icon: Blocks, group: "Set up" },
  settings: { label: "Settings", icon: SettingsIcon, group: "Set up" },
} as const;
type Screen = keyof typeof SCREENS;

const MODES = [
  { value: "autonomous", label: "Build" },
  { value: "plan", label: "Plan only" },
  { value: "review", label: "Review" },
  { value: "research", label: "Research" },
  { value: "local-efficient", label: "Small local model" },
];

const EMPTY_PROVIDER = {
  preset: "",
  name: "",
  base_url: "",
  api_key_env: "",
  api_key: "",
  model: "",
};

const PROJECTS_KEY = "tv.desktop.projects";
const number = new Intl.NumberFormat();

/** Commands of the desktop shell. Null in a plain browser. */
async function shell(command: string): Promise<string | null> {
  const invoke = (
    window as unknown as {
      __TAURI_INTERNALS__?: { invoke?: (name: string) => Promise<unknown> };
    }
  ).__TAURI_INTERNALS__?.invoke;
  if (!invoke) return null;
  const result = await invoke(command);
  return typeof result === "string" && result ? result : null;
}

function errorText(error: unknown): string {
  if (error instanceof ApiError) {
    return error.status === 401
      ? "The agent did not accept this token. Copy it from server.token in the agent's data folder into Settings."
      : error.message;
  }
  if (error instanceof TypeError && /fetch|network/i.test(error.message)) {
    return "The agent is not running. Start it with 'tv serve', then press Reconnect.";
  }
  return error instanceof Error ? error.message : String(error);
}

function baseName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  return trimmed.split(/[\\/]/).pop() || trimmed;
}

/** Windows puts a device prefix in front of canonical paths. */
function plainPath(path: string): string {
  return path.replace(/^\\\\\?\\/, "");
}

function count(value: number, noun: string): string {
  return `${number.format(value)} ${noun}${value === 1 ? "" : "s"}`;
}

function loadProjects(): string[] {
  try {
    const parsed = JSON.parse(localStorage.getItem(PROJECTS_KEY) || "[]") as unknown;
    return Array.isArray(parsed)
      ? parsed.filter((item): item is string => typeof item === "string")
      : [];
  } catch {
    return [];
  }
}

function sentence(value: string): string {
  const text = value.replace(/[-_]/g, " ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function StatusBadge({ value }: { value: string }) {
  const variant =
    value === "completed"
      ? "success"
      : ["failed", "cancelled", "blocked"].includes(value)
        ? "danger"
        : ["running", "interrupted", "in-progress", "active"].includes(value)
          ? "warning"
          : "neutral";
  return (
    <Badge variant={variant} size="sm">
      {sentence(value)}
    </Badge>
  );
}

function Empty({ children }: { children: ReactNode }) {
  return <p className="empty-line">{children}</p>;
}

function Logo() {
  return (
    <svg viewBox="0 0 32 32" className="logo" aria-hidden="true">
      <rect width="32" height="32" rx="8" fill="var(--ui-primary)" />
      <path
        d="M9 11h14M16 11v11"
        stroke="var(--ui-primary-foreground)"
        strokeWidth="3"
        strokeLinecap="round"
      />
    </svg>
  );
}

export default function App() {
  const { success, error: showError } = useToast();
  const confirm = useConfirm();
  const [connection, setConnection] = useState<Connection>(loadConnection);
  const [settings, setSettings] = useState(connection);
  const [screen, setScreen] = useState<Screen>("chat");
  const [offline, setOffline] = useState("");
  const [status, setStatus] = useState<AgentStatus | null>(null);
  const [sessions, setSessions] = useState<Session[]>([]);
  const [plans, setPlans] = useState<Plan[]>([]);
  const [metrics, setMetrics] = useState<Metrics | null>(null);
  const [tools, setTools] = useState<ToolDefinition[]>([]);
  const [agents, setAgents] = useState<Record<string, AgentInfo>>({});
  const [skills, setSkills] = useState<Skill[]>([]);
  const [mcpServers, setMcpServers] = useState<McpServer[]>([]);
  const [providers, setProviders] = useState<ProvidersResponse>({ providers: [], presets: [] });
  const [roles, setRoles] = useState<RolesResponse | null>(null);
  const [memory, setMemory] = useState<MemoryRecord[]>([]);
  const [providerDraft, setProviderDraft] = useState(EMPTY_PROVIDER);
  const [memoryQuery, setMemoryQuery] = useState("");
  const [sessionQuery, setSessionQuery] = useState("");
  const [diff, setDiff] = useState("");
  const [changes, setChanges] = useState<ChangesResponse>({ run_id: null, changes: [] });
  const [approvals, setApprovals] = useState<ApprovalView[]>([]);
  const [recordings, setRecordings] = useState<ReplayRecording[]>([]);
  const [replay, setReplay] = useState<{ run_id: string; events: ReplayEvent[] } | null>(null);
  const [workspace, setWorkspace] = useState(() => loadProjects()[0] ?? "");
  const [recentProjects, setRecentProjects] = useState<string[]>(loadProjects);
  const [working, setWorking] = useState("");
  const [openSession, setOpenSession] = useState<Session | null>(null);
  const [selectedPlan, setSelectedPlan] = useState<Plan | null>(null);

  const [task, setTask] = useState("");
  const [asked, setAsked] = useState("");
  const [profile, setProfile] = useState("engineer");
  const [mode, setMode] = useState("autonomous");
  const [model, setModel] = useState("");
  const [running, setRunning] = useState(false);
  const [run, setRun] = useState<RunReport | null>(null);
  const [runError, setRunError] = useState("");
  const [live, setLive] = useState<{ text: string; tools: string[] }>({ text: "", tools: [] });
  const abort = useRef<AbortController | null>(null);
  const projectInput = useRef<HTMLInputElement>(null);

  const chooseProject = useCallback((path: string) => {
    setWorkspace(path);
    setRecentProjects((current) => {
      const next = [path, ...current.filter((item) => item !== path)].slice(0, 8);
      localStorage.setItem(PROJECTS_KEY, JSON.stringify(next));
      return next;
    });
  }, []);

  const refresh = useCallback(async (target: Connection) => {
    try {
      const [status, sessions, plans, metrics, tools, agents, skills, mcp, memory, providers, roles] =
        await Promise.all([
          api<AgentStatus>(target, "/v1/status"),
          api<{ sessions: Session[] }>(target, "/v1/sessions?limit=30"),
          api<{ plans: Plan[] }>(target, "/v1/plans?limit=30"),
          api<Metrics>(target, "/v1/metrics"),
          api<{ tools: ToolDefinition[] }>(target, "/v1/tools"),
          api<{ agents: Record<string, AgentInfo> }>(target, "/v1/agents"),
          api<{ skills: Skill[] }>(target, "/v1/skills"),
          api<{ servers: McpServer[] }>(target, "/v1/mcp"),
          api<{ memory: MemoryRecord[] }>(target, "/v1/memory?limit=30"),
          api<ProvidersResponse>(target, "/v1/providers"),
          api<RolesResponse>(target, "/v1/roles"),
        ]);
      setStatus(status);
      setSessions(sessions.sessions);
      setPlans(plans.plans);
      setMetrics(metrics);
      setTools(tools.tools);
      setAgents(agents.agents);
      setSkills(skills.skills);
      setMcpServers(mcp.servers);
      setMemory(memory.memory);
      setProviders(providers);
      setRoles(roles);
      setOffline("");
      return status;
    } catch (caught) {
      setStatus(null);
      setOffline(errorText(caught));
      return null;
    }
  }, []);

  useEffect(() => {
    void (async () => {
      let target = loadConnection();
      try {
        const launched = await shell("local_workspace");
        if (launched) chooseProject(plainPath(launched));
        if (!target.token) {
          const token = await shell("local_api_token");
          if (token) {
            target = { ...target, token };
            saveConnection(target);
            setConnection(target);
            setSettings(target);
          }
        }
      } catch {
        // The folder and token can still be entered by hand.
      }
      const status = await refresh(target);
      if (status) setProfile(status.default_profile);
    })();
  }, [chooseProject, refresh]);

  /** Run one request, showing its failure as a toast. */
  async function attempt(name: string, action: () => Promise<void>) {
    setWorking(name);
    try {
      await action();
    } catch (caught) {
      showError(errorText(caught));
    } finally {
      setWorking("");
    }
  }

  const post = <T,>(path: string, body: unknown) =>
    api<T>(connection, path, { method: "POST", body: JSON.stringify(body) });

  const connect = () =>
    attempt("connect", async () => {
      const next = { ...settings, base: settings.base.trim().replace(/\/+$/, "") };
      await api<AgentStatus>(next, "/v1/status");
      setConnection(next);
      saveConnection(next);
      await refresh(next);
      success("Connected");
    });

  const pickProject = () =>
    attempt("project", async () => {
      const native = "__TAURI_INTERNALS__" in window;
      const picked = await shell("pick_folder");
      if (picked) chooseProject(picked);
      else if (!native) projectInput.current?.focus();
    });

  const loadChanges = () =>
    attempt("changes", async () => {
      const query = workspace ? `?workspace=${encodeURIComponent(workspace)}` : "";
      const [nextDiff, nextChanges] = await Promise.all([
        api<{ diff: string }>(connection, `/v1/diff${query}`),
        api<ChangesResponse>(connection, `/v1/changes${query}`),
      ]);
      setDiff(nextDiff.diff);
      setChanges(nextChanges);
    });

  const loadRecordings = () =>
    attempt("recordings", async () => {
      setRecordings(
        (await api<{ recordings: ReplayRecording[] }>(connection, "/v1/replay")).recordings,
      );
    });

  function go(next: Screen) {
    setScreen(next);
    if (next === "changes") void loadChanges();
    if (next === "replay") void loadRecordings();
  }

  async function startRun() {
    if (!task.trim() || running) return;
    const controller = new AbortController();
    abort.current = controller;
    setRunning(true);
    setAsked(task.trim());
    setRun(null);
    setRunError("");
    setLive({ text: "", tools: [] });
    const poll = window.setInterval(() => {
      void api<{ approvals: ApprovalView[] }>(connection, "/v1/approvals")
        .then((result) => setApprovals(result.approvals))
        .catch(() => undefined);
    }, 1000);
    try {
      await streamRun(
        connection,
        {
          task: task.trim(),
          profile,
          mode,
          ...(model ? { model } : {}),
          ...(openSession ? { session_id: openSession.id } : {}),
          ...(workspace.trim() ? { workspace: workspace.trim() } : {}),
        },
        (event, data) => {
          if (event === "stream") {
            const item = data as StreamEvent;
            if (item.type === "delta") {
              setLive((now) => ({ ...now, text: now.text + String(item.content ?? "") }));
            } else if (item.type === "tool_call") {
              setLive((now) => ({ ...now, tools: [...now.tools, String(item.name)] }));
            }
          } else if (event === "report") {
            setRun(data as RunReport);
            setTask("");
          } else if (event === "error") {
            setRunError(String((data as { error?: string }).error || "The run failed."));
          }
        },
        controller.signal,
      );
    } catch (caught) {
      // Never send the task again: it may already have changed files.
      setRunError(controller.signal.aborted ? "You stopped this run." : errorText(caught));
    } finally {
      window.clearInterval(poll);
      setApprovals([]);
      setRunning(false);
      abort.current = null;
      void refresh(connection);
    }
  }

  const answerApproval = (id: string, approved: boolean) =>
    attempt(id, async () => {
      await post(`/v1/approvals/${id}`, { approved });
      setApprovals((current) => current.filter((item) => item.id !== id));
    });

  async function undoRun() {
    if (!changes.run_id) return;
    if (!workspace) {
      showError("Choose the project folder first.");
      return;
    }
    const yes = await confirm({
      title: `Restore ${count(changes.changes.length, "file")}?`,
      description: "Edited files go back to how they were before the run, and new files are removed. Files changed since then are left alone.",
      confirmLabel: "Restore",
      danger: true,
    });
    if (!yes) return;
    await attempt("undo", async () => {
      await post("/v1/undo", { run_id: changes.run_id, workspace, confirm: true });
      success("Files restored");
    });
    await loadChanges();
  }

  const saveProvider = () =>
    attempt("provider", async () => {
      await post(
        "/v1/providers",
        Object.fromEntries(
          Object.entries(providerDraft)
            .map(([key, value]) => [key, value.trim()])
            .filter(([, value]) => value),
        ),
      );
      setProviderDraft(EMPTY_PROVIDER);
      success("Provider saved");
      await refresh(connection);
    });

  const discoverModels = () =>
    attempt("discover", async () => {
      const result = await post<{ added: string[]; errors: string[] }>("/v1/models/discover", {});
      success(`${count(result.added.length, "new model")} found`);
      if (result.errors.length) showError(result.errors.join("; "));
      await refresh(connection);
    });

  const setBinding = (path: string, body: unknown) =>
    attempt(path, async () => {
      await post(path, body);
      await refresh(connection);
    });

  const models = status?.models ?? [];
  const modelOptions = models.map((item) => {
    const key = `${item.provider}/${item.id}`;
    return { value: key, label: key };
  });
  const profileNames = Object.keys(agents).sort();
  const plan = selectedPlan ?? plans[0] ?? null;
  const totals = metrics?.summary;
  const providerForm = (key: keyof typeof EMPTY_PROVIDER) => ({
    value: providerDraft[key],
    onValueChange: (value: string) => setProviderDraft((now) => ({ ...now, [key]: value })),
  });

  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="brand">
          <Logo />
          TechVerse Agent
        </div>
        <nav aria-label="Main">
          {(["Work", "Set up"] as const).map((group) => (
            <div key={group} className="nav-group">
              <span className="nav-heading">{group}</span>
              {(Object.keys(SCREENS) as Screen[])
                .filter((id) => SCREENS[id].group === group)
                .map((id) => {
                  const { label, icon: Icon } = SCREENS[id];
                  return (
                    <button
                      key={id}
                      type="button"
                      className="nav-item"
                      title={label}
                      aria-current={screen === id ? "page" : undefined}
                      onClick={() => go(id)}
                    >
                      <Icon size={16} aria-hidden="true" />
                      <span>{label}</span>
                    </button>
                  );
                })}
            </div>
          ))}
        </nav>
        <div className="sidebar-foot">
          <span className={status ? "dot dot-on" : "dot"} />
          <span className="grow">{status ? `Connected, ${status.version}` : "Not connected"}</span>
          <ThemeToggle />
        </div>
      </aside>

      <main className="main">
        <header className="topbar">
          <h1>{SCREENS[screen].label}</h1>
          <div className="project">
            <Input
              ref={projectInput}
              size="sm"
              aria-label="Project folder"
              placeholder="Path of your project folder"
              title={workspace}
              value={workspace}
              onValueChange={setWorkspace}
              onBlur={() => workspace.trim() && chooseProject(workspace.trim())}
            />
            <Button
              size="sm"
              variant="secondary"
              startIcon={<FolderOpen size={15} />}
              onClick={() => void pickProject()}
            >
              Open folder
            </Button>
          </div>
        </header>

        {offline && (
          <Alert
            className="banner"
            variant="danger"
            title="Not connected"
            description={offline}
            actions={
              <Button size="sm" variant="secondary" onClick={() => void refresh(connection)}>
                Reconnect
              </Button>
            }
          />
        )}

        {screen === "chat" && (
          <section className="chat">
            <div className="transcript">
              {openSession && (
                <div className="note">
                  <History size={14} aria-hidden="true" /> Continuing “{lastTask(openSession)}”
                  <Button size="xs" variant="ghost" onClick={() => setOpenSession(null)}>
                    Start fresh
                  </Button>
                </div>
              )}
              {!asked && (
                <EmptyState
                  title="What should the agent do?"
                  description={
                    workspace
                      ? `It will read ${baseName(workspace)}, make the change and check its work.`
                      : "Open a project folder, then describe a change, a bug or a question."
                  }
                />
              )}
              {asked && <div className="bubble">{asked}</div>}
              {(live.tools.length > 0 || running) && (
                <div className="steps">
                  {running && <Spinner size="xs" decorative />}
                  {live.tools.length > 0 ? live.tools.map(sentence).join(", ") : "Thinking"}
                </div>
              )}
              {(run?.answer || live.text) && <Markdown>{run?.answer || live.text}</Markdown>}
              {run && !run.answer && !run.error && <Empty>The agent finished without an answer.</Empty>}
              {(runError || run?.error) && (
                <Alert variant="danger" description={runError || run?.error} />
              )}
              {run?.warnings.map((warning) => (
                <Alert key={warning} variant="warning" description={warning} />
              ))}
              {run?.verification.map((check) => (
                <Alert
                  key={check.command}
                  variant={check.success ? "success" : "danger"}
                  title={<code>{check.command}</code>}
                  description={check.success ? "Passed" : <pre>{check.output}</pre>}
                />
              ))}
              {run && (
                <div className="run-facts">
                  <StatusBadge value={run.status} />
                  <span>{`${run.provider}/${run.model}`}</span>
                  <span>{number.format(run.usage.input_tokens + run.usage.output_tokens)} tokens</span>
                  <span>{count(run.tool_calls, "tool call")}</span>
                </div>
              )}
            </div>
            <div className="composer">
              {status && status.allow_writes === false && (
                <p className="hint">
                  Read-only: the agent can look but not change files. Start it with{" "}
                  <code>tv serve --allow-writes</code> to let it edit.
                </p>
              )}
              <Textarea
                aria-label="Task"
                minRows={3}
                autoResize
                maxRows={10}
                value={task}
                onValueChange={setTask}
                onKeyDown={(event) => {
                  if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                    event.preventDefault();
                    void startRun();
                  }
                }}
                placeholder="Fix the failing login test"
              />
              <div className="composer-row">
                <Select
                  size="sm"
                  aria-label="Agent"
                  value={profile}
                  onValueChange={setProfile}
                  options={(profileNames.length ? profileNames : [profile]).map((name) => ({
                    value: name,
                    label: sentence(name),
                  }))}
                />
                <Select
                  size="sm"
                  aria-label="Mode"
                  value={mode}
                  onValueChange={setMode}
                  options={MODES}
                />
                <Select
                  size="sm"
                  aria-label="Model"
                  value={model}
                  onValueChange={setModel}
                  options={[{ value: "", label: "Best model for the task" }, ...modelOptions]}
                />
                <span className="grow" />
                {running ? (
                  <Button size="sm" variant="danger" onClick={() => abort.current?.abort()}>
                    Stop
                  </Button>
                ) : (
                  <Button
                    size="sm"
                    title="Ctrl + Enter"
                    disabled={!task.trim() || !status}
                    onClick={() => void startRun()}
                  >
                    Run
                  </Button>
                )}
              </div>
            </div>
          </section>
        )}

        {screen === "home" && (
          <section className="page">
            <div className="stats">
              <StatCard label="Runs" value={number.format(totals?.runs ?? 0)} />
              <StatCard
                label="Tokens"
                value={number.format((totals?.input_tokens ?? 0) + (totals?.output_tokens ?? 0))}
              />
              <StatCard label="Cost" value={`$${(totals?.cost_usd ?? 0).toFixed(2)}`} />
              <StatCard label="Models" value={models.length} />
            </div>
            <div className="columns">
              <Card title="Recent projects">
                {recentProjects.length === 0 && <Empty>Open a folder to start.</Empty>}
                <List variant="plain">
                  {recentProjects.slice(0, 5).map((path) => (
                    <List.Item
                      key={path}
                      interactive
                      selected={path === workspace}
                      onSelect={() => chooseProject(path)}
                    >
                      <strong>{baseName(path)}</strong>
                      <span className="sub">{path}</span>
                    </List.Item>
                  ))}
                </List>
              </Card>
              <Card title="Recent sessions">
                {sessions.length === 0 && <Empty>Your tasks will show up here.</Empty>}
                <List variant="plain">
                  {sessions.slice(0, 5).map((session) => (
                    <List.Item
                      key={session.id}
                      interactive
                      onSelect={() => {
                        setOpenSession(session);
                        go("sessions");
                      }}
                      trailing={<StatusBadge value={session.status} />}
                    >
                      {lastTask(session)}
                    </List.Item>
                  ))}
                </List>
              </Card>
              <Card title="Connected tools">
                <List variant="plain">
                  {(status?.integrations ?? []).map((item) => (
                    <List.Item
                      key={item.name}
                      trailing={
                        <Badge size="sm" variant={item.available ? "success" : "neutral"}>
                          {item.available ? "Ready" : "Not found"}
                        </Badge>
                      }
                    >
                      {item.name}
                      {!item.available && <span className="sub">{item.detail}</span>}
                    </List.Item>
                  ))}
                </List>
              </Card>
            </div>
          </section>
        )}

        {screen === "sessions" && (
          <section className="split">
            <Card
              title="Sessions"
              actions={
                <SearchInput
                  size="sm"
                  aria-label="Search sessions"
                  placeholder="Search"
                  value={sessionQuery}
                  onValueChange={setSessionQuery}
                  onKeyDown={(event) => {
                    if (event.key !== "Enter") return;
                    void attempt("sessions", async () => {
                      const query = new URLSearchParams({ limit: "30" });
                      if (sessionQuery.trim()) query.set("query", sessionQuery.trim());
                      setSessions(
                        (await api<{ sessions: Session[] }>(connection, `/v1/sessions?${query}`))
                          .sessions,
                      );
                    });
                  }}
                />
              }
            >
              {sessions.length === 0 && <Empty>No sessions found.</Empty>}
              <List variant="plain">
                {sessions.map((session) => (
                  <List.Item
                    key={session.id}
                    interactive
                    selected={openSession?.id === session.id}
                    onSelect={() => setOpenSession(session)}
                    trailing={<StatusBadge value={session.status} />}
                  >
                    {lastTask(session)}
                    <span className="sub">
                      {baseName(session.workspace)}, {new Date(session.updated_at).toLocaleString()}
                    </span>
                  </List.Item>
                ))}
              </List>
            </Card>
            <Card
              title={openSession ? lastTask(openSession) : "Conversation"}
              actions={
                openSession && (
                  <Button
                    size="sm"
                    onClick={() => {
                      chooseProject(plainPath(openSession.workspace));
                      setAsked("");
                      setRun(null);
                      go("chat");
                    }}
                  >
                    Continue
                  </Button>
                )
              }
            >
              {!openSession && <Empty>Choose a session to read it.</Empty>}
              <div className="messages">
                {openSession?.messages
                  .filter((message) => message.role !== "system" && message.content.trim())
                  .map((message, index) =>
                    message.role === "user" ? (
                      <div key={index} className="bubble">
                        {message.content}
                      </div>
                    ) : message.role === "assistant" ? (
                      <Markdown key={index}>{message.content}</Markdown>
                    ) : (
                      <Collapsible key={index}>
                        <Collapsible.Trigger>Tool result</Collapsible.Trigger>
                        <Collapsible.Content>
                          <pre className="output">{message.content}</pre>
                        </Collapsible.Content>
                      </Collapsible>
                    ),
                  )}
              </div>
            </Card>
          </section>
        )}

        {screen === "plan" && (
          <section className="split">
            <Card title="Plans">
              {plans.length === 0 && <Empty>The agent saves a plan here for larger tasks.</Empty>}
              <List variant="plain">
                {plans.map((item) => (
                  <List.Item
                    key={item.id}
                    interactive
                    selected={plan?.id === item.id}
                    onSelect={() => setSelectedPlan(item)}
                    trailing={<StatusBadge value={item.status} />}
                  >
                    {item.goal}
                  </List.Item>
                ))}
              </List>
            </Card>
            <Card
              title={plan?.goal ?? "Steps"}
              description={
                plan
                  ? `${plan.tasks.filter((item) => item.status === "completed").length} of ${plan.tasks.length} done`
                  : undefined
              }
              actions={plan && <CopyButton size="sm" variant="ghost" value={plan.id} label="Copy ID" />}
            >
              {!plan && <Empty>No plan selected.</Empty>}
              <List variant="divided">
                {plan?.tasks.map((item) => (
                  <List.Item key={item.id} trailing={<StatusBadge value={item.status} />}>
                    <strong>{item.title}</strong>
                    {item.description && <span className="sub">{item.description}</span>}
                    {item.acceptance.length > 0 && (
                      <ul className="checks">
                        {item.acceptance.map((line) => (
                          <li key={line}>{line}</li>
                        ))}
                      </ul>
                    )}
                    {item.notes && <span className="sub">{item.notes}</span>}
                  </List.Item>
                ))}
              </List>
            </Card>
          </section>
        )}

        {screen === "changes" && (
          <section className="page">
            <Card
              title="Files changed by the last run"
              description="Restoring skips files you changed afterwards. Changes made by commands are not listed."
              actions={
                <Button
                  size="sm"
                  variant="danger"
                  disabled={!changes.changes.length || status?.allow_writes === false}
                  onClick={() => void undoRun()}
                >
                  Restore files
                </Button>
              }
            >
              {changes.changes.length === 0 && <Empty>The agent has not changed files here.</Empty>}
              <List variant="plain">
                {changes.changes.map((change) => (
                  <List.Item
                    key={change.id}
                    trailing={<Badge size="sm">{change.before_exists ? "Edited" : "New"}</Badge>}
                  >
                    <code>{plainPath(change.path)}</code>
                  </List.Item>
                ))}
              </List>
            </Card>
            <Card
              title="Uncommitted changes"
              actions={
                <Button
                  size="sm"
                  variant="secondary"
                  loading={working === "changes"}
                  onClick={() => void loadChanges()}
                >
                  Refresh
                </Button>
              }
            >
              {diff ? (
                <CodeBlock code={diff} language="diff" maxHeight="60vh" />
              ) : (
                <Empty>No uncommitted edits. New files show up once Git tracks them.</Empty>
              )}
            </Card>
          </section>
        )}

        {screen === "replay" && (
          <section className="split">
            <Card title="Recordings">
              {recordings.length === 0 && <Empty>Every run is recorded here.</Empty>}
              <List variant="plain">
                {recordings.map((item) => (
                  <List.Item
                    key={item.run_id}
                    interactive
                    selected={replay?.run_id === item.run_id}
                    onSelect={() =>
                      void attempt("replay", async () => {
                        setReplay(await api(connection, `/v1/replay/${item.run_id}`));
                      })
                    }
                    trailing={<span className="sub">{count(item.events, "event")}</span>}
                  >
                    {new Date(item.modified_unix * 1000).toLocaleString()}
                  </List.Item>
                ))}
              </List>
            </Card>
            <Card title="What happened">
              {!replay && <Empty>Choose a recording.</Empty>}
              <div className="events">
                {replay?.events.map((event, index) => (
                  <div key={index} className="event">
                    <span>{sentence(String(event.type ?? "event").replace(/^tv\./, ""))}</span>
                    <code>{eventDetail(event)}</code>
                  </div>
                ))}
              </div>
            </Card>
          </section>
        )}

        {screen === "metrics" && (
          <section className="page">
            <div className="stats">
              <StatCard label="Runs" value={number.format(totals?.runs ?? 0)} />
              <StatCard label="Tokens read" value={number.format(totals?.input_tokens ?? 0)} />
              <StatCard label="Tokens written" value={number.format(totals?.output_tokens ?? 0)} />
              <StatCard label="Cost" value={`$${(totals?.cost_usd ?? 0).toFixed(4)}`} />
            </div>
            <Card title="By model">
              <Table>
                <Table.Header>
                  <Table.Row>
                    <Table.Head>Model</Table.Head>
                    <Table.Head>Provider</Table.Head>
                    <Table.Head align="end">Runs</Table.Head>
                    <Table.Head align="end">Read</Table.Head>
                    <Table.Head align="end">Written</Table.Head>
                    <Table.Head align="end">Cost</Table.Head>
                  </Table.Row>
                </Table.Header>
                <Table.Body>
                  {(metrics?.models ?? []).map((row) => (
                    <Table.Row key={`${row.provider}/${row.model}`}>
                      <Table.Cell>{row.model}</Table.Cell>
                      <Table.Cell>{row.provider}</Table.Cell>
                      <Table.Cell align="end">{number.format(row.runs)}</Table.Cell>
                      <Table.Cell align="end">{number.format(row.input_tokens)}</Table.Cell>
                      <Table.Cell align="end">{number.format(row.output_tokens)}</Table.Cell>
                      <Table.Cell align="end">${row.cost_usd.toFixed(4)}</Table.Cell>
                    </Table.Row>
                  ))}
                </Table.Body>
              </Table>
              {(metrics?.models ?? []).length === 0 && <Empty>No runs yet.</Empty>}
            </Card>
          </section>
        )}

        {screen === "providers" && (
          <section className="page">
            <Card
              title="Your providers"
             
              actions={
                <Button
                  size="sm"
                  variant="secondary"
                  loading={working === "discover"}
                  onClick={() => void discoverModels()}
                >
                  Find models
                </Button>
              }
            >
              <Table>
                <Table.Header>
                  <Table.Row>
                    <Table.Head>Name</Table.Head>
                    <Table.Head>Address</Table.Head>
                    <Table.Head>Key</Table.Head>
                    <Table.Head align="end">Models</Table.Head>
                    <Table.Head>Status</Table.Head>
                  </Table.Row>
                </Table.Header>
                <Table.Body>
                  {providers.providers.map((item) => (
                    <Table.Row key={item.name}>
                      <Table.Cell>{item.name}</Table.Cell>
                      <Table.Cell>{item.base_url}</Table.Cell>
                      <Table.Cell>
                        {item.api_key_env && item.kind !== "ollama"
                          ? `${item.api_key_env}${item.key_present ? "" : " (not set)"}`
                          : "Not needed"}
                      </Table.Cell>
                      <Table.Cell align="end">{item.model_count}</Table.Cell>
                      <Table.Cell>
                        <Badge size="sm" variant={item.enabled ? "success" : "neutral"}>
                          {item.enabled ? "On" : "Off"}
                        </Badge>
                      </Table.Cell>
                    </Table.Row>
                  ))}
                </Table.Body>
              </Table>
              {providers.providers.length === 0 && <Empty>Add a provider below to get models.</Empty>}
            </Card>
            <Card
              title="Add a provider"
              description="Ollama, LM Studio and vLLM run on this computer and need no key."
              footer={
                <Button
                  size="sm"
                  loading={working === "provider"}
                  disabled={!providerDraft.preset && !providerDraft.name.trim()}
                  onClick={() => void saveProvider()}
                >
                  Save provider
                </Button>
              }
            >
              <div className="form">
                <FormField label="Provider">
                  <Select
                    value={providerDraft.preset}
                    onValueChange={(id) => {
                      const preset = providers.presets.find((item) => item.id === id);
                      setProviderDraft((now) => ({
                        ...EMPTY_PROVIDER,
                        preset: id,
                        name: preset?.id ?? "",
                        base_url: preset?.base_url ?? "",
                        api_key_env: preset?.api_key_env ?? "",
                        model: now.model,
                      }));
                    }}
                    options={[
                      { value: "", label: "Another provider" },
                      ...providers.presets.map((item) => ({ value: item.id, label: item.name })),
                    ]}
                  />
                </FormField>
                <FormField label="Name">
                  <Input {...providerForm("name")} placeholder="openrouter" />
                </FormField>
                <FormField label="Address">
                  <Input {...providerForm("base_url")} placeholder="https://openrouter.ai/api/v1" />
                </FormField>
                <FormField label="Environment variable with the key">
                  <Input {...providerForm("api_key_env")} placeholder="OPENROUTER_API_KEY" />
                </FormField>
                <FormField
                  label="Or store a key"
                  description="Saved encrypted. The agent must be started with TV_MASTER_KEY set."
                >
                  <PasswordInput {...providerForm("api_key")} autoComplete="off" />
                </FormField>
                <FormField label="First model" description="Leave empty to use Find models.">
                  <Input {...providerForm("model")} />
                </FormField>
              </div>
            </Card>
          </section>
        )}

        {screen === "routing" && (
          <section className="page">
            <Card
              title="Model for each kind of work"
              description="Agents use these unless they have their own model below."
             
            >
              <Table>
                <Table.Header>
                  <Table.Row>
                    <Table.Head>Work</Table.Head>
                    <Table.Head>Model</Table.Head>
                    <Table.Head>In use now</Table.Head>
                  </Table.Row>
                </Table.Header>
                <Table.Body>
                  {(roles?.known_roles ?? []).map((role) => (
                    <Table.Row key={role}>
                      <Table.Cell>{sentence(role)}</Table.Cell>
                      <Table.Cell>
                        <Select
                          size="sm"
                          aria-label={`Model for ${role}`}
                          value={roles?.roles[role] ?? ""}
                          onValueChange={(value) =>
                            void setBinding(`/v1/roles/${role}`, { model: value || null })
                          }
                          options={[{ value: "", label: "Automatic" }, ...modelOptions]}
                        />
                      </Table.Cell>
                      <Table.Cell>{roles?.effective[role] ?? "Chosen per task"}</Table.Cell>
                    </Table.Row>
                  ))}
                </Table.Body>
              </Table>
            </Card>
            <Card title="Model for each agent">
              <Table>
                <Table.Header>
                  <Table.Row>
                    <Table.Head>Agent</Table.Head>
                    <Table.Head>Kind of work</Table.Head>
                    <Table.Head>Model</Table.Head>
                  </Table.Row>
                </Table.Header>
                <Table.Body>
                  {Object.entries(roles?.profiles ?? {})
                    .sort(([left], [right]) => left.localeCompare(right))
                    .map(([name, info]) => (
                      <Table.Row key={name}>
                        <Table.Cell>{sentence(name)}</Table.Cell>
                        <Table.Cell>
                          <Select
                            size="sm"
                            aria-label={`Kind of work for ${name}`}
                            value={info.role ?? ""}
                            onValueChange={(role) =>
                              void setBinding(`/v1/agents/${name}/model`, {
                                model: info.model ?? null,
                                role,
                              })
                            }
                            options={[
                              { value: "", label: "Automatic" },
                              ...(roles?.known_roles ?? []).map((role) => ({
                                value: role,
                                label: sentence(role),
                              })),
                            ]}
                          />
                        </Table.Cell>
                        <Table.Cell>
                          <Select
                            size="sm"
                            aria-label={`Model for ${name}`}
                            value={info.model ?? ""}
                            onValueChange={(value) =>
                              void setBinding(`/v1/agents/${name}/model`, { model: value || null })
                            }
                            options={[{ value: "", label: "Automatic" }, ...modelOptions]}
                          />
                        </Table.Cell>
                      </Table.Row>
                    ))}
                </Table.Body>
              </Table>
            </Card>
          </section>
        )}

        {screen === "tools" && (
          <section className="page">
            <Card title={`${tools.length} built-in tools`}>
              <List variant="divided">
                {tools.map((tool) => (
                  <List.Item key={tool.name}>
                    <strong>{tool.name}</strong>
                    <span className="sub">{tool.description}</span>
                  </List.Item>
                ))}
              </List>
            </Card>
          </section>
        )}

        {screen === "catalog" && (
          <section className="page columns">
            <Card title="Agents">
              <List variant="plain">
                {profileNames.map((name) => (
                  <List.Item
                    key={name}
                    trailing={<span className="sub">{agents[name].tools?.length ?? 0} tools</span>}
                  >
                    {sentence(name)}
                  </List.Item>
                ))}
              </List>
            </Card>
            <Card title="Skills">
              {skills.length === 0 && <Empty>No skills installed.</Empty>}
              <List variant="plain">
                {skills.map((skill) => (
                  <List.Item key={skill.name}>
                    <strong>{skill.name}</strong>
                    <span className="sub clamp">{skill.description}</span>
                  </List.Item>
                ))}
              </List>
            </Card>
            <Card title="MCP servers">
              {mcpServers.length === 0 && <Empty>None added.</Empty>}
              <List variant="plain">
                {mcpServers.map((server) => (
                  <List.Item
                    key={server.name}
                    trailing={
                      <Badge size="sm" variant={server.enabled ? "success" : "neutral"}>
                        {server.enabled ? "On" : "Off"}
                      </Badge>
                    }
                  >
                    <strong>{server.name}</strong>
                    <span className="sub">{server.command || server.url}</span>
                  </List.Item>
                ))}
              </List>
            </Card>
            <Card
              title="Memory"
              actions={
                <SearchInput
                  size="sm"
                  aria-label="Search memory"
                  placeholder="Search"
                  value={memoryQuery}
                  onValueChange={setMemoryQuery}
                  onKeyDown={(event) => {
                    if (event.key !== "Enter") return;
                    void attempt("memory", async () => {
                      const query = new URLSearchParams({ limit: "50" });
                      if (memoryQuery.trim()) query.set("query", memoryQuery.trim());
                      setMemory(
                        (await api<{ memory: MemoryRecord[] }>(connection, `/v1/memory?${query}`))
                          .memory,
                      );
                    });
                  }}
                />
              }
            >
              {memory.length === 0 && <Empty>Nothing remembered yet.</Empty>}
              <List variant="plain">
                {memory.map((record) => (
                  <List.Item key={record.id} trailing={<Badge size="sm">{sentence(record.kind)}</Badge>}>
                    {record.content}
                  </List.Item>
                ))}
              </List>
            </Card>
          </section>
        )}

        {screen === "settings" && (
          <section className="page narrow">
            <Card
              title="Connection"
              description={
                <>
                  Start the agent with <code>tv serve</code>. This app only talks to the agent on this
                  computer.
                </>
              }
              footer={
                <Button size="sm" loading={working === "connect"} onClick={() => void connect()}>
                  Connect
                </Button>
              }
            >
              <div className="form one">
                <FormField label="Address">
                  <Input
                    value={settings.base}
                    onValueChange={(base) => setSettings({ ...settings, base })}
                  />
                </FormField>
                <FormField label="Token" description="In server.token, in the agent's data folder.">
                  <PasswordInput
                    autoComplete="off"
                    value={settings.token}
                    onValueChange={(token) => setSettings({ ...settings, token })}
                  />
                </FormField>
              </div>
            </Card>
            {status && (
              <Card title="Agent">
                <DescriptionList
                  items={[
                    { term: "Version", description: status.version },
                    { term: "Address", description: connection.base },
                    {
                      term: "File changes",
                      description: status.allow_writes ? "Allowed, after you approve" : "Read-only",
                    },
                  ]}
                />
              </Card>
            )}
            <Card
              title="Recent projects"
              actions={
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={!recentProjects.length && !workspace}
                  onClick={() => {
                    localStorage.removeItem(PROJECTS_KEY);
                    setRecentProjects([]);
                    setWorkspace("");
                  }}
                >
                  Clear list
                </Button>
              }
            >
              <Empty>
                {recentProjects.length
                  ? recentProjects.map(baseName).join(", ")
                  : "The list is empty."}
              </Empty>
            </Card>
          </section>
        )}
      </main>

      <Modal
        open={approvals.length > 0}
        title="The agent asks for permission"
        role="alertdialog"
        closeOnOverlayClick={false}
        closeOnEscape={false}
        showClose={false}
      >
        <div className="approvals">
          {approvals.map(({ id, request }) => (
            <div key={id} className="approval">
              <div className="run-facts">
                <strong>{sentence(request.tool)}</strong>
                {request.risk !== "normal" && (
                  <Badge size="sm" variant={request.risk === "destructive" ? "danger" : "warning"}>
                    {request.risk === "destructive" ? "Can destroy data" : "Check carefully"}
                  </Badge>
                )}
              </div>
              <pre className="output">{request.command || request.path || request.summary}</pre>
              <div className="actions">
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={working === id}
                  onClick={() => void answerApproval(id, false)}
                >
                  Deny
                </Button>
                <Button
                  size="sm"
                  disabled={working === id}
                  onClick={() => void answerApproval(id, true)}
                >
                  Allow
                </Button>
              </div>
            </div>
          ))}
        </div>
      </Modal>
    </div>
  );
}

function eventDetail(event: ReplayEvent): string {
  const { event: detail = event } = (event.payload ?? {}) as { event?: Record<string, unknown> };
  const text = Object.entries(detail)
    .filter(([key]) => !["seq", "timestamp", "type", "id"].includes(key))
    .map(([key, value]) => `${key}: ${typeof value === "string" ? value : JSON.stringify(value)}`)
    .join("\n");
  return text.length > 400 ? `${text.slice(0, 400)}…` : text;
}

function lastTask(session: Session): string {
  const message = [...session.messages].reverse().find((item) => item.role === "user");
  const text = (message?.content ?? "").replace(/\s+/g, " ").trim();
  if (!text) return "Untitled session";
  return text.length > 90 ? `${text.slice(0, 90)}…` : text;
}
