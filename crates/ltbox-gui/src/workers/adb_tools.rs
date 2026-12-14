//! Off-UI-thread workers for ADB Tools: `scrcpy` auto-discovery/download/launch,
//! Android key injection, APK installation, `/sdcard/Download` file push, and A/B slot switch.

use crate::{AndroidKey, ConnectionStatus, ensure_edl, open_edl_session};
use ltbox_core::{i18n::tr, live_tr, tr_args};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SCRCPY_REPO: &str = "Genymobile/scrcpy";

pub(crate) struct ScrcpyLaunchConfig {
    pub(crate) scrcpy_bin: PathBuf,
    pub(crate) adb_bin: Option<PathBuf>,
    pub(crate) serial: Option<String>,
    pub(crate) turn_screen_off: bool,
    pub(crate) stay_awake: bool,
    pub(crate) no_audio: bool,
    pub(crate) child_slot: Arc<Mutex<Option<Child>>>,
    pub(crate) stop_requested: Arc<AtomicBool>,
}

fn hidden_command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

pub(crate) fn scrcpy_cache_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ltbox")
        .join("tools")
        .join("scrcpy")
}

fn find_file_in_dir(dir: &Path, filename: &str, max_depth: usize) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let direct = dir.join(filename);
    if direct.is_file() {
        return Some(direct);
    }
    if max_depth == 0 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && let Some(found) = find_file_in_dir(&path, filename, max_depth - 1)
        {
            return Some(found);
        }
    }
    None
}

fn find_in_path(filename: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Normalize a user-picked `scrcpy` path (either the binary itself or its folder).
pub(crate) fn normalize_scrcpy_candidate(path: &Path) -> Option<PathBuf> {
    let name = exe_name("scrcpy");
    if path.is_file() {
        Some(path.to_path_buf())
    } else {
        find_file_in_dir(path, &name, 1)
    }
}

fn bundled_scrcpy_candidates(exe_dir: &Path) -> Vec<PathBuf> {
    let name = exe_name("scrcpy");
    let beside_exe = exe_dir.join("scrcpy").join(&name);
    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![beside_exe];
        if let Some(contents_dir) = exe_dir.parent() {
            let macos_dir = contents_dir.join("Resources").join("scrcpy");
            candidates.push(macos_dir.join(&name));
        }
        candidates
    }
    #[cfg(not(target_os = "macos"))]
    {
        vec![beside_exe]
    }
}

/// Find the custom `scrcpy` binary bundled alongside LTBox, if present.
fn bundled_scrcpy_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    bundled_scrcpy_candidates(exe_dir)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Find an installed, bundled, or cached `scrcpy` binary, preferring `custom` if valid.
pub(crate) fn resolve_scrcpy_binary(custom: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = custom.map(str::trim).filter(|s| !s.is_empty())
        && let Some(found) = normalize_scrcpy_candidate(Path::new(raw))
    {
        return Some(found);
    }
    if let Some(found) = bundled_scrcpy_binary() {
        return Some(found);
    }
    let name = exe_name("scrcpy");
    let cache_bin = scrcpy_cache_dir().join("bin");
    if let Some(found) = find_file_in_dir(&cache_bin, &name, 3) {
        return Some(found);
    }
    if let Some(found) = find_in_path(&name) {
        return Some(found);
    }
    #[cfg(target_os = "macos")]
    for candidate in ["/opt/homebrew/bin/scrcpy", "/usr/local/bin/scrcpy"] {
        let path = Path::new(candidate);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    None
}

/// Locate an `adb` CLI binary (bundled with `scrcpy`, in cache, in `PATH`, or standard SDK paths).
pub(crate) fn resolve_adb_for_scrcpy(scrcpy_bin: Option<&Path>) -> Option<PathBuf> {
    let adb_name = exe_name("adb");
    if let Some(dir) = scrcpy_bin.and_then(Path::parent) {
        let sibling = dir.join(&adb_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let cache_bin = scrcpy_cache_dir().join("bin");
    if let Some(found) = find_file_in_dir(&cache_bin, &adb_name, 3) {
        return Some(found);
    }
    if let Some(found) = find_in_path(&adb_name) {
        return Some(found);
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in ["/opt/homebrew/bin/adb", "/usr/local/bin/adb"] {
            let path = Path::new(candidate);
            if path.is_file() {
                return Some(path.to_path_buf());
            }
        }
        if let Some(home) = dirs::home_dir() {
            let sdk_adb = home
                .join("Library/Android/sdk/platform-tools")
                .join(&adb_name);
            if sdk_adb.is_file() {
                return Some(sdk_adb);
            }
        }
    }
    None
}

fn scrcpy_asset_pattern_for_target(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("windows", "x86_64") => Some(("scrcpy-win64-", ".zip")),
        ("windows", "aarch64") => Some(("scrcpy-winarm64-", ".zip")),
        ("macos", "aarch64") => Some(("scrcpy-macos-aarch64-", ".tar.gz")),
        ("macos", "x86_64") => Some(("scrcpy-macos-x86_64-", ".tar.gz")),
        ("linux", "x86_64") => Some(("scrcpy-linux-x86_64-", ".tar.gz")),
        _ => None,
    }
}

fn safe_archive_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn extract_zip_archive(archive_path: &Path, output: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("archive entry {index}: {e}"))?;
        let relative = entry
            .enclosed_name()
            .filter(|path| safe_archive_path(path))
            .ok_or_else(|| format!("archive entry {index} has an unsafe path"))?;
        let destination = output.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&destination, fs::Permissions::from_mode(mode & 0o7777))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn extract_tar_gz_archive(archive_path: &Path, output: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| e.to_string())?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(|e| e.to_string())?;
    for (index, entry) in entries.enumerate() {
        let mut entry = entry.map_err(|e| format!("archive entry {index}: {e}"))?;
        let kind = entry.header().entry_type();
        if !kind.is_dir() && !kind.is_file() && !kind.is_symlink() {
            continue;
        }
        let relative = entry
            .path()
            .map_err(|e| format!("archive entry {index}: {e}"))?
            .into_owned();
        if !safe_archive_path(&relative) {
            return Err(format!("archive entry {index} has an unsafe path"));
        }
        let unpacked = entry
            .unpack_in(output)
            .map_err(|e| format!("archive entry {index}: {e}"))?;
        if !unpacked {
            return Err(format!(
                "archive entry {index} escaped the staging directory"
            ));
        }
    }
    Ok(())
}

/// Download the latest official `scrcpy` release for the current OS/arch into LTBox's cache dir.
pub(crate) fn download_scrcpy_worker() -> Result<String, String> {
    let Some((prefix, suffix)) =
        scrcpy_asset_pattern_for_target(std::env::consts::OS, std::env::consts::ARCH)
    else {
        return Err(tr("err_adbtools_scrcpy_unsupported_platform"));
    };

    let gh = ltbox_core::github::GitHubClient::new(SCRCPY_REPO).map_err(|e| e.to_string())?;
    let (asset_name, url) = gh
        .latest_release_asset_where(|n| n.starts_with(prefix) && n.ends_with(suffix))
        .map_err(|e| tr_args!("err_adbtools_scrcpy_download_failed", error = e.to_string()))?;

    live_tr!(
        "ADBTools",
        "live_adbtools_downloading_scrcpy",
        name = asset_name
    );

    let root = scrcpy_cache_dir();
    let archive_path = root.join(&asset_name);
    let agent = ltbox_core::downloader::build_agent();
    ltbox_core::downloader::stream_with_progress(&agent, &url, &archive_path, |_| {})
        .map_err(|e| tr_args!("err_adbtools_scrcpy_download_failed", error = e.to_string()))?;

    let bin_dir = root.join("bin");
    let _ = fs::remove_dir_all(&bin_dir);
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;

    let extract_res = if asset_name.ends_with(".zip") {
        extract_zip_archive(&archive_path, &bin_dir)
    } else {
        extract_tar_gz_archive(&archive_path, &bin_dir)
    };
    let _ = fs::remove_file(&archive_path);
    extract_res?;

    let scrcpy_bin = find_file_in_dir(&bin_dir, &exe_name("scrcpy"), 3)
        .ok_or_else(|| tr("err_adbtools_scrcpy_missing_in_archive"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&scrcpy_bin, fs::Permissions::from_mode(0o755));
        if let Some(adb_bin) = find_file_in_dir(&bin_dir, &exe_name("adb"), 3) {
            let _ = fs::set_permissions(&adb_bin, fs::Permissions::from_mode(0o755));
        }
    }

    let path_str = scrcpy_bin.to_string_lossy().into_owned();
    live_tr!("ADBTools", "live_adbtools_scrcpy_ready", path = path_str);
    Ok(path_str)
}

fn merge_env_paths(prepend: &[PathBuf], existing: Option<&OsStr>) -> Option<OsString> {
    let mut combined: Vec<PathBuf> = Vec::new();
    for entry in prepend {
        if !entry.as_os_str().is_empty() && !combined.contains(entry) {
            combined.push(entry.clone());
        }
    }
    if let Some(raw) = existing {
        for entry in std::env::split_paths(raw) {
            if !entry.as_os_str().is_empty() && !combined.contains(&entry) {
                combined.push(entry);
            }
        }
    }
    std::env::join_paths(combined).ok()
}

fn configure_adb_env(cmd: &mut Command, adb_bin: Option<&Path>) {
    let mut path_entries = Vec::new();
    if let Some(adb) = adb_bin {
        cmd.env("ADB", adb);
        if let Some(dir) = adb.parent() {
            path_entries.push(dir.to_path_buf());
        }
    }
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            path_entries.push(path);
        }
    }
    if !path_entries.is_empty() {
        let joined = merge_env_paths(&path_entries, std::env::var_os("PATH").as_deref());
        if let Some(path_val) = joined {
            cmd.env("PATH", path_val);
        }
    }

    let key_path = ltbox_core::app_paths::adb_key_path();
    if key_path.is_file() {
        let vendor = merge_env_paths(&[key_path], std::env::var_os("ADB_VENDOR_KEYS").as_deref());
        if let Some(keys) = vendor {
            cmd.env("ADB_VENDOR_KEYS", keys);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AdbDeviceProbe {
    Ready(String),
    Unauthorized(String),
    Empty,
}

fn parse_adb_devices_output(output: &str) -> Vec<(String, String)> {
    let mut devices = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("List of devices") || trimmed.starts_with('*')
        {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(serial), Some(state)) = (parts.next(), parts.next()) {
            devices.push((serial.to_string(), state.to_string()));
        }
    }
    devices
}

fn clean_non_empty(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn find_serial_with_state(
    entries: &[(String, String)],
    wanted: Option<&str>,
    target_state: &str,
) -> Option<String> {
    let serial = wanted?;
    for (candidate, state) in entries {
        if candidate == serial && state == target_state {
            return Some(candidate.clone());
        }
    }
    None
}

fn select_adb_device_serial(
    entries: &[(String, String)],
    preferred: Option<&str>,
) -> AdbDeviceProbe {
    let wanted = clean_non_empty(preferred);
    if let Some(found) = find_serial_with_state(entries, wanted.as_deref(), "device") {
        return AdbDeviceProbe::Ready(found);
    }

    let mut online: Vec<&str> = Vec::new();
    for (serial, state) in entries {
        if state == "device" {
            online.push(serial.as_str());
        }
    }
    if online.len() == 1 {
        return AdbDeviceProbe::Ready(online[0].to_string());
    }

    if let Some(found) = find_serial_with_state(entries, wanted.as_deref(), "unauthorized") {
        return AdbDeviceProbe::Unauthorized(found);
    }
    for (candidate, state) in entries {
        if state == "unauthorized" {
            return AdbDeviceProbe::Unauthorized(candidate.clone());
        }
    }
    if let Some(first) = online.first() {
        return AdbDeviceProbe::Ready((*first).to_string());
    }
    AdbDeviceProbe::Empty
}

fn prepare_adb_for_scrcpy(
    adb_bin: Option<&Path>,
    preferred: Option<&str>,
) -> Result<Option<String>, String> {
    let fallback = clean_non_empty(preferred);
    let Some(adb) = adb_bin else {
        return Ok(fallback);
    };

    if ltbox_device::adb::adb_server_running() {
        let _ = ltbox_device::adb::kill_adb_server();
        std::thread::sleep(Duration::from_millis(300));
    } else {
        std::thread::sleep(Duration::from_millis(200));
    }

    let mut start = hidden_command(adb);
    configure_adb_env(&mut start, Some(adb));
    start.arg("start-server");
    let _ = start.output();

    let mut last_unauth: Option<String> = None;
    for _ in 0..10 {
        let mut cmd = hidden_command(adb);
        configure_adb_env(&mut cmd, Some(adb));
        cmd.arg("devices");
        if let Ok(output) = cmd.output()
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let entries = parse_adb_devices_output(&stdout);
            match select_adb_device_serial(&entries, preferred) {
                AdbDeviceProbe::Ready(serial) => {
                    ltbox_core::live_debug!("[ADBTools] adb device ready for scrcpy: {serial}");
                    return Ok(Some(serial));
                }
                AdbDeviceProbe::Unauthorized(serial) => {
                    last_unauth = Some(serial);
                }
                AdbDeviceProbe::Empty => {}
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    if let Some(serial) = last_unauth {
        return Err(tr_args!(
            "err_adbtools_scrcpy_launch_failed",
            error = format!("device {serial} is unauthorized; allow USB debugging on the device")
        ));
    }
    Ok(fallback)
}

type LogReaderHandle = std::thread::JoinHandle<Vec<String>>;

fn spawn_log_reader<R: io::Read + Send + 'static>(stream: R) -> LogReaderHandle {
    std::thread::spawn(move || {
        let reader = BufReader::new(stream);
        let mut collected = Vec::new();
        for line in reader.lines().map_while(std::result::Result::ok) {
            let trimmed = line.trim().to_string();
            if !trimmed.is_empty() {
                ltbox_core::live!("[scrcpy] {trimmed}");
                collected.push(trimmed);
            }
        }
        collected
    })
}

fn summarize_scrcpy_lines(
    stdout_lines: &[String],
    stderr_lines: &[String],
    status_text: &str,
) -> String {
    let source = if !stderr_lines.is_empty() {
        stderr_lines
    } else {
        stdout_lines
    };
    let mut specific_errors: Vec<&str> = Vec::new();
    for line in source {
        if line.contains("ERROR:") && !line.contains("Server connection failed") {
            specific_errors.push(line.as_str());
        }
    }
    if !specific_errors.is_empty() {
        let start = specific_errors.len().saturating_sub(3);
        return specific_errors[start..].join(" | ");
    }

    let mut non_empty: Vec<&str> = Vec::new();
    for line in source {
        if !line.trim().is_empty() {
            non_empty.push(line.as_str());
        }
    }
    if non_empty.is_empty() {
        return status_text.to_string();
    }
    let start = non_empty.len().saturating_sub(3);
    non_empty[start..].join(" | ")
}

/// Run `scrcpy` until its window exits or `stop_requested` terminates it.
pub(crate) fn run_scrcpy_worker(cfg: ScrcpyLaunchConfig) -> Result<(), String> {
    cfg.stop_requested.store(false, Ordering::Relaxed);
    live_tr!("ADBTools", "live_adbtools_scrcpy_starting");

    let resolved_serial = prepare_adb_for_scrcpy(cfg.adb_bin.as_deref(), cfg.serial.as_deref())?;

    let mut cmd = hidden_command(&cfg.scrcpy_bin);
    configure_adb_env(&mut cmd, cfg.adb_bin.as_deref());
    if let Some(dir) = cfg.scrcpy_bin.parent() {
        cmd.current_dir(dir);
        let server = dir.join("scrcpy-server");
        if server.is_file() {
            cmd.env("SCRCPY_SERVER_PATH", &server);
        }
    }
    cmd.arg("--window-title").arg("LTBox - scrcpy");
    if let Some(serial) = resolved_serial.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(serial);
    } else {
        cmd.arg("-d");
    }
    if cfg.turn_screen_off {
        cmd.arg("--turn-screen-off");
    }
    if cfg.stay_awake {
        cmd.arg("--stay-awake");
    }
    if cfg.no_audio {
        cmd.arg("--no-audio");
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| tr_args!("err_adbtools_scrcpy_launch_failed", error = e.to_string()))?;

    let stdout_handle = child.stdout.take().map(spawn_log_reader);
    let stderr_handle = child.stderr.take().map(spawn_log_reader);

    if let Ok(mut guard) = cfg.child_slot.lock() {
        *guard = Some(child);
    }

    let exit_status = loop {
        std::thread::sleep(Duration::from_millis(150));
        let Ok(mut guard) = cfg.child_slot.lock() else {
            break None;
        };
        let Some(active) = guard.as_mut() else {
            break None;
        };
        match active.try_wait() {
            Ok(Some(status)) => {
                let _ = guard.take();
                break Some(status);
            }
            Ok(None) => continue,
            Err(_) => {
                let _ = guard.take();
                break None;
            }
        }
    };

    let stdout_lines = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr_lines = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    // Release adb server's USB interface claim so LTBox's native polling can resume cleanly.
    let _ = ltbox_device::adb::kill_adb_server();
    live_tr!("ADBTools", "live_adbtools_scrcpy_stopped");

    let stopped = cfg.stop_requested.swap(false, Ordering::Relaxed);
    if stopped {
        return Ok(());
    }
    if let Some(status) = exit_status
        && !status.success()
    {
        let fallback_status = format!("exit code {status}");
        let err = summarize_scrcpy_lines(&stdout_lines, &stderr_lines, &fallback_status);
        return Err(tr_args!("err_adbtools_scrcpy_launch_failed", error = err));
    }
    Ok(())
}

fn run_adb_cli(
    adb_bin: Option<&Path>,
    serial: Option<&str>,
    args: &[&str],
) -> Result<String, String> {
    let bin = adb_bin.ok_or_else(|| tr("err_adbtools_adb_cli_missing"))?;
    let mut cmd = hidden_command(bin);
    configure_adb_env(&mut cmd, Some(bin));
    if let Some(s) = serial.filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(s);
    }
    cmd.args(args);
    let output = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        Err(if msg.is_empty() {
            format!("adb failed with {}", output.status)
        } else {
            msg
        })
    }
}

/// Inject an Android keyevent (`Back`, `Home`, `Recents`, `Power`, `VolumeUp`, `VolumeDown`).
pub(crate) fn send_android_key_worker(
    key: AndroidKey,
    scrcpy_running: bool,
    adb_bin: Option<PathBuf>,
    serial: Option<String>,
) -> Result<(), String> {
    let code = key.keycode().to_string();
    if scrcpy_running {
        run_adb_cli(
            adb_bin.as_deref(),
            serial.as_deref(),
            &["shell", "input", "keyevent", &code],
        )
        .map(|_| ())
        .map_err(|e| tr_args!("err_adbtools_key_failed", error = e))
    } else {
        let mut adb = ltbox_device::adb::AdbManager::new();
        if !adb.check_device().unwrap_or(false) {
            return Err(tr("err_no_adb_device_replug"));
        }
        adb.shell(&format!("input keyevent {code}"))
            .map(|_| ())
            .map_err(|e| tr_args!("err_adbtools_key_failed", error = e.to_string()))
    }
}

/// Install one or more `.apk` files over native USB ADB (or `adb` CLI if `scrcpy` is active).
pub(crate) fn install_apks_worker(
    paths: Vec<String>,
    scrcpy_running: bool,
    adb_bin: Option<PathBuf>,
    serial: Option<String>,
) -> Result<usize, String> {
    if paths.is_empty() {
        return Err(tr("err_adbtools_no_files_selected"));
    }
    for raw in &paths {
        if !Path::new(raw).is_file() {
            return Err(tr_args!("err_path_missing", path = raw));
        }
    }

    let mut adb = if scrcpy_running {
        None
    } else {
        let mut mgr = ltbox_device::adb::AdbManager::new();
        if !mgr.check_device().unwrap_or(false) {
            return Err(tr("err_no_adb_device_replug"));
        }
        Some(mgr)
    };

    for raw in &paths {
        let path = Path::new(raw);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw.clone());
        live_tr!("ADBTools", "live_adbtools_installing_apk", name = name);
        let res = if let Some(mgr) = adb.as_mut() {
            mgr.install(raw).map_err(|e| e.to_string())
        } else {
            run_adb_cli(
                adb_bin.as_deref(),
                serial.as_deref(),
                &["install", "-r", raw],
            )
            .map(|_| ())
        };
        if let Err(e) = res {
            let err = tr_args!("err_adbtools_install_apk_failed", name = name, error = e);
            return Err(err);
        }
        live_tr!("ADBTools", "live_adbtools_apk_installed", name = name);
    }
    Ok(paths.len())
}

pub(crate) fn remote_download_path(local: &Path) -> Result<String, String> {
    let name = local
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| tr_args!("err_path_missing", path = local.display()))?;
    Ok(format!("/sdcard/Download/{name}"))
}

pub(crate) fn shell_single_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Push one or more local files into `/sdcard/Download` and notify Android's MediaScanner.
pub(crate) fn push_files_worker(
    paths: Vec<String>,
    scrcpy_running: bool,
    adb_bin: Option<PathBuf>,
    serial: Option<String>,
) -> Result<usize, String> {
    if paths.is_empty() {
        return Err(tr("err_adbtools_no_files_selected"));
    }
    for raw in &paths {
        if !Path::new(raw).is_file() {
            return Err(tr_args!("err_path_missing", path = raw));
        }
    }

    let mut adb = if scrcpy_running {
        run_adb_cli(
            adb_bin.as_deref(),
            serial.as_deref(),
            &["shell", "mkdir", "-p", "/sdcard/Download"],
        )?;
        None
    } else {
        let mut mgr = ltbox_device::adb::AdbManager::new();
        if !mgr.check_device().unwrap_or(false) {
            return Err(tr("err_no_adb_device_replug"));
        }
        let _ = mgr.shell("mkdir -p /sdcard/Download");
        Some(mgr)
    };

    for raw in &paths {
        let local = Path::new(raw);
        let remote = remote_download_path(local)?;
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw.clone());
        live_tr!("ADBTools", "live_adbtools_pushing_file", name = name);
        let res = if let Some(mgr) = adb.as_mut() {
            mgr.push_file(local, &remote).map_err(|e| e.to_string())
        } else {
            run_adb_cli(
                adb_bin.as_deref(),
                serial.as_deref(),
                &["push", raw, &remote],
            )
            .map(|_| ())
        };
        if let Err(e) = res {
            return Err(tr_args!("err_adbtools_push_failed", name = name, error = e));
        }
        let media_cmd = format!(
            "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d {}",
            shell_single_quote(&format!("file://{remote}"))
        );
        if let Some(mgr) = adb.as_mut() {
            let _ = mgr.shell(&media_cmd);
        } else {
            let _ = run_adb_cli(
                adb_bin.as_deref(),
                serial.as_deref(),
                &["shell", &media_cmd],
            );
        }
        live_tr!("ADBTools", "live_adbtools_file_pushed", name = name);
    }
    Ok(paths.len())
}

/// Switch the active A/B slot (`slot_a` <-> `slot_b`) via EDL without reflashing.
pub(crate) fn switch_slot_edl_worker(
    conn: ConnectionStatus,
    loader: PathBuf,
    target: ltbox_device::edl::FlashSlot,
    reboot_after: bool,
) -> Result<ltbox_device::edl::FlashSlot, String> {
    let slot_name = match target {
        ltbox_device::edl::FlashSlot::A => "slot_a",
        ltbox_device::edl::FlashSlot::B => "slot_b",
    };
    live_tr!("ADBTools", "live_adbtools_switching_slot", slot = slot_name);

    if !matches!(
        conn,
        ConnectionStatus::Adb
            | ConnectionStatus::AdbRecovery
            | ConnectionStatus::Fastboot
            | ConnectionStatus::Edl
    ) {
        return Err(tr("err_adbtools_slot_needs_device"));
    }

    ensure_edl(conn, "ADBTools").map_err(|()| tr("err_edl_transition_failed"))?;
    if !matches!(conn, ConnectionStatus::Edl) {
        std::thread::sleep(Duration::from_secs(2));
    }

    let mut session = open_edl_session(&loader)?;
    session.switch_active_slot(target).map_err(|e| {
        tr_args!(
            "err_adbtools_slot_switch_failed",
            slot = slot_name,
            error = e.to_string()
        )
    })?;
    live_tr!("ADBTools", "live_adbtools_slot_switched", slot = slot_name);

    if reboot_after {
        live_tr!("ADBTools", "live_adbtools_slot_rebooting");
        session.reset_tolerant();
    } else {
        session
            .reset_to_edl()
            .map_err(|e| tr_args!("err_reboot_edl_reset_failed", error = e))?;
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_download_path_places_file_under_sdcard_download() {
        assert_eq!(
            remote_download_path(Path::new("/tmp/my app.zip")).unwrap(),
            "/sdcard/Download/my app.zip"
        );
    }

    #[test]
    fn shell_single_quote_escapes_embedded_quotes() {
        assert_eq!(shell_single_quote("it's ok.apk"), "'it'\\''s ok.apk'");
    }

    #[test]
    fn android_key_codes_match_standard_values() {
        assert_eq!(AndroidKey::Back.keycode(), 4);
        assert_eq!(AndroidKey::Home.keycode(), 3);
        assert_eq!(AndroidKey::Recents.keycode(), 187);
        assert_eq!(AndroidKey::Power.keycode(), 26);
        assert_eq!(AndroidKey::VolumeDown.keycode(), 25);
        assert_eq!(AndroidKey::VolumeUp.keycode(), 24);
    }

    #[test]
    fn scrcpy_asset_pattern_covers_supported_platforms() {
        assert_eq!(
            scrcpy_asset_pattern_for_target("windows", "x86_64"),
            Some(("scrcpy-win64-", ".zip"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("windows", "aarch64"),
            Some(("scrcpy-winarm64-", ".zip"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("macos", "aarch64"),
            Some(("scrcpy-macos-aarch64-", ".tar.gz"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("macos", "x86_64"),
            Some(("scrcpy-macos-x86_64-", ".tar.gz"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("linux", "x86_64"),
            Some(("scrcpy-linux-x86_64-", ".tar.gz"))
        );
        assert!(scrcpy_asset_pattern_for_target("linux", "aarch64").is_none());
    }

    #[test]
    fn merge_env_paths_prepends_and_deduplicates() {
        let prepend = [
            PathBuf::from("/custom/adb"),
            PathBuf::from("/opt/homebrew/bin"),
        ];
        let base = std::env::join_paths(["/opt/homebrew/bin", "/usr/bin"]).unwrap();
        let joined = merge_env_paths(&prepend, Some(base.as_os_str())).unwrap();
        let parsed: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(
            parsed,
            vec![
                PathBuf::from("/custom/adb"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/bin"),
            ]
        );
    }

    #[test]
    fn parse_adb_devices_and_select_serial() {
        let out = concat!(
            "List of devices attached\n",
            "* daemon not running\n",
            "HA12345\tdevice\n",
            "SER2\tunauthorized\n",
        );
        let entries = parse_adb_devices_output(out);
        assert_eq!(
            entries,
            vec![
                ("HA12345".to_string(), "device".to_string()),
                ("SER2".to_string(), "unauthorized".to_string()),
            ]
        );
        assert_eq!(
            select_adb_device_serial(&entries, Some("HA12345")),
            AdbDeviceProbe::Ready("HA12345".to_string())
        );
        assert_eq!(
            select_adb_device_serial(&entries, Some("SER2")),
            AdbDeviceProbe::Ready("HA12345".to_string())
        );
        assert_eq!(
            select_adb_device_serial(&[("SER2".to_string(), "unauthorized".to_string())], None),
            AdbDeviceProbe::Unauthorized("SER2".to_string())
        );
    }

    #[test]
    fn summarize_scrcpy_lines_surfaces_specific_root_cause() {
        let stderr = vec![
            "INFO: scrcpy 5.0.1".to_string(),
            "ERROR: Device is unauthorized".to_string(),
            "ERROR: Server connection failed".to_string(),
        ];
        assert_eq!(
            summarize_scrcpy_lines(&[], &stderr, "exit 1"),
            "ERROR: Device is unauthorized"
        );
    }

    #[test]
    fn bundled_scrcpy_candidates_include_exe_dir() {
        let exe_dir = Path::new("/app/Contents/MacOS");
        let name = exe_name("scrcpy");
        let candidates = bundled_scrcpy_candidates(exe_dir);
        let expected_beside = exe_dir.join("scrcpy").join(&name);
        assert!(candidates.contains(&expected_beside));
        #[cfg(target_os = "macos")]
        {
            let res_dir = Path::new("/app/Contents/Resources/scrcpy");
            assert!(candidates.contains(&res_dir.join(&name)));
        }
    }
}
