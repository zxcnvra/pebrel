//! Shell/profile palette rows and their shared icon fallback.

use super::{
    PaletteIcon, WorkspacePaletteAction, WorkspacePaletteHintStyle, WorkspacePaletteRow,
    ssh_host_icon_ids,
};
use crate::gpui_shell::widgets::ShellIcon;

/// SSH 主机的展示名与次要信息，与旧壳 `SshRow` 同口径：
///
/// - 用户在 SSH 设置里起过"主机名称"：label 显示别名，hint 给真实连接地址；
/// - 没起名：回落地址本身当 label，hint 保持 "SSH" 类型标签，避免重复。
pub(super) fn ssh_host_display(label: Option<&str>, host: &str) -> (String, String) {
    match label {
        Some(label) if !label.trim().is_empty() => (label.trim().to_owned(), host.to_owned()),
        _ => (host.to_owned(), "SSH".to_owned()),
    }
}

/// 新建终端弹窗的行：已检测 shell + SSH 主机，分组对照旧壳
/// `CommandPalette::open_profiles`（推荐 / 所有 Shell / SSH 主机）。
/// 三点菜单与 Ctrl+K 打开的是这份列表，不是通用命令面板。
pub(super) fn shell_palette_rows(
    shells: Vec<crate::shell_detect::DetectedShell>,
    profiles: Vec<crate::config::ui_config::Profile>,
    ssh_hosts: &crate::gpui_shell::ssh_hosts::SshHostLists,
    default_shell_id: &str,
    language: crate::display::UiLanguage,
) -> Vec<WorkspacePaletteRow> {
    let recommended = language.pick("推荐", "Recommended");
    let all_shells = language.pick("所有 Shell", "All shells");
    let ssh_group = language.pick("SSH 主机", "SSH hosts");
    let mut rows: Vec<WorkspacePaletteRow> = shells
        .into_iter()
        .map(|shell| {
            let is_default = shell.id == default_shell_id;
            let icon = PaletteIcon::Shell(ShellIcon::new(&shell.id));
            WorkspacePaletteRow {
                group_order: if is_default { 0 } else { 1 },
                group: if is_default { recommended.to_owned() } else { all_shells.to_owned() },
                label: shell.name.clone(),
                hint: shell.program.clone(),
                hint_style: WorkspacePaletteHintStyle::Metadata,
                search: format!("{} {} shell profile", shell.name, shell.id).to_lowercase(),
                icon: Some(icon),
                action: WorkspacePaletteAction::LaunchShell(shell),
            }
        })
        .collect();
    rows.extend(profiles.into_iter().filter_map(|profile| {
        let id = profile.settings_id()?;
        let is_default = id.eq_ignore_ascii_case(default_shell_id);
        let icon_id = profile.shell_id.as_deref().unwrap_or(&id);
        let icon = PaletteIcon::Shell(ShellIcon::new(icon_id));
        let label = profile.name.clone();
        let hint = profile.command.clone();
        Some(WorkspacePaletteRow {
            group_order: if is_default { 0 } else { 1 },
            group: if is_default { recommended.to_owned() } else { all_shells.to_owned() },
            search: format!("{} {} {} shell profile", profile.name, id, profile.command)
                .to_lowercase(),
            label,
            hint,
            hint_style: WorkspacePaletteHintStyle::Metadata,
            action: WorkspacePaletteAction::LaunchProfile(profile),
            icon: Some(icon),
        })
    }));
    if let Some(position) = rows.iter().position(|row| row.group_order == 0) {
        let default_row = rows.remove(position);
        rows.insert(0, default_row);
    }
    rows.extend(ssh_palette_rows(ssh_hosts, 2, ssh_group));
    rows
}

/// Parse launcher search text as an ad-hoc SSH target, Tabby-style quick connect:
/// `user@host`, `user@host:2222`, `user@[::1]:2222`, `ssh://user@host:2222`, or a
/// full `ssh [-p port] [-l user] host` command line. A login user is required:
/// the built-in client needs one, and it keeps ordinary words from matching.
/// The default port is dropped so `host:22` and `host` stay one saved host.
pub(super) fn quick_connect_destination(query: &str) -> Option<String> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let destination = if query.split_whitespace().next() == Some("ssh") {
        crate::ssh::ssh_destination(query)?
    } else if query.contains(char::is_whitespace) {
        return None;
    } else {
        query.to_owned()
    };
    let address = destination.strip_prefix("ssh://").unwrap_or(&destination);
    let (user, host_port) = address.rsplit_once('@')?;
    if user.is_empty() {
        return None;
    }
    crate::ssh_profiles::validate_ssh_destination(&destination).ok()?;
    // A bare IPv6 literal (`fe80::22`) has no port; only bracketed or
    // single-colon forms carry one.
    let has_port = host_port.starts_with('[') || host_port.matches(':').count() == 1;
    let address = match address.strip_suffix(":22") {
        Some(without_port) if has_port => without_port,
        _ => address,
    };
    Some(address.to_owned())
}

/// The quick-connect row shown above the matches when the query is a target.
pub(super) fn quick_connect_row(
    destination: String,
    language: crate::display::UiLanguage,
) -> WorkspacePaletteRow {
    let label = language.text(crate::i18n::Message::LauncherQuickConnect);
    WorkspacePaletteRow {
        group_order: 0,
        group: language.text(crate::i18n::Message::LauncherQuickConnectGroup).to_owned(),
        label: format!("{label}: {destination}"),
        hint: "SSH".to_owned(),
        hint_style: WorkspacePaletteHintStyle::Metadata,
        search: String::new(),
        icon: Some(PaletteIcon::Host(crate::display::ui::os_icons::resolve(None))),
        action: WorkspacePaletteAction::LaunchSshHost(destination),
    }
}

/// All GPUI search entry points use the host library's searchable metadata.
pub(super) fn ssh_palette_rows(
    hosts: &crate::gpui_shell::ssh_hosts::SshHostLists,
    group_order: usize,
    group: &str,
) -> Vec<WorkspacePaletteRow> {
    let ssh_icons = ssh_host_icon_ids(&crate::display::nebula_data_dir());
    let search_texts = hosts.profiles.search_texts();
    hosts
        .merged_with_labels()
        .into_iter()
        .map(|(host, label)| {
            let icon =
                crate::display::ui::os_icons::resolve(ssh_icons.get(&host).map(String::as_str));
            // 空串 = 没起名：`ssh_host_display` 回落地址本身，hint 保持 "SSH"。
            let named = (!label.is_empty()).then_some(label.as_str());
            let (label, hint) = ssh_host_display(named, &host);
            let metadata = search_texts.get(host.as_str()).map(String::as_str).unwrap_or_default();
            let search = format!("{metadata} {label} {host} ssh host remote lianjie 远程 连接")
                .to_lowercase();
            WorkspacePaletteRow {
                group_order,
                group: group.to_owned(),
                label,
                hint,
                hint_style: WorkspacePaletteHintStyle::Metadata,
                search,
                action: WorkspacePaletteAction::LaunchSshHost(host),
                icon: Some(PaletteIcon::Host(icon)),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_connect_accepts_user_host_and_port_forms() {
        let parse = quick_connect_destination;
        assert_eq!(parse("root@example.com").as_deref(), Some("root@example.com"));
        assert_eq!(parse("  root@10.0.0.5:2222 ").as_deref(), Some("root@10.0.0.5:2222"));
        assert_eq!(parse("root@10.0.0.5:22").as_deref(), Some("root@10.0.0.5"));
        assert_eq!(parse("ssh://admin@host:2200").as_deref(), Some("admin@host:2200"));
        assert_eq!(parse("admin@[::1]:2200").as_deref(), Some("admin@[::1]:2200"));
        assert_eq!(parse("admin@fe80::22").as_deref(), Some("admin@fe80::22"));
        assert_eq!(parse("ssh -p 2222 deploy@web").as_deref(), Some("deploy@web:2222"));
        assert_eq!(parse("ssh -l deploy web").as_deref(), Some("deploy@web"));
    }

    #[test]
    fn quick_connect_ignores_plain_search_text() {
        for query in [
            "",
            "powershell",
            "example.com",
            "host:2222",
            "@host",
            "root@",
            "root@host:0",
            "root@host extra",
            "ssh web",
            "ssh root@host uptime",
        ] {
            assert_eq!(quick_connect_destination(query), None, "{query}");
        }
    }

    #[test]
    fn ssh_search_rows_preserve_identity_order_and_metadata_after_reload() {
        let mut hosts = crate::gpui_shell::ssh_hosts::SshHostLists {
            saved: vec!["recent-only".into(), "hidden-host".into()],
            configured: vec!["config-only".into()],
            pinned: vec!["copy-id".into()],
            hidden: vec!["hidden-host".into()],
            ..Default::default()
        };
        let mut profile = hosts.profiles.for_destination("copy-id");
        profile.label = Some("Production database".into());
        profile.private_keys.push("private-key-path-marker".into());
        hosts.profiles.upsert(profile);
        hosts.profiles.set_connection_destination("copy-id", "root@db.example").unwrap();
        hosts
            .profiles
            .set_organization(
                "copy-id",
                crate::ssh_profiles::HostOrganization::from_inputs(
                    "生产",
                    "Linux, Équipe",
                    "Owner: Alice",
                )
                .unwrap(),
            )
            .unwrap();
        hosts.profiles =
            serde_json::from_str(&serde_json::to_string(&hosts.profiles).unwrap()).unwrap();

        // Launcher, Quick Jump and command palette use these different group positions.
        for group_order in [2, 3, usize::MAX] {
            let rows = ssh_palette_rows(&hosts, group_order, "SSH hosts");
            assert_eq!(rows.len(), 3, "hidden hosts remain excluded");
            assert_eq!(rows[0].label, "Production database", "pinned host stays first");
            assert_eq!(rows[0].group_order, group_order);
            assert!(matches!(&rows[0].action,
                WorkspacePaletteAction::LaunchSshHost(host) if host == "copy-id"));
            for keyword in ["production", "root@db.example", "生产", "linux", "équipe", "alice"]
            {
                assert!(rows[0].search.contains(keyword), "missing keyword: {keyword}");
            }
            assert!(!rows[0].search.contains("private-key-path-marker"));
            assert_eq!(rows[1].label, "recent-only");
            assert!(rows[1].search.contains("recent-only"));
            assert_eq!(rows[2].label, "config-only");
            assert!(rows[2].search.contains("config-only"));
        }
    }
}
