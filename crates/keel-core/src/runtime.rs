use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::process::{Child, Command};

/// Pid of the managed runner. A quit signal can fire while the runtime lock is
/// held, so the exit path kills this pid without taking that lock.
static RUNNER_PID: AtomicU32 = AtomicU32::new(0);

fn note_runner_pid(pid: Option<u32>) {
    RUNNER_PID.store(pid.unwrap_or(0), Ordering::SeqCst);
}

/// Stops the managed runner even when the runtime lock is busy.
/// The kernel still delivers this if the desktop process is killed on Linux,
/// via the parent-death signal armed at spawn.
pub fn kill_noted_runner() {
    let pid = RUNNER_PID.swap(0, Ordering::SeqCst);
    if pid != 0 {
        force_kill_pid(pid);
    }
}

fn force_kill_pid(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = crate::appimage::std_command("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(unix)]
fn install_quit_handler() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        libc::signal(
            libc::SIGTERM,
            quit_handler as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGHUP,
            quit_handler as *const () as libc::sighandler_t,
        );
    });
}

#[cfg(unix)]
extern "C" fn quit_handler(sig: i32) {
    kill_noted_runner();
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

/// The runner dies with this process: on drop, on a quit signal, and on Linux
/// even if the desktop is killed before those handlers run. Windows does the
/// last part after the start, in [`tie_to_this_process`].
fn bind_runner_lifetime(command: &mut Command) {
    command.kill_on_drop(true);
    #[cfg(unix)]
    {
        install_quit_handler();
    }
    #[cfg(target_os = "linux")]
    unsafe {
        command.pre_exec(|| {
            arm_linux_parent_death();
            Ok(())
        });
    }
}

#[cfg(target_os = "linux")]
fn arm_linux_parent_death() {
    // PR_SET_PDEATHSIG: the kernel signals this process when its parent dies,
    // including SIGKILL and a crash, which never run Drop.
    const PR_SET_PDEATHSIG: i32 = 1;
    unsafe {
        libc::prctl(PR_SET_PDEATHSIG, libc::SIGKILL as u64);
        if libc::getppid() == 1 {
            libc::raise(libc::SIGKILL);
        }
    }
}

/// A Windows job that holds the runner. Only this process has a handle to it,
/// so when this process ends in any way, also by a crash or the Task Manager,
/// Windows closes the handle and stops the runner. Without it the old runner
/// kept its gigabytes and the next start of Keel put a second one beside it.
#[cfg(windows)]
fn runner_job() -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // A handle is a pointer, which cannot sit in a static; its address can.
    static JOB: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        );
        if set == 0 {
            CloseHandle(job);
            return None;
        }
        Some(job as usize)
    })
    .map(|job| job as HANDLE)
}

/// Puts the started runner in [`runner_job`]. If Windows refuses, the runner
/// still works and still stops with a normal quit.
#[cfg(windows)]
fn tie_to_this_process(child: &Child) {
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    let tied = match (runner_job(), child.raw_handle()) {
        (Some(job), Some(process)) => unsafe { AssignProcessToJobObject(job, process) != 0 },
        _ => false,
    };
    if !tied {
        eprintln!("Windows will not stop the AI engine by itself if Keel crashes.");
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub state: String,
    pub base_url: String,
    pub active_model_id: Option<String>,
    pub active_model_path: Option<String>,
    #[serde(default)]
    pub active_context_size: Option<u32>,
    #[serde(default)]
    pub active_vision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_backend: Option<String>,
    pub llama_server_bin: Option<String>,
    pub managed_pid: Option<u32>,
    pub error: Option<String>,
    #[serde(default)]
    pub error_details: Option<String>,
}

/// What was true the last time the managed runner was started.
/// A later message reuses the process when this still matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedLaunch {
    pub model_id: String,
    pub model_path: String,
    pub context_size: u32,
    pub bin: String,
    pub run_where: String,
    pub graphics_share: String,
    pub offload_args: Vec<String>,
    /// The engine path from Settings, not the build that was actually launched.
    pub settings_bin: Option<String>,
    /// Paired multimodal projector (`--mmproj`), when loaded with vision enabled.
    pub mmproj_path: Option<String>,
}

pub fn same_loaded_launch(live: bool, current: &LoadedLaunch, next: &LoadedLaunch) -> bool {
    live && current == next
}

/// True when the loaded launch is using graphics offload (not `--device none`).
pub fn launch_uses_graphics(loaded: &LoadedLaunch) -> bool {
    !loaded
        .offload_args
        .windows(2)
        .any(|pair| pair[0] == "--device" && pair[1] == "none")
        && loaded
            .offload_args
            .iter()
            .any(|arg| arg == "--device" || arg == "--gpu-layers")
}

/// Whether keep-alive should stop so a pack can claim free VRAM.
pub fn should_stop_keep_alive_for_pack(
    inventory: &crate::hardware::VramInventory,
    pack: &crate::packs::PackManifest,
    loaded: Option<&LoadedLaunch>,
) -> bool {
    let Some(loaded) = loaded else {
        return false;
    };
    crate::packs::should_unload_for_pack(inventory, pack, launch_uses_graphics(loaded))
}

/// Outcome of preparing VRAM for a capability pack (keep-alive may stop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackVramStatus {
    /// Keep-alive was (or should be) stopped so the pack can claim graphics memory.
    Unloaded,
    /// Enough free VRAM already; keep-alive can stay.
    AlreadyFree,
    /// Pack should run on the processor (no graphics fit).
    ProcessorFallback,
}

/// Decision returned by [`plan_pack_vram`] before the shell stops the runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackVramPreparation {
    pub status: PackVramStatus,
    pub reason: String,
    /// When true, the desktop shell must stop the keep-alive runtime.
    pub stop_keep_alive: bool,
}

/// Decide whether to unload keep-alive or fall back to the processor for this pack.
pub fn plan_pack_vram(
    inventory: &crate::hardware::VramInventory,
    pack: &crate::packs::PackManifest,
    loaded: Option<&LoadedLaunch>,
) -> PackVramPreparation {
    if should_stop_keep_alive_for_pack(inventory, pack, loaded) {
        return PackVramPreparation {
            status: PackVramStatus::Unloaded,
            reason: format!(
                "Stopping the keep-alive model so pack '{}' can use graphics memory (needs {} MiB; {} MiB free).",
                pack.capability_id, pack.min_vram_mib, inventory.usable_free_mib
            ),
            stop_keep_alive: true,
        };
    }
    match crate::packs::place_pack(inventory, pack) {
        crate::packs::PackPlacement::Graphics {
            usable_free_mib, ..
        } => PackVramPreparation {
            status: PackVramStatus::AlreadyFree,
            reason: format!(
                "Pack '{}' can use graphics memory ({} MiB free; needs {} MiB).",
                pack.capability_id, usable_free_mib, pack.min_vram_mib
            ),
            stop_keep_alive: false,
        },
        crate::packs::PackPlacement::Processor { reason } => PackVramPreparation {
            status: PackVramStatus::ProcessorFallback,
            reason,
            stop_keep_alive: false,
        },
    }
}

pub struct ModelLaunch<'a> {
    pub model_id: &'a str,
    pub model_path: &'a Path,
    pub context_size: u32,
    pub custom_bin: Option<&'a str>,
    pub offload_args: &'a [String],
    pub run_where: &'a str,
    pub graphics_share: &'a str,
    pub settings_bin: Option<&'a str>,
    pub mmproj_path: Option<&'a Path>,
}

pub struct RuntimeManager {
    child: Option<Child>,
    pub base_url: String,
    pub active_model_id: Option<String>,
    pub active_model_path: Option<String>,
    pub active_context_size: Option<u32>,
    pub external_backend: Option<String>,
    pub llama_server_bin: Option<String>,
    pub port: u16,
    log_path: Option<PathBuf>,
    last_error: Option<String>,
    /// Why the connected server did not answer last time, until it does.
    external_error: Option<String>,
    last_error_details: Option<String>,
    loaded: Option<LoadedLaunch>,
}

impl Default for RuntimeManager {
    fn default() -> Self {
        Self::new(18180)
    }
}

impl RuntimeManager {
    pub fn new(port: u16) -> Self {
        let llama_server_bin = find_llama_server(None).map(|p| p.to_string_lossy().to_string());
        Self {
            child: None,
            base_url: format!("http://127.0.0.1:{port}/v1"),
            active_model_id: None,
            active_model_path: None,
            active_context_size: None,
            external_backend: None,
            llama_server_bin,
            port,
            log_path: None,
            last_error: None,
            external_error: None,
            last_error_details: None,
            loaded: None,
        }
    }

    pub fn set_external_url(&mut self, url: &str, model_id: Option<String>) {
        self.stop_sync();
        self.base_url = url.trim_end_matches('/').to_string();
        self.active_model_id = model_id.or_else(|| Some("default".to_string()));
        self.active_model_path = None;
        self.active_context_size = None;
        self.external_backend = None;
        self.external_error = None;
        self.loaded = None;
    }

    /// Remembers whether the connected server answered, so the status does not
    /// keep saying "Connected" after it is gone. Ignored for any other address.
    pub fn note_external_answer(&mut self, base_url: &str, error: Option<String>) {
        if self.child.is_none() && self.base_url == base_url.trim_end_matches('/') {
            self.external_error = error;
        }
    }

    /// Records the detected external server backend (for example `"fastflowlm"`).
    pub fn set_external_backend(&mut self, backend: Option<String>) {
        self.external_backend = backend;
    }

    /// Records the real context window an external llama.cpp server reported
    /// via `/props` (`n_ctx`), so budgeting and the footer stop assuming 8K.
    /// `None` keeps whatever the probe left (nothing), and callers fall back.
    pub fn set_external_context_size(&mut self, ctx: u32) {
        if ctx > 0 {
            self.active_context_size = Some(ctx);
        }
    }

    pub fn is_managed(&self) -> bool {
        self.child.is_some()
    }

    /// The launch identity of the keep-alive / managed runner, when one is loaded.
    pub fn loaded_launch(&self) -> Option<&LoadedLaunch> {
        self.loaded.as_ref()
    }

    /// True when the managed runner is already serving this model, context,
    /// placement, projector, and (when the person set one) engine path.
    #[allow(clippy::too_many_arguments)]
    pub fn still_loaded(
        &mut self,
        model_id: &str,
        model_path: &str,
        context_size: u32,
        run_where: &str,
        graphics_share: &str,
        settings_bin: Option<&str>,
        mmproj_path: Option<&Path>,
    ) -> bool {
        if self.status().state != "running" {
            return false;
        }
        let Some(loaded) = &self.loaded else {
            return false;
        };
        let wanted_bin = settings_bin.filter(|bin| !bin.trim().is_empty());
        let wanted_mmproj = mmproj_path
            .filter(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned());
        loaded.model_id == model_id
            && loaded.model_path == model_path
            && loaded.context_size == context_size
            && loaded.run_where == run_where
            && loaded.graphics_share == graphics_share
            && loaded.settings_bin.as_deref() == wanted_bin
            && loaded.mmproj_path == wanted_mmproj
    }

    /// Stops the model Keel runs now, and then looks at the graphics chips. While it
    /// runs, its own memory counts as taken, and the next model can end up on a
    /// slower chip that only looks roomier.
    pub async fn make_room(&mut self, engine: &Path) -> Vec<crate::hardware::GraphicsDevice> {
        if self.is_managed() {
            self.stop().await;
        }
        crate::hardware::probe_devices(engine)
    }

    pub async fn start_model(&mut self, launch: ModelLaunch<'_>) -> Result<RuntimeStatus> {
        let initial_mmproj = launch.mmproj_path.filter(|p| p.is_file());
        match self.start_model_once(&launch, initial_mmproj).await {
            Ok(status) => Ok(status),
            Err(err) => {
                let newer_engine = err.to_string().to_ascii_lowercase().contains("newer");
                if initial_mmproj.is_some() && !newer_engine {
                    eprintln!(
                        "Vision projector failed to load ({err}); retrying without --mmproj."
                    );
                    self.start_model_once(&launch, None).await
                } else {
                    Err(err)
                }
            }
        }
    }

    async fn start_model_once(
        &mut self,
        launch: &ModelLaunch<'_>,
        mmproj_path: Option<&Path>,
    ) -> Result<RuntimeStatus> {
        if !launch.model_path.is_file() {
            bail!("This model isn't downloaded yet. Download it in Models first.");
        }
        let bin = find_llama_server(launch.custom_bin).context(
            "Keel's built-in AI engine isn't installed yet. Open Models and click Set it up for me.",
        )?;
        let mmproj_owned = mmproj_path.map(|p| p.to_string_lossy().into_owned());
        let next = LoadedLaunch {
            model_id: launch.model_id.to_string(),
            model_path: launch.model_path.to_string_lossy().into_owned(),
            context_size: launch.context_size,
            bin: bin.to_string_lossy().into_owned(),
            run_where: launch.run_where.to_string(),
            graphics_share: launch.graphics_share.to_string(),
            offload_args: launch.offload_args.to_vec(),
            settings_bin: launch
                .settings_bin
                .filter(|bin| !bin.trim().is_empty())
                .map(str::to_string),
            mmproj_path: mmproj_owned,
        };
        let live = self.status().state == "running";
        if live {
            if let Some(current) = &self.loaded {
                if same_loaded_launch(true, current, &next) {
                    return Ok(self.status());
                }
            }
        }
        self.stop().await;
        self.llama_server_bin = Some(next.bin.clone());
        // A leftover runner (or a second Keel window) can still hold the usual
        // port; take a free one instead of failing with "exit status 1".
        let reserved_port =
            reserve_port(self.port).context("Could not prepare a local slot for the AI engine")?;
        self.port = reserved_port.local_addr()?.port();
        self.base_url = format!("http://127.0.0.1:{}/v1", self.port);

        let log_dir = dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("keel-desktop");
        std::fs::create_dir_all(&log_dir)?;
        let log_path = log_dir.join("model-runner.log");
        self.log_path = Some(log_path.clone());
        let log = std::fs::File::create(&log_path)?;
        let mut command = crate::appimage::tokio_command(&bin);
        apply_tokio_runner_env(&mut command, &bin);
        command
            .arg("-m")
            .arg(launch.model_path)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(self.port.to_string())
            .arg("-c")
            .arg(launch.context_size.to_string())
            .arg("--parallel")
            .arg("1")
            .arg("--alias")
            .arg(launch.model_id)
            .arg("--jinja");
        if let Some(mmproj) = mmproj_path {
            command.arg("--mmproj").arg(mmproj);
        }
        // Quantize KV cache to Q8_0 for 32K+ context windows so long sessions fit in
        // VRAM/RAM with half the memory footprint and negligible quality loss.
        if launch.context_size >= 32_768 {
            command.arg("-ctk").arg("q8_0").arg("-ctv").arg("q8_0");
        }
        // Graphics-or-processor flags from hardware::advise. They stay out of the UI.
        for arg in launch.offload_args {
            command.arg(arg);
        }
        command.stdout(Stdio::null()).stderr(Stdio::from(log));
        bind_runner_lifetime(&mut command);
        // llama-server binds its own socket. Keep the reservation until the
        // command and its log are ready, then release it immediately before spawn.
        drop(reserved_port);
        let child = command
            .spawn()
            .context("Keel's built-in AI engine couldn't start.")?;
        note_runner_pid(child.id());
        #[cfg(windows)]
        tie_to_this_process(&child);

        self.child = Some(child);
        self.active_model_id = Some(next.model_id.clone());
        self.active_model_path = Some(next.model_path.clone());
        self.active_context_size = Some(next.context_size);
        self.loaded = Some(next);

        let health_url = format!("http://127.0.0.1:{}/health", self.port);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;

        // Allow up to 120 seconds for large 16 GB+ GGUF models to load on cold disk or GPU.
        for _ in 0..240 {
            if let Some(ref mut ch) = self.child {
                if let Ok(Some(_exit)) = ch.try_wait() {
                    note_runner_pid(None);
                    self.child = None;
                    self.active_model_id = None;
                    self.active_model_path = None;
                    self.active_context_size = None;
                    self.loaded = None;
                    let log_raw = std::fs::read_to_string(&log_path).unwrap_or_default();
                    let classify = last_lines(&log_raw, 80);
                    let details = last_lines(&log_raw, 24);
                    self.last_error = Some(friendly_runner_exit_message(&classify, &os_release()));
                    self.last_error_details = (!details.trim().is_empty()).then_some(details);
                    bail!(
                        "{}",
                        self.last_error
                            .as_deref()
                            .unwrap_or("This model couldn't start on this computer.")
                    );
                }
            }
            if let Ok(resp) = client.get(&health_url).send().await {
                if resp.status().is_success() {
                    self.last_error = None;
                    self.last_error_details = None;
                    return Ok(self.status());
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        self.stop().await;
        bail!("Your AI took too long to wake up. Try a lighter model in Models.");
    }

    pub async fn stop(&mut self) {
        self.kill_child();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        self.clear_loaded();
    }

    pub fn stop_sync(&mut self) {
        self.kill_child();
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            for _ in 0..50 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.clear_loaded();
    }

    fn kill_child(&mut self) {
        let Some(pid) = self.child.as_ref().and_then(|child| child.id()) else {
            return;
        };
        if RUNNER_PID.load(Ordering::SeqCst) == pid {
            kill_noted_runner();
        } else {
            force_kill_pid(pid);
        }
    }

    fn clear_loaded(&mut self) {
        self.active_model_path = None;
        self.active_model_id = None;
        self.active_context_size = None;
        self.loaded = None;
        self.last_error = None;
        self.last_error_details = None;
    }

    pub fn status(&mut self) -> RuntimeStatus {
        if let Some(child) = &mut self.child {
            let pid = child.id();
            if let Ok(Some(_exit)) = child.try_wait() {
                if pid.is_some_and(|pid| RUNNER_PID.load(Ordering::SeqCst) == pid) {
                    note_runner_pid(None);
                }
                self.child = None;
                self.active_model_id = None;
                self.active_model_path = None;
                self.active_context_size = None;
                self.loaded = None;
                let log_raw = self
                    .log_path
                    .as_deref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .unwrap_or_default();
                let classify = last_lines(&log_raw, 80);
                let details = last_lines(&log_raw, 24);
                let msg = if details.trim().is_empty() {
                    "Your AI stopped unexpectedly. Send a message or click Start to wake it back up, or try a lighter model."
                        .to_string()
                } else {
                    friendly_runner_exit_message(&classify, &os_release())
                };
                self.last_error = Some(msg);
                self.last_error_details = (!details.trim().is_empty()).then_some(details);
            }
        }
        let state = if self.child.is_some() {
            "running"
        } else if self.active_model_id.is_some() {
            "external"
        } else if self.last_error.is_some() {
            "error"
        } else {
            "stopped"
        };
        RuntimeStatus {
            state: state.to_string(),
            base_url: self.base_url.clone(),
            active_model_id: self.active_model_id.clone(),
            active_model_path: self.active_model_path.clone(),
            active_context_size: self.active_context_size,
            active_vision: state == "running"
                && self
                    .loaded
                    .as_ref()
                    .is_some_and(|l| l.mmproj_path.is_some()),
            external_backend: if state == "external" {
                self.external_backend.clone()
            } else {
                None
            },
            llama_server_bin: self.llama_server_bin.clone(),
            managed_pid: self.child.as_ref().and_then(|c| c.id()),
            error: if state == "external" {
                self.external_error.clone()
            } else {
                self.last_error.clone()
            },
            error_details: self.last_error_details.clone(),
        }
    }
}

impl Drop for RuntimeManager {
    fn drop(&mut self) {
        self.stop_sync();
    }
}

/// Locates `llama-server` from an explicit setting, PATH, or common local build folders.
pub fn find_llama_server(explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
        let pb = PathBuf::from(p.trim());
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        let bin_name = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        let common = [
            home.join(".local/bin/llama-server"),
            home.join("Projects/llama.cpp/build/bin/llama-server"),
        ];
        for cand in common {
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Detailed result from probing an OpenAI-compatible `/v1/models` endpoint.
#[derive(Debug, Clone, Default)]
pub struct ExternalModelsProbe {
    pub ids: Vec<String>,
    /// Detected server backend when identifiable (e.g. `"fastflowlm"`).
    pub backend: Option<String>,
    /// Raw JSON body so callers can extract backend-specific metadata (like context length).
    pub raw_json: String,
}

/// Queries `/v1/models` on an OpenAI-compatible server to list available model IDs.
pub async fn probe_openai_models(base_url: &str) -> Result<Vec<String>> {
    probe_openai_models_with_auth(base_url, None).await
}

/// Like [`probe_openai_models`], optionally sending `Authorization: Bearer <key>`.
pub async fn probe_openai_models_with_auth(
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<String>> {
    Ok(probe_openai_models_details_with_auth(base_url, api_key)
        .await?
        .ids)
}

/// Like [`probe_openai_models_with_auth`], also identifying FastFlowLM and
/// returning the raw `/v1/models` JSON payload.
pub async fn probe_openai_models_details_with_auth(
    base_url: &str,
    api_key: Option<&str>,
) -> Result<ExternalModelsProbe> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let parsed =
        reqwest::Url::parse(trimmed).context("Enter a valid http:// or https:// server URL")?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        bail!("Server URL must use http:// or https://");
    }
    let url = format!("{trimmed}/models");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut request = client.get(&url);
    if let Some(auth) = crate::remote::bearer_authorization(api_key) {
        request = request.header(reqwest::header::AUTHORIZATION, auth);
    }
    let mut resp = request.send().await?.error_for_status()?;
    let mut body = Vec::new();
    const MAX_PROBE_BYTES: usize = 2 * 1024 * 1024;
    while let Some(chunk) = resp.chunk().await? {
        if body.len() + chunk.len() > MAX_PROBE_BYTES {
            bail!("Server returned an unexpectedly large models list");
        }
        body.extend_from_slice(&chunk);
    }
    let raw_json = String::from_utf8(body).context("Server returned non-UTF-8 models response")?;
    let val: serde_json::Value = serde_json::from_str(&raw_json)?;
    let ids = parse_openai_model_ids_value(&val);
    let backend = is_fastflowlm_models_response(&raw_json).then(|| "fastflowlm".to_string());
    Ok(ExternalModelsProbe {
        ids,
        backend,
        raw_json,
    })
}

/// Extracts usable model IDs from an OpenAI-compatible `/v1/models` payload.
///
/// FastFlowLM lists its entire catalog in `/v1/models` and marks unpulled entries
/// with `"installed": false`; those are excluded so Keel only picks ready models.
pub fn parse_openai_model_ids(json: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(json)
        .map(|val| parse_openai_model_ids_value(&val))
        .unwrap_or_default()
}

fn parse_openai_model_ids_value(val: &serde_json::Value) -> Vec<String> {
    val.get("data")
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|m| m.get("installed").and_then(|v| v.as_bool()) != Some(false))
                .filter_map(|m| m.get("id").and_then(|i| i.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Returns `true` when a `/v1/models` response comes from FastFlowLM (`flm serve`).
pub fn is_fastflowlm_models_response(json: &str) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    val.get("data")
        .and_then(|d| d.as_array())
        .is_some_and(|arr| {
            arr.iter().any(|m| {
                m.get("owned_by").and_then(|v| v.as_str()) == Some("FastFlowLM")
                    || m.get("backend").and_then(|v| v.as_str()) == Some("flm")
            })
        })
}

/// FastFlowLM `/v1/models`: returns the `context_length` reported for the chosen
/// model (or for the sole installed model when none is named).
pub fn parse_fastflowlm_models_ctx(json: &str, model: Option<&str>) -> Option<u32> {
    let val: serde_json::Value = serde_json::from_str(json).ok()?;
    let models = val.get("data")?.as_array()?;
    let is_flm = models.iter().any(|m| {
        m.get("owned_by").and_then(|v| v.as_str()) == Some("FastFlowLM")
            || m.get("backend").and_then(|v| v.as_str()) == Some("flm")
    });
    if !is_flm {
        return None;
    }
    let entry = match model {
        Some(name) => models
            .iter()
            .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(name))?,
        None => {
            let installed: Vec<&serde_json::Value> = models
                .iter()
                .filter(|m| m.get("installed").and_then(|v| v.as_bool()) == Some(true))
                .collect();
            if installed.len() == 1 {
                installed[0]
            } else {
                return None;
            }
        }
    };
    positive_ctx(entry.get("context_length"))
}

/// The context window an external server is really running the model with,
/// asked the way each app reports it: llama.cpp `/props` (`n_ctx`, the `-c`
/// it booted with), Ollama `/api/ps` (`context_length` of the loaded model)
/// and LM Studio `/api/v1/models` (`loaded_instances[].config.context_length`).
/// `None` when none of them says (e.g. the model isn't loaded yet), so the
/// caller keeps its fallback and can ask again later. `base_url` is the
/// OpenAI-compatible root (`…/v1`); these endpoints live at the server root.
pub async fn probe_external_context_size(
    base_url: &str,
    api_key: Option<&str>,
    model: Option<&str>,
) -> Option<u32> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let fetch = |url: reqwest::Url| {
        let mut request = client.get(url);
        if let Some(auth) = crate::remote::bearer_authorization(api_key) {
            request = request.header(reqwest::header::AUTHORIZATION, auth);
        }
        async move {
            request
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?
                .text()
                .await
                .ok()
        }
    };
    let get = |path: &str| fetch(root_url(&parsed, path));
    let model = model
        .map(str::trim)
        .filter(|m| !m.is_empty() && *m != "default");
    if let Some(ctx) = get("/props").await.and_then(|b| parse_llama_n_ctx(&b)) {
        return Some(ctx);
    }
    // A llama-server hosting several models reports 0 for itself; the window
    // belongs to each model. `autoload=false`: asking must not load gigabytes.
    if let Some(name) = model {
        let mut url = root_url(&parsed, "/props");
        url.query_pairs_mut()
            .append_pair("model", name)
            .append_pair("autoload", "false");
        if let Some(ctx) = fetch(url).await.and_then(|b| parse_llama_n_ctx(&b)) {
            return Some(ctx);
        }
        // Not loaded yet: the server still lists what it will load it with.
        if let Some(ctx) = get("/v1/models")
            .await
            .and_then(|b| parse_llama_router_ctx(&b, name))
        {
            return Some(ctx);
        }
    }
    if let Some(ctx) = get("/api/ps")
        .await
        .and_then(|b| parse_ollama_ps_ctx(&b, model))
    {
        return Some(ctx);
    }
    if let Some(ctx) = get("/api/v1/models")
        .await
        .and_then(|b| parse_lmstudio_loaded_ctx(&b, model))
    {
        return Some(ctx);
    }
    get("/v1/models")
        .await
        .and_then(|b| parse_fastflowlm_models_ctx(&b, model))
}

/// A path at the server root (not under `/v1`). Keeping the parsed URL rather
/// than rebuilding it from the host keeps IPv6 brackets, ports and userinfo.
fn root_url(base: &reqwest::Url, path: &str) -> reqwest::Url {
    let mut url = base.clone();
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    url
}

fn positive_ctx(value: Option<&serde_json::Value>) -> Option<u32> {
    u32::try_from(value?.as_u64()?).ok().filter(|ctx| *ctx > 0)
}

/// Ollama `/api/ps`: the running window of the chosen model, or of the only
/// loaded one when no model is named. Not loaded → `None`.
pub fn parse_ollama_ps_ctx(json: &str, model: Option<&str>) -> Option<u32> {
    let val: serde_json::Value = serde_json::from_str(json).ok()?;
    let models = val.get("models")?.as_array()?;
    let entry = match model {
        Some(name) => models.iter().find(|m| {
            m.get("name").and_then(|v| v.as_str()) == Some(name)
                || m.get("model").and_then(|v| v.as_str()) == Some(name)
        })?,
        None if models.len() == 1 => &models[0],
        None => return None,
    };
    positive_ctx(entry.get("context_length"))
}

/// LM Studio `/api/v1/models`: the loaded instance's `config.context_length`
/// for the chosen model (matched on `key` or instance `id`), or for the only
/// loaded model when none is named. `max_context_length` is the model's
/// ceiling, not what it runs with, so it is not used.
pub fn parse_lmstudio_loaded_ctx(json: &str, model: Option<&str>) -> Option<u32> {
    let val: serde_json::Value = serde_json::from_str(json).ok()?;
    let loaded: Vec<&serde_json::Value> = val
        .get("models")?
        .as_array()?
        .iter()
        .flat_map(|m| {
            let key = m.get("key").and_then(|v| v.as_str()).unwrap_or_default();
            m.get("loaded_instances")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .map(move |instance| (key, instance))
        })
        .filter(|(key, instance)| {
            model.is_none_or(|name| {
                *key == name || instance.get("id").and_then(|v| v.as_str()) == Some(name)
            })
        })
        .map(|(_, instance)| instance)
        .collect();
    if model.is_none() && loaded.len() != 1 {
        return None;
    }
    positive_ctx(loaded.first()?.get("config")?.get("context_length"))
}

/// A llama-server hosting several models lists each one's start arguments, also
/// while it is not loaded. Without this the first answer after a pause would be
/// planned for 8K.
pub fn parse_llama_router_ctx(json: &str, model: &str) -> Option<u32> {
    let val: serde_json::Value = serde_json::from_str(json).ok()?;
    let entry = val
        .get("data")?
        .as_array()?
        .iter()
        .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(model))?;
    let args: Vec<&str> = entry
        .get("status")?
        .get("args")?
        .as_array()?
        .iter()
        .filter_map(|arg| arg.as_str())
        .collect();
    let value = |names: [&str; 2]| {
        args.windows(2)
            .rev()
            .find(|pair| names.contains(&pair[0]))
            .and_then(|pair| pair[1].parse::<u32>().ok())
    };
    // The window is shared between the conversations it answers at once.
    let shared = value(["--parallel", "-np"]).unwrap_or(1).max(1);
    value(["--ctx-size", "-c"])
        .map(|ctx| ctx / shared)
        .filter(|ctx| *ctx > 0)
}

/// Pulls a positive `n_ctx` out of a `/props` (or `/v1/props`) JSON body.
pub fn parse_llama_n_ctx(json: &str) -> Option<u32> {
    let val: serde_json::Value = serde_json::from_str(json).ok()?;
    let n_ctx = val
        .get("default_generation_settings")?
        .get("n_ctx")?
        .as_u64()?;
    u32::try_from(n_ctx).ok().filter(|ctx| *ctx > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_that_is_not_loaded_yet_still_tells_its_window() {
        let models = r#"{"data":[
            {"id":"small","status":{"value":"unloaded","args":["llama-server","--ctx-size","8192"]}},
            {"id":"big","status":{"value":"unloaded","args":["llama-server","--jinja","--ctx-size","32768","--parallel","1"]}},
            {"id":"shared","status":{"value":"loaded","args":["-c","32768","-np","4"]}},
            {"id":"auto","status":{"value":"unloaded","args":["--ctx-size","0"]}},
            {"id":"plain"}]}"#;
        assert_eq!(parse_llama_router_ctx(models, "big"), Some(32768));
        assert_eq!(parse_llama_router_ctx(models, "small"), Some(8192));
        assert_eq!(parse_llama_router_ctx(models, "shared"), Some(8192));
        for unknown in ["auto", "plain", "missing"] {
            assert_eq!(parse_llama_router_ctx(models, unknown), None);
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_bare_program_name_adds_no_empty_library_entry() {
        assert_eq!(runner_ld_library_path(Path::new("lspci")), None);
        let full = runner_ld_library_path(Path::new("/opt/keel/llama-server")).unwrap();
        assert!(full.to_string_lossy().starts_with("/opt/keel"), "{full:?}");
    }

    #[test]
    fn the_same_launch_stays_loaded_and_a_new_placement_does_not() {
        let current = LoadedLaunch {
            model_id: "bonsai-4b".into(),
            model_path: "/models/bonsai.gguf".into(),
            context_size: 8192,
            bin: "/runtime/llama-server".into(),
            run_where: "auto".into(),
            graphics_share: "auto".into(),
            offload_args: vec![
                "--device".into(),
                "CUDA0".into(),
                "--gpu-layers".into(),
                "all".into(),
            ],
            settings_bin: None,
            mmproj_path: None,
        };
        assert!(same_loaded_launch(true, &current, &current.clone()));
        assert!(!same_loaded_launch(false, &current, &current.clone()));
        assert!(launch_uses_graphics(&current));
        let mut processor = current.clone();
        processor.run_where = "processor".into();
        processor.offload_args = vec![
            "--device".into(),
            "none".into(),
            "--gpu-layers".into(),
            "0".into(),
        ];
        assert!(!same_loaded_launch(true, &current, &processor));
        assert!(!launch_uses_graphics(&processor));
    }

    fn sample_graphics_loaded() -> LoadedLaunch {
        LoadedLaunch {
            model_id: "bonsai-4b".into(),
            model_path: "/models/bonsai.gguf".into(),
            context_size: 8192,
            bin: "/runtime/llama-server".into(),
            run_where: "auto".into(),
            graphics_share: "auto".into(),
            offload_args: vec![
                "--device".into(),
                "CUDA0".into(),
                "--gpu-layers".into(),
                "all".into(),
            ],
            settings_bin: None,
            mmproj_path: None,
        }
    }

    fn sample_inventory(free: u64) -> crate::hardware::VramInventory {
        use crate::hardware::{DeviceKind, GraphicsDevice, InventorySource, VramInventory};
        let device = GraphicsDevice {
            id: "CUDA0".into(),
            name: "NVIDIA".into(),
            total_mib: 8192,
            free_mib: free,
            kind: DeviceKind::Discrete,
        };
        VramInventory {
            usable_free_mib: free,
            total_mib: 8192,
            kind: "discrete".into(),
            source: InventorySource::ListDevices,
            preferred: Some(device.clone()),
            devices: vec![device],
        }
    }

    #[test]
    fn keep_alive_releases_graphics_when_a_pack_needs_more_free_vram() {
        use crate::packs::{PackManifest, RunnerKind};

        let inv = sample_inventory(600);
        let loaded = sample_graphics_loaded();
        let pack = PackManifest::new("audio.stt", 2048, RunnerKind::AudioStt);
        assert!(should_stop_keep_alive_for_pack(&inv, &pack, Some(&loaded)));
        assert!(!should_stop_keep_alive_for_pack(&inv, &pack, None));
    }

    #[test]
    fn plan_pack_vram_unloads_keep_alive_when_free_vram_is_short() {
        use crate::packs::{PackManifest, RunnerKind};

        let inv = sample_inventory(600);
        let loaded = sample_graphics_loaded();
        let pack = PackManifest::new("audio.stt", 2048, RunnerKind::AudioStt);
        let plan = plan_pack_vram(&inv, &pack, Some(&loaded));
        assert_eq!(plan.status, PackVramStatus::Unloaded);
        assert!(plan.stop_keep_alive);
        assert!(plan.reason.contains("audio.stt"));
        assert!(plan.reason.contains("2048"));
    }

    #[test]
    fn plan_pack_vram_reports_already_free_when_inventory_covers_the_pack() {
        use crate::packs::{PackManifest, RunnerKind};

        let inv = sample_inventory(4096);
        let loaded = sample_graphics_loaded();
        let pack = PackManifest::new("audio.stt", 2048, RunnerKind::AudioStt);
        let plan = plan_pack_vram(&inv, &pack, Some(&loaded));
        assert_eq!(plan.status, PackVramStatus::AlreadyFree);
        assert!(!plan.stop_keep_alive);
        assert!(plan.reason.contains("4096"));
    }

    #[test]
    fn plan_pack_vram_falls_back_to_processor_without_unloading() {
        use crate::packs::{PackManifest, RunnerKind};

        let inv = sample_inventory(400);
        let pack = PackManifest::new("audio.stt", 2048, RunnerKind::AudioStt);
        // No keep-alive loaded: cannot unload; pack must use the processor.
        let plan = plan_pack_vram(&inv, &pack, None);
        assert_eq!(plan.status, PackVramStatus::ProcessorFallback);
        assert!(!plan.stop_keep_alive);
        assert!(plan.reason.contains("2048"));
    }

    #[tokio::test]
    async fn stopping_clears_identity_instead_of_turning_local_into_external() {
        let mut runtime = RuntimeManager::new(18180);
        runtime.active_model_id = Some("local-model".into());
        runtime.active_model_path = Some("model.gguf".into());
        runtime.stop().await;
        assert_eq!(runtime.status().state, "stopped");
        assert!(runtime.active_model_id.is_none());
        assert!(runtime.active_model_path.is_none());
        runtime.set_external_url("http://127.0.0.1:8080/v1/", Some("external-model".into()));
        assert_eq!(runtime.status().state, "external");
        assert_eq!(runtime.base_url, "http://127.0.0.1:8080/v1");
        runtime.stop_sync();
        assert_eq!(runtime.status().state, "stopped");
    }

    #[test]
    fn fastflowlm_filters_uninstalled_models_and_reads_context_length() {
        let payload = r#"{
            "data": [
                {"id": "deepseek-r1:8b", "owned_by": "FastFlowLM", "backend": "flm", "device": "npu", "context_length": 16384, "installed": false},
                {"id": "qwen3.5:4b", "owned_by": "FastFlowLM", "backend": "flm", "device": "npu", "context_length": 32768, "installed": true}
            ]
        }"#;
        assert!(is_fastflowlm_models_response(payload));
        assert_eq!(parse_openai_model_ids(payload), vec!["qwen3.5:4b"]);
        assert_eq!(
            parse_fastflowlm_models_ctx(payload, Some("qwen3.5:4b")),
            Some(32768)
        );
        assert_eq!(parse_fastflowlm_models_ctx(payload, None), Some(32768));
        assert_eq!(
            parse_fastflowlm_models_ctx(payload, Some("missing:1b")),
            None
        );

        let generic = r#"{"data":[{"id":"gpt-4o","context_length":128000}]}"#;
        assert!(!is_fastflowlm_models_response(generic));
        assert_eq!(parse_openai_model_ids(generic), vec!["gpt-4o"]);
        assert_eq!(parse_fastflowlm_models_ctx(generic, Some("gpt-4o")), None);
    }

    #[tokio::test]
    async fn probe_external_context_size_reads_fastflowlm_models() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let (status, body) = if req.starts_with("GET /v1/models ") {
                    (
                        "200 OK",
                        r#"{"data":[{"id":"qwen3.5:4b","owned_by":"FastFlowLM","backend":"flm","device":"npu","context_length":32768,"installed":true}]}"#,
                    )
                } else if req.starts_with("GET /api/ps ") {
                    (
                        "200 OK",
                        r#"{"models":[{"name":"qwen3.5:4b","details":{"backend":"flm","device":"npu"}}]}"#,
                    )
                } else {
                    ("404 Not Found", r#"{"error":"not found"}"#)
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let url = format!("http://{addr}/v1");
        let details = probe_openai_models_details_with_auth(&url, None)
            .await
            .unwrap();
        assert_eq!(details.ids, vec!["qwen3.5:4b"]);
        assert_eq!(details.backend.as_deref(), Some("fastflowlm"));

        let ctx = probe_external_context_size(&url, None, Some("qwen3.5:4b")).await;
        assert_eq!(ctx, Some(32768));

        server.abort();
    }

    #[test]
    fn n_ctx_comes_from_props_default_generation_settings() {
        assert_eq!(
            parse_llama_n_ctx(
                r#"{"default_generation_settings":{"n_ctx":131072,"model":"x"}}"
            ),
            Some(131072)
        );
        // Missing field, zero, or a non-llama.cpp body all mean "server didn't say".
        assert_eq!(parse_llama_n_ctx(r#"{"default_generation_settings":{}}"#
            ),
            None
        );
        assert_eq!(
            parse_llama_n_ctx(r#"{"default_generation_settings":{"n_ctx":0}}"#),
            None
        );
        assert_eq!(parse_llama_n_ctx(r#"{"data":[]}"#), None);
        assert_eq!(parse_llama_n_ctx("not json"), None);
    }

    #[test]
    fn ollama_reports_the_loaded_models_running_window() {
        // Real /api/ps from Ollama 0.32 after a /v1/chat/completions call.
        let ps = r#"{"models":[{"name":"qwen2.5:1.5b","model":"qwen2.5:1.5b","size":1169980128,"details":{"family":"qwen2"},"size_vram":0,"context_length":4096}]}"#;
        assert_eq!(parse_ollama_ps_ctx(ps, Some("qwen2.5:1.5b")), Some(4096));
        assert_eq!(parse_ollama_ps_ctx(ps, None), Some(4096));
        // Another model loaded, or nothing loaded yet: don't guess.
        assert_eq!(parse_ollama_ps_ctx(ps, Some("llama3:8b")), None);
        assert_eq!(parse_ollama_ps_ctx(r#"{"models":[]}"#, None), None);
        assert_eq!(
            parse_ollama_ps_ctx(r#"{"default_generation_settings":{}}"#, None),
            None
        );
    }

    #[test]
    fn lm_studio_reports_the_loaded_instances_window_not_the_maximum() {
        // Shape from LM Studio's documented GET /api/v1/models (0.4+).
        let models = r#"{"models":[
            {"type":"llm","key":"google/gemma-4-26b-a4b","loaded_instances":[{"id":"google/gemma-4-26b-a4b","config":{"context_length":4096,"parallel":4}}],"max_context_length":262144},
            {"type":"llm","key":"deepseek-r1","loaded_instances":[],"max_context_length":131072}]}"#;
        assert_eq!(
            parse_lmstudio_loaded_ctx(models, Some("google/gemma-4-26b-a4b")),
            Some(4096)
        );
        assert_eq!(parse_lmstudio_loaded_ctx(models, None), Some(4096));
        assert_eq!(parse_lmstudio_loaded_ctx(models, Some("deepseek-r1")), None);
        // An Ollama or llama.cpp body is not mistaken for LM Studio.
        assert_eq!(
            parse_lmstudio_loaded_ctx(r#"{"models":[{"name":"x","context_length":4096}]}"#, None),
            None
        );
    }

    #[test]
    fn props_url_is_the_server_root_for_any_host() {
        let props =
            |base: &str| root_url(&reqwest::Url::parse(base).unwrap(), "/props").to_string();
        assert_eq!(
            props("http://127.0.0.1:8099/v1"),
            "http://127.0.0.1:8099/props"
        );
        assert_eq!(props("http://[::1]:8080/v1/"), "http://[::1]:8080/props");
        assert_eq!(
            props("https://ai.example.com/v1?x=1"),
            "https://ai.example.com/props"
        );
    }

    #[tokio::test]
    async fn external_llama_server_props_reports_its_real_context_window() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{"default_generation_settings":{"n_ctx":131072}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            request
        });
        let ctx = probe_external_context_size(&format!("http://{addr}/v1"), None, None)
            .await
            .expect("llama-server answers /props");
        assert_eq!(ctx, 131072);
        let request = server.await.unwrap();
        // /props lives at the server root, not under the OpenAI-compatible /v1 prefix.
        assert!(
            request.starts_with("GET /props"),
            "unexpected request: {request}"
        );
    }

    #[tokio::test]
    async fn a_server_hosting_several_models_reports_the_chosen_models_window() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for n_ctx in [0, 32768] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                requests.push(request.lines().next().unwrap_or_default().to_string());
                let body = format!(r#"{{"default_generation_settings":{{"n_ctx":{n_ctx}}}}}"#);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
            requests
        });
        let ctx =
            probe_external_context_size(&format!("http://{addr}/v1"), None, Some("Bonsai 27B"))
                .await;
        assert_eq!(ctx, Some(32768));
        assert_eq!(
            server.await.unwrap(),
            [
                "GET /props HTTP/1.1",
                "GET /props?model=Bonsai+27B&autoload=false HTTP/1.1"
            ]
        );
    }

    #[test]
    fn a_connected_server_that_is_gone_is_not_reported_as_fine() {
        let mut runtime = RuntimeManager::default();
        runtime.set_external_url("http://127.0.0.1:9/v1/", Some("remote".into()));
        assert_eq!(runtime.status().error, None);
        runtime.note_external_answer("http://127.0.0.1:9/v1", Some("gone".into()));
        assert_eq!(runtime.status().state, "external");
        assert_eq!(runtime.status().error.as_deref(), Some("gone"));
        // A late answer about another address changes nothing.
        runtime.note_external_answer("http://127.0.0.1:8/v1", None);
        assert!(runtime.status().error.is_some());
        runtime.note_external_answer("http://127.0.0.1:9/v1", None);
        assert_eq!(runtime.status().error, None);
        runtime.note_external_answer("http://127.0.0.1:9/v1", Some("gone".into()));
        runtime.set_external_url("http://127.0.0.1:8/v1", Some("other".into()));
        assert_eq!(runtime.status().error, None);
    }

    #[tokio::test]
    async fn external_context_probe_stays_silent_for_a_server_that_does_not_say() {
        let mut runtime = RuntimeManager::new(18180);
        runtime.set_external_url("http://127.0.0.1:9/v1", Some("remote".into()));
        assert_eq!(runtime.status().active_context_size, None);
        // Nothing reachable on port 9: the probe must answer None, not an error.
        assert_eq!(
            probe_external_context_size("http://127.0.0.1:9/v1", None, None).await,
            None
        );
        runtime.set_external_context_size(131072);
        assert_eq!(runtime.status().active_context_size, Some(131072));
        // A non-positive report never overwrites a good answer.
        runtime.set_external_context_size(0);
        assert_eq!(runtime.status().active_context_size, Some(131072));
    }
}

/// Hold the preferred loopback port or an OS-assigned fallback until launch.
fn reserve_port(preferred: u16) -> std::io::Result<std::net::TcpListener> {
    match std::net::TcpListener::bind(("127.0.0.1", preferred)) {
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            std::net::TcpListener::bind(("127.0.0.1", 0))
        }
        result => result,
    }
}

#[cfg(target_os = "linux")]
fn runner_ld_library_path(bin: &Path) -> Option<std::ffi::OsString> {
    // A bare name (`lspci`) has an empty parent; an empty LD_LIBRARY_PATH
    // entry means "the current directory", so leave it out.
    let dir = bin.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    let mut paths = vec![dir.to_path_buf()];
    if let Some(existing) = crate::appimage::user_library_path() {
        paths.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(paths).ok()
}

pub(crate) fn apply_std_runner_env(cmd: &mut std::process::Command, bin: &Path) {
    #[cfg(target_os = "linux")]
    if let Some(val) = runner_ld_library_path(bin) {
        cmd.env("LD_LIBRARY_PATH", val);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (cmd, bin);
}

fn apply_tokio_runner_env(cmd: &mut Command, bin: &Path) {
    #[cfg(target_os = "linux")]
    if let Some(val) = runner_ld_library_path(bin) {
        cmd.env("LD_LIBRARY_PATH", val);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (cmd, bin);
}

/// Parses the `llama-server --version` build number (e.g. `(build 12772, ...)`).
pub fn runner_build_number(bin: &Path) -> Option<u64> {
    let mut cmd = crate::appimage::std_command(bin);
    apply_std_runner_env(&mut cmd, bin);
    let output = cmd.arg("--version").stdin(Stdio::null()).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let idx = text.find("(build ")?;
    let rest = &text[idx + 7..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Starts the model runner once with `--version` to prove it can load on this
/// computer. A Linux build can fail here when the system lacks a shared
/// library it was linked against (current Fedora ships OpenSSL 4, while the
/// llama.cpp Linux build needs OpenSSL 3), so the person gets the fix before
/// a multi-gigabyte model download instead of a silent "model won't load".
pub fn check_runner_starts(bin: &Path) -> Result<()> {
    let mut cmd = crate::appimage::std_command(bin);
    apply_std_runner_env(&mut cmd, bin);
    let output = cmd
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Keel's engine could not be started ({})", bin.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    if let Some(hint) = missing_library_hint(&text, &os_release()) {
        bail!("{hint}");
    }
    bail!(
        "Keel's engine could not start on this computer: {}",
        text.trim()
    );
}

/// Turns a dynamic-loader failure into a plain sentence with the exact command
/// that installs the missing library on this Linux distribution.
pub fn missing_library_hint(output: &str, os_release: &str) -> Option<String> {
    let marker = "error while loading shared libraries: ";
    let start = output.find(marker)? + marker.len();
    let library = output[start..].split(':').next()?.trim().to_string();
    let field = |key: &str| {
        os_release
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap_or("")
            .trim_matches('"')
            .to_lowercase()
    };
    let family = format!("{} {}", field("ID"), field("ID_LIKE"));
    let is = |name: &str| family.split_whitespace().any(|w| w == name);
    let package = |fedora: &str, debian: &str, arch: &str| {
        if is("fedora") || is("rhel") {
            Some(format!("sudo dnf install {fedora}"))
        } else if is("debian") || is("ubuntu") {
            Some(format!("sudo apt install {debian}"))
        } else if is("arch") {
            Some(format!("sudo pacman -S {arch}"))
        } else {
            None
        }
    };
    let command = match library.as_str() {
        "libssl.so.3" | "libcrypto.so.3" => package("openssl3-libs", "libssl3", "openssl"),
        "libgomp.so.1" => package("libgomp", "libgomp1", "gcc-libs"),
        "libstdc++.so.6" => package("libstdc++", "libstdc++6", "gcc-libs"),
        "libzstd.so.1" => package("libzstd", "libzstd1", "zstd"),
        "libz.so.1" => package("zlib-ng-compat", "zlib1g", "zlib"),
        _ => None,
    };
    Some(match command {
        Some(cmd) => format!(
            "Keel's engine needs a system library this computer doesn't have yet ({library}). Open a terminal, run: {cmd} — then press Try again."
        ),
        None => format!(
            "Keel's engine needs a system library this computer doesn't have yet ({library}). Install it with your system's package manager, then press Try again."
        ),
    })
}

fn os_release() -> String {
    std::fs::read_to_string("/etc/os-release").unwrap_or_default()
}

/// Returns true if a URL points to the local machine (127.x.x.x, localhost, or ::1).
pub fn is_loopback_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    host == "localhost"
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Detects Keel's own default internal runner address (`127.0.0.1:18180`).
/// If saved as an "external" endpoint from an older session or config, it would
/// trap the app in a broken state because nothing listens there until Keel starts.
pub fn is_default_managed_loopback(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    is_loopback_url(raw) && url.port() == Some(18180)
}

fn last_lines(raw: &str, count: usize) -> String {
    raw.lines()
        .rev()
        .take(count)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}

/// Converts raw runner stderr into a plain-language explanation without dumping
/// exit codes, ports, or internal tool names to the user.
pub fn friendly_runner_exit_message(details: &str, os_release: &str) -> String {
    if let Some(hint) = missing_library_hint(details, os_release) {
        return hint;
    }
    let lower = details.to_ascii_lowercase();
    if [
        "out of memory",
        "failed to allocate",
        "bad_alloc",
        "cannot allocate memory",
        "mmap failed",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "This computer doesn't have enough free memory to load this model. Try a lighter model in Models."
            .to_string();
    }
    if [
        "unknown model architecture",
        "unknown pre-tokenizer",
        "unknown tokenizer",
        "unknown tensor type",
        "unsupported tensor type",
        "unsupported gguf",
        "key not found in model",
        "unknown ggml type",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "This model needs a newer AI engine than Keel has right now. Pick another model, or set a newer engine in Settings."
            .to_string();
    }
    if [
        "failed to load model",
        "invalid gguf",
        "gguf_init_from_file",
        "not a gguf",
        "corrupt",
        "truncated",
        "unexpected eof",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "This model file looks damaged and couldn't load. Repair it in Models, or pick a different model."
            .to_string();
    }
    "This model couldn't start on this computer. Try a lighter model in Models.".to_string()
}

#[cfg(test)]
mod runner_check_tests {
    use super::*;

    const FEDORA: &str = "NAME=\"Fedora Linux\"\nID=fedora\nVERSION_ID=45\n";
    const UBUNTU: &str = "ID=ubuntu\nID_LIKE=debian\n";

    #[test]
    fn fedora_openssl3_gap_names_the_compat_package() {
        let out = "/r/llama-server: error while loading shared libraries: libssl.so.3: cannot open shared object file: No such file or directory";
        let hint = missing_library_hint(out, FEDORA).unwrap();
        assert!(hint.contains("libssl.so.3"), "{hint}");
        assert!(hint.contains("sudo dnf install openssl3-libs"), "{hint}");
    }

    #[test]
    fn debian_family_gets_apt() {
        let out = "x: error while loading shared libraries: libgomp.so.1: cannot open";
        let hint = missing_library_hint(out, UBUNTU).unwrap();
        assert!(hint.contains("sudo apt install libgomp1"), "{hint}");
    }

    #[test]
    fn unknown_library_still_explains_without_a_guess() {
        let out = "x: error while loading shared libraries: libweird.so.9: cannot open";
        let hint = missing_library_hint(out, FEDORA).unwrap();
        assert!(
            hint.contains("libweird.so.9") && !hint.contains("sudo"),
            "{hint}"
        );
    }

    #[test]
    fn other_failures_are_not_called_missing_libraries() {
        assert!(missing_library_hint("Segmentation fault", FEDORA).is_none());
    }

    #[test]
    fn runner_exit_messages_stay_plain_language() {
        let oom =
            friendly_runner_exit_message("ggml_backend_alloc: failed to allocate buffer", FEDORA);
        assert!(
            oom.contains("enough free memory") && !oom.contains("ggml"),
            "{oom}"
        );

        let bad_file = friendly_runner_exit_message(
            "llama_model_load: failed to load model from x.gguf",
            FEDORA,
        );
        assert!(
            bad_file.contains("damaged") && !bad_file.contains("gguf"),
            "{bad_file}"
        );

        let generic = friendly_runner_exit_message("exit status 1", FEDORA);
        assert!(
            !generic.contains("exit status") && !generic.contains("llama-server"),
            "{generic}"
        );

        let qwen4 = friendly_runner_exit_message(
            "llama_model_load: error loading model: error loading model vocabulary: unknown pre-tokenizer type: 'qwen4'\nllama_model_load_from_file_impl: failed to load model",
            FEDORA,
        );
        assert!(
            qwen4.contains("newer AI engine") && !qwen4.contains("damaged"),
            "{qwen4}"
        );
        let missing_key = friendly_runner_exit_message(
            "error loading model hyperparameters: key not found in model: qwen4.block_count\nfailed to load model",
            FEDORA,
        );
        assert!(
            missing_key.contains("newer AI engine") && !missing_key.contains("damaged"),
            "{missing_key}"
        );
    }

    #[test]
    fn detects_loopback_and_default_managed_port() {
        assert!(is_default_managed_loopback("http://127.0.0.1:18180/v1"));
        assert!(is_default_managed_loopback("http://localhost:18180/v1"));
        assert!(is_default_managed_loopback("http://[::1]:18180/v1"));
        assert!(!is_default_managed_loopback("http://127.0.0.1:11434/v1"));
        assert!(!is_default_managed_loopback("http://127.0.0.1:1234/v1"));
        assert!(!is_default_managed_loopback(
            "https://models.example.com:18180/v1"
        ));
        assert!(is_loopback_url("http://127.0.0.1:11434/v1"));
        assert!(!is_loopback_url("https://models.example.com/v1"));
    }

    #[tokio::test]
    async fn probe_sends_authorization_bearer_when_key_set() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{"data":[{"id":"remote-model"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            request
        });
        let ids =
            probe_openai_models_with_auth(&format!("http://{addr}/v1"), Some("sk-fixture-key"))
                .await
                .unwrap();
        assert_eq!(ids, vec!["remote-model".to_string()]);
        let request = server.await.unwrap();
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-fixture-key"),
            "missing auth header in: {request}"
        );
        assert!(
            request.starts_with("GET /v1/models"),
            "unexpected request: {request}"
        );
    }

    #[test]
    fn a_busy_port_is_swapped_for_a_reserved_one() {
        let held = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy = held.local_addr().unwrap().port();
        let reserved = reserve_port(busy).unwrap();
        let address = reserved.local_addr().unwrap();
        assert_ne!(address.port(), busy);
        assert!(address.ip().is_loopback());
        let client = std::net::TcpStream::connect(address).unwrap();
        assert_eq!(reserved.accept().unwrap().1, client.local_addr().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_working_program_passes_the_check() {
        check_runner_starts(Path::new("/usr/bin/true")).unwrap();
        assert!(check_runner_starts(Path::new("/usr/bin/false")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn kill_noted_runner_stops_the_process_without_the_child_handle() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = crate::appimage::std_command("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        note_runner_pid(Some(child.id()));
        kill_noted_runner();
        let status = child.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_runner_dies_when_its_parent_dies() {
        let mut command = crate::appimage::tokio_command("python3");
        command
            .arg("-c")
            .arg(
                "import ctypes; libc=ctypes.CDLL(None); sig=ctypes.c_int(); \
                 libc.prctl(2, ctypes.byref(sig)); raise SystemExit(0 if sig.value==9 else 1)",
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        bind_runner_lifetime(&mut command);
        let status = command.status().await.unwrap();
        assert!(
            status.success(),
            "runner was not armed with parent-death SIGKILL"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_runner_lifetime {
    use super::*;

    /// Plays Keel: starts a runner the way Keel does, prints its pid, and waits
    /// to be killed. Does nothing in an ordinary test run.
    #[tokio::test]
    async fn stand_in_for_keel() {
        if std::env::var_os("KEEL_TEST_STAND_IN").is_none() {
            return;
        }
        let mut command = crate::appimage::tokio_command("ping");
        command
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null());
        bind_runner_lifetime(&mut command);
        let child = command.spawn().unwrap();
        tie_to_this_process(&child);
        println!("runner={}", child.id().unwrap());
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    fn is_running(pid: u32) -> bool {
        let out = crate::appimage::std_command("tasklist")
            .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }

    #[test]
    fn the_runner_stops_when_keel_is_killed() {
        use std::io::BufRead;
        let mut keel = crate::appimage::std_command(std::env::current_exe().unwrap())
            .args(["windows_runner_lifetime::stand_in_for_keel", "--nocapture"])
            .env("KEEL_TEST_STAND_IN", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let runner: u32 = std::io::BufReader::new(keel.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .find_map(|line| line.split("runner=").nth(1)?.trim().parse().ok())
            .expect("the stand-in started a runner");
        assert!(is_running(runner));
        // TerminateProcess, like "End task": none of Keel's own code runs.
        keel.kill().unwrap();
        keel.wait().unwrap();
        for _ in 0..50 {
            if !is_running(runner) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        force_kill_pid(runner);
        panic!("the runner went on after Keel was killed");
    }
}

#[cfg(all(test, unix))]
mod room_for_the_next_model {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn free_memory_is_measured_after_the_old_model_stopped() {
        let dir = std::env::temp_dir().join(format!("keel-room-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = crate::appimage::tokio_command("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        // An engine that sees less free memory while the old model runs.
        let engine = dir.join("llama-server");
        std::fs::write(dir.join("libggml-vulkan.so"), "").unwrap();
        std::fs::write(
            &engine,
            format!(
                "#!/bin/sh\nfree=1900\nkill -0 {} 2>/dev/null && free=200\necho \"  Vulkan1: NVIDIA GeForce MX150 (2048 MiB, $free MiB free)\"\n",
                old.id().unwrap()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(crate::hardware::probe_devices(&engine)[0].free_mib, 200);

        let mut runtime = RuntimeManager::default();
        runtime.child = Some(old);
        assert_eq!(runtime.make_room(&engine).await[0].free_mib, 1900);
        assert!(!runtime.is_managed());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

fn resolve_headless_engine(
    data_dir: &Path,
    cfg: &crate::sessions::DesktopConfig,
    machine: &crate::hardware::Machine,
) -> Option<PathBuf> {
    if let Some(pb) = crate::setup::explicit_user_engine(data_dir, cfg.llama_server_path.as_deref())
        .filter(|p| check_runner_starts(p).is_ok())
    {
        return Some(pb);
    }
    let want_graphics = crate::hardware::should_prepare_graphics(
        &cfg.run_where,
        machine.graphics_chip(),
        crate::setup::installed_graphics_runtime(data_dir).is_some(),
    );
    if want_graphics {
        let external_graphics = find_llama_server(None).filter(|p| {
            crate::hardware::graphics_library_present(p) && check_runner_starts(p).is_ok()
        });
        if let Some(installed) = crate::setup::installed_graphics_runtime(data_dir)
            .filter(|p| check_runner_starts(p).is_ok())
        {
            if let Some(ref ext) = external_graphics {
                if runner_build_number(ext).unwrap_or(0)
                    > runner_build_number(&installed).unwrap_or(0)
                {
                    return Some(ext.clone());
                }
            }
            return Some(installed);
        }
        if let Some(ext) = external_graphics
            .or_else(|| crate::hardware::graphics_binary(None))
            .filter(|p| check_runner_starts(p).is_ok())
        {
            return Some(ext);
        }
    }
    let external_cpu = find_llama_server(None).filter(|p| check_runner_starts(p).is_ok());
    if let Some(installed) =
        crate::setup::installed_runtime(data_dir).filter(|p| check_runner_starts(p).is_ok())
    {
        if let Some(ref ext) = external_cpu {
            if runner_build_number(ext).unwrap_or(0) > runner_build_number(&installed).unwrap_or(0)
            {
                return Some(ext.clone());
            }
        }
        return Some(installed);
    }
    external_cpu
}

/// Builds an on-demand model starter for headless `keel-desktop-cli host` so
/// phone messages and scheduled runs wake a locally installed model without
/// needing `--base-url`. Never triggers a surprise download.
pub fn headless_model_starter(
    data_dir: PathBuf,
    config: std::sync::Arc<tokio::sync::Mutex<crate::sessions::DesktopConfig>>,
    runtime: std::sync::Arc<tokio::sync::Mutex<RuntimeManager>>,
    preferred_model: Option<String>,
) -> crate::mobile_host::EnsureModel {
    std::sync::Arc::new(move || {
        let data_dir = data_dir.clone();
        let config = std::sync::Arc::clone(&config);
        let runtime = std::sync::Arc::clone(&runtime);
        let preferred_model = preferred_model.clone();
        Box::pin(async move {
            {
                let mut rt = runtime.lock().await;
                if matches!(rt.status().state.as_str(), "running" | "external") {
                    return Ok(());
                }
            }
            let cfg = config.lock().await.clone();
            if cfg
                .external_base_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty())
            {
                return Ok(());
            }
            let models = crate::models::list_models(&data_dir, &cfg.custom_model_paths);
            let failed = crate::model_check::failed_model_ids(&data_dir);
            let preferred_id = if let Some(requested) = preferred_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                models
                    .iter()
                    .find(|m| {
                        m.id == requested
                            || m.name.eq_ignore_ascii_case(requested)
                            || m.file_name == requested
                    })
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| requested.to_string())
            } else if failed.iter().any(|id| id == &cfg.selected_model_id) {
                crate::model_check::offered_model_id(&cfg.selected_model_id, &failed)
            } else {
                cfg.selected_model_id.clone()
            };
            let mut pool: Vec<crate::models::CatalogModel> = models
                .iter()
                .filter(|m| !failed.iter().any(|id| id == &m.id))
                .cloned()
                .collect();
            let pool_can_start = pool
                .iter()
                .any(|m| m.installed && !m.damaged && m.local_path.is_some());
            if !pool_can_start {
                pool = models;
            }
            let candidates = crate::models::candidate_models_for_auto_start(&pool, &preferred_id);
            if candidates.is_empty() {
                bail!("No downloaded local model is available to start automatically. Download a model in Keel Desktop or pass --base-url.");
            }
            let machine = crate::hardware::detect_machine();
            let engine = resolve_headless_engine(&data_dir, &cfg, &machine).context(
                "Keel's local AI engine isn't installed yet. Run Setup in Keel Desktop or pass --base-url.",
            )?;
            let engine_str = engine.to_string_lossy().into_owned();
            let settings_bin = cfg.llama_server_path.as_deref().filter(|b| {
                !b.trim().is_empty()
                    && !crate::setup::is_managed_runtime_path(&data_dir, Path::new(b))
            });
            let ram_gb = crate::setup::system_ram_gb();
            let mut last_error: Option<anyhow::Error> = None;

            for cand in candidates {
                let Some(path_str) = cand.local_path.as_deref() else {
                    continue;
                };
                let mmproj = crate::models::find_mmproj_for_model(Path::new(path_str));
                let mmproj_bytes = mmproj
                    .as_deref()
                    .and_then(|p| std::fs::metadata(p).ok())
                    .map(|m| m.len())
                    .unwrap_or(0);
                let total_bytes = cand.bytes.saturating_add(mmproj_bytes);
                let started = {
                    let mut rt = runtime.lock().await;
                    if matches!(rt.status().state.as_str(), "running" | "external") {
                        return Ok(());
                    }
                    let devices = rt.make_room(&engine).await;
                    let advice = crate::hardware::advise(
                        &machine,
                        &cfg.run_where,
                        &cfg.graphics_share,
                        total_bytes,
                        &devices,
                    );
                    let ctx_size = crate::setup::effective_context_size(
                        cand.context_size,
                        cfg.context_window,
                        ram_gb,
                    );
                    rt.start_model(ModelLaunch {
                        model_id: &cand.id,
                        model_path: Path::new(path_str),
                        context_size: ctx_size,
                        custom_bin: Some(&engine_str),
                        offload_args: &advice.args,
                        run_where: &cfg.run_where,
                        graphics_share: &cfg.graphics_share,
                        settings_bin,
                        mmproj_path: mmproj.as_deref(),
                    })
                    .await
                };
                match started {
                    Ok(_) => {
                        config.lock().await.selected_model_id = cand.id;
                        return Ok(());
                    }
                    Err(err) => {
                        last_error = Some(err);
                    }
                }
            }
            match last_error {
                Some(err) => Err(err),
                None => bail!("No downloaded local model could start automatically."),
            }
        })
    })
}

#[cfg(test)]
mod headless_starter_tests {
    use super::*;

    #[tokio::test]
    async fn headless_model_starter_skips_when_external_already_configured() {
        let dir = std::env::temp_dir().join(format!("keel-headless-ext-{}", uuid::Uuid::new_v4()));
        let cfg = crate::sessions::DesktopConfig {
            external_base_url: Some("http://127.0.0.1:9999/v1".to_string()),
            ..Default::default()
        };
        let config = std::sync::Arc::new(tokio::sync::Mutex::new(cfg));
        let runtime = std::sync::Arc::new(tokio::sync::Mutex::new(RuntimeManager::new(0)));
        let starter = headless_model_starter(dir, config, std::sync::Arc::clone(&runtime), None);
        starter().await.unwrap();
        assert_eq!(runtime.lock().await.status().state, "stopped");

        // Also skips when RuntimeManager is already marked external.
        let cfg2 = crate::sessions::DesktopConfig {
            external_base_url: None,
            ..Default::default()
        };
        let config2 = std::sync::Arc::new(tokio::sync::Mutex::new(cfg2));
        runtime
            .lock()
            .await
            .set_external_url("http://127.0.0.1:9998/v1", Some("ext".into()));
        let starter2 = headless_model_starter(
            std::env::temp_dir().join(format!("keel-headless-ext2-{}", uuid::Uuid::new_v4())),
            config2,
            runtime,
            None,
        );
        starter2().await.unwrap();
    }

    #[tokio::test]
    async fn headless_model_starter_reports_clear_error_when_no_model_installed() {
        let dir =
            std::env::temp_dir().join(format!("keel-headless-empty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = std::sync::Arc::new(tokio::sync::Mutex::new(
            crate::sessions::DesktopConfig::default(),
        ));
        let runtime = std::sync::Arc::new(tokio::sync::Mutex::new(RuntimeManager::new(0)));
        let starter = headless_model_starter(dir.clone(), config, runtime, None);
        let err = starter().await.unwrap_err().to_string();
        assert!(
            err.contains("No downloaded local model is available"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
