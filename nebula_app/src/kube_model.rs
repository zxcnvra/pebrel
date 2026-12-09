//! Kubernetes resource model for the Kubernetes tab.
//!
//! Turns `kubectl get -o json` lists into table rows (cells, sort keys, a status
//! tone) and builds the detail panel's summary and YAML. Pure functions only: the
//! process side lives in `crate::kubectl`, the GPUI side in `gpui_shell::kube_tab`.
//! The resource set and columns follow FerrisScope's resource browser
//! (Apache-2.0) and `kubectl get` defaults; no code is shared.

use std::cmp::Ordering;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KindGroup {
    Workloads,
    Network,
    Config,
    Storage,
    Cluster,
    Helm,
}

impl KindGroup {
    pub fn label(self) -> &'static str {
        match self {
            Self::Workloads => "Workloads",
            Self::Network => "Network",
            Self::Config => "Config",
            Self::Storage => "Storage",
            Self::Cluster => "Cluster",
            Self::Helm => "Helm",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Pods,
    Deployments,
    StatefulSets,
    DaemonSets,
    ReplicaSets,
    Jobs,
    CronJobs,
    Services,
    Ingresses,
    ConfigMaps,
    Secrets,
    PersistentVolumeClaims,
    PersistentVolumes,
    Nodes,
    Namespaces,
    Events,
    HelmReleases,
    HelmCharts,
}

/// One table column. `width` is a flex weight; the name column is widest.
#[derive(Debug, Clone, Copy)]
pub struct Column {
    pub title: &'static str,
    pub width: f32,
}

const NAME: Column = Column { title: "Name", width: 3.0 };
const NAMESPACE: Column = Column { title: "Namespace", width: 1.4 };
const AGE: Column = Column { title: "Age", width: 0.7 };

impl ResourceKind {
    pub const ALL: [Self; 18] = [
        Self::Pods,
        Self::Deployments,
        Self::StatefulSets,
        Self::DaemonSets,
        Self::ReplicaSets,
        Self::Jobs,
        Self::CronJobs,
        Self::Services,
        Self::Ingresses,
        Self::ConfigMaps,
        Self::Secrets,
        Self::PersistentVolumeClaims,
        Self::PersistentVolumes,
        Self::Nodes,
        Self::Namespaces,
        Self::Events,
        Self::HelmReleases,
        Self::HelmCharts,
    ];

    pub fn group(self) -> KindGroup {
        match self {
            Self::Pods
            | Self::Deployments
            | Self::StatefulSets
            | Self::DaemonSets
            | Self::ReplicaSets
            | Self::Jobs
            | Self::CronJobs => KindGroup::Workloads,
            Self::Services | Self::Ingresses => KindGroup::Network,
            Self::ConfigMaps | Self::Secrets => KindGroup::Config,
            Self::PersistentVolumeClaims | Self::PersistentVolumes => KindGroup::Storage,
            Self::Nodes | Self::Namespaces | Self::Events => KindGroup::Cluster,
            Self::HelmReleases | Self::HelmCharts => KindGroup::Helm,
        }
    }

    /// Plural shown in the resource rail and breadcrumbs.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pods => "Pods",
            Self::Deployments => "Deployments",
            Self::StatefulSets => "StatefulSets",
            Self::DaemonSets => "DaemonSets",
            Self::ReplicaSets => "ReplicaSets",
            Self::Jobs => "Jobs",
            Self::CronJobs => "CronJobs",
            Self::Services => "Services",
            Self::Ingresses => "Ingresses",
            Self::ConfigMaps => "ConfigMaps",
            Self::Secrets => "Secrets",
            Self::PersistentVolumeClaims => "PersistentVolumeClaims",
            Self::PersistentVolumes => "PersistentVolumes",
            Self::Nodes => "Nodes",
            Self::Namespaces => "Namespaces",
            Self::Events => "Events",
            Self::HelmReleases => "Releases",
            Self::HelmCharts => "Charts",
        }
    }

    /// Singular `kind` as the API spells it (event field selectors, headers).
    pub fn kind_name(self) -> &'static str {
        match self {
            Self::Pods => "Pod",
            Self::Deployments => "Deployment",
            Self::StatefulSets => "StatefulSet",
            Self::DaemonSets => "DaemonSet",
            Self::ReplicaSets => "ReplicaSet",
            Self::Jobs => "Job",
            Self::CronJobs => "CronJob",
            Self::Services => "Service",
            Self::Ingresses => "Ingress",
            Self::ConfigMaps => "ConfigMap",
            Self::Secrets => "Secret",
            Self::PersistentVolumeClaims => "PersistentVolumeClaim",
            Self::PersistentVolumes => "PersistentVolume",
            Self::Nodes => "Node",
            Self::Namespaces => "Namespace",
            Self::Events => "Event",
            Self::HelmReleases => "Helm release",
            Self::HelmCharts => "Helm chart",
        }
    }

    /// Fully qualified resource name for `kubectl get`, unambiguous with CRDs.
    pub fn kubectl_name(self) -> &'static str {
        match self {
            Self::Pods => "pods",
            Self::Deployments => "deployments.apps",
            Self::StatefulSets => "statefulsets.apps",
            Self::DaemonSets => "daemonsets.apps",
            Self::ReplicaSets => "replicasets.apps",
            Self::Jobs => "jobs.batch",
            Self::CronJobs => "cronjobs.batch",
            Self::Services => "services",
            Self::Ingresses => "ingresses.networking.k8s.io",
            Self::ConfigMaps => "configmaps",
            Self::Secrets => "secrets",
            Self::PersistentVolumeClaims => "persistentvolumeclaims",
            Self::PersistentVolumes => "persistentvolumes",
            Self::Nodes => "nodes",
            Self::Namespaces => "namespaces",
            Self::Events => "events",
            // Not kubectl resources: only the rail id and the tests use these.
            Self::HelmReleases => "helm-releases",
            Self::HelmCharts => "helm-charts",
        }
    }

    pub fn namespaced(self) -> bool {
        !matches!(self, Self::PersistentVolumes | Self::Nodes | Self::Namespaces | Self::HelmCharts)
    }

    pub fn can_restart(self) -> bool {
        matches!(self, Self::Deployments | Self::StatefulSets | Self::DaemonSets)
    }

    pub fn can_scale(self) -> bool {
        matches!(self, Self::Deployments | Self::StatefulSets | Self::ReplicaSets)
    }

    pub fn columns(self) -> &'static [Column] {
        match self {
            Self::Pods => &[
                NAME,
                NAMESPACE,
                Column { title: "Status", width: 1.2 },
                Column { title: "Ready", width: 0.6 },
                Column { title: "Restarts", width: 0.7 },
                Column { title: "Node", width: 1.6 },
                AGE,
            ],
            Self::Deployments => &[
                NAME,
                NAMESPACE,
                Column { title: "Ready", width: 0.7 },
                Column { title: "Up-to-date", width: 0.8 },
                Column { title: "Available", width: 0.8 },
                AGE,
            ],
            Self::StatefulSets => &[NAME, NAMESPACE, Column { title: "Ready", width: 0.7 }, AGE],
            Self::DaemonSets => &[
                NAME,
                NAMESPACE,
                Column { title: "Desired", width: 0.7 },
                Column { title: "Ready", width: 0.7 },
                Column { title: "Available", width: 0.8 },
                AGE,
            ],
            Self::ReplicaSets => &[
                NAME,
                NAMESPACE,
                Column { title: "Desired", width: 0.7 },
                Column { title: "Current", width: 0.7 },
                Column { title: "Ready", width: 0.7 },
                AGE,
            ],
            Self::Jobs => &[
                NAME,
                NAMESPACE,
                Column { title: "Completions", width: 0.9 },
                Column { title: "Status", width: 0.9 },
                AGE,
            ],
            Self::CronJobs => &[
                NAME,
                NAMESPACE,
                Column { title: "Schedule", width: 1.1 },
                Column { title: "Suspend", width: 0.7 },
                Column { title: "Active", width: 0.6 },
                Column { title: "Last schedule", width: 0.9 },
                AGE,
            ],
            Self::Services => &[
                NAME,
                NAMESPACE,
                Column { title: "Type", width: 0.9 },
                Column { title: "Cluster IP", width: 1.1 },
                Column { title: "Ports", width: 1.5 },
                AGE,
            ],
            Self::Ingresses => &[
                NAME,
                NAMESPACE,
                Column { title: "Class", width: 0.9 },
                Column { title: "Hosts", width: 2.0 },
                AGE,
            ],
            Self::ConfigMaps => &[NAME, NAMESPACE, Column { title: "Keys", width: 0.6 }, AGE],
            Self::Secrets => &[
                NAME,
                NAMESPACE,
                Column { title: "Type", width: 1.8 },
                Column { title: "Keys", width: 0.6 },
                AGE,
            ],
            Self::PersistentVolumeClaims => &[
                NAME,
                NAMESPACE,
                Column { title: "Status", width: 0.8 },
                Column { title: "Volume", width: 1.8 },
                Column { title: "Capacity", width: 0.8 },
                Column { title: "Storage class", width: 1.1 },
                AGE,
            ],
            Self::PersistentVolumes => &[
                NAME,
                Column { title: "Status", width: 0.8 },
                Column { title: "Capacity", width: 0.8 },
                Column { title: "Claim", width: 2.0 },
                Column { title: "Storage class", width: 1.1 },
                AGE,
            ],
            Self::Nodes => &[
                NAME,
                Column { title: "Status", width: 1.0 },
                Column { title: "Roles", width: 1.1 },
                Column { title: "Version", width: 0.9 },
                Column { title: "Internal IP", width: 1.0 },
                AGE,
            ],
            Self::Namespaces => &[NAME, Column { title: "Status", width: 0.9 }, AGE],
            Self::Events => &[
                Column { title: "Type", width: 0.7 },
                Column { title: "Reason", width: 1.1 },
                Column { title: "Object", width: 1.8 },
                Column { title: "Message", width: 3.6 },
                NAMESPACE,
                AGE,
            ],
            Self::HelmReleases => &[
                NAME,
                NAMESPACE,
                Column { title: "Chart", width: 1.8 },
                Column { title: "App version", width: 1.0 },
                Column { title: "Revision", width: 0.7 },
                Column { title: "Status", width: 1.0 },
                Column { title: "Updated", width: 0.7 },
            ],
            Self::HelmCharts => &[
                NAME,
                Column { title: "Version", width: 0.9 },
                Column { title: "App version", width: 1.0 },
                Column { title: "Description", width: 3.6 },
                Column { title: "Repo", width: 0.9 },
            ],
        }
    }
}

/// Health of a row, drawn as a coloured dot and status text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Pending,
    Warning,
    Error,
    Neutral,
}

/// Sort key of one cell: numbers sort numerically, text case-insensitively.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SortValue {
    Num(i64),
    Text(String),
}

impl Ord for SortValue {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Text(a), Self::Text(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
            (Self::Num(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Num(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for SortValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Identity of an object across refreshes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RowKey {
    pub namespace: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct KubeRow {
    pub key: RowKey,
    pub cells: Vec<String>,
    pub sort: Vec<SortValue>,
    pub tone: Tone,
    /// Index of the cell that carries `tone` (status column), if any.
    pub tone_cell: Option<usize>,
    pub raw: Arc<Value>,
}

impl KubeRow {
    /// Case-insensitive match of every search word against the visible cells.
    pub fn matches(&self, words: &[String]) -> bool {
        words.iter().all(|word| self.cells.iter().any(|cell| cell.to_lowercase().contains(word)))
    }
}

fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or_default()
}

fn int(value: &Value, pointer: &str) -> i64 {
    value.pointer(pointer).and_then(Value::as_i64).unwrap_or_default()
}

fn array<'a>(value: &'a Value, pointer: &str) -> &'a [Value] {
    value.pointer(pointer).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn object_len(value: &Value, pointer: &str) -> usize {
    value.pointer(pointer).and_then(Value::as_object).map_or(0, |map| map.len())
}

/// Seconds since an RFC 3339 timestamp; `None` when absent or malformed.
pub fn age_seconds(timestamp: &str, now: DateTime<Utc>) -> Option<i64> {
    let at = DateTime::parse_from_rfc3339(timestamp).ok()?;
    Some((now - at.with_timezone(&Utc)).num_seconds().max(0))
}

/// `kubectl`-style short age: `45s`, `12m`, `5h`, `3d`, `2y`.
pub fn format_age(seconds: i64) -> String {
    match seconds {
        s if s < 120 => format!("{s}s"),
        s if s < 120 * 60 => format!("{}m", s / 60),
        s if s < 48 * 3600 => format!("{}h", s / 3600),
        s if s < 730 * 86400 => format!("{}d", s / 86400),
        s => format!("{}y", s / (365 * 86400)),
    }
}

struct RowBuilder {
    cells: Vec<String>,
    sort: Vec<SortValue>,
    tone: Tone,
    tone_cell: Option<usize>,
}

impl RowBuilder {
    fn new() -> Self {
        Self { cells: Vec::new(), sort: Vec::new(), tone: Tone::Neutral, tone_cell: None }
    }

    fn text(&mut self, value: impl Into<String>) -> &mut Self {
        let value = value.into();
        self.sort.push(SortValue::Text(value.clone()));
        self.cells.push(if value.is_empty() { "—".to_owned() } else { value });
        self
    }

    fn num(&mut self, value: i64) -> &mut Self {
        self.sort.push(SortValue::Num(value));
        self.cells.push(value.to_string());
        self
    }

    /// A `ready/total` style cell sorted by its first number.
    fn ratio(&mut self, left: i64, right: i64) -> &mut Self {
        self.sort.push(SortValue::Num(left));
        self.cells.push(format!("{left}/{right}"));
        self
    }

    fn status(&mut self, value: impl Into<String>, tone: Tone) -> &mut Self {
        self.tone = tone;
        self.tone_cell = Some(self.cells.len());
        self.text(value)
    }

    fn age(&mut self, timestamp: &str, now: DateTime<Utc>) -> &mut Self {
        match age_seconds(timestamp, now) {
            Some(seconds) => {
                self.sort.push(SortValue::Num(seconds));
                self.cells.push(format_age(seconds));
            },
            None => {
                self.sort.push(SortValue::Num(i64::MAX));
                self.cells.push("—".to_owned());
            },
        }
        self
    }
}

/// Rows of a `kubectl get <kind> -o json` list, in API order.
pub fn rows(kind: ResourceKind, list: &Value, now: DateTime<Utc>) -> Vec<KubeRow> {
    array(list, "/items").iter().map(|item| row(kind, item, now)).collect()
}

fn row(kind: ResourceKind, item: &Value, now: DateTime<Utc>) -> KubeRow {
    let name = text(item, "/metadata/name").to_owned();
    let namespace = text(item, "/metadata/namespace");
    let created = text(item, "/metadata/creationTimestamp");
    let mut b = RowBuilder::new();
    if kind != ResourceKind::Events {
        b.text(name.clone());
        if kind.namespaced() {
            b.text(namespace);
        }
    }
    match kind {
        ResourceKind::HelmReleases => {
            let status = text(item, "/status");
            b.text(text(item, "/chart"))
                .text(text(item, "/app_version"))
                .num(text(item, "/revision").parse().unwrap_or_default())
                .status(status, helm_tone(status));
        },
        ResourceKind::HelmCharts => {
            b.text(text(item, "/version"))
                .text(text(item, "/app_version"))
                .text(text(item, "/description"))
                .text(text(item, "/repo"));
            return finish(name, None, b, item);
        },
        ResourceKind::Pods => {
            let status = pod_status(item);
            let statuses = array(item, "/status/containerStatuses");
            let ready = statuses.iter().filter(|s| s["ready"].as_bool() == Some(true)).count();
            let total = array(item, "/spec/containers").len();
            let restarts: i64 = statuses.iter().map(|s| int(s, "/restartCount")).sum();
            let tone = pod_tone(&status, ready, total);
            b.status(status, tone)
                .ratio(ready as i64, total as i64)
                .num(restarts)
                .text(text(item, "/spec/nodeName"));
        },
        ResourceKind::Deployments => {
            let desired = int(item, "/spec/replicas");
            let ready = int(item, "/status/readyReplicas");
            b.tone = replica_tone(ready, desired);
            b.tone_cell = Some(b.cells.len());
            b.ratio(ready, desired)
                .num(int(item, "/status/updatedReplicas"))
                .num(int(item, "/status/availableReplicas"));
        },
        ResourceKind::StatefulSets => {
            let desired = int(item, "/spec/replicas");
            let ready = int(item, "/status/readyReplicas");
            b.tone = replica_tone(ready, desired);
            b.tone_cell = Some(b.cells.len());
            b.ratio(ready, desired);
        },
        ResourceKind::DaemonSets => {
            let desired = int(item, "/status/desiredNumberScheduled");
            let ready = int(item, "/status/numberReady");
            b.tone = replica_tone(ready, desired);
            b.num(desired);
            b.tone_cell = Some(b.cells.len());
            b.num(ready).num(int(item, "/status/numberAvailable"));
        },
        ResourceKind::ReplicaSets => {
            let desired = int(item, "/spec/replicas");
            let ready = int(item, "/status/readyReplicas");
            b.tone = replica_tone(ready, desired);
            b.num(desired).num(int(item, "/status/replicas"));
            b.tone_cell = Some(b.cells.len());
            b.num(ready);
        },
        ResourceKind::Jobs => {
            let completions =
                item.pointer("/spec/completions").and_then(Value::as_i64).unwrap_or(1);
            let succeeded = int(item, "/status/succeeded");
            let (status, tone) = job_status(item);
            b.ratio(succeeded, completions).status(status, tone);
        },
        ResourceKind::CronJobs => {
            let suspended = item.pointer("/spec/suspend").and_then(Value::as_bool) == Some(true);
            b.text(text(item, "/spec/schedule"))
                .status(
                    if suspended { "True" } else { "False" },
                    if suspended { Tone::Warning } else { Tone::Ok },
                )
                .num(array(item, "/status/active").len() as i64)
                .age(text(item, "/status/lastScheduleTime"), now);
        },
        ResourceKind::Services => {
            let ports = array(item, "/spec/ports")
                .iter()
                .map(|port| {
                    let number = int(port, "/port");
                    let protocol = text(port, "/protocol");
                    match port.pointer("/nodePort").and_then(Value::as_i64) {
                        Some(node_port) => format!("{number}:{node_port}/{protocol}"),
                        None => format!("{number}/{protocol}"),
                    }
                })
                .collect::<Vec<_>>()
                .join(",");
            b.text(text(item, "/spec/type")).text(text(item, "/spec/clusterIP")).text(ports);
        },
        ResourceKind::Ingresses => {
            let hosts = array(item, "/spec/rules")
                .iter()
                .map(|rule| text(rule, "/host"))
                .filter(|host| !host.is_empty())
                .collect::<Vec<_>>()
                .join(",");
            b.text(text(item, "/spec/ingressClassName")).text(if hosts.is_empty() {
                "*".to_owned()
            } else {
                hosts
            });
        },
        ResourceKind::ConfigMaps => {
            b.num((object_len(item, "/data") + object_len(item, "/binaryData")) as i64);
        },
        ResourceKind::Secrets => {
            b.text(text(item, "/type")).num(object_len(item, "/data") as i64);
        },
        ResourceKind::PersistentVolumeClaims => {
            let phase = text(item, "/status/phase");
            b.status(phase, volume_tone(phase))
                .text(text(item, "/spec/volumeName"))
                .text(text(item, "/status/capacity/storage"))
                .text(text(item, "/spec/storageClassName"));
        },
        ResourceKind::PersistentVolumes => {
            let phase = text(item, "/status/phase");
            let claim_ns = text(item, "/spec/claimRef/namespace");
            let claim = text(item, "/spec/claimRef/name");
            let claim =
                if claim.is_empty() { String::new() } else { format!("{claim_ns}/{claim}") };
            b.status(phase, volume_tone(phase))
                .text(text(item, "/spec/capacity/storage"))
                .text(claim)
                .text(text(item, "/spec/storageClassName"));
        },
        ResourceKind::Nodes => {
            let (status, tone) = node_status(item);
            let ip = array(item, "/status/addresses")
                .iter()
                .find(|address| text(address, "/type") == "InternalIP")
                .map(|address| text(address, "/address"))
                .unwrap_or_default();
            b.status(status, tone)
                .text(node_roles(item))
                .text(text(item, "/status/nodeInfo/kubeletVersion"))
                .text(ip);
        },
        ResourceKind::Namespaces => {
            let phase = text(item, "/status/phase");
            b.status(phase, if phase == "Active" { Tone::Ok } else { Tone::Pending });
        },
        ResourceKind::Events => {
            let kind_text = text(item, "/type");
            let tone = if kind_text == "Warning" { Tone::Warning } else { Tone::Neutral };
            let object = format!(
                "{}/{}",
                text(item, "/involvedObject/kind").to_lowercase(),
                text(item, "/involvedObject/name")
            );
            b.status(kind_text, tone)
                .text(text(item, "/reason"))
                .text(object)
                .text(text(item, "/message").replace('\n', " "))
                .text(namespace);
            let stamp = event_time(item);
            b.age(stamp, now);
            return finish(name, Some(namespace), b, item);
        },
    }
    b.age(created, now);
    finish(name, kind.namespaced().then_some(namespace), b, item)
}

fn helm_tone(status: &str) -> Tone {
    match status {
        "deployed" => Tone::Ok,
        "failed" => Tone::Error,
        "superseded" | "uninstalled" => Tone::Neutral,
        _ => Tone::Pending,
    }
}

fn finish(name: String, namespace: Option<&str>, b: RowBuilder, item: &Value) -> KubeRow {
    KubeRow {
        key: RowKey { namespace: namespace.map(str::to_owned), name },
        cells: b.cells,
        sort: b.sort,
        tone: b.tone,
        tone_cell: b.tone_cell,
        raw: Arc::new(item.clone()),
    }
}

fn event_time(item: &Value) -> &str {
    ["/lastTimestamp", "/eventTime", "/series/lastObservedTime", "/metadata/creationTimestamp"]
        .iter()
        .map(|pointer| text(item, pointer))
        .find(|stamp| !stamp.is_empty())
        .unwrap_or_default()
}

/// The STATUS column of `kubectl get pods`.
pub fn pod_status(item: &Value) -> String {
    if item.pointer("/metadata/deletionTimestamp").is_some_and(|value| !value.is_null()) {
        return "Terminating".to_owned();
    }
    let mut status = text(item, "/status/reason").to_owned();
    if status.is_empty() {
        status = text(item, "/status/phase").to_owned();
    }
    for container in array(item, "/status/initContainerStatuses") {
        if let Some(reason) = container_problem(container) {
            return format!("Init:{reason}");
        }
    }
    for container in array(item, "/status/containerStatuses") {
        if let Some(reason) = container_problem(container) {
            status = reason;
        }
    }
    if status.is_empty() { "Unknown".to_owned() } else { status }
}

fn container_problem(container: &Value) -> Option<String> {
    let waiting = text(container, "/state/waiting/reason");
    if !waiting.is_empty() {
        return Some(waiting.to_owned());
    }
    let terminated = text(container, "/state/terminated/reason");
    let code = int(container, "/state/terminated/exitCode");
    (!terminated.is_empty() && !(terminated == "Completed" && code == 0))
        .then(|| terminated.to_owned())
}

fn pod_tone(status: &str, ready: usize, total: usize) -> Tone {
    match status {
        "Running" if ready == total => Tone::Ok,
        "Running" => Tone::Warning,
        "Succeeded" | "Completed" => Tone::Neutral,
        "Pending" | "ContainerCreating" | "PodInitializing" | "Terminating" => Tone::Pending,
        s if s.starts_with("Init:") => {
            if s.contains("Err") || s.contains("BackOff") {
                Tone::Error
            } else {
                Tone::Pending
            }
        },
        _ => Tone::Error,
    }
}

fn replica_tone(ready: i64, desired: i64) -> Tone {
    if desired == 0 {
        Tone::Neutral
    } else if ready >= desired {
        Tone::Ok
    } else if ready == 0 {
        Tone::Error
    } else {
        Tone::Warning
    }
}

fn volume_tone(phase: &str) -> Tone {
    match phase {
        "Bound" => Tone::Ok,
        "Available" | "Released" => Tone::Neutral,
        "Pending" => Tone::Pending,
        _ => Tone::Error,
    }
}

fn job_status(item: &Value) -> (&'static str, Tone) {
    for condition in array(item, "/status/conditions") {
        if text(condition, "/status") != "True" {
            continue;
        }
        match text(condition, "/type") {
            "Complete" => return ("Complete", Tone::Ok),
            "Failed" => return ("Failed", Tone::Error),
            "Suspended" => return ("Suspended", Tone::Warning),
            _ => {},
        }
    }
    ("Running", Tone::Pending)
}

fn node_status(item: &Value) -> (String, Tone) {
    let ready = array(item, "/status/conditions")
        .iter()
        .find(|condition| text(condition, "/type") == "Ready")
        .map(|condition| text(condition, "/status") == "True")
        .unwrap_or(false);
    let unschedulable = item.pointer("/spec/unschedulable").and_then(Value::as_bool) == Some(true);
    let mut status = if ready { "Ready".to_owned() } else { "NotReady".to_owned() };
    if unschedulable {
        status.push_str(",SchedulingDisabled");
    }
    let tone = match (ready, unschedulable) {
        (true, false) => Tone::Ok,
        (true, true) => Tone::Warning,
        _ => Tone::Error,
    };
    (status, tone)
}

fn node_roles(item: &Value) -> String {
    let roles: Vec<&str> = item
        .pointer("/metadata/labels")
        .and_then(Value::as_object)
        .map(|labels| {
            labels.keys().filter_map(|key| key.strip_prefix("node-role.kubernetes.io/")).collect()
        })
        .unwrap_or_default();
    if roles.is_empty() { "<none>".to_owned() } else { roles.join(",") }
}

/// Sort rows in place by one column.
pub fn sort_rows(rows: &mut [KubeRow], column: usize, descending: bool) {
    rows.sort_by(|a, b| {
        let order = a.sort.get(column).cmp(&b.sort.get(column));
        let order = order.then_with(|| a.key.name.cmp(&b.key.name));
        if descending { order.reverse() } else { order }
    });
}

/// Containers of a pod, init containers excluded.
pub fn pod_containers(item: &Value) -> Vec<String> {
    array(item, "/spec/containers").iter().map(|c| text(c, "/name").to_owned()).collect()
}

pub fn pod_running(item: &Value) -> bool {
    text(item, "/status/phase") == "Running"
}

/// Current desired replica count, for the scale control.
pub fn replicas(item: &Value) -> i64 {
    int(item, "/spec/replicas")
}

/// Label / value pairs for the detail panel's Summary tab.
pub fn summary(kind: ResourceKind, item: &Value, now: DateTime<Utc>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push = |label: &str, value: String| {
        if !value.is_empty() {
            out.push((label.to_owned(), value));
        }
    };
    match kind {
        ResourceKind::HelmReleases => {
            push("Name", text(item, "/name").to_owned());
            push("Namespace", text(item, "/namespace").to_owned());
            push("Chart", text(item, "/chart").to_owned());
            push("App version", text(item, "/app_version").to_owned());
            push("Revision", text(item, "/revision").to_owned());
            push("Status", text(item, "/status").to_owned());
            push("Updated", text(item, "/updated").to_owned());
            return out;
        },
        ResourceKind::HelmCharts => {
            push("Chart", text(item, "/chart").to_owned());
            push("Repo", text(item, "/repo").to_owned());
            push("Version", text(item, "/version").to_owned());
            push("App version", text(item, "/app_version").to_owned());
            push("Description", text(item, "/description").to_owned());
            return out;
        },
        _ => {},
    }
    let created = text(item, "/metadata/creationTimestamp");
    let age = age_seconds(created, now).map(format_age).unwrap_or_default();
    push(
        "Created",
        if created.is_empty() { String::new() } else { format!("{age} ago ({created})") },
    );
    push("Name", text(item, "/metadata/name").to_owned());
    push("Namespace", text(item, "/metadata/namespace").to_owned());
    push("UID", text(item, "/metadata/uid").to_owned());
    push("Labels", key_values(item, "/metadata/labels", &[]));
    push(
        "Annotations",
        key_values(
            item,
            "/metadata/annotations",
            &["kubectl.kubernetes.io/last-applied-configuration"],
        ),
    );
    let owners = array(item, "/metadata/ownerReferences")
        .iter()
        .map(|owner| format!("{} {}", text(owner, "/kind"), text(owner, "/name")))
        .collect::<Vec<_>>()
        .join("\n");
    push("Controlled by", owners);
    match kind {
        ResourceKind::Pods => {
            push("Status", pod_status(item));
            push("Node", text(item, "/spec/nodeName").to_owned());
            push("Pod IP", text(item, "/status/podIP").to_owned());
            push("Host IP", text(item, "/status/hostIP").to_owned());
            push("Service account", text(item, "/spec/serviceAccountName").to_owned());
            push("QoS class", text(item, "/status/qosClass").to_owned());
            push("Containers", container_images(item, "/spec/containers"));
            push("Init containers", container_images(item, "/spec/initContainers"));
        },
        ResourceKind::Deployments
        | ResourceKind::StatefulSets
        | ResourceKind::DaemonSets
        | ResourceKind::ReplicaSets => {
            if kind != ResourceKind::DaemonSets {
                push(
                    "Replicas",
                    format!(
                        "{} desired · {} ready · {} available",
                        int(item, "/spec/replicas"),
                        int(item, "/status/readyReplicas"),
                        int(item, "/status/availableReplicas")
                    ),
                );
            }
            push("Strategy", text(item, "/spec/strategy/type").to_owned());
            push("Selector", key_values(item, "/spec/selector/matchLabels", &[]));
            push("Containers", container_images(item, "/spec/template/spec/containers"));
        },
        ResourceKind::Jobs | ResourceKind::CronJobs => {
            push("Schedule", text(item, "/spec/schedule").to_owned());
            let template = if kind == ResourceKind::CronJobs {
                "/spec/jobTemplate/spec/template/spec/containers"
            } else {
                "/spec/template/spec/containers"
            };
            push("Containers", container_images(item, template));
        },
        ResourceKind::Services => {
            push("Type", text(item, "/spec/type").to_owned());
            push("Cluster IP", text(item, "/spec/clusterIP").to_owned());
            push("Selector", key_values(item, "/spec/selector", &[]));
            let ports = array(item, "/spec/ports")
                .iter()
                .map(|port| {
                    format!(
                        "{} {}/{} → {}",
                        text(port, "/name"),
                        int(port, "/port"),
                        text(port, "/protocol"),
                        port.pointer("/targetPort").map(value_text).unwrap_or_default()
                    )
                    .trim()
                    .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n");
            push("Ports", ports);
        },
        ResourceKind::Nodes => {
            push("Status", node_status(item).0);
            push("Roles", node_roles(item));
            push("OS image", text(item, "/status/nodeInfo/osImage").to_owned());
            push("Kernel", text(item, "/status/nodeInfo/kernelVersion").to_owned());
            push("Runtime", text(item, "/status/nodeInfo/containerRuntimeVersion").to_owned());
            push("Kubelet", text(item, "/status/nodeInfo/kubeletVersion").to_owned());
            push(
                "Capacity",
                format!(
                    "cpu {} · memory {} · pods {}",
                    text(item, "/status/capacity/cpu"),
                    text(item, "/status/capacity/memory"),
                    text(item, "/status/capacity/pods")
                ),
            );
            push("Taints", {
                array(item, "/spec/taints")
                    .iter()
                    .map(|taint| {
                        format!(
                            "{}={}:{}",
                            text(taint, "/key"),
                            text(taint, "/value"),
                            text(taint, "/effect")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        },
        ResourceKind::Secrets => {
            push("Type", text(item, "/type").to_owned());
            push("Keys", object_keys(item, "/data"));
        },
        ResourceKind::ConfigMaps => push("Keys", object_keys(item, "/data")),
        ResourceKind::Events => {
            push("Type", text(item, "/type").to_owned());
            push("Reason", text(item, "/reason").to_owned());
            push("Message", text(item, "/message").to_owned());
            push("Count", int(item, "/count").to_string());
        },
        _ => {},
    }
    out
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn key_values(item: &Value, pointer: &str, skip: &[&str]) -> String {
    item.pointer(pointer)
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter(|(key, _)| !skip.contains(&key.as_str()))
                .map(|(key, value)| format!("{key}={}", value_text(value)))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn object_keys(item: &Value, pointer: &str) -> String {
    item.pointer(pointer)
        .and_then(Value::as_object)
        .map(|map| map.keys().cloned().collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

fn container_images(item: &Value, pointer: &str) -> String {
    array(item, pointer)
        .iter()
        .map(|container| format!("{}: {}", text(container, "/name"), text(container, "/image")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Read-only YAML of an object without server bookkeeping. Secret values are
/// replaced by their size: the tab never shows credentials on screen.
pub fn yaml(kind: ResourceKind, item: &Value) -> String {
    let mut value = item.clone();
    if let Some(metadata) = value.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.remove("managedFields");
        if let Some(annotations) = metadata.get_mut("annotations").and_then(Value::as_object_mut) {
            annotations.remove("kubectl.kubernetes.io/last-applied-configuration");
        }
    }
    if kind == ResourceKind::Secrets {
        for field in ["data", "stringData"] {
            if let Some(map) = value.get_mut(field).and_then(Value::as_object_mut) {
                for entry in map.values_mut() {
                    let size = entry.as_str().map_or(0, str::len);
                    *entry = Value::String(format!("<hidden, {size} bytes>"));
                }
            }
        }
    }
    serde_yaml::to_string(&value).unwrap_or_else(|error| error.to_string())
}

impl ResourceKind {
    pub fn is_helm(self) -> bool {
        matches!(self, Self::HelmReleases | Self::HelmCharts)
    }

    /// Kinds the editor can create from a template.
    pub fn creatable(self) -> bool {
        !matches!(self, Self::Events | Self::ReplicaSets | Self::HelmReleases | Self::HelmCharts)
    }

    /// Kinds whose current YAML may be edited and sent back with
    /// `kubectl replace`. Secrets are excluded because the tab only ever holds
    /// masked values, and replacing with them would destroy the real data.
    pub fn editable(self) -> bool {
        !matches!(self, Self::Events | Self::Secrets | Self::HelmReleases | Self::HelmCharts)
    }
}

/// YAML for `kubectl replace`: the object as stored, minus status and field
/// bookkeeping. `resourceVersion` stays so a concurrent change is rejected as
/// a conflict instead of being overwritten. `None` for kinds that are not
/// [`ResourceKind::editable`].
pub fn editable_yaml(kind: ResourceKind, item: &Value) -> Option<String> {
    if !kind.editable() {
        return None;
    }
    let mut value = item.clone();
    if let Some(object) = value.as_object_mut() {
        object.remove("status");
        if !object.contains_key("apiVersion") {
            object.insert("apiVersion".into(), Value::String(api_version(kind).into()));
        }
        if !object.contains_key("kind") {
            object.insert("kind".into(), Value::String(kind.kind_name().into()));
        }
    }
    if let Some(metadata) = value.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.remove("managedFields");
        if let Some(annotations) = metadata.get_mut("annotations").and_then(Value::as_object_mut) {
            annotations.remove("kubectl.kubernetes.io/last-applied-configuration");
            if annotations.is_empty() {
                metadata.remove("annotations");
            }
        }
    }
    serde_yaml::to_string(&value).ok()
}

fn api_version(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Deployments
        | ResourceKind::StatefulSets
        | ResourceKind::DaemonSets
        | ResourceKind::ReplicaSets => "apps/v1",
        ResourceKind::Jobs | ResourceKind::CronJobs => "batch/v1",
        ResourceKind::Ingresses => "networking.k8s.io/v1",
        ResourceKind::Events => "events.k8s.io/v1",
        _ => "v1",
    }
}

/// Starting manifest for a new object. `namespace` is written into namespaced
/// kinds so the dry-run and the create land where the user is looking.
pub fn template(kind: ResourceKind, namespace: &str) -> String {
    let api = api_version(kind);
    let name = kind.kind_name().to_ascii_lowercase();
    let head = if kind.namespaced() {
        format!(
            "apiVersion: {api}\nkind: {}\nmetadata:\n  name: my-{name}\n  namespace: {namespace}\n",
            kind.kind_name()
        )
    } else {
        format!("apiVersion: {api}\nkind: {}\nmetadata:\n  name: my-{name}\n", kind.kind_name())
    };
    let pod_spec = |indent: &str| {
        format!(
            "{indent}containers:\n{indent}  - name: app\n{indent}    image: nginx:1.27\n\
             {indent}    ports:\n{indent}      - containerPort: 80\n"
        )
    };
    let body = match kind {
        ResourceKind::Pods => format!("spec:\n{}", pod_spec("  ")),
        ResourceKind::Deployments | ResourceKind::StatefulSets | ResourceKind::DaemonSets => {
            let replicas = if kind == ResourceKind::DaemonSets { "" } else { "  replicas: 1\n" };
            let service = if kind == ResourceKind::StatefulSets {
                format!("  serviceName: my-{name}\n")
            } else {
                String::new()
            };
            format!(
                "spec:\n{replicas}{service}  selector:\n    matchLabels:\n      app: my-{name}\n\
                 \x20 template:\n    metadata:\n      labels:\n        app: my-{name}\n    spec:\n{}",
                pod_spec("      ")
            )
        },
        ResourceKind::Jobs => {
            ("spec:\n  backoffLimit: 2\n  template:\n    spec:\n      restartPolicy: Never\n\
             \x20     containers:\n        - name: job\n          image: busybox:1.36\n\
             \x20         command: [\"sh\", \"-c\", \"echo hello\"]\n")
                .to_owned()
        },
        ResourceKind::CronJobs => {
            ("spec:\n  schedule: \"*/15 * * * *\"\n  jobTemplate:\n    spec:\n      template:\n\
             \x20       spec:\n          restartPolicy: OnFailure\n          containers:\n\
             \x20           - name: job\n              image: busybox:1.36\n\
             \x20             command: [\"sh\", \"-c\", \"date\"]\n")
                .to_owned()
        },
        ResourceKind::Services => {
            ("spec:\n  type: ClusterIP\n  selector:\n    app: my-app\n  ports:\n\
             \x20   - name: http\n      port: 80\n      targetPort: 80\n")
                .to_owned()
        },
        ResourceKind::Ingresses => "spec:\n  rules:\n    - host: example.local\n      http:\n\
             \x20       paths:\n          - path: /\n            pathType: Prefix\n\
             \x20           backend:\n              service:\n                name: my-service\n\
             \x20               port:\n                  number: 80\n"
            .to_owned(),
        ResourceKind::ConfigMaps => "data:\n  key: value\n".to_owned(),
        ResourceKind::Secrets => "type: Opaque\nstringData:\n  key: value\n".to_owned(),
        ResourceKind::PersistentVolumeClaims => "spec:\n  accessModes:\n    - ReadWriteOnce\n\
             \x20 resources:\n    requests:\n      storage: 1Gi\n"
            .to_owned(),
        ResourceKind::PersistentVolumes => "spec:\n  capacity:\n    storage: 1Gi\n\
             \x20 accessModes:\n    - ReadWriteOnce\n  hostPath:\n    path: /tmp/my-volume\n"
            .to_owned(),
        ResourceKind::Nodes
        | ResourceKind::Namespaces
        | ResourceKind::ReplicaSets
        | ResourceKind::Events
        | ResourceKind::HelmReleases
        | ResourceKind::HelmCharts => String::new(),
    };
    head + &body
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-09T12:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn every_kind_row_matches_its_columns() {
        let item = json!({"metadata": {"name": "x", "namespace": "ns",
            "creationTimestamp": "2026-12-09T11:00:00Z"}});
        let list = json!({"items": [item]});
        for kind in ResourceKind::ALL {
            let rows = rows(kind, &list, now());
            assert_eq!(rows[0].cells.len(), kind.columns().len(), "{kind:?}");
            assert_eq!(rows[0].sort.len(), kind.columns().len(), "{kind:?}");
        }
    }

    #[test]
    fn helm_release_row_shows_chart_revision_and_status() {
        let release = json!({
            "name": "alloy", "namespace": "obs", "chart": "alloy-1.13.1",
            "app_version": "v1.20.1", "revision": "3", "status": "failed",
            "metadata": {"name": "alloy", "namespace": "obs",
                "creationTimestamp": "2026-12-09T10:00:00Z"}
        });
        let row = &rows(ResourceKind::HelmReleases, &json!({"items": [release]}), now())[0];
        assert_eq!(row.cells, ["alloy", "obs", "alloy-1.13.1", "v1.20.1", "3", "failed", "2h"]);
        assert_eq!(row.tone, Tone::Error);
        assert_eq!(row.key.namespace.as_deref(), Some("obs"));
    }

    #[test]
    fn pod_row_reports_kubectl_status_ready_and_restarts() {
        let pod = json!({
            "metadata": {"name": "web", "namespace": "default",
                "creationTimestamp": "2026-12-09T10:00:00Z"},
            "spec": {"nodeName": "n1", "containers": [{"name": "a"}, {"name": "b"}]},
            "status": {"phase": "Running", "containerStatuses": [
                {"ready": true, "restartCount": 1, "state": {"running": {}}},
                {"ready": false, "restartCount": 4,
                 "state": {"waiting": {"reason": "CrashLoopBackOff"}}}
            ]}
        });
        let row = &rows(ResourceKind::Pods, &json!({"items": [pod]}), now())[0];
        assert_eq!(row.cells, ["web", "default", "CrashLoopBackOff", "1/2", "5", "n1", "2h"]);
        assert_eq!(row.tone, Tone::Error);
        assert_eq!(row.tone_cell, Some(2));
        assert_eq!(row.key, RowKey { namespace: Some("default".into()), name: "web".into() });
    }

    #[test]
    fn completed_init_and_terminating_pods() {
        let done = json!({"status": {"phase": "Succeeded", "containerStatuses": [
            {"state": {"terminated": {"reason": "Completed", "exitCode": 0}}}]}});
        assert_eq!(pod_status(&done), "Succeeded");
        let init = json!({"status": {"phase": "Pending", "initContainerStatuses": [
            {"state": {"waiting": {"reason": "ImagePullBackOff"}}}]}});
        assert_eq!(pod_status(&init), "Init:ImagePullBackOff");
        let gone = json!({"metadata": {"deletionTimestamp": "2026-12-09T11:00:00Z"},
            "status": {"phase": "Running"}});
        assert_eq!(pod_status(&gone), "Terminating");
    }

    #[test]
    fn deployment_and_node_tones() {
        let deploy = json!({"metadata": {"name": "d", "namespace": "n"},
            "spec": {"replicas": 3}, "status": {"readyReplicas": 2}});
        let row = &rows(ResourceKind::Deployments, &json!({"items": [deploy]}), now())[0];
        assert_eq!(row.cells[2], "2/3");
        assert_eq!(row.tone, Tone::Warning);
        let node = json!({"metadata": {"name": "n1",
                "labels": {"node-role.kubernetes.io/control-plane": ""}},
            "spec": {"unschedulable": true},
            "status": {"conditions": [{"type": "Ready", "status": "True"}],
                "addresses": [{"type": "InternalIP", "address": "10.0.0.5"}]}});
        let row = &rows(ResourceKind::Nodes, &json!({"items": [node]}), now())[0];
        assert_eq!(row.cells[1..5], ["Ready,SchedulingDisabled", "control-plane", "—", "10.0.0.5"]);
        assert_eq!(row.tone, Tone::Warning);
    }

    #[test]
    fn sorting_is_numeric_for_numbers_and_keeps_names_stable() {
        let list = json!({"items": [
            {"metadata": {"name": "b", "namespace": "n"}, "spec": {"replicas": 10}},
            {"metadata": {"name": "a", "namespace": "n"}, "spec": {"replicas": 9}},
        ]});
        let mut rows = rows(ResourceKind::ReplicaSets, &list, now());
        sort_rows(&mut rows, 2, false);
        assert_eq!(rows[0].key.name, "a");
        sort_rows(&mut rows, 2, true);
        assert_eq!(rows[0].key.name, "b");
    }

    #[test]
    fn ages_format_like_kubectl() {
        assert_eq!(format_age(59), "59s");
        assert_eq!(format_age(600), "10m");
        assert_eq!(format_age(3 * 3600), "3h");
        assert_eq!(format_age(5 * 86400), "5d");
        assert_eq!(age_seconds("bad", now()), None);
    }

    #[test]
    fn yaml_hides_secret_values_and_bookkeeping() {
        let secret = json!({"kind": "Secret", "metadata": {"name": "s", "managedFields": [{}],
            "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{}"}},
            "data": {"password": "aHVudGVyMg=="}});
        let yaml = yaml(ResourceKind::Secrets, &secret);
        assert!(!yaml.contains("aHVudGVyMg=="));
        assert!(yaml.contains("<hidden, 12 bytes>"));
        assert!(!yaml.contains("managedFields"));
        assert!(!yaml.contains("last-applied"));
    }

    #[test]
    fn templates_parse_and_carry_kind_and_namespace() {
        for kind in ResourceKind::ALL.into_iter().filter(|kind| kind.creatable()) {
            let text = template(kind, "team-a");
            let value: Value =
                serde_yaml::from_str(&text).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
            assert_eq!(value["kind"], kind.kind_name(), "{kind:?}");
            assert_eq!(value["apiVersion"], api_version(kind), "{kind:?}");
            if kind.namespaced() {
                assert_eq!(value["metadata"]["namespace"], "team-a", "{kind:?}");
            } else {
                assert!(value["metadata"].get("namespace").is_none(), "{kind:?}");
            }
        }
    }

    #[test]
    fn editable_yaml_keeps_resource_version_and_drops_status() {
        let deploy = json!({"metadata": {"name": "d", "namespace": "n", "resourceVersion": "42",
                "managedFields": [{}],
                "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{}"}},
            "spec": {"replicas": 2}, "status": {"readyReplicas": 2}});
        let text = editable_yaml(ResourceKind::Deployments, &deploy).unwrap();
        let value: Value = serde_yaml::from_str(&text).unwrap();
        assert_eq!(value["metadata"]["resourceVersion"], "42");
        assert_eq!(value["kind"], "Deployment");
        assert_eq!(value["apiVersion"], "apps/v1");
        assert!(value.get("status").is_none());
        assert!(value["metadata"].get("managedFields").is_none());
        assert!(value["metadata"].get("annotations").is_none());
    }

    #[test]
    fn secrets_and_events_are_never_editable() {
        let secret = json!({"metadata": {"name": "s"}, "data": {"k": "dg=="}});
        assert_eq!(editable_yaml(ResourceKind::Secrets, &secret), None);
        assert_eq!(editable_yaml(ResourceKind::Events, &secret), None);
        assert!(!ResourceKind::Events.creatable());
    }

    #[test]
    fn search_matches_all_words_in_any_cell() {
        let list = json!({"items": [{"metadata": {"name": "api-7f", "namespace": "prod"}}]});
        let row = &rows(ResourceKind::ConfigMaps, &list, now())[0];
        assert!(row.matches(&["api".into(), "prod".into()]));
        assert!(!row.matches(&["api".into(), "dev".into()]));
    }
}
