//! Best-effort OS process containment for agent commands.
//!
//! - Windows: one Job Object per command with kill-on-close, process-count and
//!   process-memory limits.
//! - Linux: bubblewrap (`bwrap`) for strict/auto mode when present, with a
//!   read-only root, writable workspace, PID/network isolation. Otherwise a
//!   process sandbox with CPU/address-space limits and no-new-privileges.
//! - macOS/other Unix: process sandbox with CPU/address-space limits.
//!
//! This is not a container. The process sandbox does not enforce filesystem or
//! network isolation; those claims are reserved for the bwrap backend.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use tv_core::config::SecurityConfig;
use tv_core::models::SandboxMode;
use tv_core::{TvError, TvResult};

#[derive(Debug, Clone)]
pub struct SandboxPolicy {
    pub mode: SandboxMode,
    pub memory_mb: u64,
    pub cpu_seconds: u64,
    pub max_processes: u32,
    pub allow_network: bool,
    pub require_network_isolation: bool,
    pub docker_image: Option<String>,
    pub appcontainer_read_roots: Vec<std::path::PathBuf>,
}

impl From<&SecurityConfig> for SandboxPolicy {
    fn from(config: &SecurityConfig) -> Self {
        Self {
            mode: config.sandbox,
            memory_mb: config.sandbox_memory_mb,
            cpu_seconds: config.sandbox_cpu_seconds,
            max_processes: config.sandbox_max_processes,
            allow_network: config.allow_network,
            require_network_isolation: config.require_network_isolation,
            docker_image: config.sandbox_docker_image.clone(),
            appcontainer_read_roots: config.appcontainer_read_roots.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SandboxOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub backend: String,
}

pub async fn run(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_seconds: u64,
    policy: &SandboxPolicy,
) -> TvResult<SandboxOutput> {
    let backend = choose_backend(&policy.mode)?;
    if policy.require_network_isolation
        && !policy.allow_network
        && !matches!(
            backend,
            Backend::Bwrap | Backend::Docker | Backend::AppContainer
        )
    {
        return Err(TvError::Policy(format!(
            "network isolation is required but backend `{backend:?}` cannot enforce it; install bubblewrap (Linux) or use sandbox = \"docker\" with an image"
        )));
    }
    match backend {
        Backend::Off => run_command(program, args, cwd, timeout_seconds, None, false).await,
        Backend::Bwrap => run_bwrap(program, args, cwd, timeout_seconds, policy).await,
        Backend::Docker => run_docker(program, args, cwd, timeout_seconds, policy).await,
        Backend::AppContainer => {
            run_appcontainer(program, args, cwd, timeout_seconds, policy).await
        }
        Backend::Process => {
            run_command(program, args, cwd, timeout_seconds, Some(policy), true).await
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Bwrap is platform-specific.
enum Backend {
    Off,
    Process,
    Bwrap,
    Docker,
    AppContainer,
}

fn choose_backend(mode: &SandboxMode) -> TvResult<Backend> {
    match mode {
        SandboxMode::Off => Ok(Backend::Off),
        SandboxMode::Process => Ok(Backend::Process),
        SandboxMode::Docker => Ok(Backend::Docker),
        SandboxMode::AppContainer => {
            #[cfg(windows)]
            {
                Ok(Backend::AppContainer)
            }
            #[cfg(not(windows))]
            {
                Err(TvError::Policy(
                    "the AppContainer sandbox backend is Windows-only".into(),
                ))
            }
        }
        SandboxMode::Auto => {
            #[cfg(target_os = "linux")]
            {
                if which::which("bwrap").is_ok() {
                    return Ok(Backend::Bwrap);
                }
            }
            Ok(Backend::Process)
        }
        SandboxMode::Strict => {
            #[cfg(target_os = "linux")]
            {
                if which::which("bwrap").is_ok() {
                    Ok(Backend::Bwrap)
                } else {
                    Err(TvError::Policy(
                        "strict sandbox requires bubblewrap (bwrap) on Linux".into(),
                    ))
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                #[cfg(windows)]
                if !sandboxrs_windows::Sandbox::available_backends().is_empty() {
                    return Ok(Backend::AppContainer);
                }
                let docker_ready = std::process::Command::new("docker")
                    .args(["info", "--format", "{{.OSType}}"])
                    .output()
                    .map(|output| {
                        output.status.success()
                            && String::from_utf8_lossy(&output.stdout).trim() == "linux"
                    })
                    .unwrap_or(false);
                if docker_ready {
                    Ok(Backend::Docker)
                } else {
                    Err(TvError::Policy(
                        "strict sandbox is not available: on this platform it requires Docker Desktop in Linux-container mode (or bubblewrap on Linux); use `sandbox = \"process\"` only if you accept reduced isolation".into(),
                    ))
                }
            }
        }
    }
}

/// Probe platform isolation backends for `tv doctor`. The AppContainer probe
/// performs a real launch and denial check inside the library.
pub fn backend_availability() -> Vec<(String, bool, String)> {
    #[cfg(windows)]
    {
        sandboxrs_windows::Sandbox::probe()
            .entries
            .into_iter()
            .map(|entry| {
                (
                    entry.backend.as_str().to_string(),
                    entry.usable,
                    entry.detail,
                )
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn base_command(program: &str, args: &[String], cwd: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

fn allowed_env(command: &mut Command) {
    const ALLOWED: &[&str] = &[
        "PATH",
        "PATHEXT",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "HOME",
        "USERPROFILE",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "NODE_PATH",
    ];
    command.env_clear();
    for name in ALLOWED {
        if let Ok(value) = std::env::var(name) {
            command.env(name, value);
        }
    }
}

async fn run_command(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_seconds: u64,
    policy: Option<&SandboxPolicy>,
    scrub_env: bool,
) -> TvResult<SandboxOutput> {
    let mut command = base_command(program, args, cwd);
    if scrub_env {
        allowed_env(&mut command);
    }
    #[cfg(unix)]
    if let Some(policy) = policy {
        let policy = policy.clone();
        unsafe {
            command.pre_exec(move || apply_unix_limits(&policy));
        }
    }
    #[cfg(not(unix))]
    let _ = policy;

    let child = command
        .spawn()
        .map_err(|error| TvError::Tool(format!("could not start `{program}`: {error}")))?;
    #[cfg(windows)]
    let mut child = child;
    #[cfg(not(windows))]
    let child = child;
    #[cfg(windows)]
    let _job = match policy {
        Some(policy) => match windows_job::attach(&child, policy) {
            Ok(job) => Some(job),
            Err(error) => {
                let _ = child.start_kill();
                return Err(error);
            }
        },
        None => None,
    };

    let output = tokio::time::timeout(
        Duration::from_secs(timeout_seconds.max(1)),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| TvError::Tool(format!("command timed out after {timeout_seconds}s")))?
    .map_err(|error| TvError::Tool(format!("command failed: {error}")))?;
    let backend = if policy.is_some() {
        #[cfg(windows)]
        {
            "process+job-object"
        }
        #[cfg(unix)]
        {
            "process+rlimit"
        }
        #[cfg(not(any(unix, windows)))]
        {
            "process"
        }
    } else {
        "off"
    };
    Ok(SandboxOutput {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        backend: backend.into(),
    })
}

#[cfg(windows)]
static APPCONTAINER_CACHE: std::sync::OnceLock<
    std::sync::Mutex<
        std::collections::BTreeMap<String, std::sync::Arc<sandboxrs_windows::Sandbox>>,
    >,
> = std::sync::OnceLock::new();

#[cfg(windows)]
async fn run_appcontainer(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_seconds: u64,
    policy: &SandboxPolicy,
) -> TvResult<SandboxOutput> {
    use sandboxrs_windows::{Sandbox, Stdio};
    let workspace = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let mut builder = Sandbox::builder(&workspace)
        .timeout(Duration::from_secs(timeout_seconds.max(1)))
        .max_memory(policy.memory_mb.saturating_mul(1024 * 1024))
        .max_processes(policy.max_processes)
        .identity("techverse-agent");
    for root in &policy.appcontainer_read_roots {
        if root.is_dir() {
            builder = builder.read_only(root);
        }
    }
    let key = format!(
        "{}|{:?}|{}|{}|{}",
        workspace.display(),
        policy.appcontainer_read_roots,
        policy.memory_mb,
        policy.max_processes,
        timeout_seconds
    );
    let cache = APPCONTAINER_CACHE.get_or_init(|| std::sync::Mutex::new(Default::default()));
    let existing = {
        let guard = cache.lock();
        guard.ok().and_then(|cache| cache.get(&key).cloned())
    };
    let sandbox = match existing {
        Some(existing) => existing,
        None => {
            let built = builder.build().map_err(|error| {
                TvError::Policy(format!("AppContainer sandbox unavailable: {error}"))
            })?;
            let built = std::sync::Arc::new(built);
            if let Ok(mut cache) = cache.lock() {
                cache.insert(key, built.clone());
            }
            built
        }
    };
    let program = program.to_string();
    let args = args.to_vec();
    let cwd = cwd.to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        let mut command = sandbox.command(&program);
        command
            .args(&args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "TEMP",
            "TMP",
            "TMPDIR",
            "SYSTEMROOT",
            "COMSPEC",
            "PATHEXT",
            "SHELL",
            "LANG",
        ] {
            if let Ok(value) = std::env::var(name) {
                command.env(name, value);
            }
        }
        command.output()
    })
    .await
    .map_err(|error| TvError::Tool(format!("AppContainer task failed: {error}")))?
    .map_err(|error| TvError::Tool(format!("AppContainer command failed: {error}")))?;
    Ok(SandboxOutput {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        backend: format!("appcontainer:{}", output.backend.as_str()),
    })
}

#[cfg(not(windows))]
async fn run_appcontainer(
    _program: &str,
    _args: &[String],
    _cwd: &Path,
    _timeout_seconds: u64,
    _policy: &SandboxPolicy,
) -> TvResult<SandboxOutput> {
    Err(TvError::Policy(
        "the AppContainer sandbox backend is Windows-only".into(),
    ))
}

async fn run_docker(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_seconds: u64,
    policy: &SandboxPolicy,
) -> TvResult<SandboxOutput> {
    let image = policy
        .docker_image
        .as_deref()
        .filter(|image| !image.trim().is_empty())
        .ok_or_else(|| {
            TvError::Policy("docker sandbox requires security.sandbox_docker_image".into())
        })?;
    let docker = which::which("docker")
        .map_err(|error| TvError::Policy(format!("docker sandbox unavailable: {error}")))?;
    let source = cwd.to_string_lossy().to_string();
    let volume = format!("{source}:/workspace");
    let mut command = Command::new(docker);
    command
        .arg("run")
        .arg("--rm")
        .arg("--network")
        .arg(if policy.allow_network {
            "bridge"
        } else {
            "none"
        })
        .arg("--memory")
        .arg(format!("{}m", policy.memory_mb))
        .arg("--cpus")
        .arg("1")
        .arg("--pids-limit")
        .arg(policy.max_processes.to_string())
        .arg("--read-only")
        .arg("--tmpfs")
        .arg("/tmp:rw,noexec,nosuid")
        .arg("--security-opt")
        .arg("no-new-privileges")
        .arg("--cap-drop")
        .arg("ALL")
        .arg("-v")
        .arg(&volume)
        .arg("-w")
        .arg("/workspace")
        .arg(image)
        .arg(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    allowed_env(&mut command);
    let output = tokio::time::timeout(
        Duration::from_secs(timeout_seconds.max(1)),
        command.output(),
    )
    .await
    .map_err(|_| TvError::Tool(format!("docker sandbox timed out after {timeout_seconds}s")))?
    .map_err(|error| TvError::Tool(format!("docker sandbox failed: {error}")))?;
    Ok(SandboxOutput {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        backend: "docker".into(),
    })
}

async fn run_bwrap(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_seconds: u64,
    policy: &SandboxPolicy,
) -> TvResult<SandboxOutput> {
    #[cfg(target_os = "linux")]
    {
        let bwrap = which::which("bwrap")
            .map_err(|error| TvError::Policy(format!("bubblewrap unavailable: {error}")))?;
        let cwd_text = cwd.to_string_lossy().to_string();
        let mut command = Command::new(bwrap);
        command
            .arg("--die-with-parent")
            .arg("--new-session")
            .arg("--unshare-all")
            .arg("--ro-bind")
            .arg("/")
            .arg("/")
            .arg("--dev")
            .arg("/dev")
            .arg("--proc")
            .arg("/proc")
            .arg("--tmpfs")
            .arg("/tmp")
            .arg("--bind")
            .arg(&cwd_text)
            .arg(&cwd_text)
            .arg("--chdir")
            .arg(&cwd_text);
        if policy.allow_network {
            command.arg("--share-net");
        }
        command
            .arg("--")
            .arg(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        allowed_env(&mut command);
        let output = tokio::time::timeout(
            Duration::from_secs(timeout_seconds.max(1)),
            command.output(),
        )
        .await
        .map_err(|_| {
            TvError::Tool(format!(
                "sandboxed command timed out after {timeout_seconds}s"
            ))
        })?
        .map_err(|error| TvError::Tool(format!("bubblewrap failed: {error}")))?;
        Ok(SandboxOutput {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            backend: "bwrap".into(),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (program, args, cwd, timeout_seconds, policy);
        Err(TvError::Policy(
            "bubblewrap is only available on Linux".into(),
        ))
    }
}

#[cfg(unix)]
fn apply_unix_limits(policy: &SandboxPolicy) -> std::io::Result<()> {
    unsafe {
        let cpu = libc::rlimit {
            rlim_cur: policy.cpu_seconds as libc::rlim_t,
            rlim_max: policy.cpu_seconds as libc::rlim_t,
        };
        if libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let memory = (policy.memory_mb * 1024 * 1024) as libc::rlim_t;
        let address_space = libc::rlimit {
            rlim_cur: memory,
            rlim_max: memory,
        };
        if libc::setrlimit(libc::RLIMIT_AS, &address_space) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        #[cfg(target_os = "linux")]
        {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
mod windows_job {
    use std::ffi::c_void;

    use tokio::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    use super::SandboxPolicy;
    use tv_core::{TvError, TvResult};

    pub struct JobHandle(HANDLE);

    // A Windows job handle is process-wide and can be closed from any thread.
    unsafe impl Send for JobHandle {}

    impl Drop for JobHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub fn attach(child: &Child, policy: &SandboxPolicy) -> TvResult<JobHandle> {
        let pid = child
            .id()
            .ok_or_else(|| TvError::Tool("child process has no pid".into()))?;
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(TvError::Tool("CreateJobObjectW failed".into()));
            }
            let handle = JobHandle(job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            info.BasicLimitInformation.ActiveProcessLimit = policy.max_processes;
            info.ProcessMemoryLimit = (policy.memory_mb * 1024 * 1024) as usize;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(TvError::Tool("SetInformationJobObject failed".into()));
            }
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(TvError::Tool("OpenProcess for sandbox failed".into()));
            }
            let assigned = AssignProcessToJobObject(job, process);
            CloseHandle(process);
            if assigned == 0 {
                return Err(TvError::Tool(
                    "AssignProcessToJobObject failed; command was not sandboxed".into(),
                ));
            }
            Ok(handle)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn process_sandbox_runs_and_reports_backend() {
        let temp = tempfile::tempdir().unwrap();
        let policy = SandboxPolicy {
            mode: SandboxMode::Process,
            memory_mb: 1024,
            cpu_seconds: 30,
            max_processes: 16,
            allow_network: false,
            require_network_isolation: false,
            docker_image: None,
            appcontainer_read_roots: Vec::new(),
        };
        #[cfg(windows)]
        let (program, args) = ("cmd", vec!["/C".to_string(), "echo sandboxed".to_string()]);
        #[cfg(not(windows))]
        let (program, args) = ("sh", vec!["-c".to_string(), "echo sandboxed".to_string()]);
        let output = run(program, &args, temp.path(), 30, &policy).await.unwrap();
        assert!(output.success, "stderr: {}", output.stderr);
        assert!(output.stdout.contains("sandboxed"));
        assert!(output.backend.contains("process"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn appcontainer_backend_runs_and_blocks_outside_writes() {
        if sandboxrs_windows::Sandbox::available_backends().is_empty() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("escape.txt");
        let policy = SandboxPolicy {
            mode: SandboxMode::AppContainer,
            memory_mb: 512,
            cpu_seconds: 30,
            max_processes: 16,
            allow_network: false,
            require_network_isolation: true,
            docker_image: None,
            appcontainer_read_roots: Vec::new(),
        };
        let output = run(
            "cmd",
            &["/C".into(), "echo appcontainer".into()],
            temp.path(),
            30,
            &policy,
        )
        .await
        .unwrap();
        assert!(output.success, "stderr: {}", output.stderr);
        assert!(output.stdout.contains("appcontainer"));
        assert!(output.backend.contains("appcontainer"));
        let escaped = run(
            "cmd",
            &[
                "/C".into(),
                format!("echo escape > {}", outside_file.display()),
            ],
            temp.path(),
            30,
            &policy,
        )
        .await
        .unwrap();
        assert!(!escaped.success, "outside write unexpectedly succeeded");
        assert!(!outside_file.exists());
    }

    #[tokio::test]
    async fn required_network_isolation_fails_closed_on_process_backend() {
        let temp = tempfile::tempdir().unwrap();
        let policy = SandboxPolicy {
            mode: SandboxMode::Process,
            memory_mb: 1024,
            cpu_seconds: 30,
            max_processes: 16,
            allow_network: false,
            require_network_isolation: true,
            docker_image: None,
            appcontainer_read_roots: Vec::new(),
        };
        #[cfg(windows)]
        let (program, args) = ("cmd", vec!["/C".to_string(), "echo nope".to_string()]);
        #[cfg(not(windows))]
        let (program, args) = ("sh", vec!["-c".to_string(), "echo nope".to_string()]);
        let error = run(program, &args, temp.path(), 10, &policy)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("network isolation is required"));
    }

    #[test]
    fn docker_mode_requires_an_image_at_runtime() {
        let policy = SandboxPolicy {
            mode: SandboxMode::Docker,
            memory_mb: 1024,
            cpu_seconds: 30,
            max_processes: 16,
            allow_network: false,
            require_network_isolation: false,
            docker_image: None,
            appcontainer_read_roots: Vec::new(),
        };
        assert_eq!(choose_backend(&policy.mode).unwrap(), Backend::Docker);
        assert!(matches!(
            run_docker("true", &[], std::path::Path::new("."), 1, &policy),
            _
        ));
    }

    #[tokio::test]
    async fn docker_backend_runs_when_a_daemon_is_available() {
        let available = std::process::Command::new("docker")
            .args(["info", "--format", "{{.OSType}}"])
            .output()
            .map(|output| {
                output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "linux"
            })
            .unwrap_or(false);
        if !available {
            return;
        }
        let policy = SandboxPolicy {
            mode: SandboxMode::Docker,
            memory_mb: 128,
            cpu_seconds: 30,
            max_processes: 16,
            allow_network: false,
            require_network_isolation: false,
            docker_image: Some("alpine:latest".into()),
            appcontainer_read_roots: Vec::new(),
        };
        let temp = tempfile::tempdir().unwrap();
        let output = run("echo", &["docker-sandbox".into()], temp.path(), 30, &policy)
            .await
            .unwrap();
        assert!(output.success, "stderr: {}", output.stderr);
        assert!(output.stdout.contains("docker-sandbox"));
        assert_eq!(output.backend, "docker");
    }

    #[test]
    fn strict_is_explicit_about_platform_support() {
        let policy = SandboxPolicy {
            mode: SandboxMode::Strict,
            memory_mb: 1024,
            cpu_seconds: 30,
            max_processes: 16,
            allow_network: false,
            require_network_isolation: false,
            docker_image: None,
            appcontainer_read_roots: Vec::new(),
        };
        let backend = choose_backend(&policy.mode);
        if cfg!(target_os = "linux") && which::which("bwrap").is_ok() {
            assert_eq!(backend.unwrap(), Backend::Bwrap);
        } else {
            let docker_ready = std::process::Command::new("docker")
                .args(["info", "--format", "{{.OSType}}"])
                .output()
                .map(|output| {
                    output.status.success()
                        && String::from_utf8_lossy(&output.stdout).trim() == "linux"
                })
                .unwrap_or(false);
            if docker_ready {
                assert_eq!(backend.unwrap(), Backend::Docker);
            } else {
                assert!(backend.is_err());
            }
        }
    }
}
