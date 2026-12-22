# 桌面后台插件

桌面端使用独立的 QuickJS 子进程运行插件。`background/main.js` 负责设备级服务和事件，`background/project.js` 在用户选择的本机项目中运行。两个入口使用不同进程，都没有 Node.js、DOM、文件系统、网络和原生 RPC 的直接访问权。项目脚本通过经过授权的 `ctx` 调用宿主。关闭面板后脚本可以继续运行，退出桌面会结束这些进程。

## 声明与授权

在 `plugin.json` 的 schema 2 清单中加入以下字段。纯后台插件可以省略 `contributions`。脚本必须是不超过 256 KiB 的非空 UTF-8 单文件，外部模块需提前打包。

```json
{
  "background": {
    "activation": "onDemand",
    "permissions": ["background.run", "background.services.provide", "background.connect.example.monitor"]
  }
}
```

`background.run` 必填。安装和更新都要核对完整清单，CLI 每项使用一个 `--grant-background`，面板能力仍用 `--grant-panel`。旧授权不会授予脚本权限。开发目录的无授权自动重载不接受后台脚本。启用前重新读取 TAR，验证摘要、清单及当前授权。停用、撤权、卸载或重装会使旧实例失效。不要依赖清理回调完成必要的保存。

`startup` 随桌面启动，在异常退出后以 2 到 64 秒退避重试。`onDemand` 由面板请求、服务发现或调用激活，没有定时器且空闲 60 秒后回收。显式停止会保持到重新启动脚本或退出桌面。无关插件安装或更新时保留当前插件的进程、计时器、工具注册和内存。发生停用后立即重新启用时，即使归档相同也会启动新实例。旧面板仍按原来的注册表代次失效。

## 设备脚本接口

查看 [后台类型声明](background.d.ts) 和 [两个可构建的示例](../../../../examples/work-plugin-workers/README.md)。设备级回调可以直接返回 JSON，也可以返回在当前调用内完成的 Promise。不要在设备级回调等待下一个计时器或下一条消息，需要异步等待时请使用项目入口。服务提供者应验证业务输入。未处理的异常会结束当前进程。

| API | 行为 |
|---|---|
| `work.on('activate', fn)` | 脚本加载后调用一次 |
| `work.on('deactivate', fn)`、`work.on('dispose', fn)` | 有序停止、重载或空闲回收时依次调用。可注销、取消订阅和写日志 |
| `work.on('message', fn)` | 处理本插件面板传入的 JSON，返回 JSON |
| `work.log(text)` | 单条最多 1024 字节，保留最近 64 条。避免写入敏感数据 |
| `work.after(ms, fn)`、`work.cancel(id)` | 一次性计时器，100 毫秒至 24 小时，最多 64 个，不跨重启 |
| `work.services.register(name, version, fn)` | 使用 `background.services.provide`，返回注销函数。回调收到输入和真实调用者 ID |
| `work.services.discover(provider)` | 使用 `background.services.call`，返回服务名到版本的映射 |
| `work.services.call(provider, name, version, input)` | 使用 `background.services.call`，精确匹配 SemVer 字符串。拒绝循环和超过四层的调用 |
| `work.events.subscribe(provider, name, fn)` | 使用 `background.events.subscribe`，返回退订函数。回调收到事件和发布者 ID |
| `work.events.publish(name, input)` | 使用 `background.events.publish`，返回排入队列的数量。仅向活动订阅者投递，不保证持久交付 |

注册服务时可传第四个参数，例如 `{input:'object',fields:{a:'number',b:'number'},output:'number'}`。宿主在分发前验证参数、交付前验证结果。类型可用 `json`、`null`、`number`、`boolean`、`string`、`array`、`object`，默认 `json`。`fields` 只适用于对象，要求字段集合完全一致，最多 32 项。

跨插件通信要求双方分别声明并获准 `background.connect.<对方插件ID>`，还要分别获准对应操作。服务和事件名按插件 ID 格式验证，每个后台最多 32 个服务和 32 个订阅。宿主限制每个调用链为 3 秒、64 次后台操作或事件投递，单个 QuickJS 堆为 16 MiB，脚本向宿主发出的请求最多 32 KiB。超时后不要自动重试有副作用的请求。

## 持久事件与离线接收

[后台计数器示例](../../../../examples/work-plugin-workers/README.md)演示跨重启保存、读取和确认快照。

`work.events.publish` 继续只投递给在线订阅者。需要跨桌面重启投递时，发送方单独申请 `background.events.enqueue`，接收方申请 `background.events.receive`，双方仍需显式声明并获准 `background.connect.<对方插件ID>`。这组接口运行在设备入口，项目脚本不继承设备级权限。

```js
// 发布方 example.source
const {id} = work.events.enqueue('example.monitor', 'changed', {count: 7})
```

```js
// 接收方 example.monitor，可在 activate 或计时器中拉取
const event = work.events.receive('example.source', 'changed')
if (event) {
  await processOnce(event.id, event.input)
  work.events.ack(event.provider, event.name, event.id)
}
```

`enqueue` 成功表示事件已写入本机磁盘。按需加载的接收方无需启动，下一次运行可主动拉取。每个方向最多 256 条、合计 1 MiB，单条内容最多 8192 字节。空间不足时拒绝新消息。`receive` 按主题返回最早的未确认事件，队列为空返回 `null`。`ack` 首次成功返回 `true`。收到事件后先按 `id` 做幂等处理，再确认。撤权、停用、卸载或重装任一端都会使原信箱失效。旧信箱不会自动迁入新版本。事件内容以本机 JSON 文件保存，不要用于传递密钥。

## 项目后台脚本

[无需面板的示例](../../../../examples/work-plugin-project-watch/README.md)使用 `activation:"project"`，只需 `background/project.js`。如果同时需要设备服务，可保持 `startup` 或 `onDemand`，提供 `background/main.js` 并增加项目入口。设备级脚本不会获得项目句柄。

1. 在 `background.permissions` 中保留 `background.run`，另按操作声明 `background.host.*`。例如 `background.host.state.get` 只允许项目脚本读取插件状态，`desktop.state.get` 则只授权面板。CLI 对每个后台授权使用一次 `--grant-background`。授权列表需与归档完全一致。
2. 在本机项目中打开已安装插件列表，点击「启动项目后台」。用户确认项目和操作范围后，脚本可以使用下列接口。发送消息、调用工具、使用模型、写文件和访问网络等操作仍需逐次原生审批。用户可随时在插件列表中停止。
3. 交互插件也可通过 `scope:project` 的面板申请 `desktop.runtime.bindProject`、`desktop.runtime.unbindProject`、`desktop.runtime.projectStatus`，均要求 `localOnly:true` 和空参数 `{}`。分别返回 `{bound:true}`、`{released}` 和 `{bound,logs}`。日志最多保留 64 行，不要写入敏感内容。
4. 每个窗口内同一插件只能持有一个项目实例。关闭面板不影响它，切换会话、项目、节点或关闭窗口会解除绑定。已被节点接受的操作可能仍然执行，超时时请先查询状态。后台未处理的异常会终止本次绑定，用户可手动重启，避免重放有副作用的操作。

```js
work.on('activate', async ctx => {
  const {handle} = await ctx.sessions.create({tools:'read'})
  try {
    const state = await ctx.sessions.observe({handle})
    ctx.log(state.activity || 'idle')
  } finally {
    await ctx.sessions.release({handle})
  }
})
```

此例需要 `background.run`、`background.host.sessions.create`、`background.host.sessions.observe` 和 `background.host.sessions.release`。`ctx.capabilities` 列出授予本入口的动作名，`ctx.call('desktop.state.get', {key:'position'})` 与 `ctx.state.get({key:'position'})` 等价。参数和结果沿用[桌面 API](README.md)，项目脚本只暴露已授权方法。可用命名空间包括 `sessions`、`tools`、`models`、`files`、`git`、`network`、`resources`、`workspaces`、`state`、`config`、`checkpoints`、`jobs`、`tasks`、`agent`、`secrets` 和 `events`。不支持浏览器、任意节点命令、界面控制和 `sessions.open`，关联会话需使用 `list` 和 `attach` 取得本次绑定的句柄。

- `ctx.tools.call(name,args)` 必须显式声明 `limits.directTools`，参数内容在确认前再次校验。`ctx.onEvent(fn)` 接收 `toolResult`、`sessionEvent` 和 `projectEvent`；请先注册监听，再发起操作。返回注销函数。订阅、查询结果和取消都需要对应的独立授权。
- `ctx.models.streamText(input)` 依赖 `models.stream`、`models.read`、`models.cancel` 三项授权。支持 `for await` 逐帧读取，提前退出时尝试取消。目录、域名、模型和命令限制沿用 `limits`。
- `ctx.sleep(ms)` 支持 50 毫秒至 24 小时，最多 64 个待处理计时器。`ctx.signal` 提供 `aborted`、`throwIfAborted()` 和 `abort` 事件。停止时尽力执行 `work.on('dispose', fn)`，停止后拒绝继续提交调用。
- 每个实例最多 8 个待处理请求，按提交顺序执行，支持 `Promise.all`。每秒最多提交 64 个请求，参数最多 16 KiB，单次等待上限 240 秒。等待宿主期间不会阻塞其他插件。每次唤醒限制 4096 个微任务，单次脚本执行仍有时限。纯项目插件可以运行固定测试任务，`kind:'worker'` 的持久步骤需要额外的设备入口。

类型声明见 [project-worker.d.mts](project-worker.d.mts)。项目脚本单独编译并声明 `declare const work: import('./project-worker.mjs').ProjectWorker`，不要与设备入口的全局声明合并。

## 面板调用

含后台脚本的插件可在 `panels/component.json` 声明以下 `localOnly:true` 能力。宿主从当前面板绑定目标，拒绝额外的目标参数。操作只有在本机节点连接中可用，返回时再次核验归档授权和导航。

| 能力 | 参数 | 结果 |
|---|---|---|
| `desktop.runtime.start`、`desktop.runtime.stop`、`desktop.runtime.reload` | `{}` | `null` |
| `desktop.runtime.status` | `{}` | `{running,stopped,failures,services}` |
| `desktop.runtime.logs` | `{}` | 当前后台实例的日志字符串数组 |
| `desktop.runtime.message` | `{input}` | `input` 最多 16 KiB，返回脚本处理结果 |

## 操作系统隔离

进程在读取首个脚本字节前设置以下约束，设置失败时拒绝执行。每个进程只继承 JSON 管道和空环境，QuickJS 不提供任何系统调用绑定。

| 平台 | 额外的内核约束 |
|---|---|
| macOS | 使用系统沙箱默认拒绝，允许系统信息读取和随机设备，禁止普通文件、联网和启动子进程。使用的 `sandbox_init` 已被 Apple 标记弃用，宿主会在不可用时拒绝启动脚本 |
| Linux x86-64 和 arm64 | 启用 `no_new_privs` 和 seccomp 系统调用白名单，禁止创建进程、打开文件和网络套接字 |
| Windows | Job Object 限一个进程、256 MiB 进程内存，并限制桌面、剪贴板和窗口访问。该机制本身不隔离文件系统和网络 |

这些约束适用于独立后台脚本进程。原生动态库仍具有所在进程的系统权限，运行项目测试命令也需要单独核对。

## 持久任务

面板申请 `desktop.jobs.create` 后，可请求执行固定的项目测试套件或后台脚本。运行前宿主逐次展示输入和执行范围。`worker` 任务另需该归档的 `background.run`。脚本每步返回 `{checkpoint}` 或 `{result}` 之一。宿主将检查点写入磁盘，再开始下一步。每次恢复的 `step` 从 0 开始，`attempt` 递增，`id` 保持不变。

```js
work.on('job', ({input, checkpoint}) => {
  const index = checkpoint?.index ?? 0
  const sum = checkpoint?.sum ?? 0
  if (index >= input.length) return {result: sum}
  return {checkpoint: {index: index + 1, sum: sum + input[index]}}
})
```

每个任务一次最多执行 256 步或约 180 秒。输入最多 8192 字节，单步结果和检查点最多 12 KiB。取消会在步骤间生效。固定测试套件接受 `git`、`cargo`、`npm`、`python`，恢复时会从头执行命令。程序退出后没有执行锁的运行中任务会被识别为中断，用户需确认才能继续。已有副作用与检查点写入之间可能发生中断，请为外部操作实现幂等处理。

| 独立面板授权 | 参数 | 返回值 |
|---|---|---|
| `desktop.jobs.create` | `{requestId,task}`，`requestId` 使用 `newRequestId()`，`task` 为 `{kind:'worker',input}` 或 `{kind:'suite',suite}` | `{id,requestId,status,attempt,steps,archived}`。同键同参数返回原回执，同键不同参数拒绝 |
| `desktop.jobs.list` | `{}` | `{jobs}`，每项为任务回执 |
| `desktop.jobs.get` | `{id}` | 回执以及 `task`、`checkpoint`、`result` |
| `desktop.jobs.cancel` | `{id}` | `{requested}`，用 `get` 核对最终状态 |
| `desktop.jobs.resume` | `{id,attempt,task}` | 仅接受最后一次尝试和原始任务定义，允许继续 `paused`、`interrupted`、`failed`、`cancelled`、`timeout` 任务 |
| `desktop.jobs.progress` | `{id}` | 仅返回回执和步骤数，不含任务内容 |
| `desktop.jobs.subscribe` | `{id}` | 返回 `{subscription}`，通过 `projectEvent` 交付 `{kind:'job',job}`。约每 500 毫秒检查一次，只交付有变化的回执。使用 `desktop.events.unsubscribe` 退订 |
| `desktop.jobs.pause` | `{id}` | 仅对运行中的脚本任务生效，返回 `{requested:true}`。在下一步之前暂停，保留最近检查点 |
| `desktop.jobs.retry` | `{id,attempt,task}` | 重新确认后清空检查点和进度，从头开始新一轮，要求原始参数和最新尝试次数 |
| `desktop.jobs.archive` | `{id}` | 将非运行任务标记为归档并返回回执。归档后不再接受恢复或重试 |
| `desktop.jobs.delete` | `{id}` | 删除非运行任务的详细记录，返回 `{deleted:true}`，保留防重回执 |
| `desktop.jobs.prune` | `{keep}` | 按创建顺序保留最近 `keep` 条已完成或归档的详情，其余转为防重回执，返回 `{removed}` |

面板调用要求 `localOnly:true` 和本机项目范围，项目脚本按 `background.host.jobs.*` 逐项申请。按项目、项目根路径、归档摘要隔离。每个范围同时运行一个任务，保留最多 128 条详细记录。第 129 个请求触发回收，优先清理最早创建的已完成或归档记录，尽量降到 96 条。没有可清理记录时拒绝新任务。清理后的详情不再出现在 `get` 和 `list`，旧请求 ID 仍返回原任务标识和压缩回执。防重回执按请求单独保存在磁盘，不随详情过期。任务输入、结果和状态以 JSON 保存，不能用于保存密钥。撤权阻止后续调度与结果交付。仅有 `desktop.tasks.run` 的旧插件不会获得这些权限。

例如，项目脚本可以先订阅任务，再按最新尝试次数恢复暂停的脚本。`task` 需与创建时相同。

```js
async function continueJob(ctx, id, task) {
  const {subscription} = await ctx.jobs.subscribe({id})
  const off = ctx.onEvent(({field, value}) => {
    if (field === 'projectEvent' && value.subscription === subscription && value.event.kind === 'job') {
      const {steps, status} = value.event.job
      ctx.log(`${status} · ${steps}`)
    }
  })
  try {
    const current = await ctx.jobs.progress({id})
    if (current.status === 'paused' && !current.archived) {
      await ctx.jobs.resume({id, attempt: current.attempt, task})
    }
  } finally {
    off()
    await ctx.events.unsubscribe({subscription})
  }
}
```

## 升级后导入旧版项目数据

在本机项目的已安装插件列表点击「导入旧版项目数据」。宿主只列出同一插件 ID、同一登记来源的连续升级记录，最多回溯 16 次。手动导入的本地 TAR 没有发布者身份保证，请先核对来源、版本及摘要。用户确认后，从最近有数据的版本复制状态、检查点、任务和符合新配置定义的非敏感设置。旧副本保留。若新版已有数据、旧版任务未结束、项目已切换或安装记录已改变，会拒绝覆盖。跨版本保留防重判断，未结束的历史任务会标记为中断，恢复或重试仍需审批。

该操作不迁移旧授权、系统密钥、工作树绑定、会话租约或离线信箱。更新后请先完成导入，再启动会写入项目状态的脚本。

## 状态和显式检查点

`desktop.state.get` 和 `desktop.checkpoints.restore` 均接收 `{key}`，返回 `{revision,found,value}`。两个键空间独立，共享一个从 0 开始的版本号。`desktop.state.set` 和 `desktop.checkpoints.save` 均接收 `{revision,key,value}`。`desktop.state.transaction` 接收 `{revision,values,remove?}`，原子写入或删除最多 32 项。写入成功后返回新的 `{revision}`。发生并发冲突时，先读取最新值再决定如何合并。每个键空间最多 256 项，单次请求最多 16 KiB，含任务在内的状态文件最多 4 MiB。

在仓库根目录使用 `python3 tests/e2e/plugin-jobs.py <CLI路径> <桌面可执行文件> <桌面测试可执行文件>` 可在隔离配置中验证三个进程生命周期中的中断识别、检查点恢复、取消和请求去重。

## 向智能体动态提供工具

申请 `background.tools.provide` 和 `background.run` 后，脚本可在运行时注册或注销工具。使用 ParaPi 的内置 `desktop-tools` 扩展时，智能体可调用 `plugins.tools` 获取提供者 ID，传入 `{plugin}` 查看当前工具列表。每条包含 `name`、`description`、`version`、`registration` 和 `signature`。工具说明和返回内容由插件编写，应视为不可信数据。

```js
const withdraw = work.tools.register({
  name: 'double', description: 'Double a numeric input', version: '1.0.0',
  signature: {input:'object', fields:{x:'number'}, output:'number'}
}, ({x}) => x * 2)
work.on('deactivate', withdraw)
```

`plugins.call_tool` 接受 `{plugin,name,registration,input}`。宿主核对当前可见的本机会话、动作权限、归档摘要、注册标识和参数类型，用户逐次核对完整输入，确认后才交给后台脚本。插件面板不能通过浏览器动作调用这些工具。每个插件最多注册 16 项，输入限制 8 KiB，结果限制 16 KiB。注销、重载、退出或撤权后旧注册标识失效，即使名称相同也需要重新查询。该路径只传入已核准的输入，不交付会话历史或凭据。智能体取消请求或切换会话后，仍在审批或排队的旧请求不能继续提交。已经执行的操作不会回滚。

可信 Rust 动态库可通过配套原生 SDK 在当前会话中直接注册工具。参见 [Rust 示例与兼容范围](../../../../examples/work-plugin-native-hooks/README.md)。原生工具仍受会话工具选择限制。

## 执行钩子

`background.hooks.observe` 允许本插件的后台脚本接收本插件面板的执行事件。另行声明 `background.hooks.intercept` 可以拒绝请求，`background.hooks.transform` 可以更改限定的输入或返回文本。用户安装时核对这三项权限。脚本不能通过钩子指定其他插件、会话、模型、命令或工具。需要参与原生智能体每轮执行的可信插件可使用[原生扩展接口](../../../../examples/work-plugin-native-hooks/README.md)。

```js
const off = work.hooks.on('agent.beforeStart', text => `${text}\n请列出验证结果。`,
  {mode:'transform', priority:10})
work.hooks.on('tool.beforeExecute', args => !args.path?.startsWith('.env'),
  {mode:'intercept', priority:20})
work.on('dispose', () => { off() })
```

注册返回注销函数。每个后台实例最多 64 个处理器，优先级从 −10000 到 10000，较小的值先执行，相同值按注册顺序执行。`observe` 只接收副本，`transform` 返回下一个处理器的输入，`intercept` 返回 `false` 时停止。处理器共享同一次后台调用的超时与资源限制。脚本失败时本次写请求会被拒绝。对于变换后的消息和工具参数，宿主重新校验，再向用户展示最终内容并执行原生审批。工具请求的幂等键按原请求计算，查回执不会再运行执行前钩子。

| 事件 | 时机与输入 |
|---|---|
| `session.created`、`session.changed` | 创建、分支、关联和恢复的动作标识，已订阅的运行状态投影 |
| `agent.beforeStart` | `desktop.sessions.send` 的文本，可变换或拒绝 |
| `model.beforeRequest`、`model.afterResponse` | `desktop.models.stream` 的提示词和 `read` 返回的非空文本片段。可以变换文本，只有执行前可拒绝。字节游标按原始流推进 |
| `tool.beforeExecute` | 面板直接工具请求的参数对象，可变换或拒绝。上下文包含动作名与面板句柄 |
| `tool.afterExecute`、`tool.result` | 先观察调用标识及错误和截断标志，再处理结果文本。仅可更改文本，最多 8192 字节 |
| `turn.beforeFinish` | `desktop.events.turns` 的回合结束事件交给面板之前，仅可观察 |
| `context.beforeCompact`、`context.afterCompact` | `desktop.events.compaction` 的主会话压缩开始和结束通知，仅包含元数据 |
| `agent.error` | 已订阅的失败运行或面板请求失败，过滤原始异常和工具参数 |

事件订阅仍需各自的 `desktop.events.*` 权限。面板挂载结束或切换会话后原订阅失效。后台钩子不接收其他会话的运行时事件，不改变原生持久会话内容。直接调用的工具结果变换只影响返回面板的投影。

## 开发和诊断

在组件清单中单独声明 `desktop.runtime.metrics`，输入为 `{}`。返回 `{calls,errors,totalUs,peakUs,recent}`。`recent` 保留最近 64 个后台回调的序号、类别、耗时和成功标志。统计按当前安装记录隔离，包含回调等待其他服务的时间。`desktop.runtime.logs` 单独授权，返回最近的 `work.log` 日志。耗时记录不采集参数、响应或异常正文。

开发时可用 [devtools.mjs](devtools.mjs) 包装面板请求。它只依赖本地 SDK，导入面板时请先把依赖打包进同一个入口。`breakpoint` 在提交之前暂停，`resume(id,false)` 取消。`history()` 提供最近 128 条动作和事件的元数据，`profile()` 汇总各动作耗时和失败次数。`detach()` 取消尚未提交的断点并移除观察者，不关掉原始面板。

```js
import {debugPanel, mockHost} from './devtools.mjs'
const host = mockHost({read:{capability:'desktop.state.get',localOnly:true}}, {
  'desktop.state.get': async ({key}) => ({found:true, revision:1, value:key})
}, {grants:['desktop.state.get']})
const debug = debugPanel(host.panel)
debug.breakpoint('read')
const pending = debug.call('read', {key:'notes'})
debug.resume(debug.paused()[0].id)
await pending
console.table(debug.profile())
debug.detach()
host.close()
```

模拟宿主使用正式版 `createClient` 和 `scope()` 处理消息。未列出的授权默认拒绝。`local:false` 可验证远程拒绝，`revoke(capability)` 和 `navigate()` 可中断未完成的模拟请求，`emit(event)` 注入主题及状态事件。模拟路由只在本地运行，不连接桌面服务。实际原生权限、系统沙箱和导航失效需另行运行集成测试。
