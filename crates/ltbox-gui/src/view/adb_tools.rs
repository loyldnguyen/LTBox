//! ADB Tools view: single-button scrcpy launch and EDL A/B slot switch.

use crate::*;
use iced::widget::{column, container, row, scrollable, text};
use iced::{Element, Length, Theme};
use ltbox_core::tr_args;
use ltbox_device::edl::FlashSlot;

const ADB_TOOLS_MAX_WIDTH: f32 = 820.0;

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
            .push(centered_max_width(slot_card, ADB_TOOLS_MAX_WIDTH));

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

        let controls: Element<'_, Message> = if self.adb_tools.scrcpy_running {
            m3_filled_button(self.t("adbtools_scrcpy_stop").to_string())
                .on_press(Message::AdbTools(AdbToolsMsg::StopScrcpy))
                .into()
        } else {
            let can_start = adb_ready && !busy && scrcpy_path.is_some();
            row![
                m3_filled_button(self.t("adbtools_scrcpy_start").to_string()).on_press_maybe(
                    can_start.then_some(Message::AdbTools(AdbToolsMsg::StartScrcpy)),
                ),
                m3_outlined_button(self.t("adbtools_scrcpy_wifi").to_string()).on_press_maybe(
                    can_start.then_some(Message::AdbTools(AdbToolsMsg::StartScrcpyWifi)),
                ),
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center)
            .into()
        };

        let body = column![
            text(self.t("adbtools_scrcpy_desc").to_string())
                .size(theme::text_size::BODY_SMALL)
                .style(muted_style)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
            controls,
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
}
