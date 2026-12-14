import { useCallback, useEffect, useMemo, useRef, useState } from "react";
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
  type ReplayEvent,
  type ReplayRecording,
  type RunReport,
  type Session,
  type StreamEvent,
  type ToolDefinition,
} from "./api";

type Screen =
  | "home"
  | "chat"
  | "sessions"
  | "plan"
  | "changes"
  | "replay"
  | "metrics"
  | "tools"
  | "catalog"
  | "settings";

const PROFILES = [
  "engineer",
  "architect",
  "reviewer",
  "debugger",
  "tester",
  "security",
  "researcher",
  "explorer",
  "docs",
  "planner",
  "coder",
  "fast",
];

const SCREENS: { id: Screen; label: string; key: string }[] = [
  { id: "home", label: "Overview", key: "1" },
  { id: "chat", label: "Workspace", key: "2" },
  { id: "sessions", label: "Sessions", key: "3" },
  { id: "plan", label: "Plan & tasks", key: "4" },
  { id: "changes", label: "Changes", key: "5" },
  { id: "replay", label: "Replay", key: "8" },
  { id: "metrics", label: "Usage", key: "6" },
  { id: "tools", label: "Tools", key: "7" },
  { id: "catalog", label: "Catalog", key: "9" },
  { id: "settings", label: "Settings", key: "," },
];

function errorText(error: unknown): string {
  if (error instanceof ApiError) return `${error.status}: ${error.message}`;
  if (error instanceof Error) return error.message;
  return String(error);
}

function Markdownish({ text }: { text: string }) {
  return <pre className="answer">{text}</pre>;
}

function StatusBadge({ value }: { value: string }) {
  const tone =
    value === "completed"
      ? "ok"
      : value === "running" || value === "interrupted"
        ? "warn"
        : value === "failed" || value === "cancelled"
          ? "bad"
          : "muted";
  return <span className={`badge ${tone}`}>{value}</span>;
}

export default function App() {
  const [connection, setConnection] = useState<Connection>(loadConnection);
  const [screen, setScreen] = useState<Screen>("home");
  const [status, setStatus] = useState<AgentStatus | null>(null);
  const [sessions, setSessions] = useState<Session[]>([]);
  const [plans, setPlans] = useState<Plan[]>([]);
  const [metrics, setMetrics] = useState<Metrics | null>(null);
  const [tools, setTools] = useState<ToolDefinition[]>([]);
  const [profiles, setProfiles] = useState<string[]>(PROFILES);
  const [agentInfo, setAgentInfo] = useState<Record<string, { mode?: string; model?: string | null; tools?: string[] }>>({});
  const [skills, setSkills] = useState<{ name: string; description: string; path: string; source?: string }[]>([]);
  const [mcpServers, setMcpServers] = useState<{ name: string; transport: string; enabled: boolean; command?: string | null; url?: string | null }[]>([]);
  const [memoryRecords, setMemoryRecords] = useState<{ id: string; kind: string; content: string; confidence: number; source: string }[]>([]);
  const [memoryQuery, setMemoryQuery] = useState("");
  const [diff, setDiff] = useState("");
  const [changes, setChanges] = useState<ChangesResponse>({ run_id: null, changes: [] });
  const [approvals, setApprovals] = useState<ApprovalView[]>([]);
  const [recordings, setRecordings] = useState<ReplayRecording[]>([]);
  const [replayEvents, setReplayEvents] = useState<ReplayEvent[]>([]);
  const [replayRun, setReplayRun] = useState("");
  const [workspace, setWorkspace] = useState("");
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [sessionFilter, setSessionFilter] = useState("");
  const [selectedSession, setSelectedSession] = useState<Session | null>(null);
  const [selectedPlan, setSelectedPlan] = useState<Plan | null>(null);
  const [task, setTask] = useState("");
  const [profile, setProfile] = useState("engineer");
  const [mode, setMode] = useState("autonomous");
  const [model, setModel] = useState("");
  const [run, setRun] = useState<RunReport | null>(null);
  const [live, setLive] = useState<{ deltas: string; tools: string[] }>({
    deltas: "",
    tools: [],
  });
  const [settings, setSettings] = useState(connection);
  const abort = useRef<AbortController | null>(null);

  const connect = useCallback(
    async (next: Connection) => {
      try {
        const result = await api<AgentStatus>(next, "/v1/status");
        setConnection(next);
        saveConnection(next);
        setStatus(result);
        setProfile(result.default_profile);
        setError("");
        return true;
      } catch (caught) {
        setStatus(null);
        setError(errorText(caught));
        return false;
      }
    },
    [],
  );

  const refresh = useCallback(async () => {
    try {
      const [nextStatus, nextSessions, nextPlans, nextMetrics, nextTools, nextAgents, nextSkills, nextMcp, nextMemory] =
        await Promise.all([
          api<AgentStatus>(connection, "/v1/status"),
          api<{ sessions: Session[] }>(connection, "/v1/sessions?limit=30"),
          api<{ plans: Plan[] }>(connection, "/v1/plans?limit=30"),
          api<Metrics>(connection, "/v1/metrics"),
          api<{ tools: ToolDefinition[] }>(connection, "/v1/tools"),
          api<{ agents: Record<string, { mode?: string; model?: string | null; tools?: string[] }> }>(connection, "/v1/agents"),
          api<{ skills: { name: string; description: string; path: string; source?: string }[] }>(connection, "/v1/skills"),
          api<{ servers: { name: string; transport: string; enabled: boolean; command?: string | null; url?: string | null }[] }>(connection, "/v1/mcp"),
          api<{ memory: { id: string; kind: string; content: string; confidence: number; source: string }[] }>(connection, "/v1/memory?limit=30"),
        ]);
      setStatus(nextStatus);
      setSessions(nextSessions.sessions);
      setPlans(nextPlans.plans);
      setMetrics(nextMetrics);
      setTools(nextTools.tools);
      const agentNames = Object.keys(nextAgents.agents);
      if (agentNames.length > 0) {
        setProfiles(agentNames.sort());
      }
      setAgentInfo(nextAgents.agents);
      setSkills(nextSkills.skills);
      setMcpServers(nextMcp.servers);
      setMemoryRecords(nextMemory.memory);
      setError("");
    } catch (caught) {
      setError(errorText(caught));
    }
  }, [connection]);

  useEffect(() => {
    void (async () => {
      const ok = await connect(connection);
      if (ok) await refresh();
    })();
  }, [connect, connection, refresh]);

  const loadDiff = useCallback(async () => {
    setBusy(true);
    try {
      const query = workspace ? `?workspace=${encodeURIComponent(workspace)}` : "";
      const [result, nextChanges] = await Promise.all([
        api<{ diff: string; workspace: string }>(connection, `/v1/diff${query}`),
        api<ChangesResponse>(
          connection,
          `/v1/changes${workspace ? `?workspace=${encodeURIComponent(workspace)}` : ""}`,
        ),
      ]);
      setDiff(result.diff);
      setWorkspace(result.workspace);
      setChanges(nextChanges);
      setError("");
    } catch (caught) {
      setError(errorText(caught));
    } finally {
      setBusy(false);
    }
  }, [connection, workspace]);

  const searchSessions = useCallback(async () => {
    try {
      const query = sessionFilter.trim()
        ? `?query=${encodeURIComponent(sessionFilter.trim())}&limit=30`
        : "?limit=30";
      const result = await api<{ sessions: Session[] }>(
        connection,
        `/v1/sessions${query}`,
      );
      setSessions(result.sessions);
    } catch (caught) {
      setError(errorText(caught));
    }
  }, [connection, sessionFilter]);

  const openSession = useCallback(
    async (id: string) => {
      try {
        const session = await api<Session>(connection, `/v1/sessions/${id}`);
        setSelectedSession(session);
        setScreen("sessions");
      } catch (caught) {
        setError(errorText(caught));
      }
    },
    [connection],
  );

  const startRun = useCallback(async () => {
    if (!task.trim() || busy) return;
    setBusy(true);
    setError("");
    setNotice("");
    setRun(null);
    setLive({ deltas: "", tools: [] });
    const controller = new AbortController();
    abort.current = controller;
    const approvalPoll = window.setInterval(() => {
      void api<{ approvals: ApprovalView[] }>(connection, "/v1/approvals")
        .then((result) => setApprovals(result.approvals))
        .catch(() => undefined);
    }, 1000);
    const body = {
      task: task.trim(),
      profile,
      mode,
      ...(model ? { model } : {}),
      ...(selectedSession ? { session_id: selectedSession.id } : {}),
      ...(workspace.trim() ? { workspace: workspace.trim() } : {}),
    };
    try {
      await streamRun(
        connection,
        body,
        (event, data) => {
          if (event === "stream") {
            const streamEvent = data as StreamEvent;
            if (streamEvent.type === "delta") {
              setLive((current) => ({
                ...current,
                deltas: current.deltas + String(streamEvent.content ?? ""),
              }));
            } else if (streamEvent.type === "tool_call") {
              setLive((current) => ({
                ...current,
                tools: [...current.tools, String(streamEvent.name)],
              }));
            }
          } else if (event === "report") {
            const report = data as RunReport;
            setRun(report);
            setNotice(
              `run ${report.status} · ${report.iterations} iterations · ${report.tool_calls} tool calls`,
            );
          } else if (event === "error") {
            setError(String((data as { error?: string }).error || "run failed"));
          }
        },
        controller.signal,
      );
      await refresh();
    } catch (caught) {
      if (!(caught instanceof DOMException && caught.name === "AbortError")) {
        try {
          const report = await api<RunReport>(connection, "/v1/run", {
            method: "POST",
            body: JSON.stringify(body),
          });
          setRun(report);
        } catch (fallback) {
          setError(errorText(fallback));
        }
      }
    } finally {
      window.clearInterval(approvalPoll);
      setApprovals([]);
      setBusy(false);
      abort.current = null;
    }
  }, [busy, connection, mode, model, profile, refresh, selectedSession, task]);

  const searchMemory = useCallback(async () => {
    try {
      const suffix = memoryQuery.trim()
        ? `?query=${encodeURIComponent(memoryQuery.trim())}&limit=50`
        : "?limit=30";
      const result = await api<{ memory: { id: string; kind: string; content: string; confidence: number; source: string }[] }>(
        connection,
        `/v1/memory${suffix}`,
      );
      setMemoryRecords(result.memory);
    } catch (caught) {
      setError(errorText(caught));
    }
  }, [connection, memoryQuery]);

  const loadReplay = useCallback(async () => {
    try {
      const list = await api<{ recordings: ReplayRecording[] }>(connection, "/v1/replay");
      setRecordings(list.recordings);
    } catch (caught) {
      setError(errorText(caught));
    }
  }, [connection]);

  const openReplay = useCallback(
    async (runId: string) => {
      try {
        const detail = await api<{ run_id: string; events: ReplayEvent[] }>(
          connection,
          `/v1/replay/${runId}`,
        );
        setReplayRun(detail.run_id);
        setReplayEvents(detail.events);
      } catch (caught) {
        setError(errorText(caught));
      }
    },
    [connection],
  );


  useEffect(() => {
    if (screen === "replay") {
      void loadReplay();
    }
  }, [loadReplay, screen]);

  const resolveApproval = useCallback(
    async (id: string, approved: boolean) => {
      try {
        await api(connection, `/v1/approvals/${id}`, {
          method: "POST",
          body: JSON.stringify({ approved }),
        });
        setApprovals((current) => current.filter((item) => item.id !== id));
      } catch (caught) {
        setError(errorText(caught));
      }
    },
    [connection],
  );

  const undoLatest = useCallback(async () => {
    if (!changes.run_id) return;
    const workspacePath = workspace || changes.changes[0]?.path?.replace(/[\\/][^\\/]+$/, "");
    if (!workspacePath) {
      setError("set the workspace path before undoing");
      return;
    }
    if (!window.confirm(`Restore ${changes.changes.length} file(s) from run ${changes.run_id}?`)) {
      return;
    }
    try {
      await api(connection, "/v1/undo", {
        method: "POST",
        body: JSON.stringify({
          run_id: changes.run_id,
          workspace: workspacePath,
          confirm: true,
        }),
      });
      await loadDiff();
      setNotice(`undo applied for ${changes.run_id}`);
    } catch (caught) {
      setError(errorText(caught));
    }
  }, [changes, connection, loadDiff, workspace]);

  const models = status?.models ?? [];
  const visibleSessions = useMemo(() => sessions, [sessions]);
  const activePlan = selectedPlan ?? plans[0] ?? null;

  return (
    <div className="shell">
      <aside className="rail">
        <div className="brand">
          <span className="brand-mark">TV</span>
          <div>
            <strong>TechVerse</strong>
            <small>engineering agent</small>
          </div>
        </div>
        <nav>
          {SCREENS.map((item) => (
            <button
              key={item.id}
              className={screen === item.id ? "nav active" : "nav"}
              onClick={() => setScreen(item.id)}
            >
              <span>{item.label}</span>
              <kbd>{item.key}</kbd>
            </button>
          ))}
        </nav>
        <div className="rail-foot">
          <span className={status ? "dot ok" : "dot bad"} />
          <span>{status ? `v${status.version}` : "offline"}</span>
          <button className="link" onClick={() => setScreen("settings")}>
            connection
          </button>
          <button className="link" onClick={() => void refresh()}>
            refresh
          </button>
        </div>
      </aside>

      <main className="main">
        <header className="topbar">
          <div>
            <h1>{SCREENS.find((item) => item.id === screen)?.label}</h1>
            <p className="muted">
              {status
                ? `${status.models.length} models · ${status.providers.length} providers · ${status.default_profile}`
                : "not connected to the local agent API"}
            </p>
          </div>
          <div className="top-actions">
            {busy && <span className="pulse">working…</span>}
            {error && <span className="error-inline">{error}</span>}
            {notice && <span className="muted">{notice}</span>}
            <input
              className="workspace"
              placeholder="workspace path (default: server cwd)"
              value={workspace}
              onChange={(event) => setWorkspace(event.target.value)}
            />
          </div>
        </header>

        {screen === "home" && (
          <section className="grid">
            <div className="card span2">
              <h2>Runtime</h2>
              <div className="facts">
                <div>
                  <span>models</span>
                  <strong>{models.length}</strong>
                </div>
                <div>
                  <span>sessions</span>
                  <strong>{sessions.length}</strong>
                </div>
                <div>
                  <span>plans</span>
                  <strong>{plans.length}</strong>
                </div>
                <div>
                  <span>runs</span>
                  <strong>{metrics?.summary?.runs ?? 0}</strong>
                </div>
                <div>
                  <span>tokens</span>
                  <strong>
                    {metrics?.summary
                      ? `${metrics.summary.input_tokens + metrics.summary.output_tokens}`
                      : "—"}
                  </strong>
                </div>
              </div>
            </div>
            <div className="card">
              <h2>Active plan</h2>
              {activePlan ? (
                <>
                  <p>{activePlan.goal}</p>
                  <p className="muted">
                    {activePlan.tasks.filter((t) => t.status === "completed").length}/
                    {activePlan.tasks.length} tasks · rev {activePlan.revision}
                  </p>
                  <button className="primary" onClick={() => setScreen("plan")}>
                    open tasks
                  </button>
                </>
              ) : (
                <p className="muted">No durable plan yet.</p>
              )}
            </div>
            <div className="card">
              <h2>Integrations</h2>
              <ul className="list">
                {(status?.integrations ?? []).map((item) => (
                  <li key={item.name}>
                    <span className={item.available ? "dot ok" : "dot bad"} />
                    <span>{item.name}</span>
                    <span className="muted">{item.available ? "ready" : item.detail}</span>
                  </li>
                ))}
              </ul>
            </div>
            <div className="card">
              <h2>Models</h2>
              <ul className="list">
                {models.slice(0, 8).map((item) => (
                  <li key={`${item.provider}/${item.id}`}>
                    <span>{item.id}</span>
                    <span className="muted">
                      {item.provider} · {item.local ? "local" : "cloud"} ·{" "}
                      {Math.round(item.context_window / 1000)}k
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          </section>
        )}

        {screen === "chat" && (
          <section className="workspace-grid">
            <div className="chat-pane">
              <div className="transcript">
                {selectedSession && !run && (
                  <div className="session-note">
                    continuing session {selectedSession.id.slice(0, 8)} ·{" "}
                    <button className="link" onClick={() => setSelectedSession(null)}>
                      new session
                    </button>
                  </div>
                )}
                {run ? (
                  <>
                    <article className="msg assistant">
                      <header>
                        agent · {run.provider}/{run.model}{" "}
                        <StatusBadge value={run.status} />
                      </header>
                      <Markdownish text={run.answer || "(empty answer)"} />
                      {run.warnings.length > 0 && (
                        <ul className="warn-list">
                          {run.warnings.map((warning) => (
                            <li key={warning}>{warning}</li>
                          ))}
                        </ul>
                      )}
                      {run.verification.length > 0 && (
                        <div className="verify">
                          {run.verification.map((item) => (
                            <div key={item.command}>
                              <span className={item.success ? "dot ok" : "dot bad"} />
                              <code>{item.command}</code>
                              {!item.success && <pre>{item.output}</pre>}
                            </div>
                          ))}
                        </div>
                      )}
                    </article>
                  </>
                ) : live.deltas ? (
                  <article className="msg assistant">
                    <header>agent · streaming</header>
                    <Markdownish text={live.deltas} />
                  </article>
                ) : (
                  <div className="empty">
                    <h2>Engineering workspace</h2>
                    <p className="muted">
                      Describe a task. The agent inspects, plans, edits and verifies
                      through the same runtime as the CLI and TUI.
                    </p>
                  </div>
                )}
                {live.tools.length > 0 && (
                  <div className="tool-strip">
                    {live.tools.map((name, index) => (
                      <span key={`${name}-${index}`}>{name}</span>
                    ))}
                  </div>
                )}
              </div>
              <div className="composer">
                <textarea
                  value={task}
                  onChange={(event) => setTask(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                      event.preventDefault();
                      void startRun();
                    }
                  }}
                  placeholder="Implement the upgrade, fix the failure, or ask for a review…"
                />
                <div className="composer-row">
                  <select value={profile} onChange={(event) => setProfile(event.target.value)}>
                    {(profiles.length > 0 ? profiles : PROFILES).map((name) => (
                      <option key={name} value={name}>
                        {name}
                      </option>
                    ))}
                  </select>
                  <select value={mode} onChange={(event) => setMode(event.target.value)}>
                    <option value="autonomous">build</option>
                    <option value="plan">plan</option>
                    <option value="review">review</option>
                    <option value="research">research</option>
                    <option value="local-efficient">local-efficient</option>
                  </select>
                  <select value={model} onChange={(event) => setModel(event.target.value)}>
                    <option value="">auto routing</option>
                    {models.map((item) => (
                      <option key={`${item.provider}/${item.id}`} value={`${item.provider}/${item.id}`}>
                        {item.provider}/{item.id}
                      </option>
                    ))}
                  </select>
                  <button
                    className="primary"
                    disabled={busy || !task.trim()}
                    onClick={() => void startRun()}
                  >
                    {busy ? "running…" : "run ⌘↵"}
                  </button>
                  {busy && (
                    <button
                      className="danger"
                      onClick={() => abort.current?.abort()}
                    >
                      cancel
                    </button>
                  )}
                </div>
              </div>
            </div>
            <aside className="inspector">
              <h3>Run</h3>
              <dl>
                <dt>status</dt>
                <dd>{run?.status ?? (busy ? "running" : "idle")}</dd>
                <dt>states</dt>
                <dd>{run?.states.join(" → ") || "—"}</dd>
                <dt>iterations</dt>
                <dd>{run?.iterations ?? 0}</dd>
                <dt>tools</dt>
                <dd>{run?.tool_calls ?? 0}</dd>
                <dt>context</dt>
                <dd>
                  {run ? `${run.context.used_tokens}/${run.context.budget_tokens}` : "—"}
                </dd>
                <dt>tokens</dt>
                <dd>
                  {run ? `${run.usage.input_tokens} in / ${run.usage.output_tokens} out` : "—"}
                </dd>
              </dl>
              {run?.tool_names.length ? (
                <>
                  <h3>Tool calls</h3>
                  <ul className="list tight">
                    {run.tool_names.map((name, index) => (
                      <li key={`${name}-${index}`}>{name}</li>
                    ))}
                  </ul>
                </>
              ) : null}
            </aside>
          </section>
        )}

        {screen === "sessions" && (
          <section className="split">
            <div className="card list-card">
              <div className="card-head">
                <h2>Sessions</h2>
                <div className="inline">
                  <input
                    placeholder="search transcripts"
                    value={sessionFilter}
                    onChange={(event) => setSessionFilter(event.target.value)}
                  />
                  <button onClick={() => void searchSessions()}>search</button>
                </div>
              </div>
              <ul className="list selectable">
                {visibleSessions.map((session) => (
                  <li
                    key={session.id}
                    className={selectedSession?.id === session.id ? "selected" : ""}
                    onClick={() => void openSession(session.id)}
                  >
                    <code>{session.id.slice(0, 8)}</code>
                    <StatusBadge value={session.status} />
                    <span className="muted">{session.profile}</span>
                    <span>{lastUserTask(session)}</span>
                  </li>
                ))}
                {visibleSessions.length === 0 && (
                  <li className="muted">No sessions for this workspace.</li>
                )}
              </ul>
            </div>
            <div className="card transcript-card">
              <div className="card-head">
                <h2>{selectedSession ? `Transcript ${selectedSession.id.slice(0, 8)}` : "Transcript"}</h2>
                {selectedSession && (
                  <button
                    className="primary"
                    onClick={() => {
                      setScreen("chat");
                    }}
                  >
                    continue in workspace
                  </button>
                )}
              </div>
              {selectedSession ? (
                <div className="transcript scroll">
                  {selectedSession.messages.map((message, index) => (
                    <article key={index} className={`msg ${message.role}`}>
                      <header>{message.role}</header>
                      <pre className="answer">{message.content}</pre>
                    </article>
                  ))}
                </div>
              ) : (
                <p className="muted">Select a session.</p>
              )}
            </div>
          </section>
        )}

        {screen === "plan" && (
          <section className="split">
            <div className="card list-card">
              <h2>Plans</h2>
              <ul className="list selectable">
                {plans.map((plan) => (
                  <li
                    key={plan.id}
                    className={activePlan?.id === plan.id ? "selected" : ""}
                    onClick={() => setSelectedPlan(plan)}
                  >
                    <StatusBadge value={plan.status} />
                    <span>{plan.goal}</span>
                    <span className="muted">rev {plan.revision}</span>
                  </li>
                ))}
                {plans.length === 0 && <li className="muted">No durable plans.</li>}
              </ul>
            </div>
            <div className="card">
              {activePlan ? (
                <>
                  <div className="card-head">
                    <h2>{activePlan.goal}</h2>
                    <button
                      className="link"
                      onClick={() => void navigator.clipboard.writeText(activePlan.id)}
                    >
                      copy id
                    </button>
                  </div>
                  <p className="muted">
                    {activePlan.status} · revision {activePlan.revision} · session{" "}
                    {activePlan.session_id.slice(0, 8)}
                  </p>
                  <ol className="tasks">
                    {activePlan.tasks.map((item) => (
                      <li key={item.id} className={item.status}>
                        <StatusBadge value={item.status} />
                        <div>
                          <strong>{item.title}</strong>
                          {item.description && <p>{item.description}</p>}
                          {item.acceptance.length > 0 && (
                            <ul className="acceptance">
                              {item.acceptance.map((line) => (
                                <li key={line}>{line}</li>
                              ))}
                            </ul>
                          )}
                          {item.notes && <p className="muted">note: {item.notes}</p>}
                          <code>{item.id}</code>
                        </div>
                      </li>
                    ))}
                  </ol>
                </>
              ) : (
                <p className="muted">Select a plan.</p>
              )}
            </div>
          </section>
        )}

        {screen === "changes" && (
          <section className="grid">
            <div className="card span2">
              <div className="card-head">
                <h2>Working tree diff</h2>
                <div className="inline">
                  <button className="primary" onClick={() => void loadDiff()}>
                    refresh
                  </button>
                </div>
              </div>
              <p className="muted">
                Read-only view. Use the reviewer profile in the workspace for findings.
              </p>
              <pre className="diff scroll">{diff || "No diff loaded. Click refresh."}</pre>
            </div>
            <div className="card span2">
              <div className="card-head">
                <h2>Recorded file changes</h2>
                <div className="inline">
                  <span className="muted">
                    {changes.run_id ? `run ${changes.run_id.slice(0, 8)}` : "no run"}
                  </span>
                  <button
                    className="danger"
                    disabled={!changes.changes.length}
                    onClick={() => void undoLatest()}
                  >
                    undo run
                  </button>
                </div>
              </div>
              <p className="muted">
                File-tool writes are journaled with before-content. Undo refuses files
                that changed after the run. Shell and Git operations are not journaled.
              </p>
              <ul className="list">
                {changes.changes.map((change) => (
                  <li key={change.id}>
                    <code>{change.kind}</code>
                    <span>{change.path}</span>
                    <span className={change.before_exists ? "badge ok" : "badge warn"}>
                      {change.before_exists ? "restore" : "delete"}
                    </span>
                  </li>
                ))}
                {changes.changes.length === 0 && (
                  <li className="muted">No journaled file changes for this workspace.</li>
                )}
              </ul>
            </div>
          </section>
        )}

        {screen === "replay" && (
          <section className="split">
            <div className="card list-card">
              <div className="card-head">
                <h2>Local recordings</h2>
                <button onClick={() => void loadReplay()}>refresh</button>
              </div>
              <ul className="list selectable">
                {recordings.map((item) => (
                  <li
                    key={item.run_id}
                    className={replayRun === item.run_id ? "selected" : ""}
                    onClick={() => void openReplay(item.run_id)}
                  >
                    <code>{item.run_id.slice(0, 8)}</code>
                    <span>{new Date(item.modified_unix * 1000).toLocaleString()}</span>
                    <span className="muted">{item.events} events</span>
                  </li>
                ))}
                {recordings.length === 0 && (
                  <li className="muted">No local recordings yet.</li>
                )}
              </ul>
            </div>
            <div className="card transcript-card">
              <div className="card-head">
                <h2>{replayRun ? `Timeline ${replayRun.slice(0, 8)}` : "Timeline"}</h2>
                <span className="muted">{replayEvents.length} events</span>
              </div>
              <div className="timeline scroll">
                {replayEvents.map((event, index) => (
                  <div className="timeline-row" key={index}>
                    <span className="seq">{String(event.seq ?? index + 1).padStart(4, "0")}</span>
                    <span className="kind">{String(event.type ?? "event")}</span>
                    <code>{JSON.stringify(stripEvent(event))}</code>
                  </div>
                ))}
                {replayEvents.length === 0 && (
                  <p className="muted">Select a recording to inspect its event timeline.</p>
                )}
              </div>
            </div>
          </section>
        )}

        {screen === "metrics" && (
          <section className="grid">
            <div className="card span2">
              <h2>Totals</h2>
              <div className="facts">
                <div>
                  <span>runs</span>
                  <strong>{metrics?.summary?.runs ?? 0}</strong>
                </div>
                <div>
                  <span>input</span>
                  <strong>{metrics?.summary?.input_tokens ?? 0}</strong>
                </div>
                <div>
                  <span>output</span>
                  <strong>{metrics?.summary?.output_tokens ?? 0}</strong>
                </div>
                <div>
                  <span>cost</span>
                  <strong>${(metrics?.summary?.cost_usd ?? 0).toFixed(4)}</strong>
                </div>
                <div>
                  <span>schema</span>
                  <strong>v{metrics?.schema_version ?? "—"}</strong>
                </div>
              </div>
            </div>
            <div className="card span2">
              <h2>By model</h2>
              <table>
                <thead>
                  <tr>
                    <th>model</th>
                    <th>provider</th>
                    <th>runs</th>
                    <th>input</th>
                    <th>output</th>
                    <th>cost</th>
                  </tr>
                </thead>
                <tbody>
                  {(metrics?.models ?? []).map((row) => (
                    <tr key={`${row.provider}/${row.model}`}>
                      <td>{row.model}</td>
                      <td>{row.provider}</td>
                      <td>{row.runs}</td>
                      <td>{row.input_tokens}</td>
                      <td>{row.output_tokens}</td>
                      <td>${row.cost_usd.toFixed(4)}</td>
                    </tr>
                  ))}
                  {(metrics?.models ?? []).length === 0 && (
                    <tr>
                      <td colSpan={6} className="muted">
                        No recorded runs yet.
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </section>
        )}

        {screen === "catalog" && (
          <section className="grid">
            <div className="card">
              <h2>Agents</h2>
              <ul className="list">
                {profiles.map((name) => {
                  const info = agentInfo[name];
                  return (
                    <li key={name}>
                      <code>{name}</code>
                      <span className="muted">{info?.mode ?? "autonomous"}</span>
                      <span className="muted">{info?.tools?.length ?? 0} tools</span>
                    </li>
                  );
                })}
              </ul>
            </div>
            <div className="card">
              <h2>Skills</h2>
              <ul className="list">
                {skills.map((skill) => (
                  <li key={skill.name}>
                    <span>{skill.name}</span>
                    <span className="muted">{skill.description}</span>
                  </li>
                ))}
                {skills.length === 0 && <li className="muted">No skills installed.</li>}
              </ul>
            </div>
            <div className="card">
              <h2>MCP servers</h2>
              <ul className="list">
                {mcpServers.map((server) => (
                  <li key={server.name}>
                    <span className={server.enabled ? "dot ok" : "dot bad"} />
                    <span>{server.name}</span>
                    <span className="muted">
                      {server.transport}
                      {server.command ? ` · ${server.command}` : server.url ? ` · ${server.url}` : ""}
                    </span>
                  </li>
                ))}
                {mcpServers.length === 0 && (
                  <li className="muted">No MCP servers configured (plugins appear here).</li>
                )}
              </ul>
            </div>
            <div className="card span2">
              <div className="card-head">
                <h2>Memory</h2>
                <div className="inline">
                  <input
                    placeholder="search project memory"
                    value={memoryQuery}
                    onChange={(event) => setMemoryQuery(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") void searchMemory();
                    }}
                  />
                  <button onClick={() => void searchMemory()}>search</button>
                </div>
              </div>
              <ul className="list">
                {memoryRecords.map((record) => (
                  <li key={record.id}>
                    <span className="badge muted">{record.kind}</span>
                    <span>{record.content}</span>
                    <span className="muted">{record.confidence.toFixed(2)}</span>
                  </li>
                ))}
                {memoryRecords.length === 0 && <li className="muted">No memory records.</li>}
              </ul>
            </div>
          </section>
        )}

        {screen === "tools" && (
          <section className="grid">
            {tools.map((tool) => (
              <article key={tool.name} className="card">
                <h2>{tool.name}</h2>
                <p>{tool.description}</p>
                <details>
                  <summary>schema</summary>
                  <pre>{JSON.stringify(tool.parameters, null, 2)}</pre>
                </details>
              </article>
            ))}
          </section>
        )}

        {screen === "settings" && (
          <section className="card settings">
            <h2>Local API connection</h2>
            <p className="muted">
              Run <code>tv serve</code>. The token is printed or stored at the
              agent data directory as <code>server.token</code>. The desktop client
              talks only to this loopback API; it has no filesystem or shell
              capability of its own.
            </p>
            <label>
              Base URL
              <input
                value={settings.base}
                onChange={(event) => setSettings({ ...settings, base: event.target.value })}
              />
            </label>
            <label>
              Bearer token
              <input
                type="password"
                value={settings.token}
                onChange={(event) => setSettings({ ...settings, token: event.target.value })}
              />
            </label>
            <div className="inline">
              <button
                className="primary"
                onClick={() => void connect({ ...settings, base: settings.base.replace(/\/+$/, "") })}
              >
                connect
              </button>
              <button
                onClick={() => {
                  setWorkspace("");
                  void loadDiff();
                }}
              >
                reset workspace
              </button>
            </div>
            {status && (
              <dl className="connection-facts">
                <dt>server</dt>
                <dd>{connection.base}</dd>
                <dt>version</dt>
                <dd>{status.version}</dd>
                <dt>workspace default</dt>
                <dd>{workspace || "server cwd"}</dd>
              </dl>
            )}
          </section>
        )}
      </main>
      {approvals.length > 0 && (
        <div className="modal-backdrop">
          <div className="approval-modal">
            <h2>Approval required</h2>
            {approvals.map((approval) => (
              <div key={approval.id} className="approval-item">
                <p>
                  <span className={`badge ${approval.request.risk === "destructive" ? "bad" : "warn"}`}>
                    {approval.request.tool} · {approval.request.risk}
                  </span>{" "}
                  {approval.request.summary}
                </p>
                {approval.request.command && (
                  <pre className="answer">{approval.request.command}</pre>
                )}
                {approval.request.path && (
                  <p className="muted">{approval.request.path}</p>
                )}
                <div className="inline">
                  <button
                    className="primary"
                    onClick={() => void resolveApproval(approval.id, true)}
                  >
                    approve
                  </button>
                  <button
                    className="danger"
                    onClick={() => void resolveApproval(approval.id, false)}
                  >
                    deny
                  </button>
                  <span className="muted">waiting {approval.age_seconds}s</span>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

function stripEvent(event: ReplayEvent): Record<string, unknown> {
  const clone: Record<string, unknown> = { ...event };
  delete clone.seq;
  delete clone.timestamp;
  delete clone.type;
  const text = JSON.stringify(clone);
  return text.length > 260 ? { preview: `${text.slice(0, 260)}…` } : clone;
}

function lastUserTask(session: Session): string {
  const message = [...session.messages].reverse().find((item) => item.role === "user");
  const text = (message?.content ?? "").replace(/\s+/g, " ").trim();
  return text.length > 90 ? `${text.slice(0, 90)}…` : text;
}
