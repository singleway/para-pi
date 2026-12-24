# Gateway login and models

**English** · [简体中文](provider-management.zh-CN.md)

ParaPi gets its models from your llm-gateway account. Sign in at the gateway gate, and the model page stays read-only: the gateway provides every model, and you only choose among them. You do not add, edit or remove providers yourself.

## Sign in at the gateway gate

On startup ParaPi checks this machine for a saved gateway account. Without one, the login gate covers the workbench and there is no way to skip it.

1. Enter your gateway account id and password.
2. On success the key is stored in the operating system credential store (with a permission-restricted file fallback), the gateway is registered as the node's model provider, and its first reported model becomes the global default.
3. If the gateway is unreachable or rejects the credentials, the gate stays up so you can retry. Only a valid pair lifts it; an unknown account, a wrong password and an unavailable backend are reported distinctly.

The gateway provider id stays `llm-gateway` (the wire and storage token); the model page displays its provider name as **WSCIF LLM**. The whole flow is idempotent: the gateway issues a stable key per user, so signing in again refreshes the same provider and models.

## The model page is read-only

Open **Settings → Models**. The gateway card is machine-managed:

- There is no **Add Provider**, no subscription sign-in, no custom provider and no manual API-key entry — everything comes from the gateway after login.
- The single **WSCIF LLM** card hides the provider address. The page has no provider search box, favorite model control or copy-model-ID action.
- **Log Out** forgets the local key, clears the gateway provider and brings the gate back. A session that meets an expired key (401) is routed through this same logout instead of a generic credential editor.

## Choose a model

Provided models are still selectable — choosing among them is using the gateway, not configuring it:

- **Global default** — click **Change** beside **Global Default Model** to pick the default for new conversations. Existing sessions keep their own selections.
- **Current session** — choose the model and reasoning level in the composer. In an RPI session, switching also updates the corresponding node default; other sessions keep their choices. During a run, changes wait until the session is idle, and the undo icon cancels pending settings.

Models are shown up to 5 per page; click the count on the provider card to expand or collapse its list.

## For developers

The node still exposes the provider API the gateway login uses, and the read-only `providers.list` desktop capability remains. The desktop management UI is collapsed by the `PROVIDER_MANAGEMENT_VISIBLE` constant in [gateway.rs](../../apps/work-desktop/src/gateway.rs); set it to `true` to restore the upstream provider-management flow.

[Contract](../../crates/foundation/work-node-api/src/api/providers.rs) · [Owner](../../crates/node/work-node-runtime/src/workspace/providers.rs) · [Desktop entry](../../apps/work-desktop/src/provider_settings.rs)
