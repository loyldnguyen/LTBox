//! Update handlers for the ADB Tools tab.

use crate::*;
use iced::Task;
use ltbox_core::tr_args;
use std::path::PathBuf;
use std::sync::Arc;

fn push_unique_paths(target: &mut Vec<String>, picked: Vec<String>) {
    for path in picked {
        if !target.contains(&path) {
            target.push(path);
        }
    }
}

impl App {
    fn active_adb_serial(&self) -> Option<String> {
        let serial = self.device.serial.trim();
        (!serial.is_empty()).then(|| serial.to_string())
    }

    pub(crate) fn refresh_scrcpy_detection(&mut self) {
        if !self.adb_tools.scrcpy_downloading {
            self.adb_tools.scrcpy_detected_path =
                resolve_scrcpy_binary(None).map(|p| p.to_string_lossy().into_owned());
        }
    }

    pub(crate) fn update_adb_tools(&mut self, msg: AdbToolsMsg) -> Task<Message> {
        match msg {
            AdbToolsMsg::PickScrcpyBinary => {
                let spec = pickers::FilePickSpec::single();
                pickers::pick_file_for(spec, &self.recent_paths, |p| {
                    Message::AdbTools(AdbToolsMsg::ScrcpyBinaryPicked(p))
                })
            }
            AdbToolsMsg::ScrcpyBinaryPicked(picked) => {
                let Some(raw) = picked else {
                    return Task::none();
                };
                match normalize_scrcpy_candidate(std::path::Path::new(&raw)) {
                    Some(bin) => {
                        let path_str = bin.to_string_lossy().into_owned();
                        self.adb_tools.scrcpy_custom_path = Some(path_str.clone());
                        let notice = tr_args!("adbtools_notice_scrcpy_ready", path = path_str);
                        self.adb_tools.status_notice = Some(notice);
                        self.error_msg = None;
                    }
                    None => {
                        let err = tr_args!("err_adbtools_scrcpy_invalid_path", path = raw);
                        self.error_msg = Some(err);
                    }
                }
                Task::none()
            }
            AdbToolsMsg::DownloadScrcpy => {
                if self.operation.is_running() || self.adb_tools.scrcpy_downloading {
                    return Task::none();
                }
                self.adb_tools.scrcpy_downloading = true;
                self.adb_tools.status_notice = None;
                self.begin_op(View::AdbTools);
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(download_scrcpy_worker)
                            .await
                            .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
                    },
                    |r| Message::AdbTools(AdbToolsMsg::DownloadScrcpyDone(r)),
                )
            }
            AdbToolsMsg::DownloadScrcpyDone(res) => {
                self.adb_tools.scrcpy_downloading = false;
                match res {
                    Ok(path) => {
                        self.end_op();
                        self.flush_exec_done_log();
                        self.adb_tools.scrcpy_detected_path = Some(path.clone());
                        self.adb_tools.scrcpy_custom_path = None;
                        self.adb_tools.status_notice =
                            Some(tr_args!("adbtools_notice_scrcpy_ready", path = path));
                    }
                    Err(e) => {
                        self.fail_op();
                        self.error_msg = Some(e);
                    }
                }
                Task::none()
            }
            AdbToolsMsg::ToggleTurnScreenOff(on) => {
                self.adb_tools.scrcpy_turn_screen_off = on;
                Task::none()
            }
            AdbToolsMsg::ToggleStayAwake(on) => {
                self.adb_tools.scrcpy_stay_awake = on;
                Task::none()
            }
            AdbToolsMsg::ToggleNoAudio(on) => {
                self.adb_tools.scrcpy_no_audio = on;
                Task::none()
            }
            AdbToolsMsg::StartScrcpy => {
                if self.operation.is_running() || self.adb_tools.scrcpy_running {
                    return Task::none();
                }
                if !matches!(self.device.connection, ConnectionStatus::Adb) {
                    self.error_msg = Some(self.t("err_no_adb_device_replug").to_string());
                    return Task::none();
                }
                let Some(scrcpy_path) = resolve_scrcpy_binary(self.adb_tools.active_scrcpy_path())
                else {
                    self.error_msg = Some(self.t("err_adbtools_scrcpy_not_found").to_string());
                    return Task::none();
                };
                let adb_bin = resolve_adb_for_scrcpy(Some(&scrcpy_path));
                let serial = self.active_adb_serial();
                let cfg = ScrcpyLaunchConfig {
                    scrcpy_bin: scrcpy_path,
                    adb_bin,
                    serial,
                    turn_screen_off: self.adb_tools.scrcpy_turn_screen_off,
                    stay_awake: self.adb_tools.scrcpy_stay_awake,
                    no_audio: self.adb_tools.scrcpy_no_audio,
                    child_slot: Arc::clone(&self.adb_tools.scrcpy_child),
                    stop_requested: Arc::clone(&self.adb_tools.scrcpy_stop_requested),
                };
                self.adb_tools.scrcpy_running = true;
                self.adb_tools.status_notice = None;
                self.error_msg = None;
                let scrcpy_task = Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || run_scrcpy_worker(cfg))
                            .await
                            .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
                    },
                    |r| Message::AdbTools(AdbToolsMsg::ScrcpyExited(r)),
                );
                Task::batch([scrcpy_task, self.open_scrcpy_controls_window()])
            }
            AdbToolsMsg::StopScrcpy => {
                self.adb_tools.stop_scrcpy_child();
                self.close_scrcpy_controls_window()
            }
            AdbToolsMsg::ScrcpyExited(res) => {
                self.adb_tools.scrcpy_running = false;
                if let Err(e) = res {
                    self.error_msg = Some(e);
                }
                let close_task = self.close_scrcpy_controls_window();
                if self.can_poll_device() {
                    return Task::batch([close_task, self.update(Message::PollDevice)]);
                }
                close_task
            }
            AdbToolsMsg::SendKey(key) => {
                if self.operation.is_running()
                    || !matches!(self.device.connection, ConnectionStatus::Adb)
                {
                    return Task::none();
                }
                let scrcpy_running = self.adb_tools.scrcpy_running;
                let scrcpy_path = self.adb_tools.active_scrcpy_path().map(PathBuf::from);
                let adb_bin = resolve_adb_for_scrcpy(scrcpy_path.as_deref());
                let serial = self.active_adb_serial();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            send_android_key_worker(key, scrcpy_running, adb_bin, serial)
                        })
                        .await
                        .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
                    },
                    |r| Message::AdbTools(AdbToolsMsg::SendKeyDone(r)),
                )
            }
            AdbToolsMsg::SendKeyDone(res) => {
                if let Err(e) = res {
                    self.error_msg = Some(e);
                }
                Task::none()
            }
            AdbToolsMsg::PickApks => {
                let spec = pickers::FilePickSpec::multi().with_filter("APK", &["apk"]);
                pickers::pick_files_for(spec, &self.recent_paths, |files| {
                    Message::AdbTools(AdbToolsMsg::ApksPicked(files))
                })
            }
            AdbToolsMsg::ApksPicked(files) => {
                if let Some(files) = files {
                    push_unique_paths(&mut self.adb_tools.apk_files, files);
                }
                Task::none()
            }
            AdbToolsMsg::RemoveApk(index) => {
                if index < self.adb_tools.apk_files.len() {
                    self.adb_tools.apk_files.remove(index);
                }
                Task::none()
            }
            AdbToolsMsg::ClearApks => {
                self.adb_tools.apk_files.clear();
                Task::none()
            }
            AdbToolsMsg::InstallApks => {
                let paths = self.adb_tools.apk_files.clone();
                self.start_install_apks(paths)
            }
            AdbToolsMsg::InstallApksDone(res) => {
                match res {
                    Ok(count) => {
                        self.end_op();
                        self.flush_exec_done_log();
                        self.adb_tools.apk_files.clear();
                        let notice =
                            tr_args!("adbtools_notice_apks_installed", count = count.to_string());
                        self.adb_tools.status_notice = Some(notice);
                    }
                    Err(e) => {
                        self.fail_op();
                        self.error_msg = Some(e);
                    }
                }
                Task::none()
            }
            AdbToolsMsg::PickPushFiles => {
                let spec = pickers::FilePickSpec::multi();
                pickers::pick_files_for(spec, &self.recent_paths, |files| {
                    Message::AdbTools(AdbToolsMsg::PushFilesPicked(files))
                })
            }
            AdbToolsMsg::PushFilesPicked(files) => {
                if let Some(files) = files {
                    push_unique_paths(&mut self.adb_tools.push_files, files);
                }
                Task::none()
            }
            AdbToolsMsg::RemovePushFile(index) => {
                if index < self.adb_tools.push_files.len() {
                    self.adb_tools.push_files.remove(index);
                }
                Task::none()
            }
            AdbToolsMsg::ClearPushFiles => {
                self.adb_tools.push_files.clear();
                Task::none()
            }
            AdbToolsMsg::PushFiles => {
                let paths = self.adb_tools.push_files.clone();
                self.start_push_files(paths)
            }
            AdbToolsMsg::PushFilesDone(res) => {
                match res {
                    Ok(count) => {
                        self.end_op();
                        self.flush_exec_done_log();
                        self.adb_tools.push_files.clear();
                        let notice =
                            tr_args!("adbtools_notice_files_pushed", count = count.to_string());
                        self.adb_tools.status_notice = Some(notice);
                    }
                    Err(e) => {
                        self.fail_op();
                        self.error_msg = Some(e);
                    }
                }
                Task::none()
            }
            AdbToolsMsg::ToggleRebootAfterSwitch(on) => {
                self.adb_tools.reboot_after_slot_switch = on;
                Task::none()
            }
            AdbToolsMsg::SwitchSlot(slot) => {
                if self.operation.is_running() || self.adb_tools.scrcpy_running {
                    return Task::none();
                }
                let conn = self.device.connection;
                if !matches!(
                    conn,
                    ConnectionStatus::Adb
                        | ConnectionStatus::AdbRecovery
                        | ConnectionStatus::Fastboot
                        | ConnectionStatus::Edl
                ) {
                    let err = self.t("err_adbtools_slot_needs_device").to_string();
                    self.error_msg = Some(err);
                    return Task::none();
                }
                if let Some(remembered) = self.remembered_loader_for_model()
                    && let Ok(resolved) = self.resolve_loader_input(&remembered)
                {
                    return self.start_edl_slot_switch(slot, PathBuf::from(resolved));
                }
                self.pick_loader(move |path| {
                    Message::AdbTools(AdbToolsMsg::SwitchSlotWithLoader(slot, path))
                })
            }
            AdbToolsMsg::SwitchSlotWithLoader(slot, path) => {
                let Some(loader_input) = path else {
                    return Task::none();
                };
                let loader = match self.resolve_loader_input(&loader_input) {
                    Ok(p) => PathBuf::from(p),
                    Err(msg) => {
                        self.error_msg = Some(msg);
                        return Task::none();
                    }
                };
                self.start_edl_slot_switch(slot, loader)
            }
            AdbToolsMsg::SwitchSlotDone(res) => {
                match res {
                    Ok(slot) => {
                        self.end_op();
                        self.flush_exec_done_log();
                        let slot_label = match slot {
                            ltbox_device::edl::FlashSlot::A => "slot_a",
                            ltbox_device::edl::FlashSlot::B => "slot_b",
                        };
                        self.device.slot = slot.suffix().to_string();
                        let notice = tr_args!("adbtools_notice_slot_switched", slot = slot_label);
                        self.adb_tools.status_notice = Some(notice);
                    }
                    Err(e) => {
                        self.fail_op();
                        self.error_msg = Some(e);
                    }
                }
                Task::none()
            }
            AdbToolsMsg::OpenControlsWindow => {
                if self.adb_tools.scrcpy_running {
                    return self.open_scrcpy_controls_window();
                }
                Task::none()
            }
            AdbToolsMsg::CloseControlsWindow => self.close_scrcpy_controls_window(),
            AdbToolsMsg::QuickInstallApks => {
                if self.operation.is_running() {
                    return Task::none();
                }
                if !matches!(self.device.connection, ConnectionStatus::Adb) {
                    self.error_msg = Some(self.t("err_no_adb_device_replug").to_string());
                    return Task::none();
                }
                let spec = pickers::FilePickSpec::multi().with_filter("APK", &["apk"]);
                pickers::pick_files_for(spec, &self.recent_paths, |files| {
                    Message::AdbTools(AdbToolsMsg::QuickApksPicked(files))
                })
            }
            AdbToolsMsg::QuickApksPicked(files) => {
                let Some(paths) = files else {
                    return Task::none();
                };
                self.start_install_apks(paths)
            }
            AdbToolsMsg::QuickPushFiles => {
                if self.operation.is_running() {
                    return Task::none();
                }
                if !matches!(self.device.connection, ConnectionStatus::Adb) {
                    self.error_msg = Some(self.t("err_no_adb_device_replug").to_string());
                    return Task::none();
                }
                let spec = pickers::FilePickSpec::multi();
                pickers::pick_files_for(spec, &self.recent_paths, |files| {
                    Message::AdbTools(AdbToolsMsg::QuickPushFilesPicked(files))
                })
            }
            AdbToolsMsg::QuickPushFilesPicked(files) => {
                let Some(paths) = files else {
                    return Task::none();
                };
                self.start_push_files(paths)
            }
        }
    }

    fn open_scrcpy_controls_window(&mut self) -> Task<Message> {
        if self.adb_tools.controls_window_id.is_some() {
            return Task::none();
        }
        let settings = iced::window::Settings {
            size: iced::Size::new(460.0, 198.0),
            resizable: false,
            decorations: true,
            level: iced::window::Level::AlwaysOnTop,
            exit_on_close_request: false,
            icon: crate::app_window_icon(),
            ..Default::default()
        };
        let (id, open_task) = iced::window::open(settings);
        self.adb_tools.controls_window_id = Some(id);
        open_task.discard()
    }

    fn close_scrcpy_controls_window(&mut self) -> Task<Message> {
        self.adb_tools
            .controls_window_id
            .take()
            .map(iced::window::close)
            .unwrap_or_else(Task::none)
    }

    fn start_install_apks(&mut self, paths: Vec<String>) -> Task<Message> {
        if self.operation.is_running() || paths.is_empty() {
            return Task::none();
        }
        if !matches!(self.device.connection, ConnectionStatus::Adb) {
            self.error_msg = Some(self.t("err_no_adb_device_replug").to_string());
            return Task::none();
        }
        let scrcpy_running = self.adb_tools.scrcpy_running;
        let scrcpy_path = self.adb_tools.active_scrcpy_path().map(PathBuf::from);
        let adb_bin = resolve_adb_for_scrcpy(scrcpy_path.as_deref());
        let serial = self.active_adb_serial();
        self.adb_tools.status_notice = None;
        self.error_msg = None;
        self.begin_op(View::AdbTools);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    install_apks_worker(paths, scrcpy_running, adb_bin, serial)
                })
                .await
                .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
            },
            |r| Message::AdbTools(AdbToolsMsg::InstallApksDone(r)),
        )
    }

    fn start_push_files(&mut self, paths: Vec<String>) -> Task<Message> {
        if self.operation.is_running() || paths.is_empty() {
            return Task::none();
        }
        if !matches!(self.device.connection, ConnectionStatus::Adb) {
            self.error_msg = Some(self.t("err_no_adb_device_replug").to_string());
            return Task::none();
        }
        let scrcpy_running = self.adb_tools.scrcpy_running;
        let scrcpy_path = self.adb_tools.active_scrcpy_path().map(PathBuf::from);
        let adb_bin = resolve_adb_for_scrcpy(scrcpy_path.as_deref());
        let serial = self.active_adb_serial();
        self.adb_tools.status_notice = None;
        self.error_msg = None;
        self.begin_op(View::AdbTools);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    push_files_worker(paths, scrcpy_running, adb_bin, serial)
                })
                .await
                .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
            },
            |r| Message::AdbTools(AdbToolsMsg::PushFilesDone(r)),
        )
    }

    fn start_edl_slot_switch(
        &mut self,
        slot: ltbox_device::edl::FlashSlot,
        loader: PathBuf,
    ) -> Task<Message> {
        if !loader.exists() {
            let err = tr_args!("err_loader_missing", path = loader.display());
            self.error_msg = Some(err);
            return Task::none();
        }
        let conn = self.device.connection;
        let reboot_after = self.adb_tools.reboot_after_slot_switch;
        self.adb_tools.status_notice = None;
        self.error_msg = None;
        self.begin_op(View::AdbTools);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    switch_slot_edl_worker(conn, loader, slot, reboot_after)
                })
                .await
                .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
            },
            |r| Message::AdbTools(AdbToolsMsg::SwitchSlotDone(r)),
        )
    }
}
