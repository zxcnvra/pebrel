//! Kubernetes rows in the launcher and command palette (`kubectl` based).
//!
//! Opening a palette refreshes the kubeconfig context list in the background.
//! Picking a context turns the palette into a pod browser for it; picking a pod
//! row opens a local terminal tab that runs `kubectl exec` or `kubectl logs`.
//! The process work lives in `crate::kubectl`; this file only owns state and rows.

use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Window};

use super::{
    NebulaWorkspace, WorkspacePaletteAction, WorkspacePaletteHintStyle, WorkspacePaletteRow,
};
use crate::i18n::{Message, UiLanguage};
use crate::kubectl::{KubeContext, KubePod};

/// Context lists change rarely; do not respawn `kubectl` on every open.
const CONTEXT_REFRESH_INTERVAL: Duration = Duration::from_secs(20);
/// Rows beyond this are not useful in a launcher and slow down layout.
const MAX_POD_ROWS: usize = 1500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum KubeAction {
    /// Open (or focus) the Kubernetes resource browser tab.
    OpenTab,
    /// Switch the palette to the pods of this context.
    OpenContext(String),
    /// Open a local terminal tab running this `kubectl` command line.
    Run(String),
    /// Status rows (loading, error, empty) do nothing when picked.
    Inert,
}

enum PodState {
    Loading,
    Ready(Vec<KubePod>),
    Failed(String),
}

struct PodView {
    context: String,
    state: PodState,
}

#[derive(Default)]
pub(super) struct KubeState {
    contexts: Vec<KubeContext>,
    refreshed: Option<Instant>,
    pods: Option<PodView>,
    generation: u64,
}

impl KubeState {
    /// Palette state reset: leave the pod browser, keep the context cache.
    pub(super) fn leave_pods(&mut self) {
        self.pods = None;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn browsing_pods(&self) -> bool {
        self.pods.is_some()
    }
}

impl NebulaWorkspace {
    /// Called when a palette opens. Cheap when the cache is fresh.
    pub(super) fn refresh_kube_contexts(&mut self, cx: &mut Context<'_, Self>) {
        if self.kube.refreshed.is_some_and(|at| at.elapsed() < CONTEXT_REFRESH_INTERVAL) {
            return;
        }
        self.kube.refreshed = Some(Instant::now());
        let task = cx.background_executor().spawn(async { crate::kubectl::list_contexts() });
        cx.spawn(async move |this, cx| {
            let contexts = task.await.unwrap_or_default();
            let _ = this.update(cx, |workspace, cx| {
                if workspace.kube.contexts != contexts {
                    workspace.kube.contexts = contexts;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn run_kube_action(
        &mut self,
        action: KubeAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            KubeAction::Inert => {},
            KubeAction::OpenTab => {
                self.dismiss_palette_state();
                self.open_kube_tab(window, cx);
            },
            KubeAction::Run(command) => {
                self.dismiss_palette_state();
                self.add_terminal_at(None, Some(command), window, cx);
            },
            KubeAction::OpenContext(context) => {
                self.kube.generation = self.kube.generation.wrapping_add(1);
                let generation = self.kube.generation;
                self.kube.pods =
                    Some(PodView { context: context.clone(), state: PodState::Loading });
                self.launcher_filter = crate::display::command_palette::LauncherFilter::All;
                self.command_palette_selected = 0;
                let language = super::workspace_ui_language();
                self.reset_palette_query(
                    language.text(Message::KubernetesPodsPlaceholder),
                    window,
                    cx,
                );
                let task = cx
                    .background_executor()
                    .spawn(async move { crate::kubectl::list_pods(&context) });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |workspace, cx| {
                        if workspace.kube.generation != generation {
                            return;
                        }
                        if let Some(view) = &mut workspace.kube.pods {
                            view.state = match result {
                                Ok(pods) => PodState::Ready(pods),
                                Err(error) => PodState::Failed(error),
                            };
                            workspace.command_palette_selected = 0;
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            },
        }
    }

    /// Context rows appended to the launcher and the command palette.
    pub(super) fn kube_context_rows(&self, language: UiLanguage) -> Vec<WorkspacePaletteRow> {
        let group = language.text(Message::KubernetesGroup).to_owned();
        let open_tab = (!self.kube.contexts.is_empty()).then(|| WorkspacePaletteRow {
            group_order: usize::MAX,
            group: group.clone(),
            label: language.text(Message::KubernetesOpenTab).to_owned(),
            hint: "k8s".to_owned(),
            hint_style: WorkspacePaletteHintStyle::Metadata,
            search: "kubernetes k8s kube kubectl cluster dashboard lens ferrisscope".to_owned(),
            action: WorkspacePaletteAction::Kube(KubeAction::OpenTab),
            icon: None,
        });
        open_tab
            .into_iter()
            .chain(self.kube.contexts.iter().map(|context| WorkspacePaletteRow {
                group_order: usize::MAX,
                group: group.clone(),
                label:
                    language.format(Message::KubernetesContextLabel, &[("context", &context.name)]),
                hint: if context.current {
                    language.text(Message::KubernetesCurrentContext).to_owned()
                } else {
                    "kubectl".to_owned()
                },
                hint_style: WorkspacePaletteHintStyle::Metadata,
                search: format!("kubernetes k8s kube kubectl pods {}", context.name),
                action: WorkspacePaletteAction::Kube(KubeAction::OpenContext(context.name.clone())),
                icon: None,
            }))
            .collect()
    }

    /// Focus the Kubernetes tab, creating it on first use.
    pub(super) fn open_kube_tab(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(ix) =
            self.tabs.iter().position(|tab| matches!(tab, super::WorkspaceTab::Kubernetes { .. }))
        {
            self.activate_tab(ix, window, cx);
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        let view = cx.new(|cx| crate::gpui_shell::kube_tab::KubeTabView::new(window, cx));
        let subscription = cx.subscribe_in(&view, window, Self::on_kube_tab_event);
        self.insert_new_tab(
            super::WorkspaceTab::Kubernetes { view, _subscription: subscription },
            cx,
        );
        self.focus_active(window, cx);
        cx.notify();
    }

    fn on_kube_tab_event(
        &mut self,
        _: &gpui::Entity<crate::gpui_shell::kube_tab::KubeTabView>,
        event: &crate::gpui_shell::kube_tab::KubeTabEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            crate::gpui_shell::kube_tab::KubeTabEvent::RunCommand(command) => {
                self.add_terminal_at(None, Some(command.clone()), window, cx);
            },
        }
    }

    /// Rows of the pod browser; `None` when the palette is not browsing pods.
    pub(super) fn kube_pod_rows(&self, language: UiLanguage) -> Option<Vec<WorkspacePaletteRow>> {
        let view = self.kube.pods.as_ref()?;
        let status = |label: String| {
            vec![WorkspacePaletteRow {
                group_order: 0,
                group: view.context.clone(),
                label,
                hint: String::new(),
                hint_style: WorkspacePaletteHintStyle::Metadata,
                search: String::new(),
                action: WorkspacePaletteAction::Kube(KubeAction::Inert),
                icon: None,
            }]
        };
        let pods = match &view.state {
            PodState::Loading => {
                return Some(status(language.text(Message::KubernetesLoading).to_owned()));
            },
            PodState::Failed(error) => {
                return Some(status(
                    language.format(Message::KubernetesLoadFailed, &[("error", error)]),
                ));
            },
            PodState::Ready(pods) if pods.is_empty() => {
                return Some(status(language.text(Message::KubernetesNoPods).to_owned()));
            },
            PodState::Ready(pods) => pods,
        };
        Some(pod_rows(&view.context, pods, language))
    }
}

fn pod_rows(context: &str, pods: &[KubePod], language: UiLanguage) -> Vec<WorkspacePaletteRow> {
    let mut rows = Vec::new();
    let mut namespace_order = 0;
    let mut previous_namespace: Option<&str> = None;
    for pod in pods {
        if previous_namespace != Some(pod.namespace.as_str()) {
            if previous_namespace.is_some() {
                namespace_order += 1;
            }
            previous_namespace = Some(pod.namespace.as_str());
        }
        // A single container needs no `-c`; several get one row pair each.
        let containers: Vec<Option<&str>> = if pod.containers.len() > 1 {
            pod.containers.iter().map(|container| Some(container.as_str())).collect()
        } else {
            vec![None]
        };
        for container in containers {
            let target = match container {
                Some(container) => format!("{} / {container}", pod.name),
                None => pod.name.clone(),
            };
            let search =
                format!("{} {} {}", pod.namespace, pod.name, container.unwrap_or_default());
            let mut push = |message: Message, keywords: &str, command: String| {
                rows.push(WorkspacePaletteRow {
                    group_order: namespace_order,
                    group: pod.namespace.clone(),
                    label: language.format(message, &[("pod", &target)]),
                    hint: pod.phase.clone(),
                    hint_style: WorkspacePaletteHintStyle::Metadata,
                    search: format!("{keywords} {search}"),
                    action: WorkspacePaletteAction::Kube(KubeAction::Run(command)),
                    icon: None,
                });
            };
            if pod.is_running() {
                push(
                    Message::KubernetesShell,
                    "shell exec sh bash",
                    crate::kubectl::exec_command(context, &pod.namespace, &pod.name, container),
                );
            }
            push(
                Message::KubernetesLogs,
                "logs log tail",
                crate::kubectl::logs_command(context, &pod.namespace, &pod.name, container),
            );
            if rows.len() >= MAX_POD_ROWS {
                return rows;
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pod(namespace: &str, name: &str, containers: &[&str], phase: &str) -> KubePod {
        KubePod {
            namespace: namespace.into(),
            name: name.into(),
            containers: containers.iter().map(|c| (*c).to_owned()).collect(),
            phase: phase.into(),
        }
    }

    #[test]
    fn pod_rows_offer_shell_only_for_running_pods_and_split_containers() {
        let pods = [
            pod("a", "web", &["app", "proxy"], "Running"),
            pod("b", "job", &["main"], "Succeeded"),
        ];
        let rows = pod_rows("dev", &pods, UiLanguage::EnUs);
        // web: 2 containers x (shell + logs); job: logs only.
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].group, "a");
        assert_eq!(rows[4].group, "b");
        assert!(rows[0].group_order < rows[4].group_order);
        let WorkspacePaletteAction::Kube(KubeAction::Run(command)) = &rows[0].action else {
            panic!("expected a run action");
        };
        assert!(command.contains("exec -it") && command.contains("-c \"app\""));
        let WorkspacePaletteAction::Kube(KubeAction::Run(command)) = &rows[4].action else {
            panic!("expected a run action");
        };
        assert!(command.contains("logs -f") && !command.contains(" -c "));
    }
}

impl NebulaWorkspace {
    /// Pinned "Kubernetes" entry under the tab list. Shown once kubectl reports
    /// at least one context, or while the tab is open.
    pub(super) fn sidebar_kube_entry(
        &self,
        cx: &mut Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        use gpui::prelude::FluentBuilder as _;
        use gpui::{
            InteractiveElement as _, IntoElement as _, ParentElement as _,
            StatefulInteractiveElement as _, Styled as _, px,
        };

        use crate::gpui_shell::prelude::*;

        let open =
            self.tabs.iter().any(|tab| matches!(tab, super::WorkspaceTab::Kubernetes { .. }));
        if self.kube.contexts.is_empty() && !open {
            return None;
        }
        let active =
            matches!(self.tabs.get(self.active), Some(super::WorkspaceTab::Kubernetes { .. }));
        let theme = cx.theme();
        let count = self.kube.contexts.len();
        Some(
            h_flex()
                .id("sidebar-kubernetes")
                .debug_selector(|| "sidebar-kubernetes".into())
                .flex_shrink_0()
                .w_full()
                .h(px(34.0))
                .px_3()
                .gap_2()
                .items_center()
                .rounded(px(8.0))
                .cursor_pointer()
                .text_sm()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .when(active, |entry| entry.bg(theme.list_active).text_color(theme.foreground))
                .when(!active, |entry| {
                    entry
                        .text_color(theme.muted_foreground)
                        .hover(|entry| entry.bg(theme.list_hover).text_color(theme.foreground))
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_kube_tab(window, cx);
                }))
                .child(Icon::new(IconName::LayoutDashboard).size(px(15.0)))
                .child(gpui::div().flex_1().child("Kubernetes"))
                .when(count > 0, |entry| {
                    entry.child(
                        gpui::div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(count.to_string()),
                    )
                })
                .into_any_element(),
        )
    }
}
