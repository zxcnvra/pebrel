//! Offer the saved SSH password when the remote shell shows a `sudo` prompt.
//!
//! Detection screen-scrapes only the cursor line of an SSH pane after output
//! arrives. When a prompt asks for the login user's password and that host has
//! a password in the system credential store, the pane shows a hint; a plain
//! Enter then sends the password followed by a carriage return. Any other key
//! dismisses the offer and is delivered normally, so the password is never sent
//! without an explicit keystroke on the live prompt.

use gpui::{Context, IntoElement as _, ParentElement as _, Styled as _, div};
use nebula_terminal::grid::Dimensions as _;
use nebula_terminal::index::{Column, Point as TermPoint};
use nebula_terminal::term::TermMode;
use zeroize::Zeroizing;

use super::TerminalView;
use crate::gpui_shell::prelude::ActiveTheme as _;
use crate::sudo_prompt::{SudoPrompt, match_prompt};

#[derive(Default)]
pub(super) struct SudoAutofill {
    /// Password armed for the next plain Enter.
    pending: Option<Zeroizing<Vec<u8>>>,
    /// The prompt already handled (absolute line + text), so a dismissed offer
    /// is not shown again for the same prompt.
    seen: Option<(usize, String)>,
    /// Invalidates in-flight credential lookups when the prompt goes away.
    generation: u64,
}

impl SudoAutofill {
    pub(super) fn is_armed(&self) -> bool {
        self.pending.is_some()
    }
}

impl TerminalView {
    /// Called after a batch of PTY output. Cheap when nothing changed: one
    /// lock and a scan of the text left of the cursor on a single line.
    pub(super) fn observe_sudo_prompt(&mut self, cx: &mut Context<'_, Self>) {
        let Some(destination) = self.ready_ssh_destination().map(str::to_owned) else {
            return;
        };
        let Some(session) = &self.session else { return };
        let observed = {
            let term = session.term.lock();
            if term.mode().intersects(TermMode::ALT_SCREEN) {
                None
            } else {
                let cursor = term.grid().cursor.point;
                let text = if cursor.column.0 == 0 {
                    String::new()
                } else {
                    term.bounds_to_string(
                        TermPoint::new(cursor.line, Column(0)),
                        TermPoint::new(cursor.line, Column(cursor.column.0 - 1)),
                    )
                };
                let absolute_line = term.grid().history_size() as i64 + i64::from(cursor.line.0);
                match_prompt(&text).map(|prompt| (absolute_line.max(0) as usize, text, prompt))
            }
        };

        let Some((line, text, prompt)) = observed else {
            if self.sudo_autofill.seen.take().is_some() {
                self.sudo_autofill.generation = self.sudo_autofill.generation.wrapping_add(1);
                if self.sudo_autofill.pending.take().is_some() {
                    cx.notify();
                }
            }
            return;
        };
        let key = (line, text);
        if self.sudo_autofill.seen.as_ref() == Some(&key) {
            return;
        }
        self.sudo_autofill.seen = Some(key);
        self.sudo_autofill.pending = None;
        self.sudo_autofill.generation = self.sudo_autofill.generation.wrapping_add(1);
        let generation = self.sudo_autofill.generation;

        let lookup = cx.background_executor().spawn(async move {
            load_password_for_prompt(&destination, &prompt).map(|password| (destination, password))
        });
        cx.spawn(async move |this, cx| {
            let Some((destination, password)) = lookup.await else { return };
            let _ = this.update(cx, |view, cx| {
                if view.sudo_autofill.generation == generation
                    && view.ready_ssh_destination() == Some(destination.as_str())
                {
                    view.sudo_autofill.pending = Some(password);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Consume a plain Enter while an offer is armed. Returns `true` when the
    /// key was handled here; other keys only withdraw the offer.
    pub(super) fn handle_sudo_autofill_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(password) = self.sudo_autofill.pending.take() else {
            return false;
        };
        cx.notify();
        let mods = &keystroke.modifiers;
        let plain_enter = keystroke.key == "enter"
            && !mods.control
            && !mods.alt
            && !mods.shift
            && !mods.platform
            && !mods.function;
        if !plain_enter {
            return false;
        }
        let mut bytes = Vec::with_capacity(password.len() + 1);
        bytes.extend_from_slice(&password);
        bytes.push(b'\r');
        // Bypass prompt mirroring, completion and broadcast: the secret must
        // reach only this pane and must not enter any local history.
        if let Some(session) = &self.session {
            session.term.lock().scroll_display(nebula_terminal::grid::Scroll::Bottom);
        }
        self.write_bytes(bytes);
        true
    }

    pub(super) fn sudo_autofill_hint(&self, cx: &Context<'_, Self>) -> Option<gpui::AnyElement> {
        if !self.sudo_autofill.is_armed() {
            return None;
        }
        let theme = cx.theme();
        let text = super::ui_language().text(crate::i18n::Message::TerminalSudoAutofillHint);
        Some(
            div()
                .absolute()
                .bottom_2()
                .right_3()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(theme.popover)
                .border_1()
                .border_color(theme.accent)
                .text_color(theme.popover_foreground)
                .text_sm()
                .child(format!("🔑 {text}"))
                .into_any_element(),
        )
    }
}

/// Look up the destination's saved password, but only when the prompt asks for
/// the account this SSH session logged in as.
fn load_password_for_prompt(destination: &str, prompt: &SudoPrompt) -> Option<Zeroizing<Vec<u8>>> {
    if let SudoPrompt::ForUser(_) = prompt
        && let Some(login_user) = login_user(destination)
        && !prompt.accepts_login_user(&login_user)
    {
        return None;
    }
    match crate::ssh_credentials::load_stored_password(destination) {
        Ok(Some(password)) if !password.is_empty() => Some(Zeroizing::new(password)),
        Ok(_) => None,
        Err(error) => {
            log::warn!("Could not read saved SSH password for sudo: {error}");
            None
        },
    }
}

/// The user part of the connection target behind a saved host identity, when
/// it is spelled out. `None` for bare aliases resolved through `~/.ssh/config`.
fn login_user(destination: &str) -> Option<String> {
    let path = crate::display::nebula_data_dir().join("ssh_profiles.json");
    let profiles = crate::ssh_profiles::SshProfiles::load(&path).ok();
    let target = profiles
        .as_ref()
        .map(|profiles| profiles.connection_destination(destination).to_owned())
        .unwrap_or_else(|| destination.to_owned());
    let address = target.strip_prefix("ssh://").unwrap_or(&target);
    let (user, _) = address.rsplit_once('@')?;
    (!user.is_empty()).then(|| user.to_owned())
}
