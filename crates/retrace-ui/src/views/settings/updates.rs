//! Updates of Retrace.

use gpui_kit::component::Disableable;
use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::{Context, FontWeight, IntoElement, ParentElement, Styled, div, px};
use retrace_config::InstallUpdates;
use retrace_core::{percent, tr};
use retrace_ui::theme;
use retrace_ui::updates::package::built_in_key;
use retrace_ui::updates::{self, UpdateCheck};

use crate::app::RetraceApp;
use crate::updating::UpdateDownload;
use crate::views::trimming::progress_bar;
use crate::views::widgets::{key, note, option, option_group, text_key};

use super::rows::{change, field_row, section, setting_switch_row, switch, switch_row};

pub(super) fn render_updates_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let check = &app.state.update_check;
    let version = env!("CARGO_PKG_VERSION");
    let general = &app.settings.draft.general;

    let newer = match check {
        UpdateCheck::Newer(version) => Some(version.as_str()),
        _ => None,
    };
    let download = &app.update_download;
    let status = newer
        .and_then(|version| download.describe(version))
        .unwrap_or_else(|| check.describe());
    let offers_page = newer.is_some()
        && !download.is_ready()
        && download.percent().is_none()
        && !matches!(download, UpdateDownload::Installing);

    let status = if download.is_ready() {
        let after = tr(
            "Retrace closes for a moment and opens again. What is in memory now is lost.",
            "Retrace kısa süre kapanıp yeniden açılır. Şu an bellekte olan kayıt silinir.",
        );
        format!("{status} {after}")
    } else {
        status
    };

    let install_options = [InstallUpdates::OnRequest, InstallUpdates::OnStartOrQuit]
        .into_iter()
        .enumerate()
        .map(|(idx, when)| {
            option(
                ("upd-install-when", idx),
                when.to_string(),
                general.install_updates == when,
                change(cx, move |config| config.general.install_updates = when),
            )
        })
        .collect::<Vec<_>>();

    let keys = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::space_sm()))
        .children(download.percent().map(|done| {
            let label = percent(done);
            progress_bar(
                "upd-progress",
                done,
                Some(tr!("Downloading {label}", "İndiriliyor {label}")),
            )
            .w(px(190.0))
            .h(px(36.0))
        }))
        .children(download.percent().map(|_| {
            text_key("upd-cancel", tr("Cancel", "İptal"))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_update_download(cx)))
        }))
        .children(
            download
                .is_ready()
                .then(|| update_key("upd-install", app, cx)),
        )
        .children((newer.is_some() && download.can_start()).then(|| {
            key("upd-download", tr("Download", "İndir"))
                .on_click(cx.listener(|this, _, _, cx| this.download_update(cx)))
        }))
        .children(offers_page.then(|| {
            key(
                "upd-open-release",
                tr("Open download page", "İndirme sayfasını aç"),
            )
            .on_click(|_, _, cx| cx.open_url(updates::RELEASE_PAGE))
        }))
        .children(newer.is_none().then(|| {
            key("upd-check-now", tr("Check now", "Şimdi denetle"))
                .disabled(*check == UpdateCheck::Running)
                .on_click(cx.listener(|this, _, _, cx| this.look_for_update(cx)))
        }))
        .child(
            text_key("upd-notes", tr("What's new", "Yenilikler"))
                .on_click(|_, _, cx| cx.open_url(&updates::notes_of_this_version())),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(
            section(tr("Version", "Sürüm")).child(field_row(
                tr("Installed version", "Yüklü sürüm"),
                None,
                None,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::space_md()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .pt(px(7.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!("Retrace {version}")),
                            )
                            .child(note(status)),
                    )
                    .child(keys),
            )),
        )
        .child(
            section(tr("Automatic", "Otomatik"))
                .child(setting_switch_row(
                    "upd-check-for-updates",
                    tr("Look for new versions", "Yeni sürümleri denetle"),
                    tr(
                        "Asks GitHub when this window opens, and tells you on the dashboard.",
                        "Bu pencere açılınca GitHub'a sorar ve ana sayfada haber verir.",
                    ),
                    general.check_for_updates,
                    cx,
                    |config| &mut config.general.check_for_updates,
                ))
                .children(built_in_key().is_some().then(|| {
                    switch_row(
                        tr("Download new versions", "Yeni sürümleri indir"),
                        tr(
                            "About 50 MB, in the background.",
                            "Yaklaşık 50 MB, arka planda.",
                        ),
                        Switch::new("upd-download-updates")
                            .checked(general.check_for_updates && general.download_updates)
                            .disabled(!general.check_for_updates)
                            .on_click(switch(cx, |config| &mut config.general.download_updates)),
                    )
                }))
                .children(built_in_key().is_some().then(|| {
                    field_row(
                        tr("Install them", "Kurulum zamanı"),
                        Some(tr(
                            "Never in the middle of a recording, unless you ask for it.",
                            "Sen istemedikçe kaydın ortasında kurulmaz.",
                        )),
                        None,
                        option_group(install_options),
                    )
                })),
        )
}

/// Installs a new version that has been downloaded.
pub fn update_key(id: &'static str, app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Button {
    key(id, tr("Restart and update", "Yeniden başlat ve güncelle"))
        .disabled(app.trim_job.is_some())
        .on_click(cx.listener(|this, _, _, cx| this.restart_and_update(cx)))
}
