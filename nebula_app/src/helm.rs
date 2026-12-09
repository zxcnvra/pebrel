//! Helm access for the Kubernetes tab, through the user's own `helm`.
//!
//! Same idea as `crate::kubectl`: going through the binary keeps kubeconfig,
//! cloud auth plugins and the user's `helm repo` list identical to their
//! terminal, and adds no Helm client to the build. Releases and charts are
//! reshaped into `kubectl get`-style lists (`items[].metadata`) so
//! `crate::kube_model` builds their rows like any other resource. The scope
//! follows FerrisScope's Helm releases and charts views (Apache-2.0); no code
//! is shared.
//!
//! Everything here blocks: call it from the background executor.

use std::process::Command;

use chrono::{DateTime, FixedOffset};
use serde_json::{Value, json};

fn helm() -> Command {
    let mut command = Command::new("helm");
    crate::platform::process::hidden_command(&mut command);
    command
}

fn run(command: &mut Command) -> Result<String, String> {
    let output = command.output().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "helm not found in PATH".to_owned()
        } else {
            error.to_string()
        }
    })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.lines().map(str::trim).find(|line| !line.is_empty());
        Err(message.unwrap_or("helm failed").chars().take(300).collect())
    }
}

/// A release or chart name must not be read as a flag.
fn arg(value: &str) -> Result<&str, String> {
    if value.is_empty() || value.starts_with('-') {
        Err(format!("invalid helm argument: {value:?}"))
    } else {
        Ok(value)
    }
}

/// `helm list` as a `kubectl`-style list. `updated` becomes
/// `metadata.creationTimestamp`, so the Age column shows the last change.
pub fn list_releases(context: &str, namespace: Option<&str>) -> Result<Value, String> {
    let mut command = helm();
    command.args(["--kube-context", context, "list", "--all", "--max", "1000", "-o", "json"]);
    match namespace {
        Some(namespace) => command.args(["-n", namespace]),
        None => command.arg("-A"),
    };
    releases_list(&run(&mut command)?)
}

fn releases_list(json_text: &str) -> Result<Value, String> {
    let releases: Vec<Value> = serde_json::from_str(json_text).map_err(|e| e.to_string())?;
    let items: Vec<Value> = releases
        .into_iter()
        .map(|mut release| {
            let updated = release["updated"].as_str().and_then(rfc3339).unwrap_or_default();
            release["metadata"] = json!({
                "name": release["name"],
                "namespace": release["namespace"],
                "creationTimestamp": updated,
            });
            release
        })
        .collect();
    Ok(json!({ "items": items }))
}

/// Helm prints `2026-10-21 23:16:54.804371002 +0500 +05`; keep the first three
/// fields, which carry the instant and the offset.
fn rfc3339(updated: &str) -> Option<String> {
    let mut parts = updated.split_whitespace();
    let stamp = format!("{} {} {}", parts.next()?, parts.next()?, parts.next()?);
    let at: DateTime<FixedOffset> =
        DateTime::parse_from_str(&stamp, "%Y-%m-%d %H:%M:%S%.f %z").ok()?;
    Some(at.to_rfc3339())
}

/// Charts of the repositories in `helm repo list` (latest version of each),
/// as a list. Cluster independent.
pub fn list_charts() -> Result<Value, String> {
    charts_list(&run(helm().args(["search", "repo", "-o", "json"]))?)
}

fn charts_list(json_text: &str) -> Result<Value, String> {
    let charts: Vec<Value> = serde_json::from_str(json_text).map_err(|e| e.to_string())?;
    let items: Vec<Value> = charts
        .into_iter()
        .map(|mut chart| {
            let full = chart["name"].as_str().unwrap_or_default().to_owned();
            let (repo, name) = full.split_once('/').unwrap_or(("", &full));
            chart["repo"] = json!(repo);
            chart["chart"] = json!(name);
            chart["metadata"] = json!({ "name": full });
            chart
        })
        .collect();
    Ok(json!({ "items": items }))
}

/// Text views of an installed release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseText {
    /// User-supplied and chart default values, merged.
    Values,
    Manifest,
    History,
}

pub fn release_text(
    context: &str,
    namespace: &str,
    name: &str,
    what: ReleaseText,
) -> Result<String, String> {
    let name = arg(name)?;
    let mut command = helm();
    command.args(["--kube-context", context]);
    match what {
        ReleaseText::Values => command.args(["get", "values", "--all", "-o", "yaml"]),
        ReleaseText::Manifest => command.args(["get", "manifest"]),
        ReleaseText::History => command.arg("history"),
    };
    run(command.args([name, "-n", namespace]))
}

/// Text views of a chart in a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartText {
    Values,
    Readme,
}

pub fn chart_text(chart: &str, version: &str, what: ChartText) -> Result<String, String> {
    let chart = arg(chart)?;
    let mut command = helm();
    command.args(["show", match what {
        ChartText::Values => "values",
        ChartText::Readme => "readme",
    }]);
    command.arg(chart);
    if !version.is_empty() {
        command.args(["--version", arg(version)?]);
    }
    run(&mut command)
}

/// Mutating actions on a release. Each returns helm's own message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelmMutation {
    Uninstall,
    /// Back to the previous revision (`helm rollback` without a revision).
    Rollback,
}

pub fn mutate(
    context: &str,
    namespace: &str,
    name: &str,
    mutation: &HelmMutation,
) -> Result<String, String> {
    let name = arg(name)?;
    let mut command = helm();
    command.args(["--kube-context", context]);
    command.arg(match mutation {
        HelmMutation::Uninstall => "uninstall",
        HelmMutation::Rollback => "rollback",
    });
    run(command.args([name, "-n", namespace])).map(|out| out.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_become_a_list_with_a_timestamp() {
        let list = releases_list(
            r#"[{"name":"alloy","namespace":"obs","revision":"3",
                "updated":"2026-10-21 23:16:54.804371002 +0500 +05",
                "status":"deployed","chart":"alloy-1.13.1","app_version":"v1.20.1"}]"#,
        )
        .unwrap();
        let item = &list["items"][0];
        assert_eq!(item["metadata"]["name"], "alloy");
        assert_eq!(item["metadata"]["namespace"], "obs");
        assert_eq!(item["metadata"]["creationTimestamp"], "2026-10-21T23:16:54.804371002+05:00");
    }

    #[test]
    fn charts_split_repo_and_name() {
        let list = charts_list(r#"[{"name":"bitnami/redis","version":"1.0.0"}]"#).unwrap();
        let item = &list["items"][0];
        assert_eq!(item["repo"], "bitnami");
        assert_eq!(item["chart"], "redis");
        assert_eq!(item["metadata"]["name"], "bitnami/redis");
    }

    #[test]
    fn flag_like_names_are_rejected() {
        assert!(arg("--set").is_err());
        assert!(arg("").is_err());
        assert!(arg("nginx").is_ok());
    }
}
