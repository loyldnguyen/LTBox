//! Update handlers for the ADB Tools tab.

use crate::*;
use iced::Task;
use ltbox_core::tr_args;
use std::path::PathBuf;
use std::sync::Arc;

impl App {
    fn active_adb_serial(&self) -> Option<String> {
        let serial = self.device.serial.trim();
        (!serial.is_empty()).then(|| serial.to_string())
    }

    pub(crate) fn refresh_scrcpy_detection(&mut self) {
        self.adb_tools.scrcpy_detected_path =
            resolve_scrcpy_binary().map(|p| p.to_string_lossy().into_owned());
    }

    pub(crate) fn update_adb_tools(&mut self, msg: AdbToolsMsg) -> Task<Message> {
        match msg {
            AdbToolsMsg::StartScrcpy => {
                if self.operation.is_running() || self.adb_tools.scrcpy_running {
                    return Task::none();
                }
                if !matches!(self.device.connection, ConnectionStatus::Adb) {
                    self.error_msg = Some(self.t("err_no_adb_device_replug").to_string());
                    return Task::none();
                }
                let Some(scrcpy_path) = resolve_scrcpy_binary() else {
                    self.error_msg = Some(self.t("err_adbtools_scrcpy_not_found").to_string());
                    return Task::none();
                };
                let adb_bin = resolve_adb_for_scrcpy(Some(&scrcpy_path));
                let serial = self.active_adb_serial();
                let cfg = ScrcpyLaunchConfig {
                    scrcpy_bin: scrcpy_path,
                    adb_bin,
                    serial,
                    child_slot: Arc::clone(&self.adb_tools.scrcpy_child),
                    stop_requested: Arc::clone(&self.adb_tools.scrcpy_stop_requested),
                };
                self.adb_tools.scrcpy_running = true;
                self.adb_tools.status_notice = None;
                self.error_msg = None;
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || run_scrcpy_worker(cfg))
                            .await
                            .unwrap_or_else(|_| Err(ltbox_core::i18n::tr("err_task_failed")))
                    },
                    |r| Message::AdbTools(AdbToolsMsg::ScrcpyExited(r)),
                )
            }
            AdbToolsMsg::StopScrcpy => {
                self.adb_tools.stop_scrcpy_child();
                Task::none()
            }
            AdbToolsMsg::ScrcpyExited(res) => {
                self.adb_tools.scrcpy_running = false;
                if let Err(e) = res {
                    self.error_msg = Some(e);
                }
                if self.can_poll_device() {
                    return self.update(Message::PollDevice);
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
        }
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
