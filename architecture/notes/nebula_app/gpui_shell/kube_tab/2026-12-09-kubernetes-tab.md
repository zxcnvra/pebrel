# Kubernetes resource browser tab

## Status

Accepted (fork).

## Context

The fork wants a FerrisScope-like Kubernetes view inside Pebrel: a sidebar
entry that opens a GPUI page with contexts, namespaces, a resource rail, a
resource table and a detail panel. FerrisScope itself is Tauri + React and
cannot be embedded; its layout is reimplemented in GPUI.

## Evidence

- `kube_model::tests`: every kind's row matches its column count, pod status
  follows `kubectl get pods`, tones, numeric sorting, ages, secret masking.
- `kubectl::tests` and `workspace::kube::tests` cover command quoting and the
  launcher rows that share the same process layer.

## Decision

- New `WorkspaceTab::Kubernetes` variant holding one `KubeTabView` per window;
  the sidebar entry and the palette row focus it instead of opening another.
- Data comes from `kubectl -o json` (see the kubectl launcher note). The view
  owns every task: list, cluster facts, events, logs and mutations run on the
  background executor and carry a generation (or the context name) so results
  of an older context, namespace, kind or selection are dropped.
- Only the open resource kind is polled, every 5 seconds, and only while the
  tab rendered within the last 8 seconds; a hidden tab stops polling.
- Secrets never show values: YAML replaces them with their size.
- Delete and rollout restart need a confirm dialog; scale validates 0–1000.
  Success toasts show kubectl's own message after it exits 0.
- Shell and follow-logs open ordinary terminal tabs through the same quoted
  command builders as the launcher.

## Rejected alternatives

- Embedding FerrisScope's webview: incompatible renderer and a second runtime.
- kube-rs watches: large dependency tree; polling one kind is enough for v1.
- Polling all kinds for counts: multiplies apiserver load for no visible gain.

## Consequences

- Large clusters refetch the whole list every 5 seconds while visible.
- No YAML editing, port-forwards or metrics yet.
- The tab is not restored across restarts (session kind `kubernetes`).

## Validation

`cargo test -p nebula --bin pebrel -- kube kubectl`

## Supersedes

None.

## Revisit when

Lists get large enough that polling hurts, or editing/port-forward lands.
