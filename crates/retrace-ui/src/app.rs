//! Root GPUI application view (`RetraceApp`), top navigation bar, and IPC polling loop.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement,
    Styled, Task, Window, div, px,
};
use retrace_ipc::{IpcRequest, IpcResponse};
use retrace_ui::ipc_client::{IpcBridge, IpcIncoming};
use retrace_ui::state::{
    AppTab, ConnectionStatus, UiAppState, default_data_dir, load_recent_clips_from_store,
};
use retrace_ui::theme;

use crate::views::dashboard::render_dashboard;

/// Interval used to drain incoming IPC messages onto the GPUI loop.
const IPC_POLL_INTERVAL: Duration = Duration::from_millis(30);

/// Root GPUI view hosting the navigation chrome, background IPC bridge, and active tab view.
pub struct RetraceApp {
    /// Decoupled view-model state driving all views.
    pub state: UiAppState,
    ipc: Option<IpcBridge>,
    data_dir: PathBuf,
    _ipc_poller: Option<Task<()>>,
    _gallery_task: Option<Task<()>>,
}

impl RetraceApp {
    /// Constructs the root application view, connects the background IPC worker, and schedules
    /// an initial asynchronous gallery fetch.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut state = UiAppState::new_disconnected();
        let data_dir = default_data_dir();

        let ipc = match IpcBridge::spawn_default() {
            Ok(bridge) => Some(bridge),
            Err(err) => {
                tracing::error!(error = %err, "failed to spawn background IPC worker");
                state.set_connection_status(ConnectionStatus::Error(err.to_string()));
                None
            }
        };

        let mut app = Self {
            state,
            ipc,
            data_dir,
            _ipc_poller: None,
            _gallery_task: None,
        };

        app.refresh_recent_clips(cx);
        if app.ipc.is_some() {
            app.start_ipc_poller(cx);
        }
        app
    }

    fn start_ipc_poller(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(IPC_POLL_INTERVAL).await;
                let keep_running = this
                    .update(cx, |app, cx| {
                        let mut changed = false;
                        let prev_saved_seq = app.state.last_saved_seq;

                        let Some(ipc) = app.ipc.as_mut() else {
                            return false;
                        };
                        let mut drained = Vec::new();
                        while let Some(msg) = ipc.try_recv() {
                            drained.push(msg);
                        }
                        for msg in drained {
                            app.handle_ipc_incoming(msg);
                            changed = true;
                        }

                        if app.state.last_saved_seq != prev_saved_seq {
                            app.refresh_recent_clips(cx);
                        }

                        if changed {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);

                if !keep_running {
                    break;
                }
            }
        });
        self._ipc_poller = Some(task);
    }

    fn handle_ipc_incoming(&mut self, msg: IpcIncoming) {
        match msg {
            IpcIncoming::Status(status) => {
                let became_connected =
                    !self.state.connection_status.is_connected() && status.is_connected();
                self.state.set_connection_status(status);
                if became_connected {
                    self.state.last_error_banner = None;
                }
            }
            IpcIncoming::Event(event) => {
                self.state.apply_event(event);
            }
            IpcIncoming::Response { request, response } => {
                self.handle_ipc_response(*request, *response);
            }
            IpcIncoming::RequestFailed { request, error } => {
                match *request {
                    IpcRequest::SaveReplay { .. } => self.state.save_in_flight = false,
                    IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                        self.state.finish_buffer_toggle();
                    }
                    _ => {}
                }
                self.state.last_error_banner = Some(error);
            }
        }
    }

    fn handle_ipc_response(&mut self, request: IpcRequest, response: IpcResponse) {
        match response {
            IpcResponse::Ok => match request {
                IpcRequest::UpdateConfig(cfg) => {
                    self.state.apply_config(cfg);
                    self.state.last_error_banner = None;
                }
                IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                    self.state.finish_buffer_toggle();
                    self.state.last_error_banner = None;
                }
                _ => {}
            },
            IpcResponse::Status(tel) => {
                self.state
                    .apply_event(retrace_ipc::EngineEvent::TelemetryTick(tel));
            }
            IpcResponse::Config(cfg) => {
                self.state.apply_config(cfg);
            }
            IpcResponse::ReplaySaved { .. } => {
                self.state.save_in_flight = false;
                self.state.last_error_banner = None;
            }
            IpcResponse::Hardware { .. } => {}
            IpcResponse::Error { code, message } => {
                match request {
                    IpcRequest::SaveReplay { .. } => self.state.save_in_flight = false,
                    IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                        self.state.finish_buffer_toggle();
                    }
                    _ => {}
                }
                self.state.last_error_banner = Some(format!("{message} ({code})"));
            }
        }
    }

    pub(crate) fn refresh_recent_clips(&mut self, cx: &mut Context<Self>) {
        let data_dir = self.data_dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_recent_clips_from_store(&data_dir) })
                .await;

            match result {
                Ok(clips) => {
                    let _ = this.update(cx, |app, cx| {
                        app.state.set_recent_clips(clips);
                        cx.notify();
                    });
                }
                Err(err) => {
                    tracing::debug!(error = %err, "could not load recent clips from gallery.db");
                }
            }
        });
        self._gallery_task = Some(task);
    }

    pub(crate) fn save_replay(&mut self, cx: &mut Context<Self>) {
        if self.state.save_in_flight {
            return;
        }
        if let Some(ipc) = &self.ipc
            && ipc.send_request(IpcRequest::SaveReplay {
                duration_override_secs: None,
            })
        {
            self.state.save_in_flight = true;
            cx.notify();
        }
    }

    pub(crate) fn toggle_buffer(&mut self, cx: &mut Context<Self>) {
        if !self.state.connection_status.is_connected() || self.state.buffer_toggle_in_flight {
            return;
        }
        let (req, target) = match self.state.telemetry.state {
            retrace_core::ReplayState::Buffering | retrace_core::ReplayState::Recovering => {
                (IpcRequest::StopBuffer, retrace_core::ReplayState::Stopped)
            }
            retrace_core::ReplayState::Stopped | retrace_core::ReplayState::Error => (
                IpcRequest::StartBuffer,
                retrace_core::ReplayState::Buffering,
            ),
        };
        if let Some(ipc) = &self.ipc
            && ipc.send_request(req)
        {
            self.state.begin_buffer_toggle(target);
            cx.notify();
        }
    }

    pub(crate) fn set_quick_duration(&mut self, secs: u32, cx: &mut Context<Self>) {
        if !self.state.can_edit_quick_settings() {
            return;
        }
        let mut updated = self.state.config.clone();
        updated.replay.duration_secs = secs;
        if let Some(ipc) = &self.ipc {
            ipc.send_request(IpcRequest::UpdateConfig(updated));
        }
        cx.notify();
    }

    pub(crate) fn open_clips_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(ipc) = &self.ipc {
            ipc.send_request(IpcRequest::OpenClipsFolder);
        }
        cx.notify();
    }

    fn render_top_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let conn_color = match self.state.connection_status {
            ConnectionStatus::Connected => theme::hex(theme::STATUS_ACTIVE),
            ConnectionStatus::Connecting => theme::hex(theme::STATUS_RECOVERING),
            ConnectionStatus::Disconnected => theme::hex(theme::STATUS_STOPPED),
            ConnectionStatus::Error(_) => theme::hex(theme::STATUS_ERROR),
        };

        let tabs = [AppTab::Dashboard, AppTab::Clips, AppTab::Settings]
            .into_iter()
            .map(|tab| {
                let active = self.state.active_tab == tab;
                let (bg, border, fg) = if active {
                    (
                        theme::hexa(theme::ACCENT_BRAND_BG),
                        theme::hexa(theme::ACCENT_BRAND_BORDER),
                        theme::hex(theme::TEXT_PRIMARY),
                    )
                } else {
                    (
                        theme::hex(theme::BG_NAV),
                        theme::hex(theme::BG_NAV),
                        theme::hex(theme::TEXT_SECONDARY),
                    )
                };

                div()
                    .id(("nav-tab", tab as usize))
                    .px(px(theme::SPACE_LG))
                    .py(px(7.0))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .text_sm()
                    .font_weight(if active {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(|s| {
                        if active {
                            s
                        } else {
                            s.bg(theme::hex(theme::BG_ELEVATED))
                                .text_color(theme::hex(theme::TEXT_PRIMARY))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.set_active_tab(tab);
                        cx.notify();
                    }))
                    .child(tab.label())
            })
            .collect::<Vec<_>>();

        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(56.0))
            .px(px(theme::SPACE_XL))
            .bg(theme::hex(theme::BG_NAV))
            .border_b_1()
            .border_color(theme::hex(theme::BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_SM + 2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(theme::hex(theme::ACCENT_BRAND))
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme::hex(theme::TEXT_PRIMARY))
                            .child("R"),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme::hex(theme::TEXT_PRIMARY))
                            .child("Retrace"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_SM))
                    .children(tabs),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(theme::SPACE_MD))
                    .py(px(5.0))
                    .rounded(px(theme::RADIUS_PILL))
                    .bg(theme::hex(theme::BG_CARD))
                    .border_1()
                    .border_color(theme::hex(theme::BORDER_SUBTLE))
                    .child(
                        div()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded(px(theme::RADIUS_PILL))
                            .bg(conn_color),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::hex(theme::TEXT_SECONDARY))
                            .child(self.state.connection_status.label().to_string()),
                    ),
            )
    }

    fn render_placeholder_tab(&self, title: &'static str, detail: String) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .flex_1()
            .gap(px(theme::SPACE_SM))
            .p(px(theme::SPACE_XL))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(theme::SPACE_SM))
                    .p(px(theme::SPACE_XL))
                    .rounded(px(theme::RADIUS_LG))
                    .bg(theme::hex(theme::BG_CARD))
                    .border_1()
                    .border_color(theme::hex(theme::BORDER_SUBTLE))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(theme::hex(theme::TEXT_PRIMARY))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::hex(theme::TEXT_SECONDARY))
                            .child(detail),
                    ),
            )
    }
}

impl Render for RetraceApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.state.active_tab {
            AppTab::Dashboard => render_dashboard(self, cx).into_any_element(),
            AppTab::Clips => {
                let detail = match self.state.selected_clip_id {
                    Some(id) => format!(
                        "Seçili klip (#{id}) için galeri, D3D11VA oynatıcı ve kayıpsız kırpıcı yakında burada olacak."
                    ),
                    None => {
                        "Klip galerisi, donanım hızlandırmalı oynatıcı ve kayıpsız kırpıcı yakında burada olacak."
                            .to_string()
                    }
                };
                self.render_placeholder_tab("Klipler (Yakında)", detail)
                    .into_any_element()
            }
            AppTab::Settings => self
                .render_placeholder_tab(
                    "Ayarlar (Yakında)",
                    "Basit ve Gelişmiş (OBS) video, kodlayıcı, ses ve kısayol ayarları yakında burada olacak."
                        .to_string(),
                )
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::hex(theme::BG_WINDOW))
            .text_color(theme::hex(theme::TEXT_PRIMARY))
            .child(self.render_top_nav(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(content),
            )
    }
}
