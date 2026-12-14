//! ADB Tools view: scrcpy screen mirror + Android 3-button nav bar, A/B slot switch,
//! APK installer, and `/sdcard/Download` file pusher.

use crate::focus_button::{self as button, button};
use crate::*;
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Element, Length, Theme};
use ltbox_core::tr_args;
use ltbox_device::edl::FlashSlot;
use theme::with_alpha;

const ADB_TOOLS_MAX_WIDTH: f32 = 820.0;

struct FileQueueCardSpec<'a> {
    title: String,
    desc: String,
    empty_hint: String,
    pick_label: String,
    clear_label: String,
    run_label: String,
    files: &'a [String],
    enabled: bool,
    on_pick: Message,
    on_clear: Message,
    on_run: Message,
    on_remove: fn(usize) -> Message,
}

fn section_card<'a>(
    header: Element<'a, Message>,
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    let contents = column![
        container(header).padding([14.0, 18.0]).width(Length::Fill),
        iced::widget::rule::horizontal(1).style(shell_rule_style),
        container(body).padding([16.0, 18.0]).width(Length::Fill),
    ]
    .width(Length::Fill);

    container(contents)
        .width(Length::Fill)
        .style(|t: &Theme| {
            let p = pal_of(t);
            container::Style {
                background: Some(p.surface_container.into()),
                border: iced::Border {
                    color: p.outline_variant,
                    width: 1.0,
                    radius: theme::shape::MD.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn status_pill(copy: String, highlight: bool) -> Element<'static, Message> {
    container(
        text(copy)
            .size(theme::text_size::LABEL_SMALL)
            .font(theme::emphasis::medium())
            .style(move |t: &Theme| iced::widget::text::Style {
                color: Some(if highlight {
                    pal_of(t).on_primary_container
                } else {
                    pal_of(t).on_surface_variant
                }),
            })
            .wrapping(iced::widget::text::Wrapping::None),
    )
    .height(Length::Fixed(24.0))
    .padding([0, 10])
    .align_y(iced::alignment::Vertical::Center)
    .style(move |t: &Theme| container::Style {
        background: Some(
            if highlight {
                pal_of(t).primary_container
            } else {
                pal_of(t).surface_container_high
            }
            .into(),
        ),
        border: iced::Border {
            radius: theme::shape::FULL.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

fn nav_bar_key_btn<'a>(
    glyph: iced::widget::Text<'static, Theme, iced::Renderer>,
    label: String,
    enabled: bool,
    key: AndroidKey,
) -> Element<'a, Message> {
    let content = row![
        glyph.size(16),
        text(label).size(theme::text_size::BODY_MEDIUM)
    ]
    .spacing(8)
    .align_y(iced::Alignment::Center);
    button(
        container(content)
            .width(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(Length::FillPortion(1))
    .height(Length::Fixed(42.0))
    .padding([0, 12])
    .on_press_maybe(enabled.then_some(Message::AdbTools(AdbToolsMsg::SendKey(key))))
    .style(|t: &Theme, status| {
        let p = pal_of(t);
        let disabled = matches!(status, button::Status::Disabled);
        let alpha = if disabled {
            0.0
        } else {
            theme::state_alpha(status)
        };
        let border_color = if disabled {
            with_alpha(p.outline_variant, 0.5)
        } else {
            p.outline_variant
        };
        button::Style {
            background: Some(theme::mix_color(p.surface_container_lowest, p.primary, alpha).into()),
            text_color: if disabled {
                with_alpha(p.on_surface, 0.38)
            } else {
                p.on_surface
            },
            border: iced::Border {
                color: border_color,
                width: 1.0,
                radius: theme::shape::FULL.into(),
            },
            ..Default::default()
        }
    })
    .into()
}

fn small_key_btn<'a>(label: String, enabled: bool, key: AndroidKey) -> Element<'a, Message> {
    m3_outlined_button(label)
        .on_press_maybe(enabled.then_some(Message::AdbTools(AdbToolsMsg::SendKey(key))))
        .into()
}

fn dock_btn<'a>(
    label: String,
    enabled: bool,
    primary: bool,
    on_press: Message,
) -> Element<'a, Message> {
    let content = text(label)
        .size(theme::text_size::BODY_SMALL)
        .font(theme::emphasis::medium())
        .wrapping(iced::widget::text::Wrapping::None);
    button(
        container(content)
            .width(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(Length::FillPortion(1))
    .height(Length::Fixed(34.0))
    .padding([0, 10])
    .on_press_maybe(enabled.then_some(on_press))
    .style(move |t: &Theme, status| {
        let p = pal_of(t);
        let disabled = matches!(status, button::Status::Disabled);
        let alpha = if disabled {
            0.0
        } else {
            theme::state_alpha(status)
        };
        let base_bg = if primary {
            p.primary_container
        } else {
            p.surface_container_lowest
        };
        let fg = if primary {
            p.on_primary_container
        } else {
            p.on_surface
        };
        let border_color = if primary {
            with_alpha(p.primary, if disabled { 0.3 } else { 0.6 })
        } else if disabled {
            with_alpha(p.outline_variant, 0.5)
        } else {
            p.outline_variant
        };
        button::Style {
            background: Some(theme::mix_color(base_bg, p.primary, alpha).into()),
            text_color: if disabled { with_alpha(fg, 0.38) } else { fg },
            border: iced::Border {
                color: border_color,
                width: 1.0,
                radius: theme::shape::FULL.into(),
            },
            ..Default::default()
        }
    })
    .into()
}

fn file_queue_card(spec: FileQueueCardSpec<'_>) -> Element<'_, Message> {
    let header = row![
        text(spec.title)
            .size(theme::text_size::TITLE_MEDIUM)
            .font(theme::emphasis::medium())
            .width(Length::Fill),
        status_pill(spec.files.len().to_string(), !spec.files.is_empty()),
    ]
    .spacing(12)
    .align_y(iced::Alignment::Center);

    let mut body = column![
        text(spec.desc)
            .size(theme::text_size::BODY_SMALL)
            .style(muted_style)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
    ]
    .spacing(12.0)
    .width(Length::Fill);

    if spec.files.is_empty() {
        body = body.push(
            container(
                text(spec.empty_hint)
                    .size(theme::text_size::BODY_SMALL)
                    .style(muted_style),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .style(|t: &Theme| container::Style {
                background: Some(pal_of(t).surface_container_low.into()),
                border: iced::Border {
                    radius: theme::shape::SM.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
    } else {
        let mut list = column![].spacing(4.0).width(Length::Fill);
        let on_remove = spec.on_remove;
        for (idx, raw_path) in spec.files.iter().enumerate() {
            let file_name = std::path::Path::new(raw_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| raw_path.clone());
            let item_row = row![
                icon::recent_file().size(16).style(muted_style),
                text(file_name)
                    .size(theme::text_size::BODY_MEDIUM)
                    .font(theme::emphasis::medium())
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                m3_icon_button(icon::kpm_remove(), 16.0, m3_standard_icon_button_style)
                    .on_press(on_remove(idx)),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center);
            list = list.push(
                container(item_row)
                    .padding([4, 10])
                    .width(Length::Fill)
                    .style(|t: &Theme| container::Style {
                        background: Some(pal_of(t).surface_container_low.into()),
                        border: iced::Border {
                            radius: theme::shape::SM.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
            );
        }
        body = body.push(list);
    }

    let mut actions = row![m3_outlined_button(spec.pick_label).on_press(spec.on_pick)]
        .spacing(10)
        .align_y(iced::Alignment::Center);
    if !spec.files.is_empty() {
        actions = actions.push(m3_text_button(spec.clear_label).on_press(spec.on_clear));
    }
    actions = actions.push(Space::new().width(Length::Fill));
    actions = actions.push(
        m3_filled_button(spec.run_label)
            .on_press_maybe((spec.enabled && !spec.files.is_empty()).then_some(spec.on_run)),
    );
    body = body.push(actions);

    section_card(header.into(), body.into())
}

impl App {
    pub(crate) fn view_adb_tools(&self) -> Element<'_, Message> {
        let conn = self.device.connection;
        let adb_ready = matches!(conn, ConnectionStatus::Adb);
        let slot_switch_ready = matches!(
            conn,
            ConnectionStatus::Adb
                | ConnectionStatus::AdbRecovery
                | ConnectionStatus::Fastboot
                | ConnectionStatus::Edl
        );
        let busy = self.operation.is_running();

        let scrcpy_card = self.adb_tools_scrcpy_card(adb_ready, busy);
        let slot_card = self.adb_tools_slot_card(slot_switch_ready, busy);
        let apk_card = file_queue_card(FileQueueCardSpec {
            title: self.t("adbtools_apk_title").to_string(),
            desc: self.t("adbtools_apk_desc").to_string(),
            empty_hint: self.t("adbtools_apk_empty").to_string(),
            pick_label: self.t("adbtools_apk_pick").to_string(),
            clear_label: self.t("adbtools_clear").to_string(),
            run_label: self.t("adbtools_apk_install").to_string(),
            files: &self.adb_tools.apk_files,
            enabled: adb_ready && !busy,
            on_pick: Message::AdbTools(AdbToolsMsg::PickApks),
            on_clear: Message::AdbTools(AdbToolsMsg::ClearApks),
            on_run: Message::AdbTools(AdbToolsMsg::InstallApks),
            on_remove: |idx| Message::AdbTools(AdbToolsMsg::RemoveApk(idx)),
        });
        let push_card = file_queue_card(FileQueueCardSpec {
            title: self.t("adbtools_push_title").to_string(),
            desc: self.t("adbtools_push_desc").to_string(),
            empty_hint: self.t("adbtools_push_empty").to_string(),
            pick_label: self.t("adbtools_push_pick").to_string(),
            clear_label: self.t("adbtools_clear").to_string(),
            run_label: self.t("adbtools_push_send").to_string(),
            files: &self.adb_tools.push_files,
            enabled: adb_ready && !busy,
            on_pick: Message::AdbTools(AdbToolsMsg::PickPushFiles),
            on_clear: Message::AdbTools(AdbToolsMsg::ClearPushFiles),
            on_run: Message::AdbTools(AdbToolsMsg::PushFiles),
            on_remove: |idx| Message::AdbTools(AdbToolsMsg::RemovePushFile(idx)),
        });

        let mut cards = column![].spacing(16.0).width(Length::Fill);
        if let Some(notice) = &self.adb_tools.status_notice {
            cards = cards.push(centered_max_width(
                self.message_banner(
                    BannerSeverity::Warning,
                    icon::op_done(),
                    self.t("adbtools_notice_title").to_string(),
                    text(notice.clone())
                        .size(theme::text_size::BODY_MEDIUM)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                ),
                ADB_TOOLS_MAX_WIDTH,
            ));
        }
        cards = cards
            .push(centered_max_width(scrcpy_card, ADB_TOOLS_MAX_WIDTH))
            .push(centered_max_width(slot_card, ADB_TOOLS_MAX_WIDTH))
            .push(centered_max_width(apk_card, ADB_TOOLS_MAX_WIDTH))
            .push(centered_max_width(push_card, ADB_TOOLS_MAX_WIDTH));

        let body = scrollable(container(cards).padding(24.0).width(Length::Fill))
            .style(m3_scrollable_style)
            .width(Length::Fill)
            .height(Length::Fill);

        column![
            large_top_app_bar(
                self.t("adbtools_title").to_string(),
                Some(self.t("adbtools_subtitle").to_string()),
            ),
            body,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn adb_tools_scrcpy_card(&self, adb_ready: bool, busy: bool) -> Element<'_, Message> {
        let scrcpy_path = self.adb_tools.active_scrcpy_path();
        let pill = if self.adb_tools.scrcpy_running {
            status_pill(self.t("adbtools_scrcpy_status_running").to_string(), true)
        } else if self.adb_tools.scrcpy_downloading {
            status_pill(
                self.t("adbtools_scrcpy_status_downloading").to_string(),
                true,
            )
        } else if scrcpy_path.is_some() {
            status_pill(self.t("adbtools_scrcpy_status_ready").to_string(), true)
        } else {
            status_pill(self.t("adbtools_scrcpy_status_missing").to_string(), false)
        };

        let header = row![
            text(self.t("adbtools_scrcpy_title").to_string())
                .size(theme::text_size::TITLE_MEDIUM)
                .font(theme::emphasis::medium())
                .width(Length::Fill),
            pill,
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center);

        let path_line = match scrcpy_path {
            Some(path) => tr_args!(
                "adbtools_scrcpy_path",
                path = elide_path_middle(path, 520.0)
            ),
            None => self.t("adbtools_scrcpy_missing_hint").to_string(),
        };

        let options = row![
            iced::widget::checkbox(self.adb_tools.scrcpy_stay_awake)
                .label(self.t("adbtools_scrcpy_stay_awake").to_string())
                .on_toggle(|v| Message::AdbTools(AdbToolsMsg::ToggleStayAwake(v)))
                .size(18.0)
                .spacing(8.0)
                .text_size(theme::text_size::BODY_SMALL)
                .style(m3_checkbox_style),
            iced::widget::checkbox(self.adb_tools.scrcpy_turn_screen_off)
                .label(self.t("adbtools_scrcpy_screen_off").to_string())
                .on_toggle(|v| Message::AdbTools(AdbToolsMsg::ToggleTurnScreenOff(v)))
                .size(18.0)
                .spacing(8.0)
                .text_size(theme::text_size::BODY_SMALL)
                .style(m3_checkbox_style),
            iced::widget::checkbox(self.adb_tools.scrcpy_no_audio)
                .label(self.t("adbtools_scrcpy_no_audio").to_string())
                .on_toggle(|v| Message::AdbTools(AdbToolsMsg::ToggleNoAudio(v)))
                .size(18.0)
                .spacing(8.0)
                .text_size(theme::text_size::BODY_SMALL)
                .style(m3_checkbox_style),
        ]
        .spacing(20)
        .align_y(iced::Alignment::Center);

        let launch_btn = if self.adb_tools.scrcpy_running {
            m3_filled_button(self.t("adbtools_scrcpy_stop").to_string())
                .on_press(Message::AdbTools(AdbToolsMsg::StopScrcpy))
        } else {
            let can_start = adb_ready && !busy && scrcpy_path.is_some();
            m3_filled_button(self.t("adbtools_scrcpy_start").to_string())
                .on_press_maybe(can_start.then_some(Message::AdbTools(AdbToolsMsg::StartScrcpy)))
        };

        let download_btn = m3_outlined_button(self.t("adbtools_scrcpy_download").to_string())
            .on_press_maybe(
                (!busy && !self.adb_tools.scrcpy_downloading && !self.adb_tools.scrcpy_running)
                    .then_some(Message::AdbTools(AdbToolsMsg::DownloadScrcpy)),
            );
        let browse_btn = m3_outlined_button(self.t("adbtools_scrcpy_browse").to_string())
            .on_press_maybe(
                (!self.adb_tools.scrcpy_running)
                    .then_some(Message::AdbTools(AdbToolsMsg::PickScrcpyBinary)),
            );
        let mut controls = row![launch_btn]
            .spacing(10)
            .align_y(iced::Alignment::Center);
        if self.adb_tools.scrcpy_running && self.adb_tools.controls_window_id.is_none() {
            controls = controls.push(
                m3_outlined_button(self.t("adbtools_controls_open").to_string())
                    .on_press(Message::AdbTools(AdbToolsMsg::OpenControlsWindow)),
            );
        }
        controls = controls.push(download_btn).push(browse_btn);

        let keys_enabled = adb_ready && !busy;
        let nav_bar = container(
            row![
                nav_bar_key_btn(
                    icon::fab_back(),
                    self.t("adbtools_nav_back").to_string(),
                    keys_enabled,
                    AndroidKey::Back,
                ),
                nav_bar_key_btn(
                    icon::nav_dashboard(),
                    self.t("adbtools_nav_home").to_string(),
                    keys_enabled,
                    AndroidKey::Home,
                ),
                nav_bar_key_btn(
                    icon::win_maximize(),
                    self.t("adbtools_nav_recents").to_string(),
                    keys_enabled,
                    AndroidKey::Recents,
                ),
            ]
            .spacing(10)
            .width(Length::Fill)
            .align_y(iced::Alignment::Center),
        )
        .padding([10, 12])
        .width(Length::Fill)
        .style(|t: &Theme| container::Style {
            background: Some(pal_of(t).surface_container_high.into()),
            border: iced::Border {
                radius: theme::shape::LG.into(),
                ..Default::default()
            },
            ..Default::default()
        });

        let hardware_keys = row![
            small_key_btn(
                self.t("adbtools_key_power").to_string(),
                keys_enabled,
                AndroidKey::Power,
            ),
            small_key_btn(
                self.t("adbtools_key_vol_down").to_string(),
                keys_enabled,
                AndroidKey::VolumeDown,
            ),
            small_key_btn(
                self.t("adbtools_key_vol_up").to_string(),
                keys_enabled,
                AndroidKey::VolumeUp,
            ),
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center);

        let body = column![
            text(self.t("adbtools_scrcpy_desc").to_string())
                .size(theme::text_size::BODY_SMALL)
                .style(muted_style)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            text(path_line)
                .size(theme::text_size::LABEL_SMALL)
                .font(theme::mono_font())
                .style(muted_style)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            options,
            controls,
            iced::widget::rule::horizontal(1).style(shell_rule_style),
            text(self.t("adbtools_nav_title").to_string())
                .size(theme::text_size::BODY_SMALL)
                .font(theme::emphasis::medium()),
            nav_bar,
            hardware_keys,
        ]
        .spacing(12.0)
        .width(Length::Fill);

        section_card(header.into(), body.into())
    }

    fn adb_tools_slot_card(&self, ready: bool, busy: bool) -> Element<'_, Message> {
        let current_slot = self.device.slot.trim();
        let slot_label = match current_slot {
            "_a" | "a" => "slot_a".to_string(),
            "_b" | "b" => "slot_b".to_string(),
            _ => self.t("common_unknown").to_string(),
        };
        let is_a = matches!(current_slot, "_a" | "a");
        let is_b = matches!(current_slot, "_b" | "b");

        let slot_pill = status_pill(
            tr_args!("adbtools_slot_current", slot = slot_label),
            is_a || is_b,
        );
        let header = row![
            text(self.t("adbtools_slot_title").to_string())
                .size(theme::text_size::TITLE_MEDIUM)
                .font(theme::emphasis::medium())
                .width(Length::Fill),
            slot_pill,
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center);

        let can_switch = ready && !busy && !self.adb_tools.scrcpy_running;
        let reboot_toggle = iced::widget::checkbox(self.adb_tools.reboot_after_slot_switch)
            .label(self.t("adbtools_slot_reboot_after").to_string())
            .on_toggle(|v| Message::AdbTools(AdbToolsMsg::ToggleRebootAfterSwitch(v)))
            .size(18.0)
            .spacing(8.0)
            .text_size(theme::text_size::BODY_SMALL)
            .style(m3_checkbox_style);

        let buttons = row![
            m3_outlined_button(self.t("adbtools_slot_switch_a").to_string()).on_press_maybe(
                (can_switch && !is_a)
                    .then_some(Message::AdbTools(AdbToolsMsg::SwitchSlot(FlashSlot::A))),
            ),
            m3_outlined_button(self.t("adbtools_slot_switch_b").to_string()).on_press_maybe(
                (can_switch && !is_b)
                    .then_some(Message::AdbTools(AdbToolsMsg::SwitchSlot(FlashSlot::B))),
            ),
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center);

        let body = column![
            text(self.t("adbtools_slot_desc").to_string())
                .size(theme::text_size::BODY_SMALL)
                .style(muted_style)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            reboot_toggle,
            buttons,
        ]
        .spacing(12.0)
        .width(Length::Fill);

        section_card(header.into(), body.into())
    }

    pub(crate) fn view_scrcpy_controls_window(&self) -> Element<'_, Message> {
        let busy = self.operation.is_running();
        let adb_ready = matches!(self.device.connection, ConnectionStatus::Adb);
        let keys_enabled = adb_ready && !busy;

        let nav_row = row![
            nav_bar_key_btn(
                icon::fab_back(),
                self.t("adbtools_nav_back").to_string(),
                keys_enabled,
                AndroidKey::Back,
            ),
            nav_bar_key_btn(
                icon::nav_dashboard(),
                self.t("adbtools_nav_home").to_string(),
                keys_enabled,
                AndroidKey::Home,
            ),
            nav_bar_key_btn(
                icon::win_maximize(),
                self.t("adbtools_nav_recents").to_string(),
                keys_enabled,
                AndroidKey::Recents,
            ),
        ]
        .spacing(8)
        .width(Length::Fill);

        let hw_row = row![
            dock_btn(
                self.t("adbtools_key_power").to_string(),
                keys_enabled,
                false,
                Message::AdbTools(AdbToolsMsg::SendKey(AndroidKey::Power)),
            ),
            dock_btn(
                self.t("adbtools_key_vol_down").to_string(),
                keys_enabled,
                false,
                Message::AdbTools(AdbToolsMsg::SendKey(AndroidKey::VolumeDown)),
            ),
            dock_btn(
                self.t("adbtools_key_vol_up").to_string(),
                keys_enabled,
                false,
                Message::AdbTools(AdbToolsMsg::SendKey(AndroidKey::VolumeUp)),
            ),
        ]
        .spacing(8)
        .width(Length::Fill);

        let actions_row = row![
            dock_btn(
                self.t("adbtools_apk_install").to_string(),
                keys_enabled,
                true,
                Message::AdbTools(AdbToolsMsg::QuickInstallApks),
            ),
            dock_btn(
                self.t("adbtools_controls_push_short").to_string(),
                keys_enabled,
                true,
                Message::AdbTools(AdbToolsMsg::QuickPushFiles),
            ),
            dock_btn(
                self.t("adbtools_scrcpy_stop").to_string(),
                self.adb_tools.scrcpy_running,
                false,
                Message::AdbTools(AdbToolsMsg::StopScrcpy),
            ),
        ]
        .spacing(8)
        .width(Length::Fill);

        let (status_line, is_error) = if busy {
            (self.t("adbtools_controls_busy").to_string(), false)
        } else if let Some(err) = &self.error_msg {
            (err.clone(), true)
        } else if let Some(notice) = &self.adb_tools.status_notice {
            (notice.clone(), false)
        } else {
            (self.t("adbtools_nav_title").to_string(), false)
        };

        let status_label = text(status_line)
            .size(theme::text_size::LABEL_SMALL)
            .style(move |t: &Theme| iced::widget::text::Style {
                color: Some(if is_error {
                    pal_of(t).error
                } else {
                    pal_of(t).on_surface_variant
                }),
            })
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph);

        let content = column![nav_row, hw_row, actions_row, status_label]
            .spacing(8.0)
            .width(Length::Fill);

        container(content)
            .padding(12.0)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|t: &Theme| container::Style {
                background: Some(pal_of(t).surface.into()),
                ..Default::default()
            })
            .into()
    }
}
