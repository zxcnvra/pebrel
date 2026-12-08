//! Kubernetes tab: a FerrisScope-style resource browser drawn with GPUI.
//!
//! Layout: header (context, namespace, search, cluster facts), a resource rail,
//! the resource table and an optional detail panel. Data comes from `kubectl`
//! (`crate::kubectl`) on the background executor and is shaped by
//! `crate::kube_model`. The visible list is polled every few seconds while the
//! tab is on screen; every async result carries a generation and is dropped when
//! the context, namespace or resource changed meanwhile.

mod details;
mod editor;
mod table;

use std::time::{Duration, Instant};

use chrono::Utc;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, px,
};
use gpui_component::select::SelectEvent;

use crate::gpui_shell::prelude::*;
use crate::i18n::Message;
use crate::kube_model::{KindGroup, KubeRow, ResourceKind, RowKey};
use crate::kubectl::{ClusterInfo, KubeContext};

/// Refresh period of the visible list.
const POLL_INTERVAL: Duration = Duration::from_secs(5);
/// A tab not rendered for this long is off screen: stop polling it.
const VISIBLE_GRACE: Duration = Duration::from_secs(8);
/// Below this window width the detail panel replaces the table instead of
/// sharing the row with it.
const NARROW_WINDOW: f32 = 1200.0;
/// Below this window width the header drops the cluster facts and labels.
const COMPACT_HEADER: f32 = 1400.0;

type TextSelect = Entity<SelectState<Vec<SharedString>>>;

pub enum KubeTabEvent {
    /// Open a local terminal tab and run this `kubectl` command line in it.
    RunCommand(String),
}

impl EventEmitter<KubeTabEvent> for KubeTabView {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Loadable<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

pub struct KubeTabView {
    focus: FocusHandle,
    contexts: Loadable<Vec<KubeContext>>,
    context: Option<String>,
    context_select: TextSelect,
    namespaces: Vec<String>,
    /// `None` = all namespaces.
    namespace: Option<String>,
    namespace_select: TextSelect,
    search: Entity<InputState>,
    kind: ResourceKind,
    rows: Vec<KubeRow>,
    list: Loadable<()>,
    loaded_at: Option<Instant>,
    /// (column, descending)
    sort: (usize, bool),
    info: ClusterInfo,
    /// Bumped when context, namespace or resource kind changes.
    generation: u64,
    in_flight: Option<u64>,
    last_render: Instant,
    selected: Option<RowKey>,
    detail: Option<details::Detail>,
    /// Open YAML editor (create or edit); replaces table and detail.
    editor: Option<editor::ManifestEditor>,
    editor_sessions: u64,
    table_scroll: UniformListScrollHandle,
    _poll: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl KubeTabView {
    pub fn new(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let language = crate::gpui_shell::config::ui_language(cx);
        let context_select = cx.new(|cx| SelectState::new(Vec::new(), None, window, cx));
        let namespace_select = cx.new(|cx| {
            SelectState::new(
                vec![SharedString::from(language.text(Message::KubeTabAllNamespaces))],
                Some(IndexPath::default()),
                window,
                cx,
            )
        });
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language.text(Message::KubeTabSearch))
        });
        let subscriptions = vec![
            cx.subscribe_in(
                &context_select,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(name)) = event {
                        this.set_context(name.to_string(), window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &namespace_select,
                window,
                |this, select: &TextSelect, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(_)) = event {
                        let row = select.read(cx).selected_index(cx).map_or(0, |path| path.row);
                        let namespace =
                            row.checked_sub(1).and_then(|ix| this.namespaces.get(ix)).cloned();
                        this.set_namespace(namespace, window, cx);
                    }
                },
            ),
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.table_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                    cx.notify();
                }
            }),
        ];
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                if this.update(cx, |view, cx| view.poll_tick(cx)).is_err() {
                    break;
                }
            }
        });
        let mut view = Self {
            focus: cx.focus_handle(),
            contexts: Loadable::Idle,
            context: None,
            context_select,
            namespaces: Vec::new(),
            namespace: None,
            namespace_select,
            search,
            kind: ResourceKind::Pods,
            rows: Vec::new(),
            list: Loadable::Idle,
            loaded_at: None,
            sort: (0, false),
            info: ClusterInfo::default(),
            generation: 0,
            in_flight: None,
            last_render: Instant::now(),
            selected: None,
            detail: None,
            editor: None,
            editor_sessions: 0,
            table_scroll: UniformListScrollHandle::new(),
            _poll: poll,
            _subscriptions: subscriptions,
        };
        view.load_contexts(window, cx);
        view
    }

    pub fn tab_title(&self) -> String {
        match &self.context {
            Some(context) => format!("k8s · {context}"),
            None => "Kubernetes".to_owned(),
        }
    }

    fn load_contexts(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.contexts = Loadable::Loading;
        let task = cx.background_executor().spawn(async { crate::kubectl::list_contexts() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                match result {
                    Ok(contexts) => {
                        let items =
                            contexts.iter().map(|c| SharedString::from(c.name.clone())).collect();
                        view.context_select
                            .update(cx, |select, cx| select.set_items(items, window, cx));
                        let pick = view
                            .context
                            .clone()
                            .filter(|name| contexts.iter().any(|c| &c.name == name))
                            .or_else(|| contexts.iter().find(|c| c.current).map(|c| c.name.clone()))
                            .or_else(|| contexts.first().map(|c| c.name.clone()));
                        view.contexts = Loadable::Ready(contexts);
                        if let Some(name) = pick {
                            view.set_context(name, window, cx);
                        }
                    },
                    Err(error) => view.contexts = Loadable::Failed(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_context(&mut self, name: String, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Loadable::Ready(contexts) = &self.contexts
            && let Some(ix) = contexts.iter().position(|c| c.name == name)
        {
            self.context_select.update(cx, |select, cx| {
                select.set_selected_index(Some(IndexPath::default().row(ix)), window, cx);
            });
        }
        if self.context.as_deref() == Some(name.as_str()) && self.list != Loadable::Idle {
            return;
        }
        self.context = Some(name.clone());
        self.close_editor_for_other_context();
        self.namespaces.clear();
        self.namespace = None;
        self.info = ClusterInfo::default();
        self.reset_namespace_select(window, cx);
        self.invalidate(cx);
        // Header facts and namespace list: one background round per context.
        let task_name = name.clone();
        let task = cx.background_executor().spawn(async move {
            (crate::kubectl::cluster_info(&task_name), crate::kubectl::namespaces(&task_name))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (info, namespaces) = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.context.as_deref() != Some(name.as_str()) {
                    return;
                }
                view.info = info;
                view.namespaces = namespaces;
                view.reset_namespace_select(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn reset_namespace_select(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let language = crate::gpui_shell::config::ui_language(cx);
        let mut items = vec![SharedString::from(language.text(Message::KubeTabAllNamespaces))];
        items.extend(self.namespaces.iter().map(|ns| SharedString::from(ns.clone())));
        let selected = self
            .namespace
            .as_ref()
            .and_then(|ns| self.namespaces.iter().position(|n| n == ns))
            .map_or(0, |ix| ix + 1);
        self.namespace_select.update(cx, |select, cx| {
            select.set_items(items, window, cx);
            select.set_selected_index(Some(IndexPath::default().row(selected)), window, cx);
        });
    }

    fn set_namespace(
        &mut self,
        namespace: Option<String>,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.namespace == namespace {
            return;
        }
        self.namespace = namespace;
        self.invalidate(cx);
    }

    fn set_kind(&mut self, kind: ResourceKind, cx: &mut Context<'_, Self>) {
        if self.kind == kind {
            return;
        }
        self.kind = kind;
        self.sort = (0, false);
        if kind == ResourceKind::Events {
            // Newest events first, like a log.
            self.sort = (kind.columns().len() - 1, false);
        }
        self.invalidate(cx);
    }

    /// Drop the current list and detail, then fetch again.
    fn invalidate(&mut self, cx: &mut Context<'_, Self>) {
        self.generation = self.generation.wrapping_add(1);
        self.rows.clear();
        self.selected = None;
        self.detail = None;
        self.loaded_at = None;
        self.table_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.refresh_list(cx);
        cx.notify();
    }

    fn poll_tick(&mut self, cx: &mut Context<'_, Self>) {
        if self.in_flight.is_none()
            && self.context.is_some()
            && self.last_render.elapsed() < VISIBLE_GRACE
        {
            self.refresh_list(cx);
        }
    }

    fn refresh_list(&mut self, cx: &mut Context<'_, Self>) {
        let Some(context) = self.context.clone() else { return };
        let generation = self.generation;
        let kind = self.kind;
        let namespace = self.namespace.clone();
        if self.rows.is_empty() {
            self.list = Loadable::Loading;
        }
        self.in_flight = Some(generation);
        let task = cx.background_executor().spawn(async move {
            crate::kubectl::get_list(&context, kind, namespace.as_deref())
                .map(|list| crate::kube_model::rows(kind, &list, Utc::now()))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.in_flight == Some(generation) {
                    view.in_flight = None;
                }
                if view.generation != generation {
                    return;
                }
                match result {
                    Ok(mut rows) => {
                        crate::kube_model::sort_rows(&mut rows, view.sort.0, view.sort.1);
                        view.rows = rows;
                        view.list = Loadable::Ready(());
                        view.loaded_at = Some(Instant::now());
                    },
                    Err(error) => view.list = Loadable::Failed(error),
                }
                // Notify even when unchanged: the next render keeps polling alive.
                cx.notify();
            });
        })
        .detach();
    }

    fn manual_refresh(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if matches!(self.contexts, Loadable::Failed(_) | Loadable::Idle) {
            self.load_contexts(window, cx);
            return;
        }
        self.refresh_list(cx);
        if let Some(detail) = &mut self.detail {
            detail.reset_loaded();
        }
        self.ensure_detail_loaded(cx);
        cx.notify();
    }

    fn set_sort(&mut self, column: usize, cx: &mut Context<'_, Self>) {
        self.sort = if self.sort.0 == column { (column, !self.sort.1) } else { (column, false) };
        crate::kube_model::sort_rows(&mut self.rows, self.sort.0, self.sort.1);
        cx.notify();
    }

    /// Rows after the search filter, in table order.
    fn visible_rows(&self, cx: &gpui::App) -> Vec<KubeRow> {
        let query = self.search.read(cx).value().to_lowercase();
        let words: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
        self.rows.iter().filter(|row| row.matches(&words)).cloned().collect()
    }

    fn selected_row(&self) -> Option<&KubeRow> {
        let key = self.selected.as_ref()?;
        self.rows.iter().find(|row| &row.key == key)
    }

    fn select_row(&mut self, key: RowKey, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.selected.as_ref() != Some(&key) {
            self.detail = Some(details::Detail::new(self.kind, key.clone(), window, cx));
            self.selected = Some(key);
        }
        cx.notify();
    }

    fn close_detail(&mut self, cx: &mut Context<'_, Self>) {
        self.selected = None;
        self.detail = None;
        cx.notify();
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let mods = &event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if self.detail.is_some() => {
                self.close_detail(cx);
                cx.stop_propagation();
            },
            key @ ("up" | "down") => {
                let rows = self.visible_rows(cx);
                if rows.is_empty() {
                    return;
                }
                let current = self
                    .selected
                    .as_ref()
                    .and_then(|key| rows.iter().position(|row| &row.key == key));
                let next = match (key, current) {
                    ("down", None) => 0,
                    ("down", Some(ix)) => (ix + 1).min(rows.len() - 1),
                    (_, None) => rows.len() - 1,
                    (_, Some(ix)) => ix.saturating_sub(1),
                };
                self.table_scroll.scroll_to_item(next, gpui::ScrollStrategy::Center);
                self.select_row(rows[next].key.clone(), window, cx);
                cx.stop_propagation();
            },
            _ => {},
        }
    }

    fn run_command(&mut self, command: String, cx: &mut Context<'_, Self>) {
        cx.emit(KubeTabEvent::RunCommand(command));
    }

    fn render_header(&self, compact: bool, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = cx.theme();
        let language = crate::gpui_shell::config::ui_language(cx);
        let muted = theme.muted_foreground;
        let fact = |label: &'static str, value: Option<String>| {
            v_flex().gap(px(2.0)).child(div().text_xs().text_color(muted).child(label)).child(
                div()
                    .text_sm()
                    .font_family(theme.mono_font_family.clone())
                    .child(value.unwrap_or_else(|| "—".to_owned())),
            )
        };
        let nodes = self.info.nodes.map(|nodes| nodes.to_string());
        h_flex()
            .w_full()
            .flex_shrink_0()
            .px_4()
            .py_3()
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::LayoutDashboard).text_color(theme.primary))
                    .child(div().font_semibold().child("Kubernetes")),
            )
            .child(
                div().w(px(220.0)).min_w(px(110.0)).child(
                    Select::new(&self.context_select)
                        .small()
                        .placeholder(language.text(Message::KubeTabContext))
                        .menu_width(px(360.0)),
                ),
            )
            .child(
                div()
                    .w(px(200.0))
                    .min_w(px(130.0))
                    .child(Select::new(&self.namespace_select).small().menu_max_h(px(420.0))),
            )
            .child(
                div()
                    .w(px(260.0))
                    .min_w(px(140.0))
                    .child(Input::new(&self.search).small().cleanable(true)),
            )
            .child(
                Button::new("kube-refresh")
                    .small()
                    .ghost()
                    .icon(IconName::Redo)
                    .tooltip(language.text(Message::KubeTabRefresh))
                    .on_click(cx.listener(|this, _, window, cx| this.manual_refresh(window, cx))),
            )
            .child(
                Button::new("kube-create")
                    .small()
                    .ghost()
                    .icon(IconName::Plus)
                    .when(!compact, |button| button.label(language.text(Message::KubeTabCreate)))
                    .when(compact, |button| button.tooltip(language.text(Message::KubeTabCreate)))
                    .disabled(!self.kind.creatable() || self.context.is_none())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_create_editor(window, cx)),
                    ),
            )
            .child(div().flex_1())
            .when(!compact, |header| {
                header.child(
                    h_flex()
                        .gap_5()
                        .child(fact("VERSION", self.info.version.clone()))
                        .child(fact("NODES", nodes))
                        .child(fact("CLUSTER", self.info.cluster.clone()))
                        .child(fact("USER", self.info.user.clone())),
                )
            })
    }

    fn render_rail(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut rail = v_flex()
            .id("kube-rail")
            .w(px(196.0))
            .h_full()
            .flex_shrink_0()
            .py_2()
            .px_2()
            .gap(px(1.0))
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.border);
        let mut group: Option<KindGroup> = None;
        for kind in ResourceKind::ALL {
            if group != Some(kind.group()) {
                group = Some(kind.group());
                rail = rail.child(
                    div()
                        .px_2()
                        .pt_3()
                        .pb_1()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.muted_foreground)
                        .child(kind.group().label().to_uppercase()),
                );
            }
            let active = kind == self.kind;
            rail = rail.child(
                div()
                    .id(SharedString::from(format!("kube-kind-{}", kind.kubectl_name())))
                    .px_2()
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .text_sm()
                    .cursor_pointer()
                    .when(active, |item| {
                        item.bg(theme.list_active).text_color(theme.foreground).font_semibold()
                    })
                    .when(!active, |item| {
                        item.text_color(theme.muted_foreground)
                            .hover(|item| item.bg(theme.list_hover).text_color(theme.foreground))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_kind(kind, cx)))
                    .child(kind.label()),
            );
        }
        rail
    }

    fn render_empty_state(&self, cx: &mut Context<'_, Self>) -> Option<gpui::AnyElement> {
        let language = crate::gpui_shell::config::ui_language(cx);
        let message = match &self.contexts {
            Loadable::Loading | Loadable::Idle => language.text(Message::KubeTabLoading).to_owned(),
            Loadable::Failed(error) => {
                language.format(Message::KubeTabNoKubectl, &[("error", error)])
            },
            Loadable::Ready(contexts) if contexts.is_empty() => {
                language.text(Message::KubeTabNoContexts).to_owned()
            },
            Loadable::Ready(_) => return None,
        };
        let theme = cx.theme();
        Some(
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::LayoutDashboard).size(px(32.0)))
                .child(div().max_w(px(520.0)).text_center().child(message))
                .child(
                    Button::new("kube-retry")
                        .small()
                        .label(language.text(Message::KubeTabRefresh))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.load_contexts(window, cx)),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Focusable for KubeTabView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for KubeTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.last_render = Instant::now();
        let theme = cx.theme();
        let root = v_flex()
            .id("kube-tab")
            .key_context("KubeTab")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_header(window.viewport_size().width < px(COMPACT_HEADER), cx));
        if let Some(empty) = self.render_empty_state(cx) {
            return root.child(empty);
        }
        let rail = self.render_rail(cx);
        let main = h_flex().flex_1().min_h_0().w_full().child(rail);
        if let Some(editor) = self.render_editor(cx) {
            return root.child(main.child(editor));
        }
        let narrow = window.viewport_size().width < px(NARROW_WINDOW);
        if narrow && let Some(detail) = self.render_detail(true, window, cx) {
            return root.child(main.child(detail));
        }
        let table = self.render_table(window, cx);
        let detail = self.render_detail(false, window, cx);
        root.child(main.child(table).children(detail))
    }
}
