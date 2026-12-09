//! Detail panel of the Kubernetes tab: Summary, YAML, Events and Logs, plus
//! the object's actions (shell, follow logs, restart, scale, delete).
//!
//! Mutations always need an explicit click, and delete and restart a confirm
//! dialog; success is reported only after `kubectl` exits successfully.

use chrono::Utc;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px, relative,
};

use super::table::tone_color;
use super::{KubeTabView, Loadable};
use crate::display::ToastKind;
use crate::gpui_shell::prelude::*;
use crate::i18n::Message;
use crate::kube_model::{KubeRow, ResourceKind, RowKey};
use crate::kubectl::{KubeMutation, shell_safe};

const LOG_LINES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DetailTab {
    Summary,
    Yaml,
    Events,
    Logs,
    /// Helm release values / manifest / history and chart values / readme:
    /// plain text from `helm`.
    Values,
    Manifest,
    History,
    Readme,
}

pub(super) struct Detail {
    kind: ResourceKind,
    key: RowKey,
    tab: DetailTab,
    events: Loadable<Vec<KubeRow>>,
    logs: Loadable<String>,
    /// Text of the open Helm tab, and which tab it belongs to.
    text: Loadable<String>,
    text_tab: Option<DetailTab>,
    container: Option<String>,
    scale: Entity<InputState>,
    busy: bool,
    /// Scroll of the tab content; logs open scrolled to their newest line.
    scroll: gpui::ScrollHandle,
    /// Invalidates event/log loads of an older selection or refresh.
    generation: u64,
}

impl Detail {
    pub(super) fn new(
        kind: ResourceKind,
        key: RowKey,
        window: &mut Window,
        cx: &mut Context<'_, KubeTabView>,
    ) -> Self {
        let scale = cx.new(|cx| InputState::new(window, cx));
        Self {
            kind,
            key,
            tab: DetailTab::Summary,
            events: Loadable::Idle,
            logs: Loadable::Idle,
            text: Loadable::Idle,
            text_tab: None,
            container: None,
            scale,
            busy: false,
            scroll: gpui::ScrollHandle::new(),
            generation: 0,
        }
    }

    pub(super) fn reset_loaded(&mut self) {
        self.events = Loadable::Idle;
        self.logs = Loadable::Idle;
        self.text = Loadable::Idle;
        self.text_tab = None;
        self.generation = self.generation.wrapping_add(1);
    }

    fn tabs(&self) -> Vec<DetailTab> {
        match self.kind {
            ResourceKind::HelmReleases => {
                return vec![
                    DetailTab::Summary,
                    DetailTab::Values,
                    DetailTab::Manifest,
                    DetailTab::History,
                ];
            },
            ResourceKind::HelmCharts => {
                return vec![DetailTab::Summary, DetailTab::Values, DetailTab::Readme];
            },
            _ => {},
        }
        let mut tabs = vec![DetailTab::Summary, DetailTab::Yaml];
        if self.kind != ResourceKind::Events {
            tabs.push(DetailTab::Events);
        }
        if self.kind == ResourceKind::Pods {
            tabs.push(DetailTab::Logs);
        }
        tabs
    }
}

fn tab_label(tab: DetailTab) -> &'static str {
    match tab {
        DetailTab::Summary => "Summary",
        DetailTab::Yaml => "YAML",
        DetailTab::Events => "Events",
        DetailTab::Logs => "Logs",
        DetailTab::Values => "Values",
        DetailTab::Manifest => "Manifest",
        DetailTab::History => "History",
        DetailTab::Readme => "Readme",
    }
}

impl KubeTabView {
    fn set_detail_tab(&mut self, tab: DetailTab, cx: &mut Context<'_, Self>) {
        if let Some(detail) = &mut self.detail {
            detail.tab = tab;
            if tab == DetailTab::Logs {
                detail.scroll.scroll_to_bottom();
            } else {
                detail.scroll.set_offset(gpui::Point::default());
            }
        }
        self.ensure_detail_loaded(cx);
        cx.notify();
    }

    /// Start the lazy load the visible detail tab needs.
    pub(super) fn ensure_detail_loaded(&mut self, cx: &mut Context<'_, Self>) {
        let Some(context) = self.context.clone() else { return };
        let containers = self
            .selected_row()
            .map(|row| crate::kube_model::pod_containers(&row.raw))
            .unwrap_or_default();
        let row_version = self
            .selected_row()
            .and_then(|row| row.raw.get("version"))
            .and_then(|version| version.as_str())
            .unwrap_or_default()
            .to_owned();
        let Some(detail) = &mut self.detail else { return };
        let generation = detail.generation;
        let kind = detail.kind;
        let key = detail.key.clone();
        match detail.tab {
            DetailTab::Events if matches!(detail.events, Loadable::Idle) => {
                detail.events = Loadable::Loading;
                let task = cx.background_executor().spawn(async move {
                    crate::kubectl::events_for(&context, kind, key.namespace.as_deref(), &key.name)
                        .map(|list| {
                            let mut rows =
                                crate::kube_model::rows(ResourceKind::Events, &list, Utc::now());
                            let age = ResourceKind::Events.columns().len() - 1;
                            crate::kube_model::sort_rows(&mut rows, age, false);
                            rows
                        })
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |view, cx| {
                        if let Some(detail) = &mut view.detail
                            && detail.generation == generation
                        {
                            detail.events = match result {
                                Ok(rows) => Loadable::Ready(rows),
                                Err(error) => Loadable::Failed(error),
                            };
                            cx.notify();
                        }
                    });
                })
                .detach();
            },
            DetailTab::Logs if matches!(detail.logs, Loadable::Idle) => {
                if detail.container.is_none() {
                    detail.container = containers.first().cloned();
                }
                let container = (containers.len() > 1).then(|| detail.container.clone()).flatten();
                let namespace = key.namespace.clone().unwrap_or_default();
                detail.logs = Loadable::Loading;
                let task = cx.background_executor().spawn(async move {
                    crate::kubectl::logs_tail(
                        &context,
                        &namespace,
                        &key.name,
                        container.as_deref(),
                        LOG_LINES,
                    )
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |view, cx| {
                        if let Some(detail) = &mut view.detail
                            && detail.generation == generation
                        {
                            detail.logs = match result {
                                Ok(text) => Loadable::Ready(text),
                                Err(error) => Loadable::Failed(error),
                            };
                            detail.scroll.scroll_to_bottom();
                            cx.notify();
                        }
                    });
                })
                .detach();
            },
            DetailTab::Values | DetailTab::Manifest | DetailTab::History | DetailTab::Readme
                if detail.text_tab != Some(detail.tab) =>
            {
                let tab = detail.tab;
                detail.text_tab = Some(tab);
                detail.text = Loadable::Loading;
                let version = row_version.clone();
                let task = cx.background_executor().spawn(async move {
                    let namespace = key.namespace.clone().unwrap_or_default();
                    match (kind, tab) {
                        (ResourceKind::HelmReleases, DetailTab::Values) => crate::helm::release_text(
                            &context,
                            &namespace,
                            &key.name,
                            crate::helm::ReleaseText::Values,
                        ),
                        (ResourceKind::HelmReleases, DetailTab::Manifest) => {
                            crate::helm::release_text(
                                &context,
                                &namespace,
                                &key.name,
                                crate::helm::ReleaseText::Manifest,
                            )
                        },
                        (ResourceKind::HelmReleases, _) => crate::helm::release_text(
                            &context,
                            &namespace,
                            &key.name,
                            crate::helm::ReleaseText::History,
                        ),
                        (_, DetailTab::Readme) => crate::helm::chart_text(
                            &key.name,
                            &version,
                            crate::helm::ChartText::Readme,
                        ),
                        _ => crate::helm::chart_text(
                            &key.name,
                            &version,
                            crate::helm::ChartText::Values,
                        ),
                    }
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |view, cx| {
                        if let Some(detail) = &mut view.detail
                            && detail.generation == generation
                            && detail.text_tab == Some(tab)
                        {
                            detail.text = match result {
                                Ok(text) => Loadable::Ready(text),
                                Err(error) => Loadable::Failed(error),
                            };
                            cx.notify();
                        }
                    });
                })
                .detach();
            },
            _ => {},
        }
    }

    fn reload_detail(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(detail) = &mut self.detail {
            detail.reset_loaded();
        }
        self.ensure_detail_loaded(cx);
        cx.notify();
    }

    fn set_log_container(&mut self, container: String, cx: &mut Context<'_, Self>) {
        if let Some(detail) = &mut self.detail {
            detail.container = Some(container);
        }
        self.reload_detail(cx);
    }

    /// Shell-ready (context, namespace, pod, container) for terminal commands.
    fn pod_target(&self) -> Option<(String, String, String, Option<String>)> {
        let context = self.context.clone()?;
        let detail = self.detail.as_ref()?;
        let row = self.selected_row()?;
        let namespace = detail.key.namespace.clone()?;
        let containers = crate::kube_model::pod_containers(&row.raw);
        let container = (containers.len() > 1)
            .then(|| detail.container.clone().or_else(|| containers.first().cloned()))
            .flatten();
        let safe = shell_safe(&context)
            && shell_safe(&namespace)
            && shell_safe(&detail.key.name)
            && container.as_deref().is_none_or(shell_safe);
        safe.then(|| (context, namespace, detail.key.name.clone(), container))
    }

    fn confirm_mutation(
        &mut self,
        mutation: KubeMutation,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(detail) = &self.detail else { return };
        let language = crate::gpui_shell::config::ui_language(cx);
        let target = format!("{} {}", detail.kind.kind_name(), detail.key.name);
        let (title, body, ok) = match mutation {
            KubeMutation::Helm(crate::helm::HelmMutation::Uninstall) => (
                Message::KubeTabHelmUninstallTitle,
                Message::KubeTabHelmUninstallBody,
                Message::KubeTabHelmUninstall,
            ),
            KubeMutation::Helm(crate::helm::HelmMutation::Rollback) => (
                Message::KubeTabHelmRollbackTitle,
                Message::KubeTabHelmRollbackBody,
                Message::KubeTabHelmRollback,
            ),
            KubeMutation::Delete => {
                (Message::KubeTabDeleteTitle, Message::KubeTabDeleteBody, Message::KubeTabDelete)
            },
            _ => {
                (Message::KubeTabRestartTitle, Message::KubeTabRestartBody, Message::KubeTabRestart)
            },
        };
        let title = language.format(title, &[("target", &target)]);
        let body = language.format(
            body,
            &[("target", &target), ("context", self.context.as_deref().unwrap_or_default())],
        );
        let ok = language.text(ok);
        let cancel = language.text(Message::KubeTabCancel);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, _| {
            let view = view.clone();
            let mutation = mutation.clone();
            confirm_dialog(
                dialog,
                window,
                title.clone(),
                body.clone(),
                ok,
                cancel,
                ButtonVariant::Danger,
            )
            .on_ok(move |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.run_mutation(mutation.clone(), window, cx);
                });
                true
            })
        });
    }

    fn run_mutation(
        &mut self,
        mutation: KubeMutation,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.context.clone() else { return };
        let Some(detail) = &mut self.detail else { return };
        if detail.busy {
            return;
        }
        detail.busy = true;
        let kind = detail.kind;
        let key = detail.key.clone();
        let task = cx.background_executor().spawn(async move {
            match &mutation {
                KubeMutation::Helm(action) => crate::helm::mutate(
                    &context,
                    key.namespace.as_deref().unwrap_or_default(),
                    &key.name,
                    action,
                ),
                _ => crate::kubectl::mutate(
                    &context,
                    kind,
                    key.namespace.as_deref(),
                    &key.name,
                    &mutation,
                ),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if let Some(detail) = &mut view.detail {
                    detail.busy = false;
                }
                match result {
                    Ok(message) => {
                        crate::gpui_shell::toast::toast(window, cx, ToastKind::Success, message)
                    },
                    Err(error) => {
                        crate::gpui_shell::toast::toast(window, cx, ToastKind::Warning, error)
                    },
                }
                view.refresh_list(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn scale_from_input(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(detail) = &self.detail else { return };
        let value = detail.scale.read(cx).value().trim().to_owned();
        match value.parse::<u32>() {
            Ok(replicas) if replicas <= 1000 => {
                self.run_mutation(KubeMutation::Scale(replicas), window, cx)
            },
            _ => {
                let language = crate::gpui_shell::config::ui_language(cx);
                crate::gpui_shell::toast::toast(
                    window,
                    cx,
                    ToastKind::Warning,
                    language.text(Message::KubeTabScaleInvalid),
                );
            },
        }
    }

    /// `fill`: the panel takes the whole area (narrow windows hide the table).
    pub(super) fn render_detail(
        &mut self,
        fill: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let detail = self.detail.as_ref()?;
        let theme = cx.theme().clone();
        let language = crate::gpui_shell::config::ui_language(cx);
        let row = self.selected_row().cloned();
        let kind = detail.kind;
        let busy = detail.busy;

        // Seed the scale field once the object is known.
        if kind.can_scale()
            && let Some(row) = &row
            && detail.scale.read(cx).value().is_empty()
        {
            let replicas = crate::kube_model::replicas(&row.raw).to_string();
            detail.scale.clone().update(cx, |input, cx| input.set_value(replicas, window, cx));
        }

        let subtitle = match &detail.key.namespace {
            Some(namespace) => format!("{} · {namespace}", kind.kind_name().to_uppercase()),
            None => kind.kind_name().to_uppercase(),
        };
        let pod_target = (kind == ResourceKind::Pods
            && row.as_ref().is_some_and(|row| crate::kube_model::pod_running(&row.raw)))
        .then(|| self.pod_target())
        .flatten();

        let mut actions = h_flex().gap_1().items_center();
        if let Some((context, namespace, pod, container)) = pod_target.clone() {
            let shell =
                crate::kubectl::exec_command(&context, &namespace, &pod, container.as_deref());
            let logs =
                crate::kubectl::logs_command(&context, &namespace, &pod, container.as_deref());
            actions = actions
                .child(
                    Button::new("kube-shell")
                        .small()
                        .ghost()
                        .icon(IconName::SquareTerminal)
                        .label(language.text(Message::KubeTabShell))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.run_command(shell.clone(), cx)),
                        ),
                )
                .child(
                    Button::new("kube-follow")
                        .small()
                        .ghost()
                        .icon(IconName::File)
                        .label(language.text(Message::KubeTabFollowLogs))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.run_command(logs.clone(), cx)),
                        ),
                );
        }
        if kind.can_scale() && row.is_some() {
            actions =
                actions.child(div().w(px(64.0)).child(Input::new(&detail.scale).small())).child(
                    Button::new("kube-scale")
                        .small()
                        .ghost()
                        .label(language.text(Message::KubeTabScale))
                        .loading(busy)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.scale_from_input(window, cx)),
                        ),
                );
        }
        if kind.editable() && row.is_some() {
            actions = actions.child(
                Button::new("kube-edit")
                    .small()
                    .ghost()
                    .icon(IconName::Code)
                    .tooltip(language.text(Message::KubeTabEdit))
                    .on_click(cx.listener(|this, _, window, cx| this.open_edit_editor(window, cx))),
            );
        }
        if kind.can_restart() && row.is_some() {
            actions = actions.child(
                Button::new("kube-restart")
                    .small()
                    .ghost()
                    .icon(IconName::Redo)
                    .tooltip(language.text(Message::KubeTabRestart))
                    .loading(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_mutation(KubeMutation::RolloutRestart, window, cx)
                    })),
            );
        }
        if kind == ResourceKind::HelmReleases && row.is_some() {
            actions = actions.child(
                Button::new("helm-rollback")
                    .small()
                    .ghost()
                    .icon(IconName::Undo2)
                    .tooltip(language.text(Message::KubeTabHelmRollback))
                    .loading(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_mutation(
                            KubeMutation::Helm(crate::helm::HelmMutation::Rollback),
                            window,
                            cx,
                        )
                    })),
            );
        }
        if kind == ResourceKind::HelmReleases && row.is_some() {
            actions = actions.child(
                Button::new("helm-uninstall")
                    .small()
                    .ghost()
                    .icon(IconName::Delete)
                    .text_color(theme.danger)
                    .tooltip(language.text(Message::KubeTabHelmUninstall))
                    .loading(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_mutation(
                            KubeMutation::Helm(crate::helm::HelmMutation::Uninstall),
                            window,
                            cx,
                        )
                    })),
            );
        }
        if row.is_some() && kind != ResourceKind::Events && !kind.is_helm() {
            actions = actions.child(
                Button::new("kube-delete")
                    .small()
                    .ghost()
                    .icon(IconName::Delete)
                    .text_color(theme.danger)
                    .tooltip(language.text(Message::KubeTabDelete))
                    .loading(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_mutation(KubeMutation::Delete, window, cx)
                    })),
            );
        }
        actions = actions.child(
            Button::new("kube-close-detail")
                .small()
                .ghost()
                .icon(IconName::Close)
                .on_click(cx.listener(|this, _, _, cx| this.close_detail(cx))),
        );

        let header = h_flex()
            .w_full()
            .flex_shrink_0()
            .px_4()
            .py_3()
            .gap_2()
            .items_start()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(subtitle))
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .font_semibold()
                            .truncate()
                            .child(detail.key.name.clone()),
                    ),
            )
            .child(actions);

        let tabs = detail.tabs();
        let selected_tab = tabs.iter().position(|tab| *tab == detail.tab).unwrap_or(0);
        let tab_targets = tabs.clone();
        let tab_bar = TabBar::new("kube-detail-tabs")
            .underline()
            .px_2()
            .selected_index(selected_tab)
            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(tab) = tab_targets.get(*ix) {
                    this.set_detail_tab(*tab, cx);
                }
            }))
            .children(tabs.iter().map(|tab| Tab::new().label(tab_label(*tab))));

        let content = match (&row, detail.tab) {
            (None, _) => div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(language.text(Message::KubeTabGone).to_owned())
                .into_any_element(),
            (Some(row), DetailTab::Summary) => self.render_summary(kind, row, cx),
            (Some(row), DetailTab::Yaml) => div()
                .p_4()
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .child(crate::kube_model::yaml(kind, &row.raw))
                .into_any_element(),
            (Some(_), DetailTab::Events) => self.render_events(cx),
            (
                Some(_),
                DetailTab::Values | DetailTab::Manifest | DetailTab::History | DetailTab::Readme,
            ) => self.render_text(cx),
            (Some(row), DetailTab::Logs) => self.render_logs(row, cx),
        };

        Some(
            v_flex()
                .when(fill, |panel| panel.flex_1().min_w_0())
                .when(!fill, |panel| panel.w(relative(0.46)).min_w(px(420.0)).flex_shrink_0())
                .h_full()
                .border_l_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(header)
                .child(tab_bar)
                .child(
                    div()
                        .id("kube-detail-scroll")
                        .track_scroll(&detail.scroll)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(content),
                )
                .into_any_element(),
        )
    }

    fn render_summary(
        &self,
        kind: ResourceKind,
        row: &KubeRow,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let tone = tone_color(row.tone, cx);
        let status = row.tone_cell.and_then(|ix| row.cells.get(ix)).cloned();
        v_flex()
            .p_4()
            .gap_1()
            .when_some(status, |list, status| {
                list.child(
                    h_flex()
                        .pb_2()
                        .gap_2()
                        .items_center()
                        .child(div().size(px(8.0)).rounded_full().bg(tone))
                        .child(div().text_sm().font_semibold().text_color(tone).child(status)),
                )
            })
            .children(crate::kube_model::summary(kind, &row.raw, Utc::now()).into_iter().map(
                |(label, value)| {
                    h_flex()
                        .w_full()
                        .py(px(6.0))
                        .gap_3()
                        .items_start()
                        .border_b_1()
                        .border_color(theme.border.opacity(0.5))
                        .child(
                            div()
                                .w(px(150.0))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(label.to_uppercase()),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_family(theme.mono_font_family.clone())
                                .children(value.lines().map(|line| div().child(line.to_owned()))),
                        )
                },
            ))
            .into_any_element()
    }

    fn render_events(&self, cx: &mut Context<'_, Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let language = crate::gpui_shell::config::ui_language(cx);
        let Some(detail) = &self.detail else { return div().into_any_element() };
        match &detail.events {
            Loadable::Idle | Loadable::Loading => loading_row(language, cx),
            Loadable::Failed(error) => {
                div().p_4().text_color(theme.danger).child(error.clone()).into_any_element()
            },
            Loadable::Ready(rows) if rows.is_empty() => div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(language.text(Message::KubeTabNoEvents).to_owned())
                .into_any_element(),
            Loadable::Ready(rows) => v_flex()
                .p_4()
                .gap_2()
                .children(rows.iter().map(|event| {
                    // Event cells: type, reason, object, message, namespace, age.
                    let cell = |ix: usize| event.cells.get(ix).cloned().unwrap_or_default();
                    v_flex()
                        .gap_1()
                        .pb_2()
                        .border_b_1()
                        .border_color(theme.border.opacity(0.5))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .size(px(7.0))
                                        .rounded_full()
                                        .bg(tone_color(event.tone, cx)),
                                )
                                .child(div().text_sm().font_semibold().child(cell(1)))
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(cell(5)),
                                ),
                        )
                        .child(div().text_sm().text_color(theme.muted_foreground).child(cell(3)))
                }))
                .into_any_element(),
        }
    }

    /// Plain text from `helm`, in the mono font.
    fn render_text(&self, cx: &mut Context<'_, Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let language = crate::gpui_shell::config::ui_language(cx);
        let Some(detail) = &self.detail else { return div().into_any_element() };
        match &detail.text {
            Loadable::Idle | Loadable::Loading => loading_row(language, cx),
            Loadable::Failed(error) => {
                div().p_4().text_color(theme.danger).child(error.clone()).into_any_element()
            },
            Loadable::Ready(text) if text.trim().is_empty() => div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child("—")
                .into_any_element(),
            Loadable::Ready(text) => v_flex()
                .p_4()
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .children(text.lines().map(|line| div().child(line.to_owned())))
                .into_any_element(),
        }
    }

    fn render_logs(&self, row: &KubeRow, cx: &mut Context<'_, Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let language = crate::gpui_shell::config::ui_language(cx);
        let Some(detail) = &self.detail else { return div().into_any_element() };
        let containers = crate::kube_model::pod_containers(&row.raw);
        let current = detail.container.clone().or_else(|| containers.first().cloned());
        let chips = (containers.len() > 1).then(|| {
            h_flex().gap_1().flex_wrap().children(containers.iter().enumerate().map(
                |(ix, name)| {
                    let active = current.as_deref() == Some(name.as_str());
                    let name = name.clone();
                    div()
                        .id(SharedString::from(format!("kube-container-{ix}")))
                        .px_2()
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .text_xs()
                        .cursor_pointer()
                        .border_1()
                        .border_color(if active { theme.primary } else { theme.border })
                        .when(active, |chip| chip.text_color(theme.primary))
                        .hover(|chip| chip.bg(theme.list_hover))
                        .child(name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_log_container(name.clone(), cx)
                        }))
                },
            ))
        });
        let toolbar = h_flex().gap_2().items_center().children(chips).child(div().flex_1()).child(
            Button::new("kube-logs-reload")
                .small()
                .ghost()
                .icon(IconName::Redo)
                .tooltip(language.text(Message::KubeTabRefresh))
                .on_click(cx.listener(|this, _, _, cx| this.reload_detail(cx))),
        );
        let body = match &detail.logs {
            Loadable::Idle | Loadable::Loading => loading_row(language, cx),
            Loadable::Failed(error) => {
                div().text_color(theme.danger).child(error.clone()).into_any_element()
            },
            Loadable::Ready(text) if text.trim().is_empty() => div()
                .text_color(theme.muted_foreground)
                .child(language.text(Message::KubeTabNoLogs).to_owned())
                .into_any_element(),
            Loadable::Ready(text) => div()
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .child(text.clone())
                .into_any_element(),
        };
        v_flex().p_4().gap_3().child(toolbar).child(body).into_any_element()
    }
}

fn loading_row(language: crate::i18n::UiLanguage, cx: &gpui::App) -> gpui::AnyElement {
    h_flex()
        .p_4()
        .gap_2()
        .text_color(cx.theme().muted_foreground)
        .child(Spinner::new().small())
        .child(language.text(Message::KubeTabLoading).to_owned())
        .into_any_element()
}
