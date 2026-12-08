//! YAML editor of the Kubernetes tab: create an object from a template or edit
//! the current one.
//!
//! Nothing reaches the cluster without a server dry-run first. "Apply" runs
//! `--dry-run=server`, shows what the apiserver answered in a confirm dialog,
//! and only the confirmed text is sent for real. Every result carries the
//! editor session and text revision it was started for, so a closed editor or
//! a text edited meanwhile never receives a stale verdict.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px, relative,
};

use super::{KubeTabView, Loadable};
use crate::display::ToastKind;
use crate::gpui_shell::prelude::*;
use crate::i18n::Message;
use crate::kube_model::{ResourceKind, RowKey};
use crate::kubectl::ManifestOp;

/// Longest dry-run answer quoted in the confirm dialog.
const CONFIRM_OUTPUT_CHARS: usize = 600;

pub(super) struct ManifestEditor {
    op: ManifestOp,
    kind: ResourceKind,
    /// Object being edited (`Replace` only).
    target: Option<RowKey>,
    /// Context the editor was opened for; a context switch closes the editor.
    context: String,
    input: Entity<InputState>,
    /// Outcome of the last check, for the text revision it was run on.
    check: Loadable<String>,
    busy: bool,
    /// Identifies this editor among the ones the tab opened.
    session: u64,
    /// Bumped on every text change.
    revision: u64,
    _subscription: Subscription,
}

/// What an async check should do once the server answered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterCheck {
    Show,
    ConfirmApply,
}

impl KubeTabView {
    pub(super) fn open_create_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let kind = self.kind;
        if !kind.creatable() {
            let language = crate::gpui_shell::config::ui_language(cx);
            let text =
                language.format(Message::KubeTabCreateUnsupported, &[("kind", kind.label())]);
            crate::gpui_shell::toast::toast(window, cx, ToastKind::Info, text);
            return;
        }
        let namespace = self
            .namespace
            .clone()
            .or_else(|| self.info.namespace.clone())
            .unwrap_or_else(|| "default".to_owned());
        let text = crate::kube_model::template(kind, &namespace);
        self.open_editor(ManifestOp::Create, kind, None, text, window, cx);
    }

    pub(super) fn open_edit_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(detail_key) = self.selected.clone() else { return };
        let kind = self.kind;
        let Some(text) =
            self.selected_row().and_then(|row| crate::kube_model::editable_yaml(kind, &row.raw))
        else {
            return;
        };
        self.open_editor(ManifestOp::Replace, kind, Some(detail_key), text, window, cx);
    }

    fn open_editor(
        &mut self,
        op: ManifestOp,
        kind: ResourceKind,
        target: Option<RowKey>,
        text: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.context.clone() else { return };
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .code_editor("yaml")
                .line_number(true)
                .indent_guides(true)
                .soft_wrap(false);
            state.set_value(text, window, cx);
            state
        });
        self.editor_sessions = self.editor_sessions.wrapping_add(1);
        let session = self.editor_sessions;
        let subscription = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(editor) = &mut this.editor
                && editor.session == session
            {
                editor.revision = editor.revision.wrapping_add(1);
                if matches!(editor.check, Loadable::Ready(_)) {
                    editor.check = Loadable::Idle;
                    cx.notify();
                }
            }
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        self.editor = Some(ManifestEditor {
            op,
            kind,
            target,
            context,
            input,
            check: Loadable::Idle,
            busy: false,
            session,
            revision: 0,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn close_editor(&mut self, cx: &mut Context<'_, Self>) {
        if self.editor.take().is_some() {
            cx.notify();
        }
    }

    /// Drop an editor that belongs to another context than the current one.
    pub(super) fn close_editor_for_other_context(&mut self) {
        if self.editor.as_ref().is_some_and(|editor| Some(&editor.context) != self.context.as_ref())
        {
            self.editor = None;
        }
    }

    fn run_check(&mut self, after: AfterCheck, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(editor) = &mut self.editor else { return };
        if editor.busy {
            return;
        }
        let text = editor.input.read(cx).value().to_string();
        let session = editor.session;
        let revision = editor.revision;
        let op = editor.op;
        let context = editor.context.clone();
        editor.busy = true;
        editor.check = Loadable::Loading;
        let sent = text.clone();
        let task = cx
            .background_executor()
            .spawn(async move { crate::kubectl::submit_manifest(&context, None, &sent, op, true) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                let Some(editor) = &mut view.editor else { return };
                if editor.session != session {
                    return;
                }
                editor.busy = false;
                if editor.revision != revision {
                    let language = crate::gpui_shell::config::ui_language(cx);
                    editor.check =
                        Loadable::Failed(language.text(Message::KubeTabStaleCheck).to_owned());
                    cx.notify();
                    return;
                }
                match result {
                    Ok(output) => {
                        editor.check = Loadable::Ready(output.clone());
                        if after == AfterCheck::ConfirmApply {
                            view.confirm_apply(text, output, revision, window, cx);
                        }
                    },
                    Err(error) => editor.check = Loadable::Failed(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_apply(
        &mut self,
        text: String,
        dry_run: String,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = &self.editor else { return };
        let language = crate::gpui_shell::config::ui_language(cx);
        let context = editor.context.clone();
        let session = editor.session;
        let output: String = dry_run.chars().take(CONFIRM_OUTPUT_CHARS).collect();
        let title = language.format(Message::KubeTabApplyTitle, &[("context", &context)]);
        let body = match (&editor.op, &editor.target) {
            (ManifestOp::Replace, Some(key)) => {
                let target = format!("{} {}", editor.kind.kind_name(), key.name);
                language.format(
                    Message::KubeTabApplyReplaceBody,
                    &[("output", &output), ("target", &target), ("context", &context)],
                )
            },
            _ => language.format(
                Message::KubeTabApplyCreateBody,
                &[("output", &output), ("context", &context)],
            ),
        };
        let ok = language.text(Message::KubeTabApply);
        let cancel = language.text(Message::KubeTabCancel);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, _| {
            let view = view.clone();
            let text = text.clone();
            confirm_dialog(
                dialog,
                window,
                title.clone(),
                body.clone(),
                ok,
                cancel,
                ButtonVariant::Primary,
            )
            .on_ok(move |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.run_apply(text.clone(), session, revision, window, cx);
                });
                true
            })
        });
    }

    /// Send the confirmed text for real. It must still be the text that passed
    /// the dry-run: an edit after the check sends the user back to checking.
    fn run_apply(
        &mut self,
        text: String,
        session: u64,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = &mut self.editor else { return };
        if editor.session != session || editor.busy {
            return;
        }
        if editor.revision != revision {
            let language = crate::gpui_shell::config::ui_language(cx);
            editor.check = Loadable::Failed(language.text(Message::KubeTabStaleCheck).to_owned());
            cx.notify();
            return;
        }
        editor.busy = true;
        let op = editor.op;
        let context = editor.context.clone();
        let task = cx.background_executor().spawn(async move {
            crate::kubectl::submit_manifest(&context, None, &text, op, false)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                let current = view.editor.as_ref().is_some_and(|editor| editor.session == session);
                match result {
                    Ok(message) => {
                        crate::gpui_shell::toast::toast(window, cx, ToastKind::Success, message);
                        if current {
                            view.editor = None;
                        }
                        if let Some(detail) = &mut view.detail {
                            detail.reset_loaded();
                        }
                        view.refresh_list(cx);
                    },
                    Err(error) => {
                        if current && let Some(editor) = &mut view.editor {
                            editor.busy = false;
                            editor.check = Loadable::Failed(error);
                        } else {
                            crate::gpui_shell::toast::toast(window, cx, ToastKind::Warning, error);
                        }
                    },
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_editor(&mut self, cx: &mut Context<'_, Self>) -> Option<gpui::AnyElement> {
        let editor = self.editor.as_ref()?;
        let theme = cx.theme().clone();
        let language = crate::gpui_shell::config::ui_language(cx);
        let title = match (&editor.op, &editor.target) {
            (ManifestOp::Replace, Some(key)) => language.format(
                Message::KubeTabEditTitle,
                &[("target", &format!("{} {}", editor.kind.kind_name(), key.name))],
            ),
            _ => language.format(Message::KubeTabCreateTitle, &[("kind", editor.kind.kind_name())]),
        };
        let hint = language.format(Message::KubeTabEditorHint, &[("context", &editor.context)]);
        let busy = editor.busy;

        let header = h_flex()
            .w_full()
            .flex_shrink_0()
            .px_4()
            .py_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_semibold().truncate().child(title))
                    .child(
                        div().text_xs().text_color(theme.muted_foreground).truncate().child(hint),
                    ),
            )
            .child(
                Button::new("kube-editor-check")
                    .small()
                    .ghost()
                    .icon(IconName::CircleCheck)
                    .label(language.text(Message::KubeTabDryRun))
                    .loading(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_check(AfterCheck::Show, window, cx)
                    })),
            )
            .child(
                Button::new("kube-editor-apply")
                    .small()
                    .primary()
                    .icon(IconName::Check)
                    .label(language.text(Message::KubeTabApply))
                    .loading(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_check(AfterCheck::ConfirmApply, window, cx)
                    })),
            )
            .child(
                Button::new("kube-editor-close")
                    .small()
                    .ghost()
                    .icon(IconName::Close)
                    .tooltip(language.text(Message::KubeTabDiscard))
                    .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))),
            );

        let input = Input::new(&editor.input)
            .h_full()
            .bordered(false)
            .focus_bordered(false)
            .rounded(px(0.0))
            .font_family(theme.mono_font_family.clone())
            .text_size(px(13.0))
            .line_height(relative(1.5))
            .px(px(10.0))
            .py(px(8.0));

        let verdict = match &editor.check {
            Loadable::Idle => None,
            Loadable::Loading => Some(
                h_flex()
                    .gap_2()
                    .child(Spinner::new().small())
                    .child(language.text(Message::KubeTabChecking).to_owned())
                    .into_any_element(),
            ),
            Loadable::Ready(output) => Some(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_color(theme.success)
                            .child(Icon::new(IconName::CircleCheck).size(px(14.0)))
                            .child(language.text(Message::KubeTabDryRunOk).to_owned()),
                    )
                    .when(!output.is_empty(), |column| {
                        column.child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(output.clone()),
                        )
                    })
                    .into_any_element(),
            ),
            Loadable::Failed(error) => Some(
                h_flex()
                    .gap_2()
                    .items_start()
                    .text_color(theme.danger)
                    .child(Icon::new(IconName::CircleX).size(px(14.0)).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(theme.mono_font_family.clone())
                            .child(error.clone()),
                    )
                    .into_any_element(),
            ),
        };

        Some(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(header)
                .child(div().flex_1().min_h_0().child(input))
                .when_some(verdict, |column, verdict| {
                    column.child(
                        div()
                            .id("kube-editor-verdict")
                            .flex_shrink_0()
                            .max_h(px(180.0))
                            .overflow_y_scroll()
                            .px_4()
                            .py_2()
                            .text_xs()
                            .border_t_1()
                            .border_color(theme.border)
                            .bg(theme.muted.opacity(0.35))
                            .child(verdict),
                    )
                })
                .into_any_element(),
        )
    }
}
