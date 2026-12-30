# ParaPi desktop user guide

**English** · [简体中文](desktop-user-guide.zh-CN.md)

## Start your first conversation

1. Under **Assets** in the [latest release](https://github.com/singleway/para-pi/releases/latest), download `ParaPi-<platform>-<architecture>`. Choose `arm64` for Apple Silicon or ARM64 and `x64` for Intel Macs or x86-64 PCs. For older `ParaPi.zip` releases, open your platform folder after extraction.
2. Extract and open `ParaPi.app` on macOS, `ParaPi.exe` on Windows or `ParaPi` on Linux. Let ParaPi detect `rpi`, download it, select an existing executable or connect to a running node.
3. Click **+** beside Projects, add a project and choose a folder on the selected node. Start a conversation there or click **+** on the project row.
4. Select a model and reasoning level in the composer. Type a task and press Enter. Use Shift+Enter for a new line. If the model is missing, contact your administrator to add it to the gateway.

## Choose an agent

Open **Settings → Agents → Default agent** to choose the agent for new conversations. RPI is the initial default. Click the agent icon or model name in the composer to search agents, providers and models. Select an icon on the left to browse an agent or use the gear to open its settings. Confirm a new conversation to switch agents. This preserves the default and existing sessions and leaves your draft unsent. Expand the installed agent, sign in and test it. If login is required, finish setup and resend the preserved draft. Other agents report their available models and reasoning levels once connected.

Managed local Pi supports its own login or a supported local custom provider. Confirm the model source to share its API key with newly launched Pi processes. Switch back to independent Pi configuration to stop sharing.

## Install extensions from Settings

- Use **Search and actions** (Cmd/Ctrl+K) to open **Goal Mode**. In a supported RPI conversation, enter the objective, optional notes and token budget, then choose **Start goal**. This leaves the chat draft intact. Goal status appears above the composer without repeating the command response beside the usage metrics. Click the goal to pause, resume, edit or clear it. The composer **+** menu also offers Goal Mode when available.
- **Settings → General → Quick Access** controls sidebar shortcuts. Hiding Goal Mode leaves the current goal running. Git Changes opens the local project's changes panel. Collaboration opens connection and sharing settings.
- Open **Tools & MCP → MCP Servers** to check for `rpi-mcp-adapter` and add a server on the computer running the node. The **Desktop Tools** tab manages built-in actions.

Open **Goal Mode** to check the execution node. If the extension is missing, choose **Install rpi-goal**, review the source, node and scope, then select **Trust and Install**. Once the download finishes, choose **Back to Goal Mode**, enable it in **Resource Configuration** and start a new RPI chat. Use **Recheck** if the installation status is unknown.

For other extensions, choose **Install Extension** to review the release or copy the install command and run it on the execution node. Enable MCP in **Resource Configuration** before testing in a new chat.

In the local **MCP Servers** editor, select **Fixed tools**, **Direct**, **Deferred** or **CodeMode** for an HTTP endpoint. The last three modes offer **Enable automatic discovery and reconnect**, off by default. After saving, a compatible runtime and live adapter can contact the endpoint in the background with your configured headers. Exact sessions still require individual grants. Turning it off retires the automatic connection. Recovery restores the catalog without replaying calls.

Enable the matching `rpi-codemode` extension to combine several authorized tools in one program. Each child still follows the approval policy. The fixed `mcp_call` dispatcher separately follows the server’s `toolPolicy`. Review existing `"exposure":"codemode"` entries before upgrading. Select **Fixed tools** and save to remove an explicit CodeMode setting.

## Models and reasoning

RPI gets its models from the gateway. Sign in with the account and password the administrator gave you. The gateway registers the provider and sets the first model as the global default. The model list is read-only — you select models but do not add providers or edit model parameters yourself.

In **Settings → Models**, the provider is fixed as **WSCIF LLM**. Its card does not show a provider address; the page has no search box, favorite model control or copy-model-ID action. Click the count to expand the provider; models show up to 5 per page.

To change the default model for new conversations, click **Change** beside **Global Default Model** and pick a model. To use a different model in the current conversation, open the model picker from the input bar. **Log Out** forgets the local key, clears the gateway provider and brings the sign-in gate back.

On the RPI welcome screen, selections stay with the new draft for this node and project. Browsing creates no session. Sending the first message creates one and verifies the model, then the reasoning level. If verification fails, keep the draft and use **Verify New Conversation** before retrying.

The panel lists the selected agent's models on the right and marks the current one with a check. Click or drag the slider at the bottom to adjust reasoning. The picker stays open. Click outside or press Esc to dismiss it. In an RPI session, changing the model or reasoning level also updates the corresponding node default. Other sessions keep their selections. During a run, settings wait until idle. Click the undo icon (**Discard pending settings**) to cancel.

## Projects and conversations

**Settings → Appearance → Interface animations** is on by default for all conversations on this device. Turn it off for instant menu, selection and tool detail changes. Running indicators stay still while progress and timers keep updating. The desktop respects the system preference for reduced motion.

A thin line marks the active conversation in the sidebar. If the conversation appears twice, the second entry highlights only its icon. The composer gains an outline when it has keyboard focus.

The title shows the project and session, prefixed by the node for remote or multi-node work. Hover for the full path. Verify the target before editing, installing, committing, pushing or removing anything.

- Use **+** beside Projects to add a folder or node. Use the project row's **+** for a conversation. The header's **…** controls grouping and sorting. Running conversations stay in **Recent** even when their project is expanded. Other conversations shown in the project tree are omitted from **Recent**. **Pinned** and **Needs Attention** keep their own groups.
- Turn on **Settings → General → Open conversations in new tabs** to keep the current tab when switching conversations. This is off by default. An open conversation reuses its tab. You can also ⌘-click a sidebar conversation (Ctrl-click on Windows/Linux) or right-click it and press `T`.
- Right-click a conversation tab to create a tab, rename a conversation, or close the selected tab, other tabs, tabs to the right or all tabs. Closing a tab keeps the conversation. Use `⌘T` to create a tab and `⌘W` to close it (`Ctrl+T` and `Ctrl+W` on Windows/Linux). Use `Ctrl+Tab` and `Ctrl+Shift+Tab` to switch tabs.
- Right-click a sidebar conversation to open **Conversation Capabilities**. Expand **Manage Conversation** to copy the conversation ID or link, view usage, stop a running task or view a pending approval. Click **⋯** beside the current conversation title to check its status.
- Expand the attention list for requests, approvals and unread failures. Opening a failure clears its alert. Outstanding requests remain until resolved.
- Press **⌘K** (Ctrl+K on Windows/Linux) to search projects and sessions across connected nodes. Type `>` for actions. Use **⌘F** or **Ctrl+F** for loaded messages, then **Search all history** for older messages or **Include tool output** for tool results. Enter and Shift+Enter move between matches.
- Use the session menu to rename, pin, archive or restore. Archives sync across devices. Recover hidden projects and archives at the bottom of the sidebar. Hiding affects only this device. Removing a project from the node hides it everywhere but keeps files and history. Add the same directory to regain access.
- Open **Context** below the composer for the current node and model. Open Settings via the gear or **⌘,** / **Ctrl+,**.
- Click **Help** beside **New Conversation** to start a regular local rpi session. Choose a scratch folder, another folder or the current project. Attach screenshots, copy replies, stop a run or use enabled desktop tools. Reopen, archive or delete the conversation from the sidebar.

Choose **New Scratch Folder** from **New Conversation** or **Help** on the local node. Each choice creates a dated subfolder with a short ID under **Settings → General → Scratch Conversation Directory** and a separate **Scratch Project** in the sidebar. Messages and forks keep that folder. Other devices use the project path recorded by the node. Turn off **Separate folder for each scratch conversation** to share the root folder again. Existing conversations keep their original folders.

Click **⋯** beside the conversation title to see the working folder. On the local node, choose **Reveal in File Manager**. Deleting a conversation keeps the folder and its files. Check for other conversations and forks before cleaning it up. Drafts and attachment copies still use project and session storage in the application data folder.

## Drafts, follow-ups and approvals

Choose **Minimal** under **Settings → Appearance → Execution display** or use **⋯** beside the conversation title. The current reply streams below the question. Click the progress line or the elapsed time after completion to inspect reasoning, tools and earlier steps. Final replies, changed files, approvals and errors remain visible. This preference applies to the current device.

In **Settings → Appearance**, turn on **Group commands and reasoning together** to show adjacent commands and reasoning on one line in Grouped mode. Click the summary to expand them in order. This option defaults to off. Replies and other tools separate groups. Commands with images keep their previews.

Enter sends and Shift+Enter inserts a line break. Let the input method finish composing first. Use `@` to reference project files or **+** to attach. Supported sessions also accept files pasted from the system file manager, dragged files and pasted screenshots. Copy images and files from messages using their copy buttons. Link-only attachments copy as URLs.

By default, pasting at least 24 KiB of text adds `pasted-text.txt` to the draft. If typed text reaches the same threshold, choose **Convert Draft Text to Attachment** below the editor to move the message into `draft-text.txt`. To move only part of a message, select it and right-click **Convert Selection to Attachment**. Small text attachments can travel inline. A local node can read larger attachments from a file reference up to 24 MiB. Choose a threshold under **Settings → General → Chat → Long text attachment threshold**, or set `pasteTextAttachmentKiB` to an integer from 1 to 32 in Advanced Edit.

Click an image attachment to enlarge it. Scroll to zoom, drag to move around and double-click to toggle fit and actual size. Use the left and right arrow keys to switch between images in the same attachment group. Press Esc or click outside the preview to close it.

Desktop restores drafts by node, project and session, including attachment copies, references, inline feedback and web annotations. New conversations have separate project drafts. Remote nodes without stable identity keep drafts in the window only. Recheck changed references and diffs. Remove invalid attachments and add them again. To send an updated file, replace the saved copy.

| During a run | What happens |
| --- | --- |
| Enter | Eligible text appears as **Node · Queued**. Attachments, pending settings or earlier local items lead to **Local · Waiting**, up to 8 local follow-ups per session. Failed saves leave the draft intact. |
| Up arrow on a queued message | Sends text and text file contents to the current task. For local sessions, the desktop saves image and binary copies in the ParaPi data directory under `attachments/`, grouped by project and conversation and sends absolute paths for the agent to read. Remote images wait for the next turn. Slash commands, pending approvals and settings can block immediate delivery. After acknowledgment the message appears as **Sent · Awaiting processing**. Running tools may finish first. |
| Play, pencil or × | Prioritize next turn, restore to draft or remove. |
| **Stop Run (Esc)** | Press the square or Esc. Returned messages go to the original session draft. |
| Switch sessions or restart | Local items wait for the original session even after switching. Disconnecting or exiting stops delivery. After restart, **Local · Review** items are paused. Check history, queue and model before acting on each one. |

Answer questions above the composer. Choose an option or enter a custom response when allowed, then submit. Review recorded answers in the transcript. Handle approvals separately. For unknown outcomes, use **Verify Delivery** to check the receipt or reload the session without resending. Expand or copy errors for details. Compact context if full or switch an unavailable model. The draft and attachments survive compaction.

Native rpi sessions check for automatic compaction before a run and after tool results. Change `compaction.enabled`, `compaction.reserveTokens` or `compaction.keepRecentTokens` in the rpi runtime's `settings.json`, then reopen the native session. The trigger uses the model window minus `reserveTokens`. During compaction, a pulsing dot appears beside **Compacting context** in the conversation. The **Session context compacted** row stays in the transcript, including in minimal mode. It shows token counts before and after compaction and the number of retained messages when reported by the node. Click the heading to expand an available summary. The context indicator also opens details for the latest compaction. The original entries remain in the session history. An individual request rejected by a provider, including an HTTP 413 response, can still need manual recovery. [rpi compaction behavior and settings](https://github.com/bigfish1913/pi-rust/blob/v1.4.0/docs/agent/context-compaction.md)

With `rpi-btw` loaded, use `/btw question` for a separate answer while work continues. Open with `/btw` and stop with `/btw cancel`.

## Files, Git and review

- In **Files**, right-click a file to copy its path, inspect changes or add a reference. Right-click a directory or project heading to create files or folders, or paste a copied or cut file within the project. A cut moves the file on successful paste. Resolve unsaved edits before renaming or confirming deletion.
- Use the editor menu to find text or jump to a line or supported function. Use the tab menu to locate or close the file. Switch between source and preview for Markdown, HTML, SVG, CSV, TSV, JSON and Mermaid, including read-only file links. HTML displays inline styles. When you open project HTML from the file tree, the preview also reads saved `.css` files linked by relative paths in `<link rel="stylesheet">` through the project node. Attachments and read-only checkouts do not load linked stylesheets. For a trusted report, choose **Enable interaction** to run inline scripts in an isolated view. Network resources and plugin actions stay blocked. Click Markdown thumbnails to enlarge them. Markdown supports relative project images and public HTTP(S) images. Image servers can see the requested URL and client IP.
- Save with **⌘S** or **Ctrl+S** when permitted. Disconnect checks that node for edits. Quitting or restarting for an update checks every window. Save all, discard or cancel. A failed save keeps the window and edits open. Hiding on macOS skips this prompt.
- Use **⌘P** / **Ctrl+P** to open by filename and **⌘⇧F** / **Ctrl+Shift+F** for project text. Right-click a folder to limit the search. Results open at the matching line.
- In **Changes**, compare staged and unstaged diffs. Local edits refresh automatically and remote projects refresh periodically. Right-click a diff line to open source or attach feedback to the next message. File and change lists offer commit history and comparison with the last commit.
- For local projects, enable Git shortcuts in Settings, then stage or unstage files individually. A dash indicates partial staging. Open the Git panel and use the sparkle button to send the staged diff to the current or default model for a commit message. Edit it, then commit staged changes or commit and push to the configured upstream. If the commit succeeded but push is unconfirmed, retry only the push with the up arrow.
- Run a review of the working tree in the current session or a separate conversation to preserve your draft.

## Multiple accounts in the embedded browser

**+** opens a regular tab with the former Personal login. The dropdown offers legacy Work tabs when detected. These appear in container management only while open in this window. Create a named container per account using the dropdown. Named containers persist after closing tabs. Tabs share site data within each container.

Check the URL and account before signing in. Enter sensitive passwords locally. An explicitly authorized assistant can fill a password without submitting the form. Tool arguments may remain in history.

Open container management from the dropdown or grid button. Select containers in order. Use side by side for two, 2×2 for three or four, 3×2 for five or six and 3×3 for seven to nine. Unopened containers start blank. Expand the whole panel or an individual pane. Click a pane title to select the tool target, indicated by a check mark. Open developer tools for the selected page. macOS favors the Web Inspector console. Use the Console tab on Windows or Linux/X11.

Select the target tab or pane and click **Upload Local Image** in the right panel toolbar. Choose a PNG, JPEG, GIF, WebP or BMP file up to 16 MiB. Check the site, container and file, then click **Upload Image**. Some sites upload immediately. For multiple file inputs, use the site’s own upload button. Embedded uploads work on macOS, Windows and Linux/X11. Use the default browser on Linux/Wayland.

### Clear browser data

- Clear recently closed tabs to remove this window's restoration history. Opt out of future history to clear existing entries and keep logins. This persistent setting starts off and leaves open-tab navigation intact.
- Use a row's eraser for one container or clear all site data, including closed regular and legacy tabs. Review the count and confirm. This closes affected tabs, clears recent entries, cookies, caches and local storage, and keeps container names and IDs. Close affected tabs in other windows first. Sign in again afterward.
- Only named containers have a trash button. Permanent deletion also removes site data. Reusing a name creates a new ID.

## Resources and plugins

Resource cards show catalog tags. ParaPi, Desktop or Universal indicates desktop support. Cards marked **No desktop UI** list interfaces only for TUI, Web or mobile. Missing platform tags show **Desktop support unknown**. Check the node platform and version before installing.

1. Open **Settings → Integrations → Resource Catalog → Discover**. Search by type or category and check project and node-wide installations. Choose Install, verify the node, scope, origin and version, then **Trust and Install**. Global resources are available to all projects on that node. Track progress under **Downloads**. Find official skill bundles under **Installed → Skills**.
2. Open **Settings → Integrations → Resource Configuration**. Choose **Project Defaults** for new sessions or expand the project and choose **Conversation Settings** for an existing session. Right-clicking a project or session provides shortcuts.
3. Confirm the target, select one main package, then skills and extensions. Search within a category or browse the catalog and return to finish editing. Save defaults or apply to the idle session. Undo unsaved changes if needed.
4. Open current session capabilities from the session menu or Context. **Show loaded items** lists skills, tools and extensions. Closed hosts may show saved selections only. The local MCP count indicates configuration, not connectivity. **Manage capabilities** changes this session after save and verification. **Restore project defaults** previews counts and resets resources, tool policy and guidance on confirmation. Model, reasoning, defaults and other sessions stay unchanged. Later default changes do not propagate.

For plugins, open **Discover → Plugins** or **Installed → Plugins → Import plugin TAR**. Refresh the list if needed. Review bundled resources, dependencies and panel permissions before confirming. Track installation in the preview or catalog. Open the panel from its plugin entry and revoke panel permissions in plugin details.

Type `/` at the start of a draft to see plugin commands. Tab completes, Enter or a click runs the selected command. For plugins without custom commands, open the panel with `/plugin-id`, or `/plugin-id panel-id` for multiple panels. Check the plugin name before adding arguments. Templates and plain completions only fill the draft.

In **Settings → Integrations → Plugin Management**, select a plugin’s settings page to configure it. Expand **Entry settings** to show, hide or reorder individual entries. Turning off **Show plugin** hides its interface on this device and preserves its settings, entry preferences and prompt templates. **Go to uninstall** opens **Resource Catalog → Installed → Plugins** with the plugin ID filled in. Check the name, then click **Uninstall** and confirm.

## Connect a computer or phone

On the host, open **Settings → Collaboration**, enable local collaboration, prepare `rpi-node` and restart as prompted. Turn on **Allow ParaPi Connections**. Check the address and certificate fingerprint on the host.

- **Settings → Collaboration → Connect to Another Computer** offers nearby nodes, manual addresses, recent connections and QR images. Enable **LAN Discovery** on the host for local announcements. Disconnect to keep the recent entry. Removing the node from the sidebar also clears that entry, even offline. Saved passwords and remote data remain.
- On restart, remembered nodes reconnect in the background. Choose **Bind and Reconnect Automatically** for pairing codes and invitations, or **Authorize and Remember Sign-in** for the lifetime of a direct QR session. **This Time Only** keeps the node entry. **Disconnect** pauses automatic reconnection.
- In **Settings → Collaboration → Share This Computer**, click **Share Invitations**, or right-click a local project or conversation in the sidebar. Share all projects, selected projects or selected conversations. Set the invitation lifetime and device access duration. New desktop invitations default to **Read only**. **Read and write** permits messages and tasks. Under **Issued Devices**, edit access or revoke the device.
- Click **Show QR Code** in Collaboration. Scan with ParaPi, verify the computer and tap **Bind and sign in** for pairing or **Authorize and open** for direct login. Each code works once for up to two minutes. Select **Generate New Code** after expiry.
- Under **Settings → Collaboration → Remote Discovery**, enable **Allow Remote Pairing and Reconnection** and restart when prompted. With a working pairing service, Android and iOS can pair over Wi-Fi or mobile data. The phone saves its device key in secure storage and renews access automatically. Open the computer from **Recent connections** and check the binding ID in **Connection diagnostics**. On the computer, choose **Requirements** before setup, **Bind Device** to display the code or **Manage Devices** to review and revoke access.
- Under **Sign-in and Security → Shared Password**, use **Set Password** or **Change Password**. Saving invalidates existing logins and unused codes immediately. For **Two-Factor Authentication**, scan with an authenticator and enter six digits. This applies to desktop and mobile password logins. QR and Web sign-in remain independent of 2FA.
- **Settings → Collaboration → Browser Access** controls Web access and **Web Trusted Domains** separately. Web uses the same password.

Pause connections to suspend client access. Turning local collaboration off also revokes all remote bindings and disables automatic startup. Local tasks and Web settings remain intact.

## Background operation

Open **Settings → General → Background Mode** in the local workbench on macOS, Windows or Linux. If Allow ParaPi Connections is on, scan the single-use code in ParaPi on your phone. With Web access enabled, you can choose **Open Web and Go to Background**. **Go to Background** keeps the local node and tasks running even when remote access is off.

- **Settings → General → Minimize to tray on close** is on by default on macOS and Windows. The minimize button always minimizes normally. Click **×** to keep tasks running in the background and request a system notification. With the switch off, closing the last window checks for unsaved files and quits ParaPi.
- **macOS** — Choose **Show Workbench** from the menu bar to restore the window, or press `⌘Q` to quit. The menu bar also offers background mode.
- **Windows** — Click the ParaPi tray icon to restore the window. Right-click it to enter background mode or choose **Quit ParaPi**. If notifications are blocked, hover over the tray icon to check the background status.
- **Linux** — **Minimize on close** is off by default. Turn it on to minimize the window on close and request a background notification. Restore it from the taskbar or window switcher. Desktops with a compatible tray also offer **Enter Background Mode…** in the ParaPi menu.

## Updates and troubleshooting

| Symptom | What to check |
| --- | --- |
| Check versions | Settings → About lists app and local host updates separately. New sessions use an updated host immediately. Restart idle sessions to migrate them. |
| Slow downloads | Set a proxy or CDN mirror root in **Settings → Download Network**. The GitHub accelerator stays at the compile-time default `gh-proxy.org` and is changed only in source. The target node downloads resources. |
| Session still uses the old model | Select the saved model in the RPI composer. The switch waits for the current run to finish. On older nodes, use **Reload Idle Hosts** if needed. |
| Resource installed but missing | Verify node, project scope and the session's resource selection. |
| Unsupported `rpi-node` after launching v0.1.39 from Finder | Quit and launch the bundle's `Contents/MacOS/work-gpui` from your home directory in Terminal. Refresh Collaboration. Check the host path and version in About if it persists. |
| Missing Chinese glyphs on Linux | Install a CJK font such as `fonts-noto-cjk` on Debian or Ubuntu and restart. |

[Agent setup](acp-backends.md) · [Gateway login and models](provider-management.md) · [Project and session icons](work-plugin-spec.md#project-and-session-icons) · [Usage dashboard](../../examples/work-plugin-token-usage/README.md) · [Pairing and revocation](node-connection.md) · [Signed updates](automatic-updates.md) · [Platform requirements](../../apps/work-desktop/README.md#build-and-platforms)
