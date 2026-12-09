//! Kubernetes access through the user's own `kubectl`.
//!
//! The launcher lists kubeconfig contexts and the pods of a chosen context, and
//! opens a local terminal tab that runs `kubectl exec` or `kubectl logs`. The
//! Kubernetes tab reads resource lists, events and logs and runs delete,
//! rollout restart and scale through the same binary. Going
//! through `kubectl` keeps cloud auth plugins (GKE, EKS, AKS, OIDC), proxies and
//! kubeconfig merging identical to the user's terminal, and adds no Kubernetes
//! client to the build. Idea and scope follow FerrisScope's pod shell and log
//! views (Apache-2.0); no code is shared.
//!
//! Everything here blocks: call it from the background executor.

use std::process::Command;

/// Upper bound for one apiserver round trip; auth plugins may need longer, but
/// the launcher must not hang on an unreachable cluster.
const REQUEST_TIMEOUT: &str = "--request-timeout=15s";

/// A kubeconfig context as `kubectl config get-contexts` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeContext {
    pub name: String,
    pub current: bool,
}

/// One pod of a context, with what the launcher needs to build commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubePod {
    pub namespace: String,
    pub name: String,
    pub containers: Vec<String>,
    pub phase: String,
}

impl KubePod {
    pub fn is_running(&self) -> bool {
        self.phase == "Running"
    }
}

fn kubectl() -> Command {
    let mut command = Command::new("kubectl");
    crate::platform::process::hidden_command(&mut command);
    command
}

fn run(command: &mut Command) -> Result<String, String> {
    let output = command.output().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "kubectl not found in PATH".to_owned()
        } else {
            error.to_string()
        }
    })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.lines().map(str::trim).find(|line| !line.is_empty());
        Err(message.unwrap_or("kubectl failed").chars().take(300).collect())
    }
}

/// Contexts of the active kubeconfig. Local only: no apiserver is contacted.
/// Contexts whose names cannot be passed safely through a shell are dropped.
pub fn list_contexts() -> Result<Vec<KubeContext>, String> {
    let names = run(kubectl().args(["config", "get-contexts", "-o", "name"]))?;
    let current = run(kubectl().args(["config", "current-context"])).unwrap_or_default();
    Ok(parse_contexts(&names, current.trim()))
}

fn parse_contexts(names: &str, current: &str) -> Vec<KubeContext> {
    names
        .lines()
        .map(str::trim)
        .filter(|name| shell_safe(name))
        .map(|name| KubeContext { name: name.to_owned(), current: name == current })
        .collect()
}

/// Pods of every namespace, or of the context's namespace when RBAC forbids a
/// cluster-wide list.
pub fn list_pods(context: &str) -> Result<Vec<KubePod>, String> {
    let all = run(kubectl()
        .args(["--context", context, "get", "pods", "-A", "-o", "json"])
        .arg(REQUEST_TIMEOUT));
    let json = match all {
        Ok(json) => json,
        Err(error) if error.contains("forbidden") || error.contains("Forbidden") => run(kubectl()
            .args(["--context", context, "get", "pods", "-o", "json"])
            .arg(REQUEST_TIMEOUT))?,
        Err(error) => return Err(error),
    };
    parse_pods(&json)
}

fn parse_pods(json: &str) -> Result<Vec<KubePod>, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let items = value.get("items").and_then(|items| items.as_array()).cloned().unwrap_or_default();
    let text = |value: &serde_json::Value, path: &[&str]| -> String {
        path.iter()
            .try_fold(value, |value, key| value.get(key))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let mut pods: Vec<KubePod> = items
        .iter()
        .map(|item| KubePod {
            namespace: text(item, &["metadata", "namespace"]),
            name: text(item, &["metadata", "name"]),
            containers: item
                .pointer("/spec/containers")
                .and_then(|containers| containers.as_array())
                .map(|containers| {
                    containers.iter().map(|container| text(container, &["name"])).collect()
                })
                .unwrap_or_default(),
            phase: text(item, &["status", "phase"]),
        })
        .filter(|pod| {
            shell_safe(&pod.namespace)
                && shell_safe(&pod.name)
                && pod.containers.iter().all(|container| shell_safe(container))
        })
        .collect();
    pods.sort_by(|a, b| a.namespace.cmp(&b.namespace).then_with(|| a.name.cmp(&b.name)));
    Ok(pods)
}

// ---------------------------------------------------------------------------
// Kubernetes tab. Arguments go to `kubectl` directly (no shell), so object names
// need no quoting here.

fn context_args<'a>(context: &'a str) -> [&'a str; 2] {
    ["--context", context]
}

fn json(text: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

/// `kubectl get <kind> -o json`, in one namespace or across all of them.
pub fn get_list(
    context: &str,
    kind: crate::kube_model::ResourceKind,
    namespace: Option<&str>,
) -> Result<serde_json::Value, String> {
    match kind {
        crate::kube_model::ResourceKind::HelmReleases => {
            return crate::helm::list_releases(context, namespace);
        },
        crate::kube_model::ResourceKind::HelmCharts => return crate::helm::list_charts(),
        _ => {},
    }
    let mut command = kubectl();
    command.args(context_args(context)).args(["get", kind.kubectl_name(), "-o", "json"]);
    if kind.namespaced() {
        match namespace {
            Some(namespace) => command.args(["-n", namespace]),
            None => command.arg("-A"),
        };
    }
    json(&run(command.arg(REQUEST_TIMEOUT))?)
}

/// Namespace names, sorted. Empty when RBAC forbids listing them.
pub fn namespaces(context: &str) -> Vec<String> {
    let Ok(text) = run(kubectl()
        .args(context_args(context))
        .args(["get", "namespaces", "-o", "name"])
        .arg(REQUEST_TIMEOUT))
    else {
        return Vec::new();
    };
    let mut names: Vec<String> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("namespace/"))
        .map(str::to_owned)
        .collect();
    names.sort();
    names
}

/// Header facts of a cluster. Each field is best effort.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClusterInfo {
    pub version: Option<String>,
    pub nodes: Option<usize>,
    pub cluster: Option<String>,
    pub user: Option<String>,
    pub namespace: Option<String>,
}

pub fn cluster_info(context: &str) -> ClusterInfo {
    let mut info = ClusterInfo::default();
    if let Ok(config) = run(kubectl()
        .args(["config", "view", "--minify", "-o", "json"])
        .args(context_args(context)))
    .and_then(|text| json(&text))
    {
        let context = config.pointer("/contexts/0/context");
        let field = |name: &str| {
            context
                .and_then(|context| context.get(name))
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        info.cluster = field("cluster");
        info.user = field("user");
        info.namespace = field("namespace");
    }
    if let Ok(version) = run(kubectl()
        .args(context_args(context))
        .args(["version", "-o", "json"])
        .arg(REQUEST_TIMEOUT))
    .and_then(|text| json(&text))
    {
        info.version = version
            .pointer("/serverVersion/gitVersion")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
    }
    if let Ok(nodes) = run(kubectl()
        .args(context_args(context))
        .args(["get", "nodes", "-o", "name"])
        .arg(REQUEST_TIMEOUT))
    {
        info.nodes = Some(nodes.lines().filter(|line| !line.trim().is_empty()).count());
    }
    info
}

/// Events about one object, oldest first.
pub fn events_for(
    context: &str,
    kind: crate::kube_model::ResourceKind,
    namespace: Option<&str>,
    name: &str,
) -> Result<serde_json::Value, String> {
    let selector = format!("involvedObject.name={name},involvedObject.kind={}", kind.kind_name());
    let mut command = kubectl();
    command.args(context_args(context)).args(["get", "events", "--field-selector", &selector]);
    match namespace {
        Some(namespace) => command.args(["-n", namespace]),
        None => command.arg("-A"),
    };
    json(&run(command.args(["-o", "json"]).arg(REQUEST_TIMEOUT))?)
}

/// The recent tail of a container's log.
pub fn logs_tail(
    context: &str,
    namespace: &str,
    pod: &str,
    container: Option<&str>,
    lines: usize,
) -> Result<String, String> {
    let tail = format!("--tail={lines}");
    let mut command = kubectl();
    command.args(context_args(context)).args(["logs", "-n", namespace, pod, &tail]);
    if let Some(container) = container {
        command.args(["-c", container]);
    }
    run(command.arg(REQUEST_TIMEOUT))
}

/// Mutating actions of the detail panel. Each returns kubectl's own message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KubeMutation {
    Delete,
    RolloutRestart,
    Scale(u32),
    /// Handled by `crate::helm::mutate`, never by `kubectl`.
    Helm(crate::helm::HelmMutation),
}

pub fn mutate(
    context: &str,
    kind: crate::kube_model::ResourceKind,
    namespace: Option<&str>,
    name: &str,
    mutation: &KubeMutation,
) -> Result<String, String> {
    let target = format!("{}/{name}", kind.kubectl_name());
    let mut command = kubectl();
    command.args(context_args(context));
    match mutation {
        KubeMutation::Delete => command.args(["delete", &target, "--wait=false"]),
        KubeMutation::RolloutRestart => command.args(["rollout", "restart", &target]),
        KubeMutation::Scale(replicas) => {
            command.args(["scale", &target, &format!("--replicas={replicas}")])
        },
        KubeMutation::Helm(_) => return Err("not a kubectl action".to_owned()),
    };
    if let Some(namespace) = namespace {
        command.args(["-n", namespace]);
    }
    run(command.arg(REQUEST_TIMEOUT)).map(|out| out.trim().to_owned())
}

/// How a YAML manifest from the editor reaches the cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestOp {
    /// `kubectl create`: fails when the object already exists.
    Create,
    /// `kubectl replace`: like `kubectl edit`, removed fields are removed and
    /// a stale `resourceVersion` is rejected as a conflict.
    Replace,
}

/// Send a manifest through stdin. `dry_run` asks the apiserver to validate
/// and admit it without persisting (`--dry-run=server`).
pub fn submit_manifest(
    context: &str,
    namespace: Option<&str>,
    yaml: &str,
    op: ManifestOp,
    dry_run: bool,
) -> Result<String, String> {
    use std::io::Write as _;
    use std::process::Stdio;

    let mut command = kubectl();
    command.args(context_args(context));
    command.arg(match op {
        ManifestOp::Create => "create",
        ManifestOp::Replace => "replace",
    });
    command.args(["-f", "-", REQUEST_TIMEOUT]);
    if dry_run {
        command.arg("--dry-run=server");
    }
    if let Some(namespace) = namespace {
        command.args(["-n", namespace]);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "kubectl not found in PATH".to_owned()
        } else {
            error.to_string()
        }
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(yaml.as_bytes()).map_err(|error| error.to_string())?;
    }
    let output = child.wait_with_output().map_err(|error| error.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() {
        Ok(stdout)
    } else {
        // Validation errors span several lines; keep them, bounded.
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let message = if stderr.is_empty() { "kubectl failed".to_owned() } else { stderr };
        Err(message.chars().take(4000).collect())
    }
}

/// Whether `value` can sit inside double quotes unchanged in bash, zsh, fish,
/// PowerShell and cmd. Kubernetes object names always pass; context names
/// usually do (`gke_p_z_c`, `arn:aws:eks:…:cluster/c`, `user@cluster`).
pub fn shell_safe(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 253
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | ':' | '/' | '@' | '+' | '=' | ',' | '~')
        })
}

fn base(context: &str, verb: &str, namespace: &str, pod: &str) -> String {
    format!("kubectl --context \"{context}\" {verb} -n \"{namespace}\" \"{pod}\"")
}

/// Interactive shell in a container: bash when the image has it, else sh.
/// Callers pass only [`shell_safe`] names; the result is typed into a shell.
pub fn exec_command(context: &str, namespace: &str, pod: &str, container: Option<&str>) -> String {
    let mut command = base(context, "exec -it", namespace, pod);
    if let Some(container) = container {
        command.push_str(&format!(" -c \"{container}\""));
    }
    command.push_str(" -- sh -c \"command -v bash >/dev/null 2>&1 && exec bash || exec sh\"");
    command
}

/// Follow a container's log, starting from its recent tail.
pub fn logs_command(context: &str, namespace: &str, pod: &str, container: Option<&str>) -> String {
    let mut command = base(context, "logs -f --tail=200", namespace, pod);
    if let Some(container) = container {
        command.push_str(&format!(" -c \"{container}\""));
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pod() -> KubePod {
        KubePod {
            namespace: "default".into(),
            name: "web-7f9c".into(),
            containers: vec!["app".into(), "sidecar".into()],
            phase: "Running".into(),
        }
    }

    #[test]
    fn contexts_mark_current_and_drop_unsafe_names() {
        let contexts =
            parse_contexts("kind-dev\narn:aws:eks:eu-1:1:cluster/prod\nbad\"name\n\n", "kind-dev");
        assert_eq!(
            contexts,
            vec![
                KubeContext { name: "kind-dev".into(), current: true },
                KubeContext { name: "arn:aws:eks:eu-1:1:cluster/prod".into(), current: false },
            ]
        );
    }

    #[test]
    fn pods_parse_sorted_with_containers() {
        let json = r#"{"items":[
            {"metadata":{"namespace":"z","name":"b"},"spec":{"containers":[{"name":"c"}]},"status":{"phase":"Pending"}},
            {"metadata":{"namespace":"a","name":"x"},"spec":{"containers":[{"name":"m"},{"name":"n"}]},"status":{"phase":"Running"}}
        ]}"#;
        let pods = parse_pods(json).unwrap();
        assert_eq!(pods.len(), 2);
        assert_eq!(pods[0].namespace, "a");
        assert_eq!(pods[0].containers, vec!["m", "n"]);
        assert!(pods[0].is_running());
        assert!(!pods[1].is_running());
    }

    #[test]
    fn commands_quote_every_argument() {
        assert_eq!(
            exec_command("kind-dev", &pod().namespace, &pod().name, Some("app")),
            "kubectl --context \"kind-dev\" exec -it -n \"default\" \"web-7f9c\" -c \"app\" -- sh -c \"command -v bash >/dev/null 2>&1 && exec bash || exec sh\""
        );
        assert_eq!(
            logs_command("kind-dev", &pod().namespace, &pod().name, None),
            "kubectl --context \"kind-dev\" logs -f --tail=200 -n \"default\" \"web-7f9c\""
        );
    }

    #[test]
    fn shell_safe_rejects_metacharacters() {
        for bad in ["", "a b", "a\"b", "a$b", "a`b", "a%b", "a!b", "a;b", "a&b", "a|b", "кластер"]
        {
            assert!(!shell_safe(bad), "{bad}");
        }
        assert!(shell_safe("gke_proj_europe-west1_main"));
    }
}
