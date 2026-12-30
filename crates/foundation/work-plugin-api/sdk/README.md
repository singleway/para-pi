# ParaPi 桌面插件 SDK 与宿主接口

ParaPi 插件使用自己的归档格式、面板协议和授权机制。我们参考 DeepSeek Harness 的扩展设计，优先让插件能独立组合工具、服务和界面，并在关闭或撤权时释放资源。

[ParaPi 插件设计与 27 个扩展场景](extension-design.md) · [后台运行、跨插件服务与事件](background.md)

`work.mjs` 实现桌面交互面板协议 1，`work.d.mts` 提供 TypeScript 类型。运行 `node --test crates/foundation/work-plugin-api/sdk/*.test.mjs` 可验证通信层。

## 消息通道

将 `work.mjs` 作为 `panels/client.json` 声明的入口模块，或与自己的入口一起打包为单个 ES 模块。使用 HTML 内联脚本监听 `work-ready`，也可以在入口模块同步注册监听器。模块会校验握手来源，绑定专用消息端口，在页面关闭时释放未完成的请求。

```js
window.addEventListener('work-ready', async ({detail: work}) => {
  const off = work.onEvent(event => {
    if (event.type === 'hostState') console.log(event.field, event.value);
  });
  try {
    const first = await work.call('tools', {subscribe:true});
    console.log(first.value);
    // 使用结束时取消宿主订阅，off() 只移除当前 JS 监听器。
    await work.call('tools', {subscribe:false});
  } finally {
    off();
  }
}, {once:true});
```

`call` 使用 `component.json` 的动作 ID。上面的独立示例需要声明 `"tools":{"capability":"desktop.observeTools"}`。每个面板最多同时等待 8 个请求，默认 240 秒超时，第三个参数可指定毫秒数。超时只结束客户端等待。写操作、模型请求和启动任务均应先检查实际结果再决定是否重试。

在 TypeScript 中可以按面板实际声明的动作 ID 选择 `ProjectClient` 类型。这里的类型映射用于开发期检查，宿主在运行时仍会独立校验权限。

```ts
import type {ProjectClient} from './work.mjs'

window.addEventListener('work-ready', async ({detail}) => {
  const work: ProjectClient<{read:'desktop.files.read'}> = detail
  const page = await work.call('read', {path:'README.md'})
  console.log(page.sha256, page.nextOffset)
})
```

## 发现当前面板的能力

在本机项目面板声明 `"inspect":{"capability":"desktop.capabilities.get","localOnly":true}` 并单独授权。`work.call('inspect')` 返回 `protocol`、桌面 `version`、当前挂载点允许的本面板 `actions`、`limits` 以及 `session:null`。`actions` 以动作 ID 为键，包含能力名和 `localOnly`。宿主不会列出其他插件的权限、节点地址或原生 RPC 名称。

传入已关联的 `{handle}` 可以读取会话是否支持发送、按 ID 排队和按 ID 停止。会话支持状态与插件授权需同时满足。目录不保证当前会话空闲，不代表随后调用一定成功。工具名称和参数结构由单独授权的 `desktop.tools.list` 查询。

```js
const {actions, session} = await work.call('inspect', {handle});
const canStop = session.stop && actions.stop?.capability === 'desktop.sessions.stop';
```

## 项目面板 API

下表每项都需要单独声明 `localOnly:true` 并在安装时授权。仅支持绑定当前本机项目的 `scope:"project"` 面板。宿主选择项目、工作目录和节点。请求不接受项目 ID、会话 ID、绝对路径或额外字段。归档变更、授权撤销或切换项目后旧面板无法继续获取结果。请求参数的 JSON 编码最多 16 KiB，响应最多 64 KiB，超限会报错。

| 能力 | 请求 | 结果与限制 |
| --- | --- | --- |
| `desktop.files.list` | `{path, cursor?}` | 根目录传空字符串。返回 `path, entries, pagination`，按 `pagination.nextCursor` 翻页。目录变化后从头读取 |
| `desktop.files.read` | `{path, offset?}` | UTF-8 文本页，读取磁盘上已保存的内容 |
| `desktop.files.search` | `{mode, directory, query}` | `mode` 为 `text` 或 `fileName`，查询最多 256 字节。返回 `{hits:[{path,line,preview}],truncated}` |
| `desktop.files.save` | `{path, expectedSha256, content}` | 原生确认后全量替换已有文本文件，最多 8192 字节。拒绝当前窗口打开的文档。内容与磁盘相同则按已保存处理，内容不同且版本过期时拒绝覆盖。返回 `{saved,sha256}` |
| `desktop.git.status` | `{offset?}` | 每页最多 50 个可见改动，返回 `{isRepository,branch,files,nextOffset}`，不含绝对根路径 |
| `desktop.git.diff` | `{path, staged, offset?}` | `staged` 是布尔值。只读对应范围存在的可见改动，按文本页返回 |
| `desktop.git.history` | `{path}` | 返回 `{entries,truncated}`，包含提交信息和相对路径 |
| `desktop.tasks.run` | `{suite}` | 原生确认后后台启动，返回 `{id,status:"running"}`。同一归档和项目只允许一个运行中任务 |
| `desktop.tasks.status` | `{}` | 读取该归档在本项目最近任务的 `{id,status,code,log}`。无记录时为 `{status:"idle"}` |
| `desktop.network.get` | `{url}` | 每次原生确认完整网址。仅接受规范 HTTPS 域名地址，最多 1024 字节，默认端口，公开 IPv4，禁用跳转和代理。无自定义请求头和 Cookie。返回 `{status,text}`，UTF-8 正文最多 32 KiB |
| `desktop.agent.run` | `{model:{provider,id}, prompt}` | 每次原生确认后创建一个独立无工具会话，核验实际模型和工具后发送。提示最多 4096 字节，不接受斜杠命令。返回 `{text,truncated}`，最多 8192 字节。请求会产生模型用量 |

路径使用 `/` 分隔。`.git`、`.rpi`、`.env*`、`.deploy`、`target`、`node_modules`、路径回退和盘符均不可用。文本分页返回 `{content,sha256,nextOffset}`，每页至多 8192 字节。使用返回的 UTF-8 字节偏移继续，`null` 表示末页。每页校验全文摘要，若发生变化请丢弃旧页并重读。保存总是替换全文，不能将第一页直接当成完整文件保存。

`tasks.run` 允许 `git`（暂存区 `diff --check`）、`cargo`（`test --locked --offline`）、`npm`（`--offline test`）、`python`（`-B -m unittest discover -v`）。项目代码拥有本机用户权限，可能修改文件或联网。超时为 180 秒，每个输出流仅保留最后 4 KiB。面板关闭后已启动的任务仍可运行，结果在本进程内从启动起可查询 15 分钟，新任务替换上一条。查询时核对 `id`，状态包括 `running`、`passed`、`failed`、`timeout`、`error` 和 `interrupted`。退出桌面后不恢复。

## 通知与工具事件

这两项单独授权，可供普通面板使用。

- `desktop.notify` 接收 `{text}`。显示带插件 ID 的工作台提示，限单行 256 字节，单个面板 4 秒内再次调用返回 `{shown:false}`。
- `desktop.observeTools` 接收 `{subscribe:true}` 或 `{subscribe:false}`，字段为 `tools`。当前会话最近最多 12 项工具的 `id`、`name`、`status` 通过 `hostState` 更新，不含参数和结果。无选中会话时值为 `null`。这是当前状态快照，短时间内的变化可能合并。

## 本机项目的会话和事件

以下能力供 `scope: "project"` 交互面板使用。每个动作都要在 `panels/component.json` 声明 `localOnly: true` 并单独授权。旧的 `desktop.openProjectSession` 或 `desktop.observeSession` 授权不会增加权限。旧版宿主会拒绝无法识别的能力，请为使用新能力的插件设置相应的最低宿主版本。

| 能力 | 参数 | 结果与限制 |
| --- | --- | --- |
| `desktop.sessions.list` | `{offset?}` | 确认后仅列出本机当前项目的会话。每页最多 32 条，返回 `{sessions,nextOffset}`。每条包含 `reference`、标题、活动状态、更新时间、归档和待恢复标志。新页替换旧引用。 |
| `desktop.sessions.attach` | `{reference}` | 再次确认后关联目录中的会话，返回 `{handle}`。不接受原始会话 ID。 |
| `desktop.sessions.get` | `{handle}` | 返回关联会话的目录元数据，不含引用。 |
| `desktop.sessions.resume` | `{reference}` | 确认后取消归档，或继续中断的运行并返回 `{handle}`。两个标志均为真时拒绝，请用户手动处理。 |
| `desktop.sessions.fork` | `{handle,title}` | 确认后从空闲会话当前分支末尾创建新会话，返回新句柄。核验项目和受限工具。 |
| `desktop.sessions.history` | `{handle,limit}` | 逐次确认后读取最近 1 至 32 条中的用户及助手正文，返回 `{messages,truncated}`。每条最多 4096 字节，总计约 40 KiB。过滤推理、工具消息和附件。 |
| `desktop.sessions.configure` | `{handle,model:{provider,id}}` | 逐次确认后从该会话可用模型中选择，设置后回读验证，不改默认模型和工具。 |
| `desktop.sessions.archive` | `{handle}` | 确认后归档空闲会话，返回 `{archived:true}`，释放本面板对它的所有句柄。 |
| `desktop.sessions.acquire` | `{handle,seconds}` | 原生确认后取得 1 至 300 秒的插件独占写入权，返回 `{acquired:true,seconds}`。其他面板仍可按各自授权观察。不会跳过单次操作审批。 |
| `desktop.sessions.releaseControl` | `{handle}` | 解除本面板的执行权，返回 `{released}`，保留会话句柄。 |
| `desktop.sessions.create` | `{tools}` | 原生确认后在绑定项目中新建本机会话，返回 `{handle}`。`none` 禁用工具，`read` 仅允许 `read`，`edit` 允许 `read`、`edit` 和 `write`。创建后及发送前检查实际工具。 |
| `desktop.sessions.open` | `{}` | 用户先选中项目中的会话，确认后返回 `{handle}`。保留原会话的模型和工具配置。 |
| `desktop.sessions.release` | `{handle}` | 返回 `{released}`。释放本面板的句柄和该句柄的订阅。仍有独立工具调用时拒绝。会话本身保持运行。 |
| `desktop.sessions.observe` | `{handle}` | 返回 `{activity,cursor,runId}`，当前没有主运行时 `runId` 为 `null`。 |
| `desktop.sessions.resources` | `{handle}` | 返回 `readiness`、`executable`、`tools`、`skills`、`extensions` 和 `truncated`。只读实际状态。每类最多 64 个名称，未报告时返回 `null`。 |
| `desktop.sessions.send` | `{handle,text}` | 每次原生确认后发送至空闲会话。只收普通文本，最多 4096 UTF-8 字节。返回 `{accepted:true,runId}`。支持的运行时在受理时分配 `runId`。旧版未提供时返回 `null`。`observe` 只表示当前状态，无法证明当前运行由刚才的消息启动。 |
| `desktop.sessions.steer` | `{handle,runId,text}` | 每次原生确认后向指定运行发送引导。返回 `{queued:true,queue:"steer",runId,entryId}`。 |
| `desktop.sessions.followUp` | `{handle,runId,text}` | 每次原生确认后向指定运行排队跟进。返回 `{queued:true,queue:"followUp",runId,entryId}`。 |
| `desktop.sessions.stop` | `{handle,runId}` | 原生确认后，运行时在同一把锁内核对主会话运行 ID 并发出停止信号，保留等待队列。返回 `{requested:true,runId}`。运行已切换、已结束、属于独立工具调用或运行时缺少 `stop_run_if_current` 时拒绝。以结算事件或新的状态为准。 |
| `desktop.events.subscribe` | `{handle,after?}` | 返回 `{subscription,cursor}`。缺省从当前游标开始。仅转发主会话的 `agent_start`、`agent_end`、`agent_settled`，不含文本、工具参数或结果。 |
| `desktop.events.compaction` | `{handle,after?}` | 订阅主会话上下文压缩进度，返回 `{subscription,cursor}`。事件只含 `kind:compaction_progress`、`active`、游标和运行标识。 |
| `desktop.events.turns` | `{handle,after?}` | 订阅 `turn_start`、`turn_end`。结束时 `pendingMessages` 为待处理数量或 `null`。 |
| `desktop.events.assistant` | `{handle,after?}` | 另行授权且每次原生确认后订阅助手 `text_delta`。指定游标时可能回放历史正文。每帧最多 8192 个 UTF-8 字节，带 `truncated`、`messageId` 和 `contentIndex`。不投递推理、工具参数、用户输入或消息快照。 |
| `desktop.events.tools` | `{handle,after?}` | 订阅 `tool_execution_start`、`tool_execution_end`，只提供名称、工具调用 ID 和结束时的错误标志。不可用字段为 `null`。此处的 `toolCallId` 不能用于取消面板直接调用。 |
| `desktop.events.unsubscribe` | `{subscription}` | 取消本面板的订阅，返回 `{removed}`。 |

引导和跟进分别授权，文本限制同 `send`。通过 `desktop.capabilities.get` 的 `session.queue` 查看支持情况。仅 `queue_prompt_if_current` 可用时接受请求。排队回执表示原生层已受理，未保证模型一定收到。引导在下一个可接收引导的边界交付，跟进在当前回答结束后尝试交付。若当前运行尝试提前结束，未交付的消息随之失效，不会在后续运行中自动发送。普通用户队列仍按原规则保留。

插件如需停止自己发送的消息，请保存 `send` 原始回执中的 `runId`，并与同一个 `handle` 一起传给 `stop`。如果 `runId` 为 `null`，请让用户在会话中手动停止。公开版 rpi 1.4.0 仍支持发送和状态查询，插件按 ID 停止需要升级运行时。取消独立工具调用请使用 `desktop.tools.cancel`。

经目录关联、打开或恢复受限会话时，桌面会从节点保存的资源配置恢复工具策略。受限会话及其分支不能通过插件替换资源。

会话控制权由当前节点统一核验。宿主在提示用户之前取得一次性写请求凭证，节点在受理执行时再次检查。凭证只用于本次会话写入，最长等待审批 240 秒。控制租约最长 300 秒，节点重启后失效。凭证和租约不会交给插件，也不会通过公共 HTTP 或共享客户端开放。旧版 ParaPi 节点缺少私有控制接口时，插件写入会被拒绝。原生 rpi 的能力协商保持独立。

在会话操作或状态窗口可查看当前控制插件并收回执行权。同一节点上其他已授权客户端的人工写入也会收回插件控制权。只读查询不抢占。手动发送、操作消息队列、停止、切换会话、关闭面板或撤权也会使旧控制权失效。失效后原句柄需重新申请或显式释放控制权才能再次写入。已由节点接受的操作仍需单独停止。没有持有者时，原有插件仍按逐次确认规则提交操作。

每个面板最多保留 8 个会话句柄及 8 个订阅。切换会话、项目、节点，关闭面板或撤权后，旧句柄及订阅失效。已由节点接受的消息仍可能执行。取消订阅不会停止会话。写请求超时或未收到回包时，先查看会话，避免重复执行。

下面的面板只关联用户选中的会话并监听运行状态。先在 `actions` 声明需要的权限。

```json
{
  "bind": {"capability":"desktop.sessions.open","localOnly":true},
  "status": {"capability":"desktop.sessions.observe","localOnly":true},
  "watch": {"capability":"desktop.events.subscribe","localOnly":true},
  "unwatch": {"capability":"desktop.events.unsubscribe","localOnly":true}
}
```

```js
async function watchSelected(work, onChange) {
  const {handle} = await work.call('bind');
  const initial = await work.call('status', {handle});
  onChange(initial);
  const off = work.onEvent(message => {
    if (message.type === 'hostState' && message.field === 'sessionEvent' &&
        message.value.handle === handle) onChange(message.value.event);
  });
  try {
    const {subscription} = await work.call('watch', {handle, after: initial.cursor});
    return () => { off(); return work.call('unwatch', {subscription}); };
  } catch (error) {
    off();
    throw error;
  }
}
```

事件位于 `hostState` 的 `sessionEvent` 字段。`value` 包含 `subscription`、`handle`、`event`。普通事件含 `kind`、`cursor`、`runId`。同一会话断线后可通过 `after` 从最后已处理的游标继续。收到 `kind: "reset"` 或游标失效时，释放旧订阅，重新读取状态后订阅。事件可能在订阅响应前到达，先注册监听器。

### 挂载和清理

`work.scope()` 创建一个独立的客户端作用域。`scope.effect(signal => disposer)` 注册同步初始化和清理。`scope.child()` 的生命周期跟随父级。`scope.dispose()` 中止信号，按注册的逆序释放监听器、子作用域和订阅，可以重复调用。`scope.call()` 在释放后丢弃迟到的响应。已经交给宿主的写操作仍可能完成。关闭面板后宿主也会释放挂载。每次注册事件监听器都可独立释放，即使共用同一个回调。派发期间新增的监听器从下一条事件起生效。

`scope.subscribe` 的前两个参数是订阅和取消订阅的动作 ID。每个事件类别分别授权。宿主只投递主会话事件。SDK 按句柄和订阅 ID 匹配，最多暂存 64 条先于回执到达的通知。收到 `reset` 时，旧流结束，应重新读取快照，再用新游标订阅。四个类别共用 8 个订阅名额。请求并发已满时，SDK 会在有空位后发送待处理的退订请求，普通调用仍立即返回超限错误。

```js
const scope = work.scope();
const {handle} = await scope.call('bind');
const {cursor} = await scope.call('status', {handle});
const turns = await scope.subscribe('turns', 'unwatch', {handle, after:cursor}, event => {
  if (event.kind === 'turn_end') console.log(event.pendingMessages);
});
// 页面切换时可先 turns.dispose()，或统一执行 scope.dispose()
```

此例另需声明 `"turns":{"capability":"desktop.events.turns","localOnly":true}`。工具及回合事件都不带消息正文、参数、完整结果和错误原文。解绑会话时可在作用域外调用已授权的 `desktop.sessions.release` 动作。

## 直接调用本机会话工具

会话句柄来自 `desktop.sessions.open` 或 `desktop.sessions.create`。以下示例沿用前面的 `bind` 动作，再向 `actions` 添加以下动作。调用动作的 ID 必须等于工具名，每个工具各声明一次。宿主按插件包摘要和能力授权，增加工具会改变包摘要。每次执行还需要用户在原生窗口核对工具名称和参数并确认。工具遵循本机会话自身的访问权限，某些工具可访问项目外文件、联网或启动进程。

```json
{
  "catalog": {"capability":"desktop.tools.list","localOnly":true},
  "read": {"capability":"desktop.tools.call","localOnly":true},
  "receipt": {"capability":"desktop.tools.status","localOnly":true},
  "cancel": {"capability":"desktop.tools.cancel","localOnly":true}
}
```

| 能力 | 参数 | 结果与限制 |
| --- | --- | --- |
| `desktop.tools.list` | `{handle}` | 需同时授权 `desktop.tools.call`。返回 `{supported,generation,tools,truncated}`。只列出面板声明且当前会话启用的工具，包含 `name`、`description`、`parameters` 和 `schemaId`。旧版 rpi 返回 `supported:false`、空列表且无 `generation`。 |
| `desktop.tools.call` | `{handle,generation,schemaId,arguments,requestId?}` | 从目录原样带回代次和结构标识。`arguments` 是最多 8192 字节的 JSON 对象。返回 `{callId}` 表示已提交，执行结果另行通知。每面板最多 8 个未完成调用，每会话同一时间只能执行一项操作。 |
| `desktop.tools.status` | `{handle,callId}` 或 `{handle,requestId}` | 独立授权，另需 `desktop.tools.call`。只读本面板在当前会话句柄下的回执。返回 `state`，命中时带 `callId`，结束时带 `result`。 |
| `desktop.tools.cancel` | `{handle,callId}` | 只请求取消本面板同一句柄的调用，返回 `{requested}`。以最终结果为准。 |

先监听 `toolResult` 再提交调用，结果可能先于回执到达。按 `handle` 和 `result.callId` 关联，输出只含最多 8192 字节的文本。省略图片或超长文本时 `truncated` 为真。工具执行不会启动模型或向对话添加消息。

```js
const {handle} = await work.call('bind');
const catalog = await work.call('catalog', {handle});
const read = catalog.tools.find(tool => tool.name === 'read');
if (!catalog.supported || !read) throw new Error('当前会话无法调用 read');
const off = work.onEvent(({type, field, value}) => {
  if (type === 'hostState' && field === 'toolResult' && value.handle === handle) {
    console.log(value.result.callId, value.result);
  }
});
const requestId = crypto.randomUUID();
const input = {handle, requestId, generation:catalog.generation,
  schemaId:read.schemaId, arguments:{path:'README.md'}};
try {
  const {callId} = await work.call('read', input);
  console.log(callId);
} catch (error) {
  // 回执丢失时使用提交前保存的 requestId 查询，避免再次执行。
  const receipt = await work.call('receipt', {handle, requestId});
  if (receipt.state === 'notFound') throw error;
  console.log(receipt);
}
// 用户取消时调用 await work.call('cancel', {handle, callId})
// 面板结束监听时调用 off()
```

调用超出 180 秒时宿主会尝试取消。`cancelled:true` 表示取消已生效，`unknown:true` 表示结果无法确认。撤权、切换会话或关闭面板后宿主丢弃过期结果并尝试取消。已经产生的副作用可能保留，请核实后再决定是否重试。公开版 rpi 1.4.0 缺少这组 RPC，使用时以 `supported` 为准。

### 回执恢复与重复请求

每次新操作使用新的小写连字符 UUID 作为 `requestId`。同一面板挂载和导航内，重复提交同一 ID、会话句柄、工具、代次、结构和参数时，宿主返回原 `callId`，不会重新审批、执行或重放事件。对象键顺序不影响匹配。请求 ID 相同而内容不同会报错。未带 `requestId` 的旧调用仍可通过 `callId` 查询，但重复提交会发起新调用。

`pending` 表示还在等待。`completed` 和 `failed` 分别表示已返回成功或错误结果。`cancelled` 表示已取消。`unknown` 表示执行结果无法确认，该 ID 仍受去重保护。再次查询时，支持 `get_session_tool_call` 的原生运行时允许宿主在同一连接代次核对已记录的原始 `callId`。宿主只读结果，不会重新执行工具。原生连接保留最近 32 项结果，最多接收 4096 个不同调用 ID，已受理的 ID 即使结果被淘汰也不能再次执行。连接重建后不能查询上个连接的结果。`notFound` 可能表示记录已失效，不能据此推断操作从未执行。

每次挂载最多保留 128 条带键回执，达到上限后拒绝新键，仍可查旧键。未带键的调用另保留最近 32 条，优先移除最早的已结束记录。切换导航、面板关闭、撤权或宿主退出后无法恢复。不要在新面板自动重试旧操作。以上状态指宿主收到的最终结果，无法撤销已发生的外部操作。

## 面板内部的模块、服务和资源

[会话阅读器示例](../../../../examples/work-plugin-session-reader/README.md) 使用真实 SDK 打包。`work.scope()` 创建独立服务和事件空间。`scope.child()` 与父级共享空间，`scope.child({isolated:true})` 创建隔离空间。宿主授权始终由面板端口校验。下列 API 仅组合该文档内已打包的代码，不会导入其他归档、读取宿主文件或执行远程脚本。

### 服务和版本

`provide(name,value)` 注册唯一服务，返回撤销函数。`get(name)` 读取可选服务。`inject(names,setup)` 等待所有必需服务就绪后建立子作用域，其中任何一项撤销时销毁子作用域，再注册时重新建立。初始化应同步完成，可返回清理函数。异步工作监听 `signal` 并在释放时停止。

```js
const scope = work.scope();
const remove = scope.modules.define({
  name:'totals', version:'1', requires:['counter'],
  setup(ctx, config) {
    const counter = ctx.get('counter');
    ctx.on('refresh', () => counter(config.label));
  }
});
const stop = scope.modules.activate('totals', '1', {label:'sessions'});
const withdraw = scope.provide('counter', label => console.log(label));
scope.emit('refresh');
console.log(scope.modules.list());
withdraw();
stop();
remove();
```

每个作用域管理自己的 `modules`。同名同版本不能重复定义。激活另一版本会先释放旧实例。旧版 `stop` 无法关闭新版。目录只返回名称、版本列表、选中版本和运行状态，配置不进目录。配置持久化需另行授权 `desktop.storage.*`。

### 本地事件

`on` 返回移除函数。`emit` 同步广播。`bail` 同步短路，`serial` 顺序等待异步监听器，二者都在遇到首个非 `null`、非 `undefined`、非 `false` 的结果时结束。`waterfall(name,input,last)` 把 `(input,next)` 传给每个监听器，调用一次 `next()` 才进入下一层，最内层执行 `last(input)`。本地事件没有宿主权限，也不能更改原生审批结果。

### 组件槽位

`scope.slots.declare(name,mode)` 声明唯一拥有者。其他组件通过 `slots.inject(name,ctx => …)` 等待声明，再用 `ctx.slots.register(name,entry)` 挂载。拥有者释放后相关子作用域和后代一起释放，重新声明后自动重挂。`slots.render(name,props,options)` 返回渲染器提供的值，调用方负责放入页面。未命中时返回 `options.fallback`。

| 模式 | 选择和组合 |
| --- | --- |
| `single` | 按 `priority` 从小到大，优先级相同时先注册者胜出 |
| `list` | 每个 `id` 选优先项，按 `order` 和注册顺序输出数组。`options.only` 可选择一项 |
| `keyed` | 精确匹配 `options.entryKey`，匹配项按优先级选择 |
| `chain` | 按优先级执行 `select(props)`，首个非空匹配值传入 `render(props,{matched})` |
| `hoc` | 同一 `id` 的精确键覆盖通配项。按 `order`、`priority`、注册顺序从外到内组合，`render(props,{children})` 可调用一次 `children()` |

以上是面板内部的客户端规则。跨归档使用 [v2 声明式槽位](../../../../docs/guides/work-plugin-spec.zh-CN.md#子槽位与可复用组件)，保留既有的高优先级数值优先规则。

### 资源流

`resources.register({protocol,open})` 注册唯一提供方。`open(address,{signal})` 返回异步迭代器，产出 `{ok:true,value}` 或 `{ok:false,failure}`。资源地址使用 `workrpi-resource://<协议名>/<路径>`。例如 `workrpi-resource://note/item` 由 `note` 提供方处理。其他地址方案返回 `none`。地址是面板内的键，不触发网络请求。

`resources.source(address)` 返回稳定的读取对象。`getSnapshot()` 只读取，`subscribe(listener)` 开始持有并返回释放函数。`resources.pin(address,signal)` 持有到信号中止。相同地址共享一条流，最后一个持有者释放时中止读取并清空值。状态有 `none`、`loading`、`live`、`failed`。失败时保留上次成功值。提供方撤销时回到 `none`，旧流迟到的帧会被丢弃。重新注册后有持有者的地址会自动重开。提供方应响应中止信号。读取对象只在当前作用域内按地址缓存，释放作用域时清空。共享的流记录在最后一个持有者释放时删除。只需暂时持有的地址可用 `pin`，它不缓存读取对象。

## 本机 Git 工作树

以下每项均需独立授权、项目面板和 `localOnly:true`。宿主验证本地项目根目录、归档摘要、Git 共同目录、基准提交和分支。每个归档在每个项目最多 16 个持久工作树。目录位于仓库旁的 `workrpi-<UUID>`，分支为 `workrpi/<UUID>`。更新插件后新归档不能接管旧工作树。用户仍可用 Git 管理保留的分支和目录。请只对信任的 Git 仓库启用这些能力。

| 能力 | 输入 | 返回与限制 |
|---|---|---|
| `desktop.workspaces.create` | `{base?}` | 确认后从完整提交 ID 或当前 HEAD 创建，返回 `{workspace,base,branch}` |
| `desktop.workspaces.list` | `{}` | 返回本归档在当前项目的 `{workspaces:[{workspace,present}]}` |
| `desktop.workspaces.inspect` | `{workspace}` | 返回 `{base,head,projectHead,clean,bound,canFastForward}`，快进关系不保证工作区干净 |
| `desktop.workspaces.diff` | `{workspace,offset?}` | 确认后对比基准提交和当前文件，包含未忽略的新文件。临时索引保留原暂存区，涉及受限路径时拒绝。返回 `{content,nextOffset,sha256,projectHead}`，每页最多 8192 字节，完整差异最多 1 MiB |
| `desktop.workspaces.session` | `{workspace,tools}` | 确认后在该工作树注册本机项目并创建受限会话，`tools` 为 `none`、`read` 或 `edit`，返回 `{handle}`。后续 `desktop.sessions.*` 仍需各自的授权，宿主重新校验工作树和会话归属 |
| `desktop.workspaces.apply` | `{workspace,expectedHead,sha256}` | 确认后校验项目提交、干净状态和完整差异摘要，先运行 `git apply --check --index`。成功返回 `{applied:true,sha256}`，保留未提交的项目修改 |
| `desktop.workspaces.merge` | `{workspace,expectedHead,commit}` | `commit` 对应工作树当前提交。用户确认后只在两端干净且可以快进时合并，返回 `{merged:true,head}`。分叉时由用户处理冲突 |
| `desktop.workspaces.remove` | `{workspace}` | 确认后移除干净目录或回收已不存在的目录记录，返回 `{removed:true,branch}`。拒绝未归档的关联会话、未提交修改、未跟踪或忽略的文件。保留分支、提交和用户历史 |

例如，面板可声明动作 `make`、`bindTree`、`inspectTree`、`diffTree` 和 `applyTree`，分别绑定创建、关联会话、检查、差异和应用能力。

```js
const {workspace} = await panel.call('make', {})
const {handle} = await panel.call('bindTree', {workspace, tools:'edit'})
// 通过已授权的会话动作进行修改，等待执行结束后再读取差异。
const {projectHead} = await panel.call('inspectTree', {workspace})
const page = await panel.call('diffTree', {workspace})
// 展示完整差异，分页时核对所有页的 sha256 和 projectHead。
if (page.content && page.nextOffset === null && page.projectHead === projectHead && await review(page.content)) {
  await panel.call('applyTree', {workspace, expectedHead:projectHead, sha256:page.sha256})
}
```

## 缩小面板动作授权范围

schema 2 插件可在 `plugin.json` 声明 `limits`。每个列表最多 32 项。缺省字段沿用原动作的边界，空列表拒绝该类请求。范围清单只缩小已授予的动作，不增加授权。安装、更新和查看权限时会显示这些约束。变更归档摘要后必须重新授权。

```json
{
  "limits": {
    "readRoots": ["src", "docs"],
    "writeRoots": ["docs"],
    "domains": ["api.example.org"],
    "directTools": ["read"],
    "models": [{"provider": "local", "id": "review"}],
    "commands": ["git"]
  }
}
```

- `readRoots`、`writeRoots` 使用项目相对路径，按完整路径段匹配。限制直接读取时，拒绝无法限定到目录的整个仓库状态和工作树差异。限制直接写入时，拒绝跨目录的工作树应用和合并。
- `domains` 使用准确的小写 HTTPS 主机名。网络 GET 和凭据接口均禁止指定端口、重定向和私网地址，解析后固定公网地址。凭据操作必须显式声明非空域名列表。
- `directTools` 限制面板直接调用的工具和列举结果。`models` 限制面板直接选择的供应商和模型组合。`commands` 限制可发起的项目测试套件。会话中的模型自主调用工具仍受会话资源与原生审批约束。项目命令、原生扩展可以有独立文件和网络访问能力，目录列表只约束直接文件动作。

### 系统凭据库

以下三项是独立的本机项目面板权限，每次调用时均需用户确认。参数统一为 `{alias,url}`。`alias` 遵循插件 ID 字符规则，`url` 是不含查询字符串的完整 HTTPS 端点。凭据按插件归档摘要、项目、根目录、别名和完整端点隔离。换路径不能使用旧凭据。

| 能力 | 行为 |
|---|---|
| `desktop.secrets.request` | 原生文件选择器由用户选取只含 Bearer 令牌的常规文件，单行可打印 ASCII，最多 4096 字节。将令牌存入系统凭据库，返回 `{stored:true}` |
| `desktop.secrets.use` | 宿主将令牌放入授权头，向已确认端点发送 GET。仅返回 `{status}`，不传递响应正文、令牌或请求头 |
| `desktop.secrets.revoke` | 删除指定凭据，返回 `{revoked:true}`。条目已不存在也视为成功 |

凭据库不可用时直接拒绝。用户撤销插件授权后不能再访问原凭据。需要彻底清除时请先使用 `revoke`，或在系统凭据库中移除服务 `com.pirust.workrpi.plugin-bearer.v1` 下的相关条目。插件无法指定密钥文件路径，请勿在 URL、日志或面板参数中写入令牌。

## 无工具模型流

在本机项目面板声明 `desktop.models.list`、`desktop.models.stream`、`desktop.models.read` 和 `desktop.models.cancel`，每个动作都需 `localOnly:true`。模型服务读取节点保存的供应商定义，支持 OpenAI Chat Completions、OpenAI Responses 和 Anthropic Messages 的 SSE 文本增量。它不拼接会话历史、工具或项目文件。依赖原生 OAuth、订阅登录或专属模型请求头的供应商请使用已有会话能力。

```js
const {models, revision} = await panel.call('catalog')
if (models.length) {
  const request = {model:models[0], revision, prompt:'Summarize this paragraph.',
                   maxOutputTokens:256, maxTotalTokens:1024, maxCostMicros:5000}
  const actions = {stream:'generate', read:'readStream', cancel:'cancelStream'}
  for await (const {delta, usage} of streamText(panel, actions, request)) {
    output.textContent += delta
    if (usage) showUsage(usage)
  }
}
```

`streamText(panel, actions, request, signal)` 可接收可选的 `AbortSignal`。中止时 SDK 会请求取消已打开的流，丢弃迟到的帧。

`catalog` 返回 `{models,revision,truncated}`。用户逐次核对模型、请求正文、Token 预算和费用限制。配置版本改变时拒绝发起请求。`generate` 返回 `{stream}`，仅限本次挂载使用。`readStream` 接收 `{stream,offset}`，首个字节偏移为 0，后续使用响应中的 `offset`。`cancelStream` 接收 `{stream}`。终帧、提前退出、导航变化、撤权或关闭面板后释放。单面板最多四条流，超过十秒未读取会取消上游请求。代理节点不对共享访问者开放此接口。

每次最多输入 8192 字节、请求输出 8192 Token、总预算 128000 Token。预检将提示词 UTF-8 长度加 256 作为输入估算，再加请求输出上限。`maxCostMicros` 可选，单位为百万分之一美元。填写时要求模型配置含按百万 Token 计价的 `cost.input` 和 `cost.output`。宿主按预算范围内的高价组合预检，向供应商传递输出上限，并按其返回的 Token 数据核对。缺少用量数据时 `usage` 为 `null`，没有价格时 `costMicros` 为 `null`。实际收费由供应商决定，预算检查不能撤回已经产生的费用。

## 项目文件和 Git 事件

`desktop.events.files` 接收 `{directory}`，只监听本机项目内的普通目录，空字符串代表根目录。`limits.readRoots` 同样限制监听范围。宿主过滤路径穿越、符号链接、私有目录和敏感文件名。`desktop.events.git` 接收 `{}`，每两秒核对 Git 分支、HEAD 和工作区状态摘要。有读取目录限制时，不能订阅整个仓库的 Git 状态。

两个动作各自授权并返回 `{subscription}`，与会话订阅共享面板的八个名额。`projectEvent` 含有 `{subscription,event}`。文件事件只有 `kind:'files'`、`change` 和相对路径数组 `paths`，不包含文件内容。Git 事件含有 `kind:'git'`、`head`、`branch`、`dirty` 和状态摘要 `revision`。通知可能被系统合并，`kind:'reset'` 表示应重新查询。用 `desktop.events.unsubscribe` 退订。导航变化、面板关闭或撤权会停止投递并释放监听器。

## 项目配置

在 schema 2 的 `plugin.json` 中声明配置。最多 32 项，各自的默认值必须符合类型和范围。敏感字段只记录凭据别名和端点，用户通过 `desktop.secrets.*` 操作实际凭据。

```json
{
  "limits": {"domains":["api.example.org"]},
  "configuration": {
    "enabled": {"type":"toggle","label":"启用","default":true},
    "depth": {"type":"integer","label":"深度","min":1,"max":8,"default":2},
    "format": {"type":"choice","label":"格式","options":["text","json"],"default":"text"},
    "title": {"type":"text","label":"名称","maxBytes":64,"default":""},
    "service": {"type":"secret","label":"服务凭据","alias":"service","url":"https://api.example.org/ping"}
  }
}
```

`desktop.config.schema` 返回 `{fields}`。`desktop.config.get` 返回应用默认值后的 `{values,revision}`。两个动作均传入 `{}`。`desktop.config.set` 接收 `{revision,values}`，确认后原子修改指定字段。未声明字段、敏感字段、类型不符和版本冲突均拒绝。`desktop.config.reset` 接收 `{revision}`，确认后恢复默认值，保留系统凭据。写操作均返回新的 `{revision}`。该配置与设备上的 `settings.sections` 和自由格式的 `desktop.state.*` 分开存储。

## 会话资源目录与版本切换

项目面板使用以下独立的 `localOnly:true` 授权。所有操作只接受面板持有的 `handle`。资源条目包含 `kind`、`scope`、`name`、`version` 和 `sha256`，不包含本机文件路径或原生配置指令。

- `desktop.resources.list` 返回 `{resources,revision,readiness,truncated}`。每行包含已安装且校验通过的 `resource` 和当前会话是否已选中它的 `active` 标志。最多 128 项。
- `desktop.resources.resolve` 另接收 `dependencies` 数组，每项指定 `kind`、`name`、SemVer 范围 `version` 及可选 `sha256`。要求每项唯一匹配，返回 `{resources}`，缺失或有歧义时拒绝。
- `desktop.resources.apply` 另接收 `expectedRevision` 和完整的 `resources` 数组，恰好一个主包，最多 16 项。用户确认后切换到目录中的精确版本，保留会话的工具策略和补充指令。更换主包时清除旧包专属指令。切换会话资源可加载原生代码。仅对已关联、空闲且可执行的会话开放，拒绝插件创建的受限句柄。返回 `{applied:true,revision}`，不确定时重新读取目录并查看原生资源配置。旧运行时缺少可验证的配置时拒绝写入。

## 工作区和会话扩展点

[项目笔记示例](../../../../examples/work-plugin-workspace/README.md)覆盖下列 schema 2 插槽。交互文档在 `panels/component.json` 中的面板 ID 和槽位必须与 `plugin.json` 的 UI 贡献完全相同。每个可见面板独立持有导航绑定、句柄和订阅。新面板均沿用原生审批和失效检查。浏览器操作与项目子入口仍由右侧检查器管理。

| 插槽 | 使用方式 |
|---|---|
| `workspace.center.tabs` | 中央主视图页签。「对话」返回原会话 |
| `workspace.editor.tabs` | 文件检查器的编辑器页签。「文件」返回源文件视图 |
| `workspace.bottom.panels` | 工作区下方的可收起面板 |
| `command.palette` | 注册带 `action` 的可搜索命令，按项目和会话作用域筛选 |
| `composer.commands` | 注册打开面板、打开设置或执行回调的 `/` 命令。`runCommand` 需要独立授权 `desktop.takeSlashCommand`，面板就绪后用 `work.call` 一次读取命令和参数。参见[命令示例](../../../../examples/work-plugin-commands/plugin.json)。 |
| `command.shortcuts` | `title` 使用 `mod-shift-j` 等格式，`text` 用于搜索结果标题。`mod` 在 macOS 为 Cmd，其他平台为 Ctrl。内置命令优先，重复快捷键不触发。输入法组合期间或持续按住时不触发 |
| `context.menu` | 消息上下文菜单，使用 `scope:session`，可用 `copyMessage` 复制选中消息 |
| `conversation.message.renderer` | 仅会话，按可选的 `tool` 值 `user` 或 `assistant` 匹配正文 |
| `conversation.tool.renderer` | 仅会话，按工具名匹配已结束的工具输出 |
| `conversation.input.activity` | 当前输入框有草稿时显示 |
| `conversation.header.actions` | 标题栏操作，需声明 `action` |
| `conversation.statusbar`、`statusbar.items` | 分别显示在当前会话的输入区下方和工作区底部 |
| `notification.provider` | 在工作台短时通知旁显示插件操作，通知文本不会传给插件 |

渲染器在原始内容旁添加带插件来源标注的原生卡片，不替换审批信息或消息原文。`text` 可包含 `{{text}}`、`{{kind}}` 以及 `{{json.total}}` 这样的顶层 JSON 标量。模板不执行代码，不递归展开，不把原文发给 WebView。缺少指定字段或输出超过限制时隐藏卡片。单个替换值最多 2048 字节，卡片最多 4096 字节。

当 `text` 整体为 `{{table.rows}}` 时，宿主将 `rows` 中字段一致的对象数组画成表格，最多 12 行、6 列。`{{bars.counts}}` 将 `counts` 中的非负数值按最大值绘制成横向条形图，最多 12 项。两种模板都只接受不超过 32 KiB 的 JSON。可在卡片上声明静态的 `openPanel` 操作。按钮的目标来自已校验清单，输出内容无法改写动作或参数。
