# Offer the saved SSH password on a live sudo prompt

## Status

Accepted (fork).

## Context

Hosts reached through the built-in SSH client often have their password saved in
the system credential store (`Pebrel/SSH/<destination>`). On those hosts `sudo`
asks for the same password again. Tabby solves this with its
`tabby-auto-sudo-password` plugin: it watches session output for localized
`[sudo] password for <user>:` prompts and, when a password is saved for that
user, prints a hint and sends the password on the next Enter.

## Evidence

- `sudo_prompt::tests` cover the localized prompt texts, sudo-rs's unnamed
  prompt, text after the prompt, overlong lines and multi-word "user names".
- The password reaches only the pane's PTY notifier; it bypasses prompt
  mirroring, completion and broadcast input.

## Decision

- Detection runs on `Wakeup` for SSH panes whose stage is `Ready`, outside the
  alternate screen. It reads only the text left of the cursor on the cursor line,
  so a prompt in scrollback or echoed by another program never matches.
- A prompt is identified by its absolute line and text. A dismissed offer is not
  shown again for the same prompt; a retry prompt on a new line is offered anew.
- The credential lookup (and `ssh_profiles.json` read for the login user) runs on
  the background executor; a generation counter drops stale results.
- A named prompt is offered only when it names the SSH login user. If the login
  user is unknown (bare `~/.ssh/config` alias), the offer is still shown because
  the user must press Enter to accept it.
- Plain Enter sends `password + "\r"`; every other key withdraws the offer and is
  processed normally. The hint is a pane overlay, not bytes in the terminal grid.

## Rejected alternatives

- Writing the hint into the terminal stream as Tabby does: it would corrupt the
  VT state and the screen-scraped prompt model.
- Sending the password automatically without a keystroke: a spoofed prompt
  printed by a remote program could exfiltrate it.
- Hooking the I/O thread byte stream: the cursor-line check is enough and keeps
  the terminal core free of SSH credential knowledge.

## Consequences

- Panes using the system OpenSSH (`ssh` typed into a local shell) are not covered.
- A remote program that prints an identical prompt can still receive the password
  if the user presses Enter on it; the hint makes the action explicit.

## Validation

`cargo test -p nebula --bin pebrel -- sudo_prompt`

## Supersedes

None.

## Revisit when

System OpenSSH panes gain a host identity, or sudo changes its prompt format.
