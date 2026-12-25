# Helios AI execution boundaries

Helios AI is opt-in. The local instant-command path remains separate from the
model-driven tool loop. Model-driven file, directory, clipboard, read-only
shell, project, workspace and installed-app reads now request a single-use
approval before execution because their results enter the configured model
conversation. The approval includes the frozen run's model and endpoint
origin. All MCP calls require a single-use approval; MCP allowlists and
annotations classify risk but do not grant disclosure permission.

Unanswered approval prompts expire after two minutes and terminate the run
without executing the pending tool. A disconnected UI may require starting a
new run after expiry; live recovery of pending approval cards is a separate
improvement.

Stdio MCP children receive only a small OS bootstrap environment plus explicitly
configured `env` values. If an existing server needs a credential, configure it
explicitly for that server. These processes still run under the user's account;
a Job Object controls lifetime, not access to files, credentials, or networks.
Only configure trusted MCP executables. This change is not a full sandbox,
project-root access control, or content-level data loss prevention system.

Approval cards show complete, bounded canonical arguments, the selected model
and endpoint origin, and the declared mutation/destruction risk. Calls which
cannot be displayed within the approval budget fail closed. Previously saved
messages remain readable, but model context reuses only the consecutive turns
bound to the same model and full effective endpoint (excluding trailing
slashes). Failed and cancelled runs, local instant commands, and legacy
unbound messages remain local and are not sent as history.

Protected history is stored in `sessions-v2.json`, separate from the older
worker's `sessions.json`. On first access, the current worker imports a
bounded snapshot of legacy history, strips all replay scopes, and saves the
new file atomically. It leaves the legacy file intact for rollback. Unreadable
or incompatible history fails closed rather than falling back or overwriting
the existing file. On re-upgrade, the protected history is reused; conversations
created while using an older worker remain in its legacy file and are not
automatically merged. Older workers may still replay their own legacy history
and do not see newly saved protected turns. Do not run old and new workers
against the same data directory at the same time. Clear History on the current
worker clears both files (and reports any failure); older workers can clear
only their legacy file.

AI consent is scoped to the local user's trusted Core clients, not individual
processes. Subscribed clients running under the same account can receive full
bounded approval details and resolve approvals. Only connect trusted clients;
the same-user pipe ACL is not a per-client privacy or authorization boundary.
