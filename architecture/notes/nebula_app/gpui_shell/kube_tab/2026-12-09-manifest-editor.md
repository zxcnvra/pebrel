# Kubernetes tab: creating and editing objects from YAML

## Status

Accepted, 2026-12-09.

## Context

The Kubernetes tab (see `2026-12-09-kubernetes-tab.md`) could only browse objects and run delete, restart and scale. Users also want to create objects the way FerrisScope does: an editor with a template, and editing an object's current YAML. Both write to a live cluster, so a typo should never reach it unchecked.

## Evidence

- `kubectl create|replace -f - --dry-run=server` sends the manifest through admission and validation without saving it. On the `kiri` cluster (k3s v1.37.1) it reported `configmap/my-configmap created (server dry run)` for the template, `deployment.apps/coredns replaced (server dry run)` for an unchanged edit, and `resource mapping not found` for a broken `apiVersion`.
- The tab's YAML view masks Secret values as `<hidden, N bytes>`. Sending that text back with `replace` would overwrite the real data.

## Decision

- `kubectl::submit_manifest` writes the editor text to `kubectl create` (new objects) or `kubectl replace` (edits) on stdin, with or without `--dry-run=server`. It runs on the background executor like every other kubectl call.
- "Apply" always runs the dry-run first. The confirm dialog quotes the server's answer, and only the exact text that passed the dry-run is sent for real. A success toast appears only after kubectl exits with status 0.
- Each editor has a `session` id and a text `revision`. An async result for a closed editor, or for text that changed since the check started, is dropped or reported as stale, never applied. Switching context closes the editor, because it is bound to the context it was opened for.
- Edits keep `resourceVersion`, so a concurrent change fails as a conflict instead of being overwritten. `status`, `managedFields` and the last-applied annotation are stripped.
- Secrets and Events cannot be edited; Events and ReplicaSets have no template. New Secrets can still be created from a template, with values the user types.
- The editor is gpui-component's `InputState::code_editor("yaml")`, the same component as the Code tab. While it is open it takes the place of the table and the detail panel.

## Rejected alternatives

- `kubectl apply`: it merges into the object and records the last-applied annotation. Removing a field in the editor would not remove it from the object, and every edited object would gain the annotation. `replace` behaves like `kubectl edit`.
- `kubectl edit` in a terminal: it depends on `$EDITOR` and skips the dry-run and confirm step.
- Apply without a dry-run, relying on the server's errors: a wrong namespace or kind would already have been written by then.

## Consequences

- `replace` needs the whole object. Fields the server fills in (for example `clusterIP`) stay in the edited YAML, so immutable fields are preserved.
- A pod's spec is mostly immutable; the dry-run reports that before anything is written.
- Large objects (many annotations) show in full; the editor does not fold or hide them.

## Validation

- Unit tests: every creatable template parses and carries `kind`, `apiVersion` and the namespace; editable YAML keeps `resourceVersion` and drops `status` and bookkeeping; Secrets and Events are never editable.
- Live on `kiri`, dry-run only: the ConfigMap template passed, a broken `apiVersion` showed the server error inline, Apply opened the confirm dialog and Cancel left the cluster unchanged, and an unchanged coredns edit passed the `replace` dry-run. With the user's approval, the ConfigMap template was then created for real through Apply → confirm: the toast `configmap/my-configmap created` appeared and the row showed up in the table. The object was then deleted from the detail panel; `kubectl get` returns NotFound. A real `replace` has not been run.

## Supersedes

Nothing.

## Revisit when

- Custom resources (CRDs) are added to the rail. Templates would then come from the CRD schema instead of being written by hand.
- Server-side apply with field ownership becomes preferable to whole-object replace.
