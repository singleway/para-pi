# ParaPi plugin archive specification

**English** · [简体中文](work-plugin-spec.zh-CN.md)

A desktop TAR can combine UI contributions, native packages, standalone skills and prebuilt rpi extensions. Bundle the resources or reference exact global installations. UI-only archives can stand alone.

## Quick start

Package the [example](../../examples/work-plugin/plugin.json) from the repository root. Keep `plugin.json` at the archive root.

```sh
COPYFILE_DISABLE=1 tar --format=ustar -cf review-workbench.tar \
  -C examples/work-plugin plugin.json resources
```

Open **Settings → Integrations → Resource Catalog → Installed → Plugins**. Choose **Import plugin TAR**, verify ID, version, scope and SHA-256, then **Trust and Install**. Try `/plan-review` in any desktop conversation. Edit the inserted draft before sending. Select native resources explicitly in Resource Configuration on the local node.

Export TAR from the installed plugin card to save the original bytes. Import and confirm permissions separately on each device. Settings, grants and sessions remain local. Reimport the identical TAR before exporting older records without archive bytes.

## Command-line installation

Extract `pi-para-cli-*` for your platform and put `para-pi` (`para-pi.exe` on Windows) on PATH. Alternatively run `cargo install --locked --path apps/work-cli --bin para-pi`. CLI and desktop share a device registry.

```sh
para-pi search review
para-pi install review-workbench
para-pi install ./review-workbench.tar
para-pi list
para-pi update review-workbench
para-pi update --all
para-pi remove review-workbench
```

Install, update and remove accept unique short names. Installing from a TAR or selected source trusts its bundled native code. Native resources or dependencies require local rpi. Exit any desktop or headless owner using that data directory before CLI installation or update. The CLI starts the local owner temporarily. Queries, removal and UI-only plugins without native dependencies work directly. Desktop reloads registration on window activation.

Updates reuse the saved catalog. `update --all` skips TAR-only installations. Associate one with `update ID --source …` or install a higher-version TAR. Updates preserve enabled state. CLI removal keeps global resources. The same plugin can upgrade its exclusive prebuilt extensions.

### Release sources and CDN

```sh
para-pi install review-workbench --source cdn
para-pi update review-workbench --source github
para-pi search --source https://mirror.example/plugins/plugin-index.json
```

Default index is `https://github.com/pi-rust/rpi-plugins/releases/latest/download/plugin-index.json`. Override with `PARA_PI_PLUGIN_INDEX_URL`. The CDN uses `https://assets.bigfisharc.cn/rpi-plugins/releases/latest/download/plugin-index.json` or `PARA_PI_PLUGIN_CDN_INDEX_URL`. `--source github` selects the official GitHub catalog. Verified source changes persist for updates.

Discover → Plugins combines `/api/packages?type=plugin`, paged stable releases and the legacy index (CDN first, GitHub fallback). Partial failures leave verified entries available with a warning. Only verified releases offer installation. Downloads pin each version and check size, digest and manifest, retrying the same GitHub release after CDN failure.

Third-party HTTPS indexes contain `schemaVersion: 1` and a `plugins` array with `id`, `version`, byte `size` and lowercase hex `sha256`. Without `releaseTag`, serve `<id>-<version>.tar` beside the index. Official tags select immutable paths. Clients verify identity, version and Work compatibility before installation.

## Archive and manifest

Use uncompressed POSIX ustar, preferably `<id>-<version>.tar`. Limit archives to 32 MiB and 512 records, with UTF-8 JSON `plugin.json` up to 64 KiB. Directory entries are optional. Every other file belongs to a declared resource or panel. Use slash-separated paths up to 12 levels and 160 bytes. Each segment permits ASCII letters, digits, dots, underscores and hyphens up to 96 bytes. Reject leading/trailing dots, Windows reserved names, absolute paths, backslashes, traversal, case conflicts, duplicates, empty directories, links, special entries, PAX/GNU headers and concatenated archives. Installation ignores TAR mode metadata.

| Field | Version 1 requirements |
| --- | --- |
| `schemaVersion` | Integer 1 |
| `id` | Stable ID up to 64 bytes such as `review-workbench` or `studio.review`. Dot-separated segments start with a lowercase letter, contain lowercase letters, digits or hyphens and end in a letter or digit. |
| `version` | SemVer. Keep identical bytes for each ID/version pair. |
| `name` | Nonempty single line up to 120 UTF-8 bytes |
| `engines.work` | Tested Cargo SemVer requirement up to 128 bytes, e.g. `">=0.1.34, <0.2.0"` |
| `resources` | Up to 16 installed in order |
| `contributions` | Up to 8 rendered by desktop |

Provide at least one resource or contribution. Unknown fields, types and incompatible host versions fail import.

## Native resources

Declare `kind` (`package`, `skill` or `extension`), `name` (unique per kind, ID segment syntax and native restrictions, ≤64 bytes), exact native SemVer `version` and `source`. Resource versions are independent of plugin releases.

- `bundled` uses a directory `path` under `resources/`. Packages use native `prompts/`, `skills/` and `themes/`. Standalone `SKILL.md` needs a matching YAML name and nonempty description up to 1024 characters. Limit skills to 128 files and 1 MiB including 64 KiB for SKILL.md.
- `prebuilt` extensions use `targets` keyed by `macos`, `windows` or `linux` plus `-aarch64` or `-x86_64`. Supply the local target's .dylib, .dll or .so under `resources/`. Authors verify ABI and dependencies.
- `global` requires `sha256` matching the installed kind, name, version and `observed.sha256`. Managed resources also require `recordedDigest` to match actual content.

Add this prebuilt entry to `resources` and copy the binaries to the corresponding paths.

```json
{
  "kind": "extension",
  "name": "review-helper",
  "version": "1.0.0",
  "source": {
    "type": "prebuilt",
    "targets": {
      "macos-aarch64": "resources/native/review-helper.dylib",
      "windows-x86_64": "resources/native/review-helper.dll"
    }
  }
}
```

Run `rpi package list --scope global`, `rpi skill list --scope global` or `rpi extension list --scope global` under the desktop's `RPI_CODING_AGENT_DIR`. Use the catalog digest (64 lowercase hex characters) for global references. Missing versions and mismatched digests cause conflicts. [Native resources](native-resource-authoring.md)

## UI contributions

Use stable IDs unique within the plugin, up to 64 bytes with ID segment syntax. Titles and labels are nonempty single lines. Text may span lines.

- `promptTemplate` provides `command` without slash (≤24 bytes), `label` (≤120 bytes) and `text` (≤4096 bytes). Selecting it fills a draft. Built-in and native commands take precedence. Registration checks conflicts.
- `settingsPanel` provides a title (≤120 bytes) and 1–8 read-only `fields` with `label` (≤120 bytes) and `text` (≤2048 bytes). GPUI renders version 1 as plain text. [Component bundles](../architecture/component-composition.md)

## Installation, reuse and upgrades

Desktop update discovery checks the origin, version and ID of installed plugins, then downloads candidate archives and verifies the index digest, host version and panel capabilities. At most two checks run concurrently within a 15-second batch deadline. Only verified updates count toward bulk updates. Use **Check compatibility** in the official catalog to check an unverified candidate manually. Discovery does not run, install or authorize the plugin. Installation preview verifies the archive again.

[Panel SDK, capability discovery and tool receipts](../../crates/foundation/work-plugin-api/sdk/README.md)

Registration applies across windows on this device, including remote views. Native installation targets its local node. Desktop transfers the previewed bytes privately. The node rechecks the archive and globals. Reuse bundled items only with matching origin, version and content. Use global references for other sources.

Native items commit individually. Earlier confirmed installations survive failure. Reimport the same archive to verify and continue. Registration waits for readback. Native libraries run with process privileges. Session configuration determines loading and execution.

Higher versions preserve enabled state and failures keep the old registration. Older review IDs migrate to `review-workbench`. Desktop and CLI can upgrade a `prebuilt` extension after checking the previous TAR digest, platform build, installed version, source and content. References from other plugins (including disabled plugins), project defaults or sessions block replacement. Downgrades are blocked. Global references, skills and packages still require an exact match.

Increment release versions. For locally imported TARs with rebuilt extensions, select **Review Reinstall** and check the archive hash and panel permissions before confirming. Published versions remain immutable.

Removal keeps global resources by default and retains hashes identifying verified exclusive extensions for later upgrades. With the local node available, **Also Remove Exclusive Extensions** requests cleanup after unregistering. Shared or unverifiable extensions remain installed. If an older desktop already removed the registration, import the original TAR before upgrading or select **View installed extensions** to review version, origin and references before manual removal.

Legacy `gpui-plugins` manifests remain visible. Compare archive hashes through a trusted publisher channel.

[Contract](../../crates/foundation/work-plugin-api/src/lib.rs) · [Desktop registry](../../apps/work-desktop/src/plugins/mod.rs) · [Plugin page](../../apps/work-desktop/src/plugins/page.rs) · [Storage](../../crates/host/work-host/src/plugins/store.rs) · [Private routes](../../crates/transport/work-node-service/src/routes.rs) · [Installer](../../crates/node/work-node-runtime/src/workspace/resources/plugin_install.rs)

## Version 2 native dependencies

Declare up to 16 top-level `dependencies` with exact kind and name, Cargo SemVer range and optional `sha256` from `observed.sha256`. Dependency-only archives are valid.

```json
{
  "dependencies": [
    { "kind": "extension", "name": "review-helper", "version": ">=1.2, <2.0" },
    { "kind": "skill", "name": "review-checklist", "version": "^1.0" },
    { "kind": "package", "name": "review-kit", "version": "=2.4.1" }
  ]
}
```

Matching archive resources can satisfy version ranges. A digest-pinned dependency also in resources must use a global reference with that hash. External dependencies come from the local global catalog. Managed records need matching content. Legacy installs need readable versions and pinned digests. The desktop review and installed list display the plugin version, `engines.work` and current ParaPi version.

Desktop and CLI check the host range and panel capabilities before installation. After approval, they reuse verified global resources and fetch missing compatible prebuilt releases from the official catalog. Extensions come from `pi-rust/rpi-extension` and packages from `pi-rust/rpi-package`. Bundle a skill with the plugin or specify a collection such as `"bundle": "rpi-skills-rpi"` on a `skill` dependency. ParaPi selects just `skills/<name>` from the matching `pi-rust/rpi-skills` release. Standalone external skills without a collection must already be installed. Set `engines.work` to require a host that understands any new fields.

Conflicting global resources, digest mismatches and incompatible current catalog versions block installation. ParaPi stages downloads before making changes and checks installed resources again before registering the plugin. After a partial native write, retry the same archive to reuse successful installations. Select resources separately for each project or session.

## Project and session icons

Version 2 `navigationIcons` may specify `{"project":"blocks","session":"git-branch"}`. Both are optional manual choices in the icon menu. Packages may put the same fields in a root `workrpi-icons.json` up to 4 KiB. Device choices override the project's default or session's saved main package. Follow the main package to clear an override. Missing or invalid values fall back to folder and chat icons.

Allowed values are `folder`, `message-circle`, `blocks`, `code-xml`, `database`, `file-text`, `git-branch`, `globe`, `goal`, `list-checks`, `terminal` and `layers`.

## Version 2 desktop slots

Use a compatible CLI and desktop. Mix up to 32 `promptTemplate`, `settingsPanel` and `ui` contributions.

```sh
COPYFILE_DISABLE=1 tar --format=ustar -cf review-workbench-ui.tar \
  -C examples/work-plugin-ui plugin.json
```

Install with `para-pi install ./review-workbench-ui.tar` or import in the desktop plugin list. Select a project and open the review checklist from Home or the sidebar. Copy a message or append a request to a draft. Settings control turn cards and footer metrics. [Manifest](../../examples/work-plugin-ui/plugin.json)

| Slot | Behavior |
| --- | --- |
| `home.cards` | Home and project welcome cards |
| `project.create.actions` | Optional action in local project registration. Requires `project` scope and `openPanel`. |
| `project.tree.actions` | Action in the expanded current local project. Requires `project` scope and `openPanel`. |
| `project.row.menu` | Project context and ⋯ menus below New Conversation. Requires `project` scope and `openPanel`. |
| `sidebar.entries`, `sidebar.footer.actions` | Navigation and footer actions require `action` |
| `sidebar.rail.actions` | Far-left rail. Set `icon` to `clock`, `chartColumn` or `workflow`. Hover to see `title` and click to run `openPanel` or `openSettings`. |
| `conversation.message.actions` | Session message menu, requires an action |
| `conversation.turn.after`, `conversation.tool.result` | Session cards after turns or results. Match exact `tool` names for results. |
| `inspector.tabs` | Right pane tabs. Click × to close a tab. Reopen it from the ⋯ menu or with `openPanel`. |
| `sidebar.tabs` | Open a left column via `openPanel` from `sidebar.rail.actions`. Click the icon again or press Esc in the workbench to close it. |
| `browser.toolbar` | Browser toolbar | Requires an icon and `openPanel` targeting an owned panel |
| `browser.menu` | Browser menu | `openPanel` targeting an owned panel |
| `inspector.menu` | Right pane menu with pinning |
| `composer.actions`, `composer.controls`, `composer.footer.items` | Toolbar actions, panel or draft controls and footer. Metrics require session scope. |
| `composer.commands` | Use `title` for the slash command and `text` for its description. Supports `icon`, `scope`, `order`, `when` and the actions `openPanel`, `openSettings` and `runCommand`. |
| `composer.completions` | Set `title` to the token and `text` to an optional description. Supports `scope`, `order` and `when`. |
| `settings.menu.items`, `settings.sections` | Navigation and searchable toggle/choice settings |
| `session.row.menu`, `session.title.view` | Selected session row or View menu with optional session |
| `markdown.code.block`, `markdown.code.after` | Wrap or replace native code rendering or add content below a language matched by `tool` |
| `nested.components` | Reusable child components |

Use `browser.toolbar` and `browser.menu` to open a panel bound to the visible page. See the [browser capability reference](browser-automation.md) and [read-only example](../../examples/work-plugin-browser-reader/plugin.json).

Each UI item needs `id`, `slot` and `title`. Scope defaults to `device` and supports `project`, `session` or `sessionMaybe`. The last allows empty binding and keeps its first session instance. Later binding changes remount the panel. Lower `order` sorts first (default 0). Hide or reorder items in plugin settings.

Render plain `text` and optional `metric` (`inputTokens`, `outputTokens`, `contextPercent`). Missing metrics require other visible content. Actions `openPanel` and `openSettings` target in-scope contributions in the same plugin. `insertDraft` and `copyText` use text. `copyMessage` is limited to the selected message menu.

A toggle needs ID, label and Boolean default. A choice needs nonempty options containing the string default. Use `when: {"section":"prefs","field":"enabled","equals":true}` for visibility. Values are device-local by plugin, section and field. `onboarding.text` explains setup and `onboarding.settings` links to a device section. Dismissal persists. After first v2 install, `gpui-plugin-archives-v2.json` becomes authoritative. Older clients retain their separate snapshot.

Closing an `inspector.tabs` tab affects only the current workbench. Closing the active tab releases its panel and returns to the previous workbench tab. Closing another tab keeps the current panel active. The plugin stays enabled and retains its settings and permissions. The desktop provides the close button automatically.

### Left rail icons

Starting with 0.1.72, `sidebar.tabs` opens a 280–340 px column between navigation and chat. Each side can host one plugin panel with independent scope checks, grants and replies. Narrow windows may temporarily fold navigation to preserve conversation space. The left column hides at 700 px or less. Changing projects or disabling the plugin releases the project panel.

Panel IDs and slots in `panels/component.json` must match the plugin contributions. The left column uses existing grants and has no access to the right inspector’s browser bindings, project subentries or Agent Flow context. Existing `inspector.tabs` plugins keep their original behavior.

Add this entry to `contributions` in `plugin.json`. Clicking the column chart opens the same plugin’s device-scoped `inspector.tabs` panel with ID `usage`. A scheduler plugin can keep `"icon": "clock"` and appear alongside it.

```json
{
  "type": "ui",
  "id": "usage-entry",
  "slot": "sidebar.rail.actions",
  "icon": "chartColumn",
  "scope": "device",
  "title": "Token usage",
  "action": { "type": "openPanel", "target": "usage" }
}
```

`sidebar.rail.actions` requires `icon`. Actions in `composer.actions` and `composer.footer.items` can optionally include an icon. For example, `"icon": "workflow"` displays a branch diagram in a 28 px toolbar button or a 24 px footer button with `title` on hover. Icon buttons require `action` and must omit `text` and `metric`. The desktop sets the size and theme color. The installer and desktop must support the chosen slot and icon. Omit the composer icon on older hosts.

### Nested slots

Declare `id`, owning UI `component` and `mode` (list or single) in `slots.declarations`. In `slots.contributions` set a unique ID, `target` with owner and slot, and a local nested component ID. Each placement has its own instance. Sort by descending priority, then plugin and contribution IDs. Default `add` appends, single selects the top addition, `replace` supersedes defaults and additions, and `wrap` composes highest priority outermost. Match `key` exactly. Omission matches unkeyed instances. Instances persist across frames until closure, binding change or disablement.

Reserved `workrpi.host` list slots include `home-cards`, `sidebar-footer`, `composer-controls`, `session-row-menu`, `session-view`, `inspector-menu`, `markdown-code-block` and `markdown-code-after`. Row keys are session IDs and code keys are fence languages. [Companion example](../../examples/work-plugin-slot-companion/README.md) · [Slot lifecycle](https://github.com/deepseek-ai/deepseek-harness/blob/841f76d3c51966375ebed9b25512ebce4ac02079/docs/subsystems/slots.zh.md#声明与生命周期)

### Tool progress

Key `tool-message-status` and `tool-message-progress` by exact tool name after stripping `functions.`. Replace either with session-scoped nested `toolProgressStyle` of `bar` or `ring`. Wrappers and fallback priority still apply. For `delegate_task`, `progressPercent` or final `details.progressPercent` must be an integer 0–100. Missing progress retains the running icon. Hover for the source, expand results for details or see a single running tool in the group summary. Completion shows a check. [Example](../../examples/work-plugin-tool-progress/plugin.json)

### Development reload

Set `PARA_PI_PLUGIN_DEV_ARCHIVE` to an absolute local TAR before startup. Replace it to revalidate and update matching panels while retaining disabled state. Remove it to unload. Use isolated absolute `PARA_PI_CONFIG_DIR` for desktop and CLI. Development reload supports declarative UI and modules without requested host capabilities. Import normally for native resources and grants.

## Rich panels

Include `panels/component.json` and referenced UTF-8 HTML. Use Bundle schema 1 with matching ID and three-part version. Each panel uses `inspector.tabs` or `sidebar.tabs`, protocol 1, matching contribution ID and entry relative to `panels/`. Maximum 16 panels, 64 KiB per entry, 2 MiB JSON bundle. Omit `runtime`.

```sh
COPYFILE_DISABLE=1 tar --format=ustar -cf review-workbench-panel.tar \
  -C examples/work-plugin-rich-panel plugin.json panels
para-pi install ./review-workbench-panel.tar
```

Open the [example](../../examples/work-plugin-rich-panel/panels/component.json) from a project card or tab. Without actions or modules, desktop renders native headings, lists (nonnegative start), tables, code and formatted text. Links and images show text only. Scripts, styles and forms are omitted. Scope, visibility and ordering follow the contribution. Missing or empty documents fall back to its text.

### Interactive panels

Map action IDs to capabilities under `actions` for all tabs in the bundle. Device and optional-session tabs can open without a project. Draft and general node actions require a project or session binding. `localOnly: true` requires a local node. The host derives scope from navigation and the matching tab.

- `desktop.insertDraft` appends up to 4096 bytes from `{"text":"…"}` and returns `{"inserted":true}` for the user to edit and send.
- `desktop.usageNodes` takes `{}` and lists available IDs and names. `desktop.queryUsage` takes `nodeId`, inclusive `startMs` and exclusive `endMs` in Unix milliseconds. Check `sessions`, `incompleteSessions`, `skippedRecords` and `truncated`. Rows include session, project, requests and available provider, model, input/output, cache, tokens and recorded cost fields. Missing measures are omitted. [Dashboard](../../examples/work-plugin-token-usage/README.md)
- `desktop.queryUsageEntries` takes `nodeId`, `startMs`, `endMs`, optional `cursor` and optional `limit` (1–128, default 128).
- `desktop.readToolDefinitionUsage` requires `localOnly: true` and `{}`. It returns `{sessionId,count,estimatedTokens}` for the selected local session. The estimate covers active names, descriptions and parameter schemas. Missing, partial, mixed-generation or oversized catalogs (over 128 entries) yield a null estimate. No raw schemas or tool execution rights are returned.
- `desktop.readExtensionHistory` reads local cross-session records. Pass `{extension, watch?, startMs?, endMs?, after?, sinceMs?, cursor?}`. Omit times for settings and revision. The half-open interval spans up to 366 days. `watch` requests invalidation via the `extensionHistory` host state field on changes to `revision`.
- `desktop.setExtensionCollection` takes `{extension,history,context}` with two boolean settings. A separate grant permits atomic replacement of `collection.json` in the extension export directory.
- `desktop.readExtensionSnapshot` requires `localOnly: true`. Pass `{ "extension": "name" }` for an extension listed in `dependencies`. The host selects the current local session and returns `{sessionId, value}`. A missing snapshot has a null value.
- `desktop.storage.get` takes `{key}` and returns `{found, value}`. A missing key has `found: false` and `value: null`. `desktop.storage.set` atomically replaces a JSON value with `{key, value}` and returns `{stored: true}`. `desktop.storage.delete` takes `{key}` and returns `{deleted}` indicating whether the key existed.
- Session-only `desktop.readSessionTrace` takes `{}` for the latest page or a same-panel cursor for older messages. Check native-order `messages`, nullable `nextCursor`, `olderUnavailable` and truncated previews.
- Session-only `desktop.readLangfuseTrace` takes `type` of `traces`, `observations` with `traceId`, or `detail` with trace and observation IDs. Continue the same query with its cursor. The node reads `langfuse-read.json`, verifies ownership and queries Langfuse v2 read-only.
- Node actions like `node.sharing.read` require an enabled, authorized component with digest-aware invocation. Existing node auth and local restrictions apply.

The [desktop plugin SDK and host API guide](../../crates/foundation/work-plugin-api/sdk/README.md) documents the individual grants, arguments and limits for files, Git, background tests, HTTPS, model requests, tool state and notices.

#### Executable slash commands

Declare commands in `plugin.json` under `contributions`. Use up to 24 bytes of lowercase ASCII letters, digits and hyphens, starting with a letter. Separate subcommands by single spaces using the completion token syntax. One plugin may declare several subcommands under a root. Built-ins, native session commands and prompt templates take priority. Two plugins cannot register the same root.

```json
[
  {"type":"ui","slot":"composer.commands","scope":"project","id":"open","title":"/stats","action":{"type":"openPanel","target":"tools"}},
  {"type":"ui","slot":"composer.commands","scope":"project","id":"count","title":"/stats count","action":{"type":"runCommand","target":"tools"}}
]
```

`openPanel` and `openSettings` navigate to an in-scope target owned by the same plugin. `runCommand` opens a fresh interactive `inspector.tabs` panel. Declare `"take":{"capability":"desktop.takeSlashCommand"}` in the `actions` of `panels/component.json`. This requires a separate user grant at installation. Existing grants do not include it. After the panel is ready, `await work.call('take', {})` returns `{command:"/stats count",args:"hello"}` once, or `null` if no command is pending. Arguments are limited to one line of up to 4096 UTF-8 bytes. A session switch, unmount, revocation or registration change invalidates a pending command.

Show results in the panel. Notifications, files, networking and session operations retain their separate grant requirements. Commands do not send input to a model automatically. Dynamic suggestions from `desktop.setComposerCompletions` cannot grant execution rights. See the [text statistics example](../../examples/work-plugin-commands/plugin.json). Older hosts do not recognize this slot. Set `engines.work` to require a host release with this feature when publishing.

#### Composer completions

Declare persistent choices in `plugin.json` under `contributions`. These work with the panel closed. Omit actions, icons, metrics, tools and settings fields.

```json
{"type":"ui","slot":"composer.completions","id":"reviewer","scope":"project","title":"@reviewer","text":"Review agent"}
```

An interactive panel bound to a project can publish live choices. Declare `"update":{"capability":"desktop.setComposerCompletions"}` under `actions` in `panels/component.json`, grant the capability and send the following message on the connected panel port.

```js
port.postMessage({type: 'call', id: '1', action: 'update', arguments: {items: [
  {token: '@design', description: 'Design agent'}, {token: '#layout'},
  {token: '/team'}, {token: '/team list', description: 'List members'}
]}});
```

- Each call replaces the entire list for this mount and returns `{count}`. Send `{items:[]}` to clear it. Unmounting discards the list. Supply up to 100 case-insensitively unique tokens within the panel argument budget. Invalid updates leave the previous list intact.
- Tokens are limited to 120 UTF-8 bytes and optional single-line descriptions to 240 bytes. Names after `@` and `#` accept Unicode letters and numbers plus `-_.:` and require at least one letter or number. Follow `/` with a valid command name and optional single-space-separated arguments using the same word rules. Register the command and its argument suggestions separately.
- Inline `@` and `#` prefixes match at the start of input or after whitespace. The `@` menu also lists project files. Quoted references and paths containing `/` only offer files. Slash commands match at the start of the draft. Existing commands and templates take priority. Live choices precede identical static tokens.
- Use arrow keys to select, Tab, Enter or a click to insert, and Escape to dismiss. Registration grants no access to keystrokes or draft contents. `desktop.observeInput` requires a separate grant. Completion inserts the visible token only. Sending, dispatching agents and invoking skills are separate operations. Use `/skill:name` for native skill invocation.

See the [example manifest](../../examples/work-plugin-completions/plugin.json) and [panel](../../examples/work-plugin-completions/panels/choices.html). Both the desktop and installer must support this slot and capability.

#### Project actions and sessions

These independent `contributions` target a `project` inspector tab in the same plugin. The normal Add Project button keeps its behavior. In the Add Project dialog, a plugin destination opens only after successful registration with unchanged navigation and skips automatic conversation creation. The context menu targets the clicked project. `desktop.observeWorkspace` exposes the source contribution ID in `projectAction`, or null for an ordinary open. A `home.cards` contribution does not populate these slots.

```json
[
  {"type":"ui","id":"setup","slot":"project.create.actions","scope":"project","title":"Review","action":{"type":"openPanel","target":"overview"}},
  {"type":"ui","id":"reviews","slot":"project.tree.actions","scope":"project","title":"Reviews","action":{"type":"openPanel","target":"overview"}},
  {"type":"ui","id":"new-review","slot":"project.row.menu","scope":"project","title":"New review","action":{"type":"openPanel","target":"overview"}},
  {"type":"ui","id":"overview","slot":"inspector.tabs","scope":"project","title":"Review"}
]
```

Request each capability separately in `panels/component.json` under `actions`. Both require `localOnly: true` and a live panel bound to the current local project.

```json
{
  "models":{"capability":"desktop.listProjectModels","localOnly":true},
  "review":{"capability":"desktop.openProjectSession","localOnly":true}
}
```

- `desktop.listProjectModels` accepts `{}` and returns `{models:[{provider,id}],truncated}` without a project conversation.
- `desktop.openProjectSession` asks for native approval before creating or reopening a local RPI conversation. It returns `{opened:true,inserted:boolean}` and leaves sending to the user. Check the sidebar and draft before retrying an uncertain request.

```json
{"key":"weekly-review","title":"Review","tools":"read","draft":"Review the changelog.","onlyIfEmpty":true}
```

`key` accepts 1–96 ASCII letters, digits, underscores or hyphens. Plugin, project, directory, tool scope and key identify the session. `title` accepts up to 120 bytes. `tools` must be `none`, `read` or `edit` (no tools, read only or file editing). Optional `model` takes `{provider,id}` without changing defaults. Optional `draft` accepts up to 8192 UTF-8 bytes. `onlyIfEmpty` defaults to `false` and when true restricts draft insertion to conversations without messages. Existing drafts are protected. Paths, project IDs, session IDs and automatic sending are unavailable to callers.

#### Dynamic sidebar entries

A project-scoped panel with `desktop.setProjectEntries` may replace its window-local list with `{ "items": [{ "id": "weekly", "title": "Weekly review" }] }`. The response is `{ "count": 1 }`. An empty array clears the list. An enabled `sidebar.entries` contribution must open this project panel. Up to 16 unique IDs may contain 1–96 ASCII letters, digits, underscores or hyphens. Titles accept up to 96 bytes without control characters. Entries are scoped to the node, project, plugin, panel and registration revision. Republish when switching projects.

A click reveals the owning panel and updates `projectEntry` in `desktop.observeWorkspace` with the selected `id` and an increasing `sequence`. Entries cannot specify commands, session IDs or automatic execution.

#### Time ranges and incremental usage

`desktop.queryUsage` optionally accepts `ranges`, up to 168 nonempty `{startMs, endMs}` intervals inside the outer window. Ranges can overlap. One scan returns the original summary plus `buckets` in request order. Each contains the two bounds, `requests` and available token and cost totals. An empty bucket has zero requests. Omitting `ranges` preserves the old response. Summary limits remain 1,024 messages per session, 16,384 messages total, 256 sessions and 15 seconds. Buckets take priority over session rows when the panel response budget forces truncation.

Grant `desktop.queryUsageEntries` separately and select a node from `desktop.usageNodes`. Omit `cursor` on the first call. A subsequent response can look like this.

```json
{
  "nodeId": "para-pi://local",
  "entries": [{"sessionId":"s1","entryId":"e1","timestamp":100,"provider":"example","model":"m","input":8,"output":4,"cacheRead":0,"cacheWrite":0,"totalTokens":12,"cost":0.01}],
  "removed": [{"sessionId":"s1","entryId":"e0"}],
  "nextCursor": "opaque", "hasMore": false, "reset": false,
  "incompleteSessions": 0, "skippedRecords": 0, "truncated": false
}
```

- Use inclusive start and exclusive end in Unix milliseconds. Delete `removed` first, then upsert `entries` by `(nodeId, sessionId, entryId)`. The earliest registered copy owns a native UUIDv7. If a later batch discovers an earlier copy, it removes the old assignment. Legacy IDs deduplicate within their session. Missing metrics are omitted. Responses exclude message bodies, tool output and paths.
- Apply at most `limit` changes per page and persist `nextCursor` after applying them. While `hasMore` is true keep both bounds fixed and continue even after an empty page. Once false, use the last cursor for the next poll and optionally move or widen the window. A plugin can load the latest hour before widening to seven days. Native source fingerprints detect backdated changes and branch replacements.
- A node retains four in-memory feeds. On first use, eviction or node restart, `reset` is true. Build a replacement snapshot while displaying the cached data. Replace it only after a complete scan without truncation, skipped records or incomplete sessions. Read failures alone do not issue removals. Each feed supports 4,096 sessions, 16,384 messages per session and up to 16,384 usage entries or 8 MiB. Check `truncated` and narrow the window for record or byte limits. Only one usage read at a time runs on a node.

#### Plugin storage

Declare and grant each storage operation separately. The host derives the namespace from the admitted plugin ID. Panels, nodes and versions of that plugin on the same device share values across restarts. Include `nodeId` in cache keys. Use 1–128 UTF-8 bytes without control characters per key, up to 2,048 keys and 15 KiB of serialized JSON per value. The overall argument limit remains 16 KiB. Write chunks first and publish the index and cursor last. The plugin owns expiry, aggregation and charts. Keep credentials and chat content out of this store.

#### Live host state

`desktop.storage.get/set/delete` accept optional `scope: "panel"` for memory local to one panel document. Up to 32 keys use the same key and value limits as device storage. This state survives webview suspension on blur and expires on document close or replacement. Permissions are rechecked and subscriptions, handles and in-flight calls do not survive suspension.

Both actions require `localOnly` and a declared extension dependency. The extension owns the exported `stats.db` with `user_version=1`, `panel_events(seq,at_ms,session_id,body)` and `panel_events_time(at_ms,seq)`. Return up to 128 records and about 48 KiB per page. Continue the same window with `nextCursor`, which fixes the upper revision. Pass the previous `revision` as `after` and previous end time as `sinceMs` for sliding reads. Publish only JSON summaries intended for sharing. Panels cannot pass paths or SQL.

Extensions can atomically publish a JSON object of up to 32 KiB at `$RPI_CODING_AGENT_DIR/extension-snapshots-v1/<extension digest>/<session digest>.json` (default agent root `~/.rpi/agent`). Both digests are lowercase SHA-256 hex of the UTF-8 identifier. Every authorized panel declaring the dependency can read the selected session’s export. Omit credentials, headers and raw messages. Panel arguments cannot select a path or another session.

Declare and authorize each subscription. Send `{"subscribe":true}` for `{field,value,subscribed}` and receive `{type:"hostState",field,value}` changes. False reads and unsubscribes. Subscriptions end on closure or revocation.

| Capability | Window projection |
| --- | --- |
| `desktop.observeContext` | `context` with `sessionId`, `local`, `tokens`, `window`, `percent`, `threshold` and `estimated`. Missing numbers are null. No selection returns null. |
| `desktop.observeSession` | `session` identity, project, title, activity and archive state or null |
| `desktop.observeWorkspace` | `workspace` connection, `local` flag (optional on older hosts), node and project |
| `desktop.observeChat` | `chat` with up to 12 loaded user/assistant messages, ID, role and 768 bytes of text each |
| `desktop.observeInput` | `input` draft text up to 4096 bytes and truncation flag |
| `desktop.observeTheme` | `theme` ID, mode and colors |

The `desktop.` prefix is reserved. Confirm permissions per archive SHA-256 or pass one `--grant-panel` per capability. Bulk updates skip plugins needing renewed grants.

```sh
COPYFILE_DISABLE=1 tar --format=ustar -cf review-workbench-interactive.tar \
  -C examples/work-plugin-interactive-panel plugin.json panels
para-pi install ./review-workbench-interactive.tar \
  --grant-panel desktop.insertDraft --grant-panel node.sharing.read
```

Open [Review actions](../../examples/work-plugin-interactive-panel/panels/review.html) for draft insertion and sharing status. The isolated iframe permits packaged inline scripts, styles, modules and data images. Send `{type:"rpi-component-ready",protocol:1}` to parent. Read `ports[0]` from `rpi-component-init` and send `{type:"call",id,action,arguments}`. Expect a result with matching ID and value or error. IDs allow ASCII letters, digits, underscores and hyphens up to 64 bytes. Limit outstanding calls to 8, arguments to 16 KiB and node results to 64 KiB. Handle errors and render untrusted strings via `textContent`.

Theme messages include ID, light/dark mode and values for `--bg`, `--card`, `--fg`, `--muted`, `--line` and `--accent`. Newer hosts also send `--red`, `--green` and `--gold` status colors. Tab closure, lost focus, disabling or strict binding changes revoke the bridge. Replacing or removing an archive invalidates grants. Revocation falls back to text. Reimport to grant again. Accepted node work may finish after closing, with results discarded.

#### Bundled client modules

In `panels/client.json` associate each entry with one bundled UTF-8 ES module under `panels/client/` and named assets, 64 KiB combined. Access `globalThis.workPluginAssets` for text, JSON and CSS strings or PNG, GIF, JPEG and WebP data URLs. No filesystem or network loader is provided.

```json
{
  "usage.html": {
    "module": "client/usage.mjs",
    "assets": { "labels": "client/labels.json" }
  }
}
```

Use these platform checks from the root. If isolation cannot start, the host uses declarative fallback text.

**Windows** requires WebView2 Runtime. Test invocation, revocation and handshake timeout.

```powershell
cargo test --locked --manifest-path apps/work-desktop/Cargo.toml --test panel_windows_smoke
```

**macOS** uses WKWebView. Test isolation, ports, round trips, timeout and disposal.

```sh
scratch=$(mktemp -d "${TMPDIR%/}/work-plugin-panel.XXXXXX")
xcrun clang -fobjc-arc -I apps/work-desktop/src/plugins \
  tests/e2e/verify-desktop-plugin-panel.m -framework AppKit -framework WebKit \
  -o "$scratch/verify"
"$scratch/verify" apps/work-desktop/src/plugins/panel_bridge.js
"$scratch/verify" apps/work-desktop/src/plugins/panel_bridge.js --no-handshake
```

**Linux X11** needs Xvfb, GTK 3 and WebKitGTK 4.1 development libraries. Test isolation, theme, events, request limits and focus restoration.

```sh
scratch=$(mktemp -d "${TMPDIR:-/tmp}/work-plugin-panel.XXXXXX")
cat > "$scratch/Cargo.toml" <<EOF
[package]
name = "work-plugin-panel-linux-test"
version = "0.0.0"
edition = "2024"

[[bin]]
name = "verify"
path = "$PWD/tests/e2e/verify-desktop-plugin-panel-linux.rs"

[dependencies]
gdkx11 = "0.18"
gtk = "0.18"
javascriptcore = { package = "javascriptcore-rs", version = "=1.1.2" }
raw-window-handle = "0.6"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tempfile = "3"
webkit2gtk = { version = "=2.0.1", features = ["v2_40"] }
wry = { version = "=0.53.5", default-features = false, features = ["os-webview", "x11"] }
x11rb = "0.13"
EOF
xvfb-run -a cargo run --manifest-path "$scratch/Cargo.toml" --bin verify
```
