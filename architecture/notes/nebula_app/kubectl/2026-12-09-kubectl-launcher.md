# Kubernetes pods in the launcher through the user's kubectl

## Status

Accepted (fork).

## Context

FerrisScope (Tauri + React + kube-rs, Apache-2.0) is a Kubernetes IDE. Its UI
cannot be embedded in the GPUI shell. The parts that belong in a terminal are
"shell into a pod" and "follow a pod's logs" for any kubeconfig context.

## Evidence

- `kubectl::tests` cover context parsing, pod JSON parsing, command quoting and
  the shell-safe character set.
- `workspace::kube::tests` cover pod rows: shell only for running pods, one row
  pair per container when a pod has several.

## Decision

- All Kubernetes access goes through the `kubectl` on `PATH`, run with
  `hidden_command` on the background executor. No Kubernetes client crate.
- Opening Ctrl+K or the command palette refreshes the context list
  (`kubectl config get-contexts`, local only) at most every 20 seconds.
- Picking a context switches the palette to that context's pods
  (`get pods -A`, falling back to the context namespace when RBAC forbids a
  cluster-wide list). A generation counter drops stale results.
- A pod row opens a local terminal tab with the default shell and types a
  `kubectl exec -it … -- sh -c "…bash || sh"` or `kubectl logs -f` command.
- Every interpolated name is double-quoted and must match a conservative
  character set that is literal inside double quotes in bash, zsh, fish,
  PowerShell and cmd; contexts or pods outside it are not listed.

## Rejected alternatives

- kube-rs + k8s-openapi as in FerrisScope: hundreds of crates and minutes of
  build time, and its auth plugin handling would differ from the user's shell.
- Embedding FerrisScope's webview UI: incompatible renderer.
- Listing pods of every context on palette open: contacts every cluster and may
  trigger interactive auth plugins without a user action.

## Consequences

- Requires `kubectl` on `PATH`; without it no Kubernetes rows appear.
- The command lands in the local shell history like a typed command.
- Port-forwards, resource tables and YAML editing are out of scope.

## Validation

`cargo test -p nebula --bin pebrel -- kubectl kube::`

## Supersedes

None.

## Revisit when

Users need Kubernetes features without a local `kubectl`, or port-forward
management is added.
