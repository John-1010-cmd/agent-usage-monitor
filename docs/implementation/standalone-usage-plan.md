# Agent Usage Monitor（AUM）｜实施规划

<a id="three-sources"></a>
## 当前候选版 · 三来源与菜单显示

- [模型筛选](../../src/features/dashboard/stats-summary.ts)使用型号作为选项键。统计与计价按来源分别处理，换源及重读后清除已失效的选择。[请求明细](../../src/features/dashboard/RequestEvents.tsx)的速度、首字和无计时筛选仅作用于当前明细，相同记录有响应和正文计时时只计一次可测速。
- 窗口标题沿用配置中的 Agent Usage Monitor。多来源明细按当前日期、型号与搜索条件单列 Codex 的可测速数与首字计时数。已核对同轮有多次响应且缺少单次速度时，只传递布尔标记并显示「同轮多响应」，不传递轮次标识或分摊耗时。正文速度的汇总标明仅能计入汇总的样本数。
- 应用和侧边栏共用 [P3 深海青原稿](../../src-tauri/icons/source/p3-deep-sea.png)。在 macOS 上从仓库根目录执行 `swift scripts/render-app-icon.swift` 生成七种尺寸，追加 `--check` 可只读核对。打包时校验七个 PNG 并写入十种标准与 Retina 规格。[菜单栏](../../src-tauri/src/macos_status.m)使用单色像素模板，随系统调整对比度。
- [来源图标](../../src-tauri/src/macos_source_icons.m)只读固定应用包，校验包标识和图标文件名。Codex 优先显示 ChatGPT 通用图标，Antigravity App 和 Kimi Code 使用各自的应用图标。无参数接口仅向本机候选主窗口返回重绘后的 64 像素 PNG，不暴露文件路径，不随包分发客户端图标。侧边栏、来源列表、单来源欢迎页、模型用量和请求明细共享一次加载的结果，未取得图标时保留来源名称。

- [本机统计](../../src/features/dashboard/LocalStats.tsx)的概览只读取 Kimi Code、Codex 和 Antigravity App。概览和单来源均读取全部历史，默认显示今日用量（按 UTC+8 的读取日期计算）。更换日期只筛选已有结果。
- 取消 Antigravity IDE、合成样例、合成导入预览和抽样入口。[统计设置](../../src/features/dashboard/LocalSettings.tsx)只保留前台自动刷新和菜单显示开关。
- [原生菜单](../../src-tauri/src/candidate_menu.rs)按概览规则显示万、亿，保留精确数值供悬停及辅助技术读取。关闭数字时一并清除提示。

见[验收结果](standalone-usage-acceptance.md#three-sources)。下文四来源、抽样和合成入口描述保留为早期实现记录。

<a id="response-timing"></a>
## 2026-12-21 · 本机计时与自定义价格

- [Codex 正文](../../src-tauri/src/usage_snapshot/codex_content.rs)使用 AgentMessage 的正文 Token 数与毫秒级起止时间，持续至少 1 秒。按消息标识与阶段核对已完成消息，检查原属线程、会话和轮次。文件内缺行、乱序、间隔超过 250 毫秒或正文结束日与计量日不一致均可排除样本。连续性和时间只作排除条件。正文 Token 不得超过扣除推理后的输出。归档去重和回执合并后，同一线程与轮次的实际型号必须唯一，缺键、冲突和型号不明时不分配。多响应轮次只加入日期和模型汇总，前端独立对账仅汇总的条数。整次响应速度仍须有响应自身计时。
- [Antigravity App](../../src-tauri/src/antigravity_history/app_timing.rs)仅对已有可核验计量的会话按固定文件名查找对应数据库。核对会话、轨迹、步骤、生成索引、型号、三项用量和成功状态。步骤时间与生成记录的首字及流式时长分别相差不得超过 5 毫秒。流式时长不足 3 秒保留用量、估价和首字。IDE 不能借用 App 证据。
- [只读数据库视图](../../src-tauri/src/discovery/timing_db.rs)只在内存中核对主文件和已提交的 WAL，分别限 128 和 32 MiB。遵循 [SQLite WAL 格式](https://www.sqlite.org/fileformat2.html#walformat)和 [SQLite 内存加载接口](https://www.sqlite.org/c3ref/deserialize.html)。不把个人文件路径交给 SQLite，不接触共享内存文件。损坏、变动、不支持内存加载或无法确认文件归属时放弃时长。超出 16 MiB 的单条元数据单独跳过。
- [价格面板](../../src/features/dashboard/PriceManager.tsx)区分应用与保存。复用候选主窗口限定命令，网页不能指定路径。只有确认保存和移除才会改变候选版的私有 `Prices/reference-prices.json`。启动时只读，文件缺失时不会创建目录。[存储层](../../src-tauri/src/local_prices/store/reference.rs)限制为 256 条、64 KiB，拒绝重复键、非公开型号和不规范金额。保存检查原版本、目录身份与文件权限，持锁原子替换。版本冲突时不自动覆盖。与正式账本的价目、补价和快照相互独立。

集中复验覆盖 [Codex 多响应与归档](../../src-tauri/tests/codex_content.rs)、[App 计时](../../src-tauri/tests/antigravity_timing.rs)、[价格读写](../../src-tauri/tests/candidate_prices.rs)及[隔离启动](../../scripts/smoke-local-stats.py)。[最新结果](standalone-usage-acceptance.md#response-timing)覆盖本节及下方此前只支持窗口内调价的描述。

<a id="model-performance"></a>
## 2026-12-21 · 五组只读功能

1. [型号关联](../../src-tauri/src/usage_snapshot/model_links.rs)核对 Kimi 同文件内的双向唯一关系。终态型号和请求型号分开。同一条计量只计入汇总一次。流式时长不足一秒或短于已知首字等待时保留 Token、独立首字和估价，排除速度样本。Codex 与 Antigravity 仅读取响应计量自身的生成与首字计时。
2. [请求异常](../../src-tauri/src/history_errors.rs)在文件归属、重放和身份检查后输出四类计数。无可靠归属的普通错误文本不参与。匿名命令行去掉错误分组、明细和模型。
3. [全量分组](../../src-tauri/src/usage_breakdown.rs)按 UTC+8 小时、单次输入是否超过 272,000、字段组合区分，汇总不受最近请求上限影响。[前端](../../src/lib/local-stats.ts)对账字段覆盖和总数，再供[小时趋势和异常](../../src/features/dashboard/ActivityDetails.tsx)使用。
4. [价格表](../../src/features/dashboard/reference-prices.ts)内置 18 种 GPT 型号和所给 Gemini 对照价。GPT 参考 [OpenAI 标准价](https://developers.openai.com/api/docs/pricing)和[模型定价页](https://developers.openai.com/api/docs/models/gpt-6.2-astra)。按准确型号和单次档位计费，以万亿分之一美元累计。调价同步刷新概览、各来源、请求和菜单，不触发重新读取或持久化。
5. [菜单](../../src-tauri/src/candidate_menu.rs)的刷新动作只从前台概览启动全量读取。设置中的每分钟刷新默认关闭，失焦和对话框期间不会开始新读取。隐藏数字时不发送费用、速度及覆盖数据。

复验使用下文项目私有离线工具链和[隔离窗口](../../scripts/smoke-local-stats.py)。仅合成目录触发菜单操作，不更改个人数据、系统设置和真实采集状态。详见[本轮验收](standalone-usage-acceptance.md#model-performance)。

<a id="model-tokens"></a>
## 2026-12-21 · 计量口径与请求明细

- [模型与时间聚合](../../src-tauri/src/usage_breakdown.rs)在去重和冲突检查之后累加。单独保留有限的近期请求明细，不含原始会话、标识或消息。匿名命令行剔除明细和分组。
- [前端校验](../../src/lib/local-stats.ts)核对明细时间、字段集合、记录数、计时及各分项与日期和模型分组的约束。[用量计算](../../src/features/dashboard/token-metrics.ts)用整数区分含缓存和独立的输入口径，该版的 Gemini 参考单价来自对照截图，不新增网络或账本写入。
- [概览与模型用量](../../src/features/dashboard/StatsOverview.tsx)、单来源和菜单栏以今日为默认口径。原始全量报告收在来源详情。未发现独立 IDE 日志时仅在设置中保留手动入口。详情见[本轮验收](standalone-usage-acceptance.md#model-tokens)。

<a id="parallel-history"></a>
## 2026-12-21 · 五组交付和验收入口

本轮新增范围为 Kimi Code 与 Codex 本机子代理、分叉日志的只读统计。固定目录全量入口读取所有可发现的合格文件。只有 8/32 份的旧诊断模式仍限主会话。真实日志只用于协调人核对，所有写入测试使用隔离合成数据。

| 分工 | 实现边界 |
| --- | --- |
| A · [父子与分叉](../../src-tauri/src/usage_snapshot/related.rs) | Kimi 将工作区、会话、代理目录与显式启动关系绑定。先解决孤立节点、冲突和循环，再按步骤去重。Codex 分别识别所属线程和根会话，核对子代理的父线程声明与分叉身份。仅自己的独立响应可以计入，父记录、继承前缀、辅助回执与累计值不能另记。现行和归档共同去重。 |
| B · [模型及时间](../../src-tauri/src/usage_breakdown.rs) | 在身份、日期和字段去重后，按 UTC+8 日期、可公开模型标签或未知组汇总。Kimi 仅配对同一步骤的流式时长，按估算展示。Antigravity 分开处理规范终态与独立通用响应。只接受同一条计量中明确的生成时长，时长冲突不抹除已知用量。 |
| C · [导入与增量](../../src-tauri/src/beta_ingest/reviewed.rs) | 版本登记可为受核验的单份文件提供会话与计量依据，解析与事务读取共用一批字节，避免二次读取导致授权与落库对象错位。候选应用保持只读。正式个人账本、持续跟读和子代理写账未启用。真实准入登记不能用本批合成验证替代。 |
| D · [概览](../../src/features/dashboard/StatsOverview.tsx) | 四来源顺序读，分项异常隔离，主动取消整体放弃。筛选不重新读盘，按日期和来源汇总输出，按模型分组。窗口验证分组合计、每日明细、计时与原始计数一致。CLI 保持仅输出匿名合计，不输出模型与日期。 |
| E · [菜单与设置](../../src-tauri/src/candidate_menu.rs) | AppKit 状态项在候选进程运行时显示。可恢复窗口、查看上次全量汇总、取消与退出。`⌘,` 打开窗口设置，选择单来源读取范围及菜单数字可见性。设置保留在内存中。 |

集中复验仍用 `sh scripts/accept-offline.sh --macos`。本轮新增 [跨文件归属用例](../../src-tauri/tests/related_history.rs)、[按模型分组](../../src-tauri/tests/usage_breakdown.rs)、[同批次预览与增量](../../src-tauri/src/beta_ingest/reviewed_tests.rs)和[概览及菜单烟测](../../scripts/smoke-local-stats.py)。候选版组装后执行 `python3 -B scripts/package-macos.py preflight "$slot"`，包含原有完整性核对，另检查最低系统、同名目标和容量。不会安装、修改目录、打开已有目标或更改登录项。

<a id="candidate-readonly"></a>
## 最终验收准备 · 只读统计和独立候选窗口

[本批验收证据](standalone-usage-acceptance.md#parallel-history)分别记录全量只读统计、合成回归和候选版表现。允许直接使用本地真实数据做只读统计。任何会更改个人文件、账本或系统设置的操作都先说明影响，等用户明确同意。当前只做单次静态汇总，不持续读取。

- [匿名字段统计](../../src-tauri/examples/usage_snapshot.rs)在可信本机调用方选好输入后运行。参数只接受 `kimi` 或 `codex`，标准输入连续发送 1–4 个快照，每份为 4 字节大端无符号长度和对应的完整字节，结束后关闭输入。没有路径参数、目录搜索、数据库、网络或网页入口。调用方负责只读打开普通文件、禁止链接、核对文件身份、排除正在开发的会话与代理会话。每份最多 2 MiB、每行 256 KiB、含尾行最多 512 条，尾行和解析失败单独计数。每个计量字段返回样本数 `n` 与合计 `sum`，无样本时合计为 `null`。
- Kimi 只统计带四元键的 `step.end`，按顺序报告 `inputOther`、`inputCacheRead`、`output`、`inputCacheCreation`、`inputCacheWrite`。不将这几项相加，`usage.record` 只统计出现次数。相同四元键若明确的会话不同或计量冲突则排除，缺少会话标签不会生成新键。
- Codex 选取有响应键、五项完整、输入加输出等于总量且两项子计数不超出所属项的 `payload.usage`，按顺序报告输入、缓存输入、输出、推理输出和总量。同键 `token_usage` 只核对一致性，`token_count` 的累计值不参与求和。响应键唯一只说明抽样中未发现同键重复，不能直接确认独立计费。
- [Antigravity 静态入口](../../src-tauri/examples/observe_antigravity.rs)仅接收 `antigravity_app` 或 `antigravity_ide` 及 2–4 段数字版本。标准输入为单份已选绝对路径、对应的 `INSPECT_APP` 或 `INSPECT_IDE` 两行，换行并关闭输入。第一遍投影白名单字段，第二遍核对相同范围是否变化，每遍限 2 MiB。失败时只输出固定类别，不回显路径、身份或原文。来源或版本不匹配时整份拒绝。
- [候选版](#candidate-build)以独立标识打开本机统计，启动时不解析个人账本目录，也不装配采集器。[原生入口](../../src-tauri/src/dashboard_ipc.rs)沿用 `read_dashboard`，仅候选标识下的本地主窗口允许发起 `localHistory`、`localSnapshot`、`localCancel` 或 `localMenu`。全量请求只接受固定来源与非零请求编号，抽样额外接受 8 或 32 份上限。失焦只取消抽样，主动取消、隐藏、最小化及退出均中断在途请求，窗口丢弃迟到响应。无路径输入、写入命令或新权限。
- [全量读取](../../src-tauri/src/discovery/snapshot/history.rs)遍历固定来源的全部候选，不按文件数、大小、日期或静止时间截断。Kimi Code 读取 main 和子代理。Codex 扫描现行和归档目录，预检首行，身份不明的文件不继续读取。每份文件读到发现时的字节边界，按 64 KiB 分块处理。未换行的末行暂缓，超过 16 MiB 的完整行单列缺口。核对文件代、所有者、链接和元数据，读取期间增长须重新核对已读前缀摘要。文件变动无法证明为纯追加时丢弃该份暂存结果。全程不存原文、路径、游标或个人账本，内存保存候选清单、单行缓冲和按唯一键归并的计量。
- [抽样器](../../src-tauri/src/discovery/snapshot.rs)仅在显式操作后按固定目录白名单发现候选。检查元数据的路径数可能超过内容抽样数。触及内容即消耗一个名额，包括被拒绝的文件。仅处理本人拥有、无链接且打开前后稳定的文件，每份上限 2 MiB、512 行、单行 256 KiB。Kimi 只进入 main。Codex 排除 UTC+8 今昨两天的文件和 48 小时内更新的文件，首行识别主会话后才读取剩余内容。其他来源要求至少静止 120 秒。目录或修改时间不用于计量归属。
- [共享分析器](../../src-tauri/src/usage_snapshot.rs)在合并前核对子代理及分叉，隔离未证归属和上下文矛盾。逐键核对身份、模型、计量及辅助声明，保留明确的零与缺项。窗口只收到白名单计数、十进制数字串、受控模型标签和 UTC+8 日期汇总。[Antigravity 全量分析器](../../src-tauri/src/antigravity_history.rs)只读各客户端规范目录的 `transcript.jsonl`。完成的 MODEL / PLANNER_RESPONSE / DONE 按会话目录和 step_index 去重，核对模型和 created_at，报告 input_tokens、cache_read_tokens、output_tokens 原值。副本 transcript_full 不另计。存在原生步骤时不再叠加通用响应，客户端声明冲突整份拒收。仅有结构时保留缺口。
- [匿名命令](../../src-tauri/examples/readonly_stats.rs)要求显式 `--read-local`。使用 `--read-local all` 全量统计四个来源，或 `--read-local codex all` 全量统计一个来源。可选来源为 `kimi`、`codex`、`antigravity_app`、`antigravity_ide`。省略后续参数维持每来源抽样 8 份，指定来源后可将 `all` 改为 `8` 或 `32`。仅向标准输出返回数字、来源与有数据的日期数。集中验收只编译此例并检查参数，不启动真实读取。[原生窗口验收](../../scripts/smoke-local-stats.py)在单独锁定的临时 HOME 下通过相同 IPC 读取合成记录，并核对输入未变和无账本落盘。

<a id="beta-connected"></a>
## 本机 Beta · 主窗口操作与隔离账本

在 macOS 完成离线调试构建后，从仓库根执行 `python3 -B scripts/alpha_macos.py --interactive`。首次打开是空账本。先在主窗口选择合成来源并授权读取，查看预览、复核，再逐组确认或取消。跟读需要在导入后另外开启。按 ⌘Q 退出会清理本次临时目录。此前的 `--beta` 是固定样本自动回放，仍可单独运行。

| 范围 | 原生端约束与窗口行为 |
| --- | --- |
| A · 主窗口 | [本地权限清单](../../src-tauri/capabilities/main.json)保留三个只读命令，增加 18 个分项命令。[IPC 入口](../../src-tauri/src/dashboard_ipc.rs)校验主窗口、请求封装、字段类型及大小。命令由原生端注册，没有任意文件、网络、SQL 或 shell 入口。仅当 macOS 调试应用已取得隔离目录且选择交互模式，才返回 `beta: true` 并绑定服务。 |
| C · 历史 | [原生服务](../../src-tauri/src/beta/history.rs)按账本实例、来源、版本、范围和五分钟期限发放独立授权。Codex 同一授权可以覆盖现行与归档，按组预览和确认。确认复用原预览计划并重新核对账本、文件与价格。最近 256 份回执仅存于本次服务内存，结果不明先查回执，重开后以账本、游标和新预览核对。 |
| D · 跟读 | [调度器](../../src-tauri/src/alpha/runtime/connected.rs)只接续已完成历史导入的同一文件。跟读授权独立、五分钟到期，支持暂停、恢复、请求补扫和逐来源停止。待确认预览期间暂缓写入。账本切换或进程重开后须重新授权。用量时钟固定在 2025-01-01，操作期限用系统时间和单调时钟。 |
| E · 维护 | [维护服务](../../src-tauri/src/beta/maintenance.rs)为保存价目、分页补价、手动备份、恢复、Codex 重建、回退和登录偏好分别绑定五分钟单次确认。补价每批最多 256 条。恢复使用最近一次手动备份，回退使用激活前备份。重建仅使用已导入且游标一致的 Codex 合成文件。登录意向写入隔离偏好，不调用系统注册。 |

正式入口 [Workflow::client](../../src-tauri/src/beta_ingest.rs) 在访问根目录前验证读取授权、来源、精确版本、平台、原路由和历史适配器。尚无真实版本达到准入条件。读取不能替代按组确认，跟读还需独立授权。跟读在锁定事务后及提交前复查期限和取消，文件被替换后撤回授权。演示使用单独的合成绑定。

通过 `sh scripts/accept-offline.sh --macos` 集中验收。[窗口用例](../../scripts/smoke-alpha.py)中的 `connected` 在同一临时目录内重开，验证持久化与授权失效。[验收记录](standalone-usage-acceptance.md#beta-connected)区分合成操作与真实版本证据。

### macOS 界面与窗口复验

[Workspace](../../src/features/dashboard/Workspace.tsx) 和[样式表](../../src/features/dashboard/workspace.css)在只读窗口和采集看板间共享侧边栏、图标、键盘入口与系统外观。[看板](../../src/features/dashboard/Monitor.tsx)根据工具栏和筛选区的实际位置判定是否已向下滚入历史，兼容窄窗换行和宽窗固定工具栏。详见[交互设计](../design/standalone-usage-design.md#macos-主窗口交互)。

离线调试构建后可用 `python3 -B scripts/smoke-alpha.py workspace_layout` 单独核对外观、键盘和滚动。外观覆盖只作用于本次隔离窗口。设置 `AUM_KEEP_ALPHA_PROOF=1` 可在忽略目录 `.work` 中保留窗口截图，默认随测试目录清理。用 `python3 -B scripts/alpha_macos.py --beta` 可直接查看四个合成来源的示例看板。

<a id="beta-owner"></a>
## P0 / P1 · 本机账本与桌面集成

本节保留接通窗口操作前的实现记录。实际用户目录仍未启用。下文较早记录中的「尚未切换」「价目仅草稿」分别描述当时的实现和现有只读窗口的边界。[本批验收记录](standalone-usage-acceptance.md#beta-owner)

### 运行与导入

1. [Session](../../src-tauri/src/beta.rs)接收调用方显式指定的私有根目录、创建或打开模式、基础价目。打开现有库失败不会初始化空库。偏好文件只含登录意向和历史刷新间隔，不记录个人目录、客户端授权、提示词或凭据。创建与打开都持有单一账本锁。
2. [Workflow](../../src-tauri/src/beta_ingest.rs)固定选中目录及文件身份。可按文件缩小范围。每组先预览，确认后从已提交状态继续下一组。过期或取消后重做该组，重开时以持久游标重新核对。跨账本实例的旧工作流拒绝继续。整目录历史完成后可另行启动增量发现，文件子集不能隐式扩为目录。真实入口在 I/O 前检查同来源授权和版本能力，仍缺经验证的正式计量提供者，当前全部拒绝。
3. [桌面入口](../../src/features/dashboard/BetaTools.tsx)提供独立的合成演练和维护面板。[个人历史控制器](../../src/features/dashboard/history-import.ts)将来源版本、读取范围、预览标记和分组回执绑定。提交中的取消必须等结果，状态不明时只允许核对回执。正式服务未绑定时禁止发起操作。内存中的演练不会在账本生成记录。
4. macOS 调试构建完成后，在仓库根执行 `python3 -B scripts/alpha_macos.py --beta`。该命令专用于四个固定合成输入，采用 2025-01-01 时钟。它会创建一次性私有根目录，核对夹具字节后在本次合成账本按每组两份文件确认，再启动增量跟进并追加 IDE 记录。可使用原生采集菜单。退出后随演示根目录一并清理。重开验证在同一隔离场景内执行。此入口不接受外部路径，原演示命令继续可用。

### 价格、备份和切换

- 价目预览绑定账本实例、原文件、活动价格快照和五分钟双时钟。确认时重新核对，先原子发布价目文件，再激活对应 SQLite 版本。发布后激活失败须重读有效文件，禁止沿用旧计划。未知费用继续留空，明确免费保留零价。历史补价按页确认，预览与取得写锁后均检查活动账本和原始价目文件。
- [激活和回退](../../src-tauri/src/local_store/activation.rs)消费原 Store。先制作独立回退备份，核对当前账本、候选、副本和价目，再将新目录发布为活动代。初始目录沿用 `local-data`，新代目录为 `generation-*`。通过同步过的 `active-store.json` 选择账本，`active-store.required` 防止标记丢失时误回旧库。启动不通过枚举或文件时间选库。回退也创建新代，原件保留。确认失败须重新打开并核对活动代。
- [迁移](../../src-tauri/src/ledger/maintenance/migrate.rs)只接受本应用的独立 v1–v5 库。先复制到全新候选，再校验源版本结构、逐版迁移和复核。源库须停写且无边车，未处理的 WAL、未知结构或坏库拒绝自动修复。旧库保持原样。向已有 v6 Store 切换需单独确认。
- [登录设置](../../src-tauri/src/beta/login.rs)区分保存意向、操作计划和系统状态。原生适配采用 [Apple SMAppService](https://developer.apple.com/documentation/servicemanagement/smappservice) 的主应用登录项接口，仅限匹配应用标识的 macOS 13 及以后版本应用包。未经另行确认不会注册。系统待批准不得视为已启用，保存偏好也不授予日志访问权限。

### 真实启用前仍需处理

正式客户端按版本和原路由分别取证。个人只读预览、确认写账、持续跟进和维护写入须分别控制。真实个人目录及登录项尚未启用。原有三个只读命令不携带写入动作。

<a id="antigravity-beta"></a>
## 本机 Beta 增补 · Google Antigravity App 和 IDE

本节扩展下文的三来源范围。[Google 官方 Hooks 文档](https://antigravity.google/docs/hooks/)用于定位候选目录和字段。文档没有为本项目提供经过验证的独立响应计量格式。两个来源在能力登记中均无已验证版本，未开放个人日志、真实导入或后台采集。

| 客户端 | 来源键 | 显式选定根目录示意 |
| --- | --- | --- |
| Google Antigravity App | `antigravity_app` | `~/.gemini/antigravity` |
| Google Antigravity IDE | `antigravity_ide` | `~/.gemini/antigravity-ide` |

1. 以上目录仅作识别参考。Rust 的 `discover_antigravity` 只在显式传入的根目录匹配 `brain/<conversation-id>/.system_generated/logs/transcript.jsonl`，不枚举用户主目录或 CLI。独立的 `antigravity_inspect::inspect` 只对明确选定的单文件做匿名结构核对。文件限 2 MiB，单行限 256 KiB，最多 512 条。先按固定范围读一次，再核对同范围字节是否变化。该入口不授予权限，也不产生账本事件。
2. `aum.antigravity.response.v1` 是项目定义的合成格式。每条独立响应须有按字节位置提供的会话和响应绑定。按来源去重，支持兼容补全，冲突不得推进断点。重复累计输入不加两遍。模型名和 ID 相同也不跨客户端合并。未经验证的时间、速度及父子归属保持未知。
3. SQLite 保持 v6。专用断点和文件游标同事务提交。`ingest_baselines` 的 `@ag-v1:` 键存断点，数值列固定为零并排除在计量基线统计外。`ingest_cursors` 的保留来源 `@sync-success-ms` 按客户端保存最近成功毫秒数，避免扩展既有三来源状态表。未使用新来源的旧备份保持原有覆盖结构。
4. 保留三条只读窗口权限。完成调试构建后，可用 `python3 -B scripts/alpha_macos.py --antigravity` 打开隔离演示，运行目录内仅为预设合成输入。开发验收统一用 `sh scripts/accept-offline.sh --macos`，无需另跑演示。详见[验收判据与结果](standalone-usage-acceptance.md#antigravity-beta)。

**本批更新**见[离线开发与集成](#beta-offline-development)和[最新集中验收](standalone-usage-acceptance.md#beta-owner)。此前记录仅说明当时版本通过的场景。

实施依据是[产品与技术设计 v1.4](../design/standalone-usage-design.md)。当前已在本机验证 [M0 漏检修复与桌面空壳](#m0-local-check)、[合成用量写入磁盘 SQLite 并重开读回](#m1-ledger-check)、[版本化查价和历史补价](#m1-catalog-check)，以及 [Kimi 的合成文件换账](#m1-kimi-wire)、[Claude 的离线乱序回放](#m1-claude-replay)、[主窗口到 SQLite 的只读历史链路](#m2-history-window)和[Codex 合成 rollout 增量入账](#m1-codex-rollout)。M1 与 M2 均未整阶段放行；[计量结构抽样](#m0-structure-sample)和[限量聚合核验](#m0-meter-check)分两次授权，均不能代替按版本、原路由的 AC0 受控验证。`M1-02` 这样的编号指实施工单；`AC1-02` 这样的编号指[验收用例](standalone-usage-acceptance.md)，两者不是同一个编号。

- **当前实施：**按[本机 Beta 顺序](standalone-usage-roadmap.md#beta)，以本地初始提交 `61670bd` 为基线。已用[共享样例](../../src-tauri/tests/fixtures/alpha/bridge.json)核对采集状态、历史、实时三种读接口的有值、无值与失败分支；[合成时间线](../../src-tauri/tests/fixtures/alpha/signals.json)提供独立响应身份与源时间。Rust 和 TypeScript 对照检查分别见 `monitor_contract`、`monitor-bridge.test.mjs`。[macOS Alpha](#macos-alpha) 已通过[隔离集成验收](standalone-usage-acceptance.md#alpha-evidence)，[本机 Beta](#macos-beta) 已推进隔离合成链路。Kimi Code Desktop 1.7.1、Codex Desktop 26.1212.42035 各完成一份[指定会话的静态计量检查](standalone-usage-acceptance.md#version-static)，本次授权已使用完毕。[受控跟读工具](#beta-follow)已在合成文件上验收，[工单 B1](standalone-usage-roadmap.md#beta-parallel) 已完成 Kimi 1.7.1 和 Codex 26.1215.22330 的[普通任务观测对照](standalone-usage-acceptance.md#b1-observations)，本轮跟读授权已用完。[B2 离线格式核对](#beta-review)已接入合成预览，见[本轮验收记录](standalone-usage-acceptance.md#b2-review)。
- **已有基础：**[合成导入预览](#m1-import-preview)已接到主窗口。[小文件确认](#m1-file-preview)、[分段只读预览](#m1-scan-preview)、[多文件联合预览](#m1-multi-preview)、[限定目录发现](#m1-discovery)、[多轮只读对账](#m1-directory-rounds)和[最近完成的准入与中位数](#m1-recent)已在 Rust 隔离环境验证。下文按阶段保留历史证据与当时的未验项，当前进度以 [Beta 清单](standalone-usage-roadmap.md#beta) 为准。
- **工程范围**为一个本地账本和一个主窗口，五种来源只读。Kimi 保持现有 CLI Proxy API 路径，Codex 保持官方直连，Claude Code 和 Antigravity App、IDE 均不改配置。不迁旧 CC Switch 库、不接管流量。历史保持平铺。macOS 首发，Windows 随后。默认离线，无运行时监听端口、遥测或自动更新联网。
- **交付顺序：**按[交付路线图](standalone-usage-roadmap.md)推进 macOS Alpha → 本机 Beta → 稳定性与数据安全 → macOS 首发 → Windows。下表的 M0–M5 是工单与发布门槛，不要求各组串行开工。真实版本取证、再次访问个人日志、历史导入和持续采集仍需另行授权。

| 阶段 | 实施工单 → 放行证据 |
| --- | --- |
| M0 | `M0-01` → `AC0-01/02` 分版本能力记录；`M0-02` → 在隔离 macOS 环境可构建、启动、退出的独立空壳。合成数据能先开工，不替代发布时对所声明能力的取证。 |
| M1 | `M1-01` → `AC1-01/05`；`M1-02` → `AC1-01` 至 `AC1-04`。以同一输入的整扫、分批和重启结果逐键对账。 |
| M2 | `M2-01/02` → `AC2-01` 至 `AC2-04`：冻结页、三种速度、分桶与单页交互；平台行为留到 M4/M5。 |
| M3 | `M3-01` → `AC3-01` 至 `AC3-04`；`M3-02` → `AC3-05` 至 `AC3-07`。失败时旧账、游标和对应价目必须成套保留。 |
| M4 / M5 | `M4-01` → `AC4-01` 至 `AC4-03`，产出 macOS 候选包、真机记录和原始耗时；`M5-01` → `AC5-01/02`，产出 Windows 候选包及与 macOS 的逐键对账。 |

## M0 · 来源能力与工程入口 — [门禁](standalone-usage-acceptance.md#m0)

### M0-01｜来源取证清单与可回放输入

- **前置／并行：**只需设计；与 `M0-02` 并行。真实客户端观测须另行授权，在获授权的隔离普通任务中仅记录字段、可见时序和归属结论，不提交真实会话样本、不读取凭据、不改变调用路径。
- **交付：**已建 `src-tauri/tests/fixtures/capabilities.json` 和 `src-tauri/tests/fixtures/{kimi,codex,claude}/`，用于回放稳态、部分／最终、父子并发及晚到证据，区分样本字段与推导。真实来源的用量、完成计时、终态前计数和父子归属仍须按客户端版本取证登记。
- **通过：**三种来源都有可领取的回放输入和取证缺口；分别交代完成计时是可实测、会话估算、无支持还是未验证。离线回放只能验证处理规则，不能证明实际刷盘时序。缺授权或证据时保留未验证项，不以合成样本或更改调用路径替代客户端验收。

### M0-02｜起独立桌面工程与构建检查

- **前置／并行：**只需设计；不依赖真实客户端观测。
- **交付：**已建 `package.json`、`pnpm-lock.yaml`、`tsconfig.json`、`vite.config.ts`、`src/`、`src-tauri/{Cargo.toml,Cargo.lock,tauri.conf.json,capabilities/main.json}` 和 `.github/workflows/ci.yml`。React + TypeScript / Tauri 2 + Rust 空壳已落地；首条历史查询继续用已有 React 和 Tauri 官方桥，不新增 npm 包。多页签缓存和图表库待有实际需求再决定。独立安装产物与持久目录仍按计划：macOS 用 `~/Library/Application Support/<新应用标识>/`，Windows 用 `%LOCALAPPDATA%/<新应用标识>/`；不向 WebView 开放通用文件、命令执行或网络权限。
- **验证状态：**已在本机隔离环境按锁文件构建、启动和退出空壳，见 [M0 本地记录](#m0-local-check)；文件访问审计和远端干净环境 CI 尚未验证。

## M1 · 只读导入与账本 — [门禁](standalone-usage-acceptance.md#m1)

### M1-01｜可复算账本、定价核心与提交接口

- **前置／并行：**依赖 `M0-02` 和 `M0-01` 的字段约定。`M1-02` 可用现有批次接口并行实现，完整采集合流后再跑导入对账。
- **交付：**`src-tauri/src/{ledger,pricing,catalog}.rs` 和 `src-tauri/migrations/` 已提供账本、精确计价及离线价目选择。[本地记录](#m1-ledger-check)列出从提交到 SQLite 读回的证据。`Ledger::activate_catalog` 接受调用方提供的三层本地价目；`Ledger::commit` 使用活动版本，`Ledger::backfill_price` 可按来源与事件键补历史缺价。这里不迁旧应用的配置，不读取价格文件或联网。
- **账本与索引：**现有 `usage_events` 以 `(source, event_key)` 唯一，键不随物理路径变化；已建可信 UTC 时刻倒序、来源及稳定键升序的索引，无可信时刻不进时间范围查询。本应用数据目录中的 `usage.sqlite3` 接入、采集时刻／父子／计时等字段，以及来源／应用和计价模型加时间的索引仍按计划补齐。源文件被删或清缓存不删已入账明细。
- **持久状态与批次：**`Ledger::commit` 已校验流游标和依赖状态的批次所用的分源修订，将事件、游标、累计基线与待定证据同事务提交。纯新增分配首入序号；已入账行的补正保留该序号并推进历史修订。完整采集仍需文件身份、指纹和统一写入协调：仅已记账、可证明无需记账或已保存延期证据才确认位置。对外的首入序号水位、账本代、分源写入代及提交后通知仍待接入。
- **计价：**现有逻辑只按可信总输入校验其所含缓存，不重复叠加；独立四桶 0／8／0／0 合法，未知不补零。已支持精确十进制的单项费用及合计，首次成功估价（含明确零价）冻结单价、匹配键、价目版本与倍率；旧行补正沿用原上下文，无可重放原价时不能偷换新价。**已实现：**按「手动覆盖 → 已选公开价 → 内置价」逐层查找，同层先原名、再查同来源有证据的一跳别名，遇删除标记立即停止。账本保存版本、匹配层、匹配键和依据；桌面定价入口与外部价格文件仍属 M3。
- **通过条件：**按合成样本重放并对账 Token 和费用，区分真零、未知、含缓存总输入和独立分桶。重复导入无双计；提交失败不留下半批，重启可从已确认游标或持久化待定恢复，修改价目不改已估价历史。正常重开、事务回滚及[文件入账子进程的提交前／后强杀恢复](#m1-crash-recovery)已有证据；完整应用生命周期仍待 M4 验收。

### M1-02｜三个 Adapter、同一条采集流水线

- **前置／并行：**依赖 `M0-01` 的合成输入与 `M1-01` 已落地的批次接口；三种格式可按同一接口并行实现。Codex 的[文件入口](../../src-tauri/src/ingest/codex/rollout.rs)现已调用原有的证据归一逻辑；只读显式选定的合成文件，不自动启用任何客户端版本。
- **交付进度：**[Kimi 合成文件入口](../../src-tauri/src/ingest/kimi/pipeline.rs)已接账本：显式选择 sessions 根内的 `wire.jsonl`，有界读取完整行、解码计量，再由账本事务换账和确认游标。解码不写库、不负责定价。回放只对已经读完的行注入身份与覆盖事实，不从文件名、mtime 或 Token 相等猜配对。三个文件入口现由[一次同步](#m1-sync-once)按批轮流调用。Kimi、Codex 的[限定目录发现与联合预览](#m1-discovery)和[多轮增量对账](#m1-directory-rounds)已用合成目录验收。[最近完成](#m1-recent)已用显式选择的 Kimi 合成文件验证跟进资格和中位数。[Alpha 调度器](../../src-tauri/src/alpha/runtime.rs)只跟进隔离合成根。默认目录自动启用、授权客户端版本的字段映射及实际在线观测留待 Beta。
  - **Kimi：**仅在 `$KIMI_CODE_HOME/sessions/`（默认 `~/.kimi-code/sessions/`）按已知布局读 `wire.jsonl`。优先 `step.end`，配对的 `usage.record` 只辅助模型归属；旧格式用 turn 兜底。配对可跨批；只有逐笔证明正式事件对旧兜底有完整覆盖，才在一批内撤换并核对可匹配事件的价格上下文，否则保持待定、不多加一笔。
  - **Codex：**配置根内的 `sessions/`、`archived_sessions/` rollout；区分真正新调用、累计数取差、已配对的重复计量与父子前缀回放。归档／续写按稳定事件证据去重；只暂缓依赖缺失父基线的区间，已证是子会话独立的新后缀可以先记。累计与逐响应部分重叠时，扣除有证据覆盖的同口径响应，只记可证余量；证据不足延期，不能把差额算给下一笔。
  - **Claude Code：**已完成[AC1-04 离线回放](#m1-claude-replay)。仅处理显式选入的合成 JSONL，按可信阶段／修订逐字段合并；片段的待定证据与游标同事务。补证只须读取另一文件，不要求原文件继续追加。不自动发现 `projects/`、调用 Claude 或声明支持真实版本。
- **调度与只读：**应用进程统一排初扫、补读、活动跟进和重建复用的解析任务。约 60 秒发现／对账、约 1 秒跟进已发现的 Kimi 活动文件是设计量级，分别测量，不承诺发现后秒级有测速。跟进与全扫共享提交接口；同 mtime 追加、轮转、截断、CRLF、撕裂 UTF-8 尾部和坏行各有路径。只读已知布局，不跟随越界链接或 Windows 重解析点，不扫凭据目录；不缓存正文或原始行，坏行诊断仅给安全的位置和原因。每次初次发现文件、重启或唤醒先记录该文件当时的末端，截点前为历史；只有能证明截点后写入且在线跟进的终态才可进入最近完成。无法判明的首扫、追赶和重建只补历史，不点亮测速；补齐旧记录的字段也不算新完成。坏行或完整超限行形成可见的覆盖缺口；若无法证明累计连续，不把跨缺口的差额归到下一笔。
- **通过：**三个 Adapter 在同一回放入口重复导入、截断续写和中止重启，按有效事件逐条对账。父子不重复计，独立同值响应不合并；Kimi 跨批原子换账、Claude 乱序逐字段修正、Codex 晚到父基线均可验证。单来源不可读不阻塞其他来源。

## M2 · 查询、实时与单窗 — [门禁](standalone-usage-acceptance.md#m2)

### M2-01｜历史快照与独立实时 IPC

- **前置／并行：**依赖 `M1-01` 的读版本和 `M1-02` 的观测语义。先定 DTO 与错误约定，供 `M2-02` 用替身接入；真实数据对账等 M1 合流。
- **交付进度：**本地 `read_dashboard({mode,source,page,snapshot})` 已读取 Kimi/Codex 已记账历史，见[首条桌面链路](#m2-history-window)。`read_sync_status({})` 只读[三个来源的最近成功时刻](#m2-sync-status)，独立于历史分页。[Alpha](#macos-alpha) 把时间／模型筛选、趋势和分组页签、采集进度和独立的 `readLive(scope)` 接入同一只读桥。Rust 负责轮询和提交，读页面不会触发采集、联网或写账。
- **查询契约：**无 `snapshot` 就取最新已提交结果，一次短读事务返回快照、总览、趋势、筛选候选和当前页签切片，附覆盖数和缺失信息。用量明细默认新到旧、每页 20 条，页码从 1 起。Rust 统计模块固定筛选、解析后的 UTC 半开区间 `[start,end)` 与时区、账本代、历史修订和首入序号水位；本地分桶用 UTC 桶标识区分重复小时。冻结后换页签／页码复用同一令牌；换筛选或明确取最新不带旧令牌。冻结时一并锁定查询所用的覆盖口径，当前采集状态由 `status()` 单独更新。各级候选仅受时间和上游筛选约束，不用当前模型筛掉其他可选模型；没有同一模型的可靠证据，按 `(source_ns, 原模型名)` 区分，未知归入「未识别」，不借用计价模型。Kimi 五分钟命中率从同一快照的匹配事件计算；固定历史范围不显示。
- **翻页一致性：**不保持跨 IPC 的长读事务。每次在同一短读事务先验令牌，再用 `first_ingest_seq ≤ 水位` 的同一有效事件集合计算所有返回项；迟到时间戳的新入账也不能插入冻结页。纯新增不作废令牌；首版可用历史修订号保守判定旧行补正，重建／回档或旧结果不可重放时返回 `snapshot_expired`，不附最新页，不混版。并列用来源命名空间＋稳定事件键，确保可重复分页。
- **实时契约：**`readLive(scope)` 只读内存状态，返回按响应隔离的活跃行、新鲜度、计时依据、无值原因与独立的最近完成摘要，不随历史令牌冻结。源事件时间与读到时间分别跟踪，只有同一响应终态前已读到的合格输出计数可测速；不从文件 mtime 推断活动。可证活跃无合格计数保留该行 `—`；终态前不可观测不建该行；全不活跃只给一个全局占位。读数过期但活跃证据仍有效，保留该行 `—`；结束、取消或活跃证据过期才撤行。可见时独立刷新 `readLive`，不依赖历史轮询或提交事件；每来源的活跃证据有效期按 M0 证据配置，无依据不保活。无测速也照记用量。进行中、最近完成和历史区间平均按设计分开计算与标注，初扫／补读不点亮实时和最近完成；固定历史时段只看范围平均。
- **通过：**同令牌在新增、跨日及翻页后可复算，旧行修正或换账返回明确过期；并发回放区分可证活跃、仅终态与无活跃，完成或范围平均不填到首页实时行。两类查询均不触发重扫或联网。

### M2-02｜单页状态、单实例与窗口生命周期

- **前置／并行：**依赖 `M0-02` 的桌面骨架和 `M2-01` 的 IPC DTO；可用替身并行做页面状态，集成后过 M2，真机重复启动与唤醒留给 M4／M5。
- **交付：**首个[只读历史视图](#m2-history-window)已用现有 React 和 Tauri 桥接入 Kimi/Codex 筛选、逐笔明细和分页。前端只格式化 Rust 返回的统计；请求代号隔离过期响应。翻页使用原快照，失效时提示重载，不拼新版。[Alpha 主窗口](../../src/features/dashboard/Monitor.tsx)已增加时间 → 应用／来源 → 模型筛选、原生 SVG 趋势、三个平铺页签及独立实时查询。维护入口、系统级单实例和完整的隐藏／唤醒生命周期留待后续。
- **生命周期：**采集启动前做单实例协调，重复启动只激活旧主窗。关窗隐藏，最小化不建新窗；隐藏时停前端历史轮询，Rust 继续采集。显示时历史轮询默认 30 秒、可选关闭，关闭不影响采集或通知。Dock／重复启动恢复时，冻结页仅更新新数据或需重载提示并独立重读 `readLive`，不替换冻结历史；未冻结读最新。唤醒清过期实时窗口、按游标补扫；明确退出停止调度并提交或回滚在途批次，不配置开机自启。
- **通过：**用替身与合成输入验收筛选、分页、通知丢失、显隐和前后端竞态。冻结恢复不跳页，退出不留采集任务；价格与维护动作不用第二个窗口。

## M3 · 定价管理、隐私与可恢复维护 — [门禁](standalone-usage-acceptance.md#m3)

### M3-01｜本地价目写入与默认离线降级

- **前置／并行：**依赖 `M1-01` 的定价模块；可与 `M3-02` 并行，先约定生效覆盖版本与备份数据格式，管理界面接 `M2-02`。
- **交付：**在现有 `src-tauri/src/catalog.rs` 规则与账本的价目激活接口上接本地文件、IPC 和 `src/features/maintenance/` 的定价界面，不另做一套选价逻辑。IPC 读写本地价目、重载、预览与提交显式同步；`model-pricing.json` 是本地覆盖输入，不是可清缓存。校验非负和格式，临时文件原子替换，以版本／内容摘要与数据库最后有效快照对账；重启处理文件与数据库跨文件中断，不把两个落盘动作假称为一个 SQLite 事务。坏文件或目录获取失败保留最后有效版；缺价回填走账本写入接口，首次能估价才冻结，并对修改的旧行更新历史修订。
- **隐私与降级：**默认无任何公网请求，只在主动导入或明确打开自动同步后访问固定的 `models.dev` 公共价目，不上传事件或模型清单；网络请求不持有写库锁。来源错误以状态和安全计数展示；磁盘满或库不兼容时保留可读数据并提示不完整，不清旧账或另建空库。数据、备份和落盘诊断限当前用户权限，诊断用来源短标记而非项目路径；诊断／备份不含会话正文、原始 JSON 行或凭据；不把普通 SQLite 宣称为加密库。
- **通过：**断网、坏覆盖、缺价、零价和更高版本库均按门禁降级；合成源、旧库及 CLI 配置哨兵校验不变。默认网络隔离场景没有外连或端口监听；可选同步与失败用替身验证，不要求测试联系公网。

### M3-02｜Codex 重建、全库升级与时点回档

- **前置／并行：**依赖 M1 持久化与采集接口、`M2-01` 的失效语义、`M3-01` 的生效价目格式；影子导入和备份模块可在约定后并行，确认入口与 `M2-02` 合流。
- **交付：**拟建 `src-tauri/src/maintenance/{rebuild,backup,migrate}.rs` 和 `src/features/maintenance/` 的重建／恢复部位。`rebuildCodex` 分预览与明确确认，预览目标、已知缺失、备份位置；复用三个 Adapter 中的 Codex 解析实现，只在 Codex 暂存表建立事件、游标、基线与待定状态。`sync` 不直接与切换抢写；状态可查、任务可在切换前取消。
- **写入屏障与核账：**暂存期间允许增量入账；切换前拦住新的 Codex 提交，让已进入写事务的批次提交或回滚。在屏障内对照**最新已提交 Codex 账**，按旧事件键或可证的一一修正逐笔核对覆盖、合法差异和价格上下文；不是核对启动时快照或只比合计。已估价的匹配行沿用原版价目和原倍率复算，此前未估价的按首次成功冻结。源缺失、暂存落后、待定状态不完整或无法证明对应关系，都不删旧账，补齐后再核或停止。所有 Codex 写入口（包括补扫、跟进、延期重试和价目回填）都遵循屏障，提交时校验批次读取游标／账本时取得的分源写入代；切换事务再验核账时的 Codex 提交修订和生效价目版本，不允许旧批换票跨代提交。
- **备份与切换：**写入协调器确定备份点并协调价目更新，在应用数据目录 `backups/` 生成 SQLite 一致性副本（含已提交 WAL 内容）、对应已生效价目覆盖及版本／校验摘要。仅复制活跃 `.db` 不算备份；备份失败不切换。核对通过且版本仍匹配时，单事务只换 Codex 的事件、游标、基线、待定与写入代，并推进账本代；不能以暂存全库覆盖其他来源。失败、中断或不完整保留原账，成功后旧批作废并从新游标重读，通知发在提交后。
- **升级与回档：**schema 升级暂停全部写入，先备份 DB 与价目覆盖，再从现库迁所有来源和计价版本，不以重新读源替代迁移。回档先验证备份与兼容版本，明确备份时点以及之后所有来源可能丢失的已提交变更；停写后按整套 DB＋价目覆盖恢复，设置中断可恢复标记，不依赖原始日志存在。不能完成恢复则保留原套；恢复后旧查询令牌不可复用。
- **通过：**注入并行增量、旧批迟交、备份失败、写失败和中断，验证原账或新账完整，只有成功时才切代；Codex 操作不覆盖 Kimi／Claude。用含三来源的旧 schema 升级，移走合成源后仍可按指定时点恢复 DB 与价格，并复算已估价记录。

## M4 · macOS 首发 — [门禁](standalone-usage-acceptance.md#m4)

### M4-01｜首发产物、真机门禁与发布回退

- **前置／并行：**发布前 M0–M3 门禁通过；可提前在 macOS 准备打包配置和合成性能数据，不提前宣称支持某客户端的实时读数。
- **交付：**拟建 `src-tauri/tauri.macos.conf.json`、`src-tauri/tests/dashboard_perf.rs` 和手动触发的 `.github/workflows/release.yml`。产出独立标识的 `.app`／`.dmg`，明确支持架构和系统版本；只在另行授权后签名、公证、附票并发布。发布件附版本、校验摘要、许可证及实际通过的能力范围；签名和发布凭据不进入 PR 作业或应用。
- **通过：**用隔离用户和合成根在真机验证与旧应用并装、关窗采集、Dock 恢复、二次启动、最小化、睡眠唤醒及 `⌘Q`。以 **10 万条合成明细、近 30 天热查询 P95 ≤500 ms** 为待测目标，记录机型、系统、分布、预热、次数与计时口径，分看实际 IPC 和账本查询；不能用开发机冷启动或假接口代替。未达标记录差距、先检查查询计划与索引，不以简化对账口径换速度。
- **回退：**保留可验证的前版安装包和迁移前 DB＋价目覆盖备份。停止采集后，只有前版能读现有 schema 才可仅换安装包；否则经确认按 `M3-02` 回到兼容备份的时点再启用前版，不让旧版使用过新库，也不靠源日志补救已丢数据。

## M5 · Windows 随后 — [门禁](standalone-usage-acceptance.md#m5)

### M5-01｜平台适配、安装与等值对账

- **前置／并行：**复用 M1–M3；Windows runner、路径／换行／占用夹具和安装配置可与 M4 真机验收并行。正式交付排在 macOS 首发门禁之后。
- **交付：**拟建 `src-tauri/tauri.windows.conf.json`，扩展 `src-tauri/src/desktop/` 与 CI 的 Windows 工作项。用同一 Rust 账本、Adapter、迁移与备份，平台层处理 `%LOCALAPPDATA%`、文件身份和占用；提供明确的重新打开与退出入口（如托盘两项动作，不显示额度）。拟用按用户安装的 NSIS 包；明确 WebView2 版本与离线前提，测试已安装运行时或随包离线安装，不让应用首次运行静默下载。签名、分发权限另行授权，回退复用 M4／M3。
- **通过：**干净 Windows 环境验证中文／空格路径、CRLF、占用和归档移动、WebView2、重复启动、关闭后再开、退出与安装卸载。相同合成输入逐笔核对 macOS 和 Windows 的 Token、价格版本与费用；卸载不改来源或旧应用，不把删除账本当作默认回退。

<a id="m0-local-check"></a>
## M0 本地实施记录

- **M0-01：**三套合成输入和能力登记已落地。补上授权能力证据的版本、覆盖和终态前实读检查，以及样本原始字节哈希、行引用和跨记录归属的漏检。M0 只核对夹具与预期；M1 后来用临时 JSONL 和 SQLite 实跑了 [Kimi 跨批换账](#m1-kimi-wire)与 [Claude 逐字段合并](#m1-claude-replay)，仍不构成真实客户端取证。
- **M0-02：**前次本机通过 **113 项 Node 回归**。arm64 macOS 上按两份锁文件构建 React / Tauri 2 空壳并正常启动、退出；烟测核验「未运行采集」以及三种来源各自可见的「未观测」行，不再只数状态徽标。在 M0 阶段尚未接入账本；当前已有[只读历史视图](#m2-history-window)，还没有启用采集或实时测速。
- **未验收：**AC0-01/02 仍待授权后逐客户端、逐版本按原调用路径观察；空壳烟测不是来源能力、单实例、后台采集或性能验收。账本模块进展见下节。

<a id="m1-ledger-check"></a>
## M1-01 本地实施记录 · 首条 SQLite 链路

前次本机通过 **33 项 Rust 测试**：11 项[存储](../../src-tauri/tests/ledger_storage.rs)、4 项[跨模块回放](../../src-tauri/tests/ledger_replay.rs)、6 项 [Codex 归一](../../src-tauri/tests/codex_coverage.rs)、12 项[定价](../../src-tauri/tests/pricing.rs)。本机使用系统 SQLite，`rusqlite` 锁定 `0.37.0` 且未启用 `bundled`；`otool -L` 已确认账本测试执行文件链接 `/usr/lib/libsqlite3.dylib`。

- **落盘与回滚：**合成候选按来源和稳定键提交到磁盘 SQLite，关闭连接再重开，核对事件、游标、基线和待定状态。首次成功估价（包括明确零价）冻结上下文；已估价事件补正使用原价目与原倍率。无效批次整批回滚，不留下半笔账或推进游标。
- **对账：**单笔为 **570 Token / $0.000605**；三笔混合样本的已知总量为 **1148 Token**，缓存读与对应总输入为 **408:558**，已知费用 **$0.0006066**，缓存和估价覆盖各 **2/3**。这些汇总由测试从账本行复算，不是 M2 看板查询。
- **Codex：**配对合成序列落盘重开后保留两条独立终态，各 **12 输出 Token**；有据配对的 `token_count` 不新增。这一阶段的父 100／子 20、独立后缀及部分覆盖只有纯归一测试；后续的[合成文件端到端结果](#m1-codex-rollout)另列。

<a id="m1-catalog-check"></a>
### 版本化查价已接入账本

- **如何选价：**`Ledger::activate_catalog(&catalog)` 原子激活一份已验证的本地快照。不同来源各自查价；同一来源先分层（手动、已选公开、内置），每层内先原名、再有证据的规范名。例：原名 `a` 有手动 `$3/百万`，规范名 `m` 有已选公开 `$2/百万`，100 万新增输入估 `$3`；手动删除 `a` 后新记录未定价，不会绕到 `m`。显式零价仍是一次成功估价。通过 `Ledger::get` 返回的 `row.pricing_audit` 可读出版本、查找结果、匹配层与原名/别名依据。同版本内容变更或有非法条目时拒绝激活，上个有效版本保持不变。
- **历史何时变化：**激活新版、同一事件重投均不会重估已估价记录。Token 补正沿原版本和倍率；可信模型名改变时，在原版重查，原版无价或已删除则不再给金额。从未估价的事件可显式按 `(来源, 事件键)` 调用 `Ledger::backfill_price`，首次成功才冻结，不要求重读来源或移动游标。已落盘的旧式直接报价若没有原价目证明更正后的模型，也不借当前价。
- **库的兼容性：**v2 增加版本化价目，v3 增加 Kimi 文件断点和换账状态，v4 增加 Claude 离线回放证据，v5 增加 Codex 的文件断点、覆盖缺口和跨文件依赖，v6 增加各来源最近成功同步时间。`Ledger::open` 不会自动改写旧库，本机看板也不会迁移。已有本工具的 v1–v5 实验库须显式调用对应的 `Ledger::upgrade_vN_with_backup`（N 为旧版本号），先一致性备份（含已提交的 WAL），再事务升级到 v6。没有成功时间记录的旧库保留未知，不拿升级时间补填。备份目标必须是新文件，所在目录需支持硬链接；不需要原始会话。这不是 M3 的通用回档或价目文件备份。
- **查价阶段验证结果：**当时的本机离线回归通过 **58 项 Rust、113 项 Node**；含 8 项[选价](../../src-tauri/tests/catalog_lookup.rs)、8 项[历史补正与补价](../../src-tauri/tests/ledger_catalog.rs)、9 项[不可变价目及 v1 备份升级](../../src-tauri/tests/catalog_versions.rs)。测试只用合成价目和临时文件库，通过账本提交、关闭、重开和读回验证，不访问 models.dev。
- **查价阶段之后：**三来源的合成文件回放和 Kimi/Codex 只读看板已有下文的专项记录。[三来源合成文件的进程强杀恢复](#m1-crash-recovery)也已有独立证据。真实版本的字段与刷盘时机、自动采集，以及 M3 的价目文件与公开同步仍待验证；合成账本通过不等于整个 M1 或 M3 放行。

<a id="m1-kimi-wire"></a>
### M1-02：Kimi 单文件到 SQLite（合成回放）

- **已实现的入口：**`kimi::sync_file` 每次只读指定 sessions 根下的一个相对 `wire.jsonl`，不扫描 HOME，不由桌面自动启动。传给回调的是已读完整记录的起始字节和类型；测试只用夹具 `inputs` 给出会话、步骤、配对和封闭清单。`expected` 只用于断言。源时间、实际 Token、模型与生成时长从行内容解码；没有可靠首字字段就不报 TTFT。
- **换账结果：**[两种顺序的文件回放](../../src-tauri/tests/kimi_wire_replay.rs)逐批关库重开。只有 10 的正式结束，或只有闭合清单而缺另一步时，旧 30 保留；证据齐时一次换成 10 和 20 两行。另两条输出同为 10、20 但身份不明的记录仍隔离，不因同和入账。晚到 `usage.record` 只补模型，整套重放不复活旧 turn。已估价兜底须能在原冻结价目和倍率下对每个子步骤重新估价，不能用新价凑金额。[事务测试](../../src-tauri/tests/kimi_atomic.rs)还包括锁拒绝提交后重开：旧行、原游标和历史修订均不变，重试才切换。
- **断点与限制：**Unix 下按目录句柄逐段只读打开，不跟随所选根内软链。按字节确认完整 LF/CRLF 行；保留的单行内容上限 256 KiB，每批至多 256 行，正文缓冲上限 1 MiB。换文件、截短或已读前缀改写时，拒用旧游标，只能以新的流代从头重放。当前每次续读都会核验已确认前缀的完整 SHA-256，内存有界，但读取量随历史长度增长；尚未接每秒调度，也未做大文件性能承诺。参见[文件及断点检查](../../src-tauri/tests/kimi_file_safety.rs)和[解码检查](../../src-tauri/tests/kimi_decoding.rs)。
- **本机复验：**完整离线命令通过 **97 项 Rust、113 项 Node**，以及 Clippy、Tauri 构建和主窗口启动／退出烟测。冻结依赖构建未改写两份锁文件。
- **未验收：**真实 Kimi 版本的原生身份和覆盖证据、目录自动发现、Windows 的文件读取、正在生成的速度和完整隐私审计均不在本片段。后续对合成换账另做了[强杀恢复](#m1-crash-recovery)；无本机账本时桌面仍显示「未运行采集」。

<a id="m1-claude-replay"></a>
### AC1-04：Claude 只做离线回放

- **输入与边界：**[回放入口](../../src-tauri/src/ingest/claude/input.rs)只打开显式选定的 JSONL；不发现客户端，不联网，不需要安装、账户或订阅。消息 ID、模型和用量来自已读的行；阶段、修订和跨文件关联是[合成样本](../../src-tauri/tests/fixtures/claude/scenario.json)给出的证据，不是假定存在的客户端字段。
- **按字段合并：**[两种顺序](../../src-tauri/tests/claude_replay.rs)均逐批追加文件并关库重开。主消息最终新增输入 10、缓存读 8、缓存写未知、输出 7；晚到旧字段可补缺，不能把 7 改回 2。仅缓存行的四桶是 `0/8/0/0`，按测试价估 `$0.0000016`；另外两行缺桶，不估价。三笔已知输出合计 14，全量重放的行、金额、首入序号和历史修订不变。
- **补证与失败：**片段和游标一起持久化。重开后只需读取另一文件的证明，不重读原片段；必须同时满足显式关联及行内 `requestId`，以证明行内的 `message.id` 入账。证明本身不新增用量。同一字段的同阶段、同修订值冲突时整批报错，不推进本批游标；见[存储回归](../../src-tauri/tests/claude_storage.rs)。
- **本机复验：**完整离线命令通过 111 项 Rust、113 项 Node 回归，以及 Clippy、Tauri 构建和隔离窗口启动／正常退出。未改依赖锁文件。
- **到此为止：**这次验证不覆盖真实版本、HTTP 状态或刷盘／实时测速能力；桌面不会启用 Claude 采集。后续优先 Kimi、Codex 的看板接入。

<a id="m2-history-window"></a>
### M2 首条桌面链路：查看 Kimi / Codex 已记账历史

- **怎么用：**在仓库根运行 `./src-tauri/target/debug/agent-usage-monitor`。默认只读本应用目录中的 `usage.sqlite3`；库不存在时不建空库，显示「未运行采集」。坏库或格式不兼容会报错，不当作首次启动，也不在看板里迁移。点击「查看合成样例」进入独立的内存 SQLite；点击「返回本机账本」离开。没有任何一步需要客户端日志、代理、Claude 订阅或在线服务。
- **看到什么：**「全部」仅指本视图范围内有可信事件时间的 Kimi Code 和 Codex 历史，不是今日用量。按来源筛选，可以看记录数、已知 Token、缺项条数、已知估价／覆盖数和逐笔四桶。缺报、真零和未估价区分展示；事件时间按本机时区显示，会话用短标记而非原始 ID。
- **数据怎样到达屏幕：**本地 `main` 窗口仅获准调用 `read_dashboard`、`read_sync_status` 和 [`read_sample_preview`](#m1-import-preview)。第一个只能传数据集、来源、页码和续页快照，另两个只接受空对象，均不能传文件路径或 SQL。Rust 在一次短读事务中对同一集合求汇总并返回当前 20 条以内的明细，按时间、来源和稳定键排序。纯新增不挤入冻结页；旧记录补正、替换账本导致旧结果无法重放时返回 `snapshot_expired`。页面保留原页，手动重载后才换快照。Token 和十进制金额以字符串传递，前端不二次核算；可疑路径形状的模型名不作为可展示标识返回。
- **可人工对账的样例：**全部 4 条，已知 1,149 Token（1 条缺项），已知估价 `$0.0006066`，覆盖 2/4；Kimi 2 条、578 Token、覆盖 2/2；Codex 2 条、已知 571 Token（1 条缺项），覆盖 0/2，显示「未估价」而非 `$0`。UI 不内置这些结果，四条合成输入由 Rust 经正常 `activate_catalog` / `commit` 写入独立内存账本。
- **可复验的范围：**[账本查询](../../src-tauri/tests/dashboard_read.rs)、[本机／样例隔离](../../src-tauri/tests/dashboard_data.rs)和[页面回归](../../scripts/tests/dashboard-ui.test.mjs)覆盖过滤、冻结分页、竞态、金额精度和错误状态。用现有 React 与 Tauri 官方内置 `core.invoke` 即可交付这个视图，未增加 npm 依赖。界面已接读账，不等于已接后台采集；时间／模型筛选、趋势和分组、实时速度、自动刷新及持久窗口生命周期、10 万行性能目标仍待验。当前汇总和快照摘要按匹配行扫描，每次只返回一页，未做性能承诺。

<a id="m1-codex-rollout"></a>
### AC1-03：从 Codex 合成 rollout 增量入账并在主窗口读回

- **复现：**在本机仓库根执行 `python3 -B scripts/smoke-macos.py`（须有已构建的 debug 程序和 `seed_dashboard_smoke`，首次构建见下节）。第三个隔离场景把夹具分两次追加到临时 rollout，中间关闭 SQLite，再重开续读。真实主窗口的「本机 → 全部 / Codex」均显示两条 `synthetic-codex`，各 46 Token，合计 **92**，估价覆盖 **0/2**。这不是「查看合成样例」里的 571 Token，也不会把测试记录种入用户的数据目录。
- **输入口径：**[文件入口](../../src-tauri/src/ingest/codex/rollout.rs)只读显式根内的一份 JSONL；[夹具](../../src-tauri/tests/fixtures/codex/scenario.json)的 `evidence` / `cases` 证明哪些行配对、累计是否连续、具体覆盖哪些响应。只在读到对应完整行时交付关系。Token、事件时间、模型和原生响应 ID 取自行内容，不读 `expected` 造账。配对样本每条总输入 34、输出 12（已含推理 2），缓存读为明确的 0，未报的独立桶保持未知；区间只证实输出差额时，不把累计输入搬到差额行上。
- **跨文件和重启：**[文件回归](../../src-tauri/tests/codex_file_replay.rs)先读子累计 120，移走子文件。重开后只补父用量，读到对应分叉边界才入账：父 100、子新增 20。投递归档或换代从头读，行和首入序号不变。独立后缀 `110→130` 先记 20，父基线 100 晚到只补头段 10；区间 `100→130` 重叠不明时只有响应 10，覆盖证实后只补线程余量 20，累计回退继续待定。
- **提交和限制：**[事务实现](../../src-tauri/src/ledger/codex_store.rs)原子提交事件、已读字节及前缀指纹、会话、基线、缺口和待定依赖。截短／改写拒用旧断点；完整坏行／超限行可越过，但两侧不能直接取差，可证的独立响应继续入账。竞争中落后的批次和与旧账冲突的批次均不能推进游标。本条链路不扫描实际 Codex 目录，未验证具体版本、刷盘时机、实时速度及大文件性能。合成文件入账进程的强杀恢复另见下节。尚无后台调度或面向用户的导入命令。

<a id="m1-crash-recovery"></a>
### AC1-01：提交前／提交后未通知的进程强杀恢复

- **故障怎样发生：**[回归入口](../../src-tauri/tests/crash_recovery/mod.rs)用三种实际文件读取函数写各自的临时 SQLite。提交前，在写连接上观察到事件及游标均已写入后，阻塞 SQLite 的 commit hook；提交后，在文件读取函数成功返回、测试调用方尚未发送通知时阻塞。父进程等到对应位置才对自己启动的子进程发 `SIGKILL`，并核对退出信号；对照进程在相同位置放行并送达通知。不按固定延时猜故障点。仅 Unix 测试构建启用原有 `rusqlite` 的 `hooks`，不向应用、WebView 或客户端暴露终止开关。
- **重开怎样判定：**三个来源 × 两个故障点，在 `DELETE` 回滚日志和 `WAL` 两种模式下共 **12 次强杀、12 次正常对照**。重开先读账，不先重放：提交前只能见旧事件、旧游标和旧待定；提交后即使丢了通知也是完整新账，同一游标再读 **0 行**。随后用新流从头重投，对比稳定键、首入序号、Token、费用快照、基线、待定和历史修订。这是进程突然退出，不是模拟断电，也没有测试正式桌面通知总线。
- **对账实例：**[Kimi](../../src-tauri/tests/fixtures/ac1-01/wire.jsonl) 的一笔 200 兜底换成两个子响应 120 和 80，估价分别 `$0.0012`、`$0.0008`；未证明归属的另一条不入账。[Codex](../../src-tauri/tests/fixtures/ac1-01/rollout.jsonl) 的计数在响应到达前保持待定，配对后只记 90、另存累计基线 90。即使换账前后总量相同，也必须逐键与对照一致。本机只读看板接口在没有通知、也未重扫时读到 **3 条／290 输出 Token，估价覆盖 2/3**。Claude 另用原有合成片段：同一消息补到 `10/8/未知/7`，仅缓存行估 `$0.0000016`；移走原片段后，仅补另一文件的关联证明即可释放待定，三笔共 14 个已知输出 Token。
- **单独复验：**先设置下节的项目内 `HOME`、`RUSTUP_HOME`、`CARGO_HOME`、`PATH` 和离线变量，再运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --lib crash_recovery`。无需客户端、订阅、联网或真实用户目录。上述 290 只用于验证终态历史，不是 AC2-01 的实时测速结果。

<a id="m1-delivery-matrix"></a>
### AC1-01：空库整扫、逐行跟进与重叠回放的逐笔对账

- **同样的输入，不同的读法：**[集成回归](../../src-tauri/tests/ingest_schedules.rs)从没有用量记录的磁盘账本出发、使用同一固定价目。整扫先写齐四个合成文件，先投递 Claude 的证明文件；逐行模式每次只追加和确认一行，最后才投递证明。交错模式让从头扫描的读取方先追过跟进方，再交换先后；每批关库重开，并核对各自实际读到的起止字节。证据尚未补齐时，Kimi 只有旧 200，Codex 的 90 保持待定，Claude 的消息有输入但输出未知。原 Claude 片段被移走后，单靠另一文件仍可释放待定。分叉、归属、计价口径不从数值相等推断；与强杀回归共用[夹具输入与绑定](../../src-tauri/tests/support/ac1_inputs.rs)，预期金额与 Token 单独断言。
- **逐笔结果：**三种读法最终都是同样六笔。Kimi 两个子响应分别输出 120 和 80，费用 `$0.0012` 和 `$0.0008`；未归属行仍隔离。Codex 的 90 只记一笔、基线为 90、未估价。本机看板的 Kimi/Codex 小计仍是 **3 笔／已知 290 Token／已知 `$0.002`（覆盖 2/3）**。Claude 的两个不同消息各输出 7，另有一笔仅缓存读 8、输出为明确的 0、费用 `$0.0000016`。三个来源的事件时间、身份、Token 分桶、费用及价格依据逐键对齐。独立账本间不要求物理首入顺序或本地修订号相同；同一账本重复投递已见证据时，这些旧行的首入序号、修订和金额不能变化。
- **读取边界：**[三个来源的字节断点回归](../../src-tauri/tests/ingest_schedules/byte_edges.rs)分别用同模型、同时间、同用量的独立响应对照同键重投。保持修改时间不变，在 UTF-8 汉字中间和 CRLF 的 LF 之前分两次停下：只确认之前的完整行。截短后，即使在同一文件上重新写到原大小与原修改时间，已读前缀不同就拒用旧游标；用新流读入已记过的 B，再连投两次新的 C，最后只有 A、B、C 各一笔。
- **复验与边界：**按[本机离线复验](#local-offline-check)设置项目内环境后，运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test ingest_schedules`。专项 5 项通过；未新增运行依赖、未改账本格式或客户端能力登记。这里交错的是测试驱动的文件读取，不是后台自动发现、真实客户端采样、性能或实时测速验收。

<a id="m1-sync-once"></a>
### M1-02：显式文件的单次同步与故障隔离

- **调用方式：**Rust 的 [`sync::sync_once(&ledger, &mut selected)`](../../src-tauri/src/sync.rs)只使用已打开的本应用账本和调用方明确选定的文件。`SelectedFile::{kimi,codex,claude}` 复用原有根、相对文件、流代键和逐完整行证据回调。未选的来源返回 `NotSelected`，不查 HOME；不会从文件名猜配对、启动客户端、自动重扫目录或覆盖旧库。
- **进度是什么意思：**每个文件以首次安全打开时的大小为本轮上限，按批轮流读取；上限之后追加的数据留给下一轮，撕裂尾行保留在断点之后。报告按来源分组，文件用输入序号标识。已确认字节／完整行只计本轮成功的批次；`through` 是本轮最后已知断点，不把其他写入者的进度算进来。`ReadThrough` 只表示读到选定文件的本轮末端，不代表该客户端用量采齐。`Incomplete` 可以是等待半行、有文件失败或本轮有 Kimi 隔离行／Codex 缺口；`Failed` 表示所选文件全部失败且本轮没有确认行。隔离／缺口行数不是全部待定事件数，读过的行也不是新入账笔数。
- **失败和重试：**缺文件、权限不足、选项无效、文件被替换／截短、记录被拒、写入竞争和存储失败分开报告。报告不带原路径、流名、事件键、正文或原始错误串；可定位的拒绝记录只给字节偏移。同一来源重复选择同一流键，在读任一歧义项前全部拒绝；其他文件照常。已提交前批保留，失败批不越过；重新调用会复读未确认部分，不重算成功的账。
- **验收证据：**[10 项集成回归](../../src-tauri/tests/sync_once.rs)使用实际文件与临时 SQLite。Kimi 文件缺失时 Codex 的 90 输出照记，补回 Kimi 文件只新增其 120；Claude 一份文件没有读权限时，同来源另一份和 Codex 都能提交。另测 257 行跨批、追加不追尾、坏行所在批整体回滚、只读账本不记成功、半行续读和流键冲突。按[本机离线复验](#local-offline-check)设置项目内环境后，可单跑 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once`。
- **边界：**桌面同步按钮、IPC 写命令、后台调度和真实版本的字段映射尚未接入，原生窗口仍只读账本。这不是实际磁盘满、全局文件访问审计或完整 AC3-03 的验收。分来源入账回执和持久成功时刻见[下节](#m1-sync-receipts)。

<a id="m1-sync-receipts"></a>
### M1-02：实际入账回执和最近成功同步时间

- **实际写了什么：**`FileReport.effects` 与 `SourceReport::effects()` 分别报告文件及来源的实际账行新增、补正、撤下，以及待定新增、证据更新、解除和新建隔离项。来源结果是各个**已提交批次**的和，不是扫描前后全库条数相减；不含其他写入者的操作、失败批次或只推进游标的重扫。同一批内先暂存又解开的记录不算作两次待定变化；跨批时则各计一次。这些计数属于本次调用，不是持久历史累计。
- **三种来源的对账实例：**[Kimi 回归](../../src-tauri/tests/kimi_sync_effects.rs)把旧 30 换成 10 和 20：回执为新增 2、撤下 1，而不是新增 1。已收到终态但未记账的步骤才计待定，空的覆盖清单占位或只有模型名不计。[Codex / Claude 回归](../../src-tauri/tests/sync_once/effects.rs)：Codex 的配对计数先待定，补响应时新增一笔、解除一项；缺父基线变为缺分叉证明是原待定更新，不另加一项。Claude 的迟到字段只有改写已记账行才算补正；另一文件的证明能解开已落盘片段。Kimi 重投同一条隔离记录可再次报 `flagged_lines`，但 `isolated_added` 只计真正插入的新项；Codex 缺口按流代和字节位置存储。
- **成功时间的含义：**`SourceReport.last_success_ms` 和只读方法 `Ledger::last_sync_success_ms(Source)` 返回本机完成检查的 UTC 毫秒，未成功过为 `None`，不取日志时间或 mtime。只更新本轮被选且所有选定文件都 `ReadThrough`、本轮未标记缺口／隔离的来源；即使没有新行也可更新。失败、部分成功、半行或未选中保留旧值，系统时钟回拨不倒写。成功检查不表示所有历史已采齐或所有待定已解开。
- **故障与升级：**各文件批次独立事务提交，来源成功时间在报告收尾时另行持久化，不改账本历史或来源写入修订。此时若时钟无效或状态写入失败，`completion_failure` 给出原因：保留原时间（无法读取则未知），已提交的账和回执仍有效；若在收尾前退出，时间可以落后于账本。v6 新库或从 v1–v5 [显式备份升级](../../src-tauri/tests/catalog_versions.rs)后不会虚构此前的成功时间。
- **复验：**按[本机离线复验](#local-offline-check)设置项目内环境后，运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once --test kimi_sync_effects --test catalog_versions`。实际完成时间的重开、分来源隔离、无新增、回拨、时间写失败见[时刻回归](../../src-tauri/tests/sync_once/success.rs)。本次仍未接入用户日志、后台发现或桌面写权限。

<a id="m2-sync-status"></a>
### M2-01/02：主窗口只读查看最近成功同步时间

- **入口：**本机历史页底的「来源状态」默认展开，可折叠。无本机账本仍显示「未运行采集」和三个「未观测」；有库但从未成功检查的来源显示「尚无成功记录」。有记录的来源用本机时区显示最近一次成功检查所选文件的时刻。即使历史只筛选 Codex，状态仍分别列出 Kimi Code、Codex 和 Claude Code；这不改变明细范围，也不代表已安装、最近使用时间或已采齐。
- **只读约束：**[本地命令](../../src-tauri/src/dashboard_ipc.rs)只接受空参数，使用本应用固定账本，按一个短读事务取三项 UTC 毫秒字符串或 `null`，不读会话、不写库、不迁移。首次读到本机账本、从样例返回或重载第一页时读状态；单点「刷新状态」只读状态，不改历史快照、筛选或页码。样例不调用该命令、不显示本机状态。状态读取失败不显示原始错误，也不清掉仍可读的历史。
- **证据：**[账本读回](../../src-tauri/tests/dashboard_data.rs)、[主窗口页面](../../scripts/tests/dashboard-ui.test.mjs)和[可见性探针](../../scripts/tests/smoke-rendering.test.mjs)验证无库、有历史无成功记录、实际时间与合法零时刻、状态响应迟到、读取失败和翻页互不干扰。临时 HOME 的三场原生窗口分别验证无库、43 Token 但无成功记录、92 Token 且只有 Codex 显示固定测试时钟的本地时间。进入样例再返回后，账本、边车和状态均未改变。

<a id="m0-structure-sample"></a>
### M0-01：一次性计量结构核对（非版本放行）

- **范围：**经单独授权，在本机默认会话目录中各选一份近期 Kimi 和 Codex 文件。每份只检查首尾合计最多 2 MiB 的完整行，保留白名单字段结构和聚合个数。下列是抽样窗口计数，不是完整文件记录数、请求数或 Token 总量。没有输出或留存原始行、正文、标识值、实际路径，未读凭据或配置、未改路由、未联网、未入账。临时核对程序已移除。此授权不延续至新增观察或历史导入。
- **Kimi：**样本中 `context.append_loop_event` 包裹的 `event.type=step.end` 有 95 条；其中均见整数 `time`、`event.llmStreamDurationMs`、`event.usage.{inputOther,inputCacheRead,output}`，以及 `agentId`、`event.uuid`、`event.turnId`、`event.messageId` 结构。另有 95 条顶层 `usage.record`，含 `model` 和 `usage`。等量不能证明逐一配对，未核对时间单位、字段包含关系、键稳定性或归属。不能把 `inputOther` 直接认定为新增输入，也不能把未证实的写缓存算成零。
- **Codex：**81 条 `event_msg` 的 `payload.type=token_count` 含 `info.last_token_usage` 和 `info.total_token_usage`；另见 80 条 `payload.usage` 及 14 条 `payload.token_usage` 结构，均有 `payload.response_id` 字段。字段名包括 `input_tokens`、`cached_input_tokens`、`output_tokens`、`reasoning_output_tokens`、`total_tokens`。发现 `forked_from_id` 线索；4 条 `task_complete` 中见 `duration_ms`、`time_to_first_token_ms`，不能据此认定为单次生成时长或可实时测速。该次结构抽样未比较标识值，三类计量不可相加或视作三组独立调用。
- **默认处理：**[未适配计量回归](../../src-tauri/tests/sync_once/unmapped.rs)仍要求原入口停止该批、报告安全字节位置且不推进断点。其他选定文件可继续。Kimi 嵌套结构须走下节的独立入口，Codex 两种响应结构须有[逐行来源和归属证明](#m1-codex-meters)；没有相应证明仍不确认该批。本次抽样没有识别具体客户端版本、验证实际路由或连续观测任务，`capabilities.json` 只记录字段线索，AC0-01/02 仍待另行取证。

<a id="m1-kimi-nested"></a>
### M1-02：Kimi 嵌套步骤与模型补证（合成文件）

- **范围：**[`SelectedFile::kimi_nested`](../../src-tauri/src/sync.rs) 是显式选择的 Rust 回放入口，沿用原有的根目录限制、完整行断点、分批事务、同步回执和看板。未启用目录发现、版本自动匹配或实际会话导入。此前的平铺 `SelectedFile::kimi` 仍拒绝嵌套计量；不要对同一文件交替使用不同口径。没有再次获取用户样本。
- **身份和输入：**[嵌套解码器](../../src-tauri/src/ingest/kimi/nested.rs)只接收有独立归属证明的 `context.append_loop_event` → `step.end`。会话范围由调用方给出，并核对记录内的智能体、回合、消息和终态事件标识；用长度前缀和 SHA-256 组成稳定键，不用时间、文件名或相等用量充当身份。这里的独立性和键稳定性是夹具约定，不是已验证的实际协议。没有独立证据、与旧汇总可能重叠或混入其他计量格式时，不应强行绑定；缺证或不匹配时拒绝该批，保留原游标。
- **用量与时间：**[全新合成记录](../../src-tauri/tests/fixtures/kimi-nested/wire.jsonl)约定 `inputCacheRead` 和 `output` 为独立计数，`inputOther` 仅在调用方证明其为新增输入时计入，缓存写未报不补零。按示例明确指定的 Unix 毫秒和流式生成时长口径，读得 36／12／未知／18，已知 **66 Token**，生成时长 1,500 ms，首字时长未知；有单价也不估价。未确认 `inputOther`、时间单位或生成时长含义的对照只保留读缓存 12、输出 18，已知 30，时间未知不进入时间范围查询。不能据此宣布实时测速可用。
- **配对与验收：**顶层 `usage.record` 必须有明确的 `ModelFor` 证明，且智能体及附带的回合／消息标识与目标一致，才只补模型。即使模型提示随附输出改成 999，也不改写步骤的 18。[专项回归](../../src-tauri/tests/kimi_nested.rs)覆盖提示先到、半行后续读、关库重开、从头重扫、等值异键、错配、异常计数、失败后补证重试和只读看板读回。按[本机离线复验](#local-offline-check)设置项目内环境后，单跑 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test kimi_nested --test sync_once`。

<a id="m1-codex-meters"></a>
### M1-02：Codex 多种计量的合并与归属（合成文件）

- **输入边界：**原文件读取入口继续使用 `SelectedFile::codex`。只有调用方对已读完整行显式给出 [`Binding::Payload` 的证明](../../src-tauri/src/ingest/codex/payload.rs)，才按指定的 `usage` 或 `token_usage` 解释这笔当前线程的独立响应。`response_id` 必须与证据一致，行内附带的会话、线程及回合也须匹配。测试约定响应 ID 在来源内稳定唯一，推理已含于输出；是否为全口径输入、时间戳是否代表完成时刻分别指定。没有依据不推算总输入、不拿接收时间当完成时间。外层类型名、证明和数值均为合成，不是任何客户端版本的放行规则。
- **去重与补证：**[五行样本](../../src-tauri/tests/fixtures/codex-meters/rollout.jsonl)含线程头、A 的配对计数、A 的两种响应计量及独立的 B。每笔总输入 40 已含缓存读 16，输出 10 已含推理 3，因此是 **两笔各 50、合计 100 Token**，不是把所有行或所有字段相加。未报的新增输入和缓存写保持未知，不估价。A 的 `token_count` 先到时只记待定并保存基线；`token_usage` 释放待定，后到的 `usage` 可补齐模型和可信时间，保留原首入序号。反序或已见证据重投不覆盖已知值。不同字段同时出现、明确身份不符或已确认字段相互矛盾时，失败批次不推进游标。
- **累计与父子：**子会话已独立记 10，后来只投递父基线 100，若子累计 130 明确覆盖该响应，则只新增线程余量 20，另计父自身 100，三笔输出合计 130。`forked_from_id` 只用于核对父关系，不替代连续性或覆盖证明；缺少覆盖清单的差额仍待定。累计输入不会复制到仅能证明输出的余量行。
- **复验：**按[本机离线复验](#local-offline-check)设置项目内环境，执行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test codex_file_replay --test sync_once`。见[多计量回归](../../src-tauri/tests/codex_file_replay/meters.rs)。没有再次抽样、读取真实会话或导入个人账本；AC0 版本识别、响应键稳定性、计量语义、模型关联和在线时序仍须独立验证。

<a id="m0-meter-check"></a>
### M0-01：两来源的限量聚合核验（非版本放行）

**范围与分母。** 本次另获一次性授权，与[先前的结构抽样](#m0-structure-sample)分别统计。只读 Kimi、Codex 默认会话目录中各一份最近的计量文件，拒绝软链接和多硬链接。每份取开头 128 KiB，另取尾部，合计不超过 2 MiB。只比对完整行，在采样窗口之间、解析中断处和会话头处重新分段。分别解析 1,040 行和 426 行。以下是窗口内的记录或可比对数，不是完整文件统计、独立请求数或个人用量。

#### Kimi：相同用量不能直接绑定模型

- **字段。** 嵌套的 `step.end` 和顶层 `usage.record` 各 75 条。两类各 75/75 有 `agentId` 及非负的 `inputOther`、`inputCacheRead`、`output`，各 74/75 读缓存非零，**各 73/75 读缓存大于 `inputOther`**。不能把 `inputOther` 当作已含缓存读的总输入；没有独立的总量等式证明它就是新增输入。两类各 75/75 命中 `inputCacheWrite` 或 `inputCacheCreation`，只统计了两个候选名的并集，未区分具体名称或是否非零。上次结构抽样未检查这两个名称，不能从合成样本缺字段推断真实写缓存为零。
- **身份与配对。** 步骤的 `(agentId, turnId, messageId, uuid)` 组合 75/75 完整且互异，未验证重放稳定性。模型提示 75/75 有 `model`，但所查标识中没有能直接连接到对应步骤的键。按连续片段和智能体比较三项用量并保留重复次数，**74/75** 找到唯一的一对一候选，歧义组 0；按同智能体、相同时间戳匹配则为 **0/75**。不推断其余记录的成因。
- **顺序与时间。** 同一片段、同一智能体只看上述两类记录，`usage.record → step.end` 相邻的 74 对中，74/74 三项相同，按毫秒假设仅 **54/74** 间隔在一秒内。强制一秒窗口会漏掉其中 20 对；反向相邻的 75 对中 0 对同量。两类各 75/75 的 `time` 数量级符合 Unix 毫秒（按 2000–2100 年范围筛查），不是单位证明。75/75 步骤的流式时长达到设计的 100 ms 门槛；同片段、同智能体、同回合可比较的起止中，74/74 流式时长为正且不超过墙钟间隔。这不证明实际生成区间、首字时长或终态前可测速。

#### Codex：累计与本次量吻合，另一类响应仍待核对

四类计量均检查 `input_tokens`、`cached_input_tokens`、`output_tokens`、`reasoning_output_tokens`、`total_tokens`。下表「等式与边界」指总量等于输入加输出、缓存读不超过输入且推理不超过输出。各行可能描述同一消耗，不能相加。

| 计量 | 五项完整且时间戳带时区 | 等式与边界均成立 | 缓存读为正 | 推理为正 |
| --- | --- | --- | --- | --- |
| `token_count` 的 `last_token_usage` | 53/53 | 53/53 | 53/53 | 40/53 |
| `token_count` 的 `total_token_usage` | 53/53 | 53/53 | 53/53 | 53/53 |
| `payload.usage` | 52/52 | 52/52 | 52/52 | 39/52 |
| `payload.token_usage` | 6/6 | 6/6 | 6/6 | 6/6 |

- **包含关系与差分。** 再加任何正的缓存读或推理数都会超过对应总量。连续段内可比的相邻累计中，**52/52** 的五项差分均等于本次量，无回退或停滞；另 1 条没有可比前序，不从零做差。累计差分与同笔本次量只取一次。
- **主响应。** 1 个会话头的标识与会话标识一致。`usage` 的 52/52 有模型、回合和响应标识，52 个响应标识互异，线程与会话标识相等且匹配文件头。52/52 能在各自片段内唯一匹配本次量的五项数值，歧义组 0；但未在 `token_count` 本次量上核对到对应 `response_id`，数值相等不能证明响应身份。
- **待核对。** `token_usage` 有 6 个不同响应标识，与 `usage` 共享 **0** 个；五项数值与 `usage`、`last_token_usage` 的匹配均为 **0/6**。不能认定是主响应副本，也不能认定是独立新增消耗。须单列待核对，不合并、不相加、不静默丢弃。上节合成回放的共享标识仅是测试前提。本次没有可比的 `task_complete` 或父子归属证据。

**核验边界。** 先以合成文件检查单文件读取上限、脱敏、断段、重复、回退、异常计数和多候选。真实比对只在内存中进行，只留聚合结果，不留正文、路径、标识值、时间值或单笔用量。临时工具已移除。未读配置或凭据、未联网、未改路由、未入账、未观察 Claude。此次授权已用完；[能力登记](../../src-tauri/tests/fixtures/capabilities.json)只更新字段线索和待证事项，不据此启用实际版本、导入或后台采集。

<a id="m1-import-preview"></a>
### M1-02 / M2：合成导入预览（只读）

在仓库根运行 `./src-tauri/target/debug/agent-usage-monitor`，点「合成导入预览」，无需先建账。原有样例是两份合成输入，与「查看合成样例」中的四笔历史分开；[B2 格式核对](#beta-review)在独立折叠区展示另一组合成差异。关闭后回到原来的本机账本页。没有选择用户文件或确认导入的按钮。

| 内置输入 | 可计入 | 合并重复计量 | 待核对 | 未覆盖 |
| --- | --- | --- | --- | --- |
| [Kimi](../../src-tauri/tests/fixtures/preview/wire.jsonl) | 1 笔，已知 27 Token，有缺项 | 1 条 | 1 项：模型提示未配对 | 1 项：未适配的计量结构 |
| [Codex](../../src-tauri/tests/fixtures/preview/rollout.jsonl) | 1 笔，73 Token | 1 条 | 3 项：本次计数未配对、另有响应缺少归属证明、累计回退 | 1 项：缓存读超过总输入 |

- **如何核对。** Kimi 只计缓存读 20 和输出 7；`inputOther` 和写缓存候选均未证实，不计也不补零。相隔 2.5 秒的同量提示不能证明模型归属。Codex 输入 64 已含缓存读 48，输出 9 已含推理 5；累计从 120 到 129 与本次输出相符，不足以证明同一响应，再回退到 20 不产生新增量。`可计入` 是样本内可证用量，不是相对个人账本的新增量。问题按项统计，数量不能相加推算请求数或物理行数。
- **隔离与复用。** [内置样本诊断入口](../../src-tauri/src/preview.rs)只接受已提供的字节、口径和按本次输入行号给出的证明；序号只定位证据，不当作响应身份。复用 Kimi 嵌套解码、Codex 解码与同键合并、区间归属及 `Tokens::known_total`。不调用 `sync_once`，不接收账本、文件路径或游标。单份输入最多 1 MiB、256 行，超出整份标记未覆盖，不截取前缀充当完整输入；完整单行上限 256 KiB。损坏行中断累计连续性，半行不解码；没有可计记录时已知量为空，不是零。
- **桌面范围。** [命令](../../src-tauri/src/dashboard_ipc.rs) `read_sample_preview({})` 只接受空对象，由[内置样本](../../src-tauri/src/preview/sample.rs)提供固定输入与合成证明。仅返回分来源的计数、十进制 Token 字符串或空值、预定义原因，不返回正文、路径或标识。[窗口](../../src/features/dashboard/PreviewScreen.tsx)不混入账本历史，不因预览刷新本机同步时刻。该权限不含通用文件访问、提交、网络或后台采集。
- **证据。** [Rust 回归](../../src-tauri/tests/preview.rs)覆盖重复、同键冲突、不同步骤同量、提示先到、响应缺证、回退、跨坏行、损坏的会话头、半行、超限及可重复的聚合回包。[页面回归](../../scripts/tests/dashboard-ui.test.mjs)另验迟到响应、损坏回包、大整数与冻结页恢复；[隔离窗口](../../scripts/smoke-macos.py)在五场中均实际打开、核对两张卡并退出，再检查原有历史、来源状态和样例切换，账本与边车指纹不变。未验证真实文件预览、跨窗口合并、版本适配或历史导入。

<a id="m1-file-preview"></a>
### M1-02：单文件预览、确认与同步逐笔对账（隔离合成环境）

**与桌面演示的区别。** 上节诊断按合成输入解释字段和缺项，不查询账本。这里的 [Rust 文件预览](../../src-tauri/src/preview/file.rs) `preview::file(&ledger, selection)` 则回答「以当前账本和断点为准，这一次将改变哪些记录」。只在 Rust 中接收显式选择的 Kimi 或 Codex 文件及证据，不向桌面暴露路径、事件键、原始行或提交操作。测试只使用临时目录、合成文件和隔离 SQLite，不是个人用量导入。

- **先预览。** [SQLite 内存副本](../../src-tauri/src/ledger/preview.rs)在同一读事务下取得账本快照，在副本上复用[普通同步](../../src-tauri/src/sync.rs)的文件读取、解码、去重和入账逻辑。`report()` 是预计读进度和逐批操作计数；`changes()` 按稳定键列出新增、补正或撤销前后的净变化，包含时间未知的记录。原账事件、游标、基线与成功时间均不写。严格解码拒绝任何一批即不发放计划，已演练的前批也随副本丢弃；这与普通同步逐批持久提交不同。
- **只确认预览范围。** `confirm()` 消耗一次性计划，仅提交预览时已解码的完整行，不再调用证据回调。预览签发前及确认事务提交前按[文件身份和前缀 SHA-256](../../src-tauri/src/ingest/kimi/wire_file.rs)复核原范围，包含未完成尾行。覆盖、截短、换文件或同长改写均拒绝。纯追加不扩大范围：新内容及后来补全的尾行留给下一次预览；有追加、半行或隔离行时不更新完整同步时间。
- **账本变化。** 计划绑定原连接。生成逐笔差异和确认时检查同连接 `total_changes` 与其他连接 `data_version`；其他来源写账也可能改变首入序号，需重做预览。确认在一个写事务中重放各批、核对实际操作计数、隔离行数及变动行结果；不一致或文件复核失败则回滚。成功时间仍按原同步规则在提交后单独记录。文件复核与 SQLite 提交不是跨文件原子锁，复核之后的新变化留给下一轮检查，不能把它们当作已预览内容。
- **边界。** 单次限定一份文件，首次读取的文件总长不超过 1 MiB，最多 1,024 条新完整行，SQLite 快照按页计最多 32 MiB。超限返回 `PreviewLimit`，不以截取前缀代替整份预览。使用现有 `rusqlite` 的 `backup` 功能，不新增包或变更库格式。[大文件分段预览](#m1-scan-preview)另走只读入口，不放宽确认限制。未实现跨文件联合确认、重启复用计划或真实客户端授权映射。

**复验。** 按[本机离线复验](#local-offline-check)设置环境，运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once --test kimi_sync_effects preview`。共 12 项新增回归：

- [文件和账本](../../src-tauri/tests/sync_once/preview.rs)：Kimi 同一终态重复只新增一笔已知 27，Codex 从头重扫已存在响应与同量异键响应只新增后者 73；逐笔与普通同步和重开读回核对。另验追加分两次、半行补全只补模型、同连接和其他连接写账、预览过程中改写、拒用旧文件与半行、只读库、大小及行数上限、第 257 行拒绝后原库无前批进度。
- [换账](../../src-tauri/tests/kimi_sync_effects.rs)：撤销旧汇总 30，新增 10 和 20。总量不变，预览仍列出三处变化；确认重开后只保留两笔正式步骤。

<a id="m1-scan-preview"></a>
### M1-02：大文件分段只读预览（隔离合成环境）

[分段入口](../../src-tauri/src/preview/scan.rs) `preview::scan(&ledger, selection, progress)` 只读显式选定的一个 Kimi 或 Codex 文件。与上节不同，结果是聚合报告，没有 `confirm()`。不向桌面开放路径或写入，不保存原始行、预览断点或待提交批次。用户取消、退出或重开后，从原账本已确认的游标重新检查未确认部分；即使读完也不改原账本、游标、累计基线或成功时间。

- **读到哪里。** [读取器](../../src-tauri/src/ingest/kimi/wire_file.rs)首批固定文件末端，核验原断点，此后只在同一预览内续用 SHA-256 中间状态，不再每批重读整段前缀。每批最多 256 条完整行，保留的行缓冲合计不超过 1 MiB，单行上限 256 KiB。超长行仍要读到行尾才能判定；取消在批间生效。回调只报告起点、已读完整行末端、固定上限、完整行和隔离行数，剩余字节含半行，不含随后追加的内容。进度是临时值；发布结果前重新核对整个固定前缀和账本版本。文件被改写、账本冲突、严格解码失败或取消均不发布部分总量。
- **能计多少。** [账本副本](../../src-tauri/src/ledger/preview.rs)跨批保留身份、关联和累计基线。回执 `effects` 按操作计数；按稳定键逐笔比较最终状态，分别汇总净新增、原记录补正后的值、已移除的旧值，不把补正当新增。`source_pending` 是副本中整个来源仍待核对的计量数，可能含此前待定，不是这份文件新增的问题数。读到末端与是否有缺口分别判断；有追加、半行、隔离行或来源待定时 `needs_review()` 为真。Token 缺项和模型覆盖另计。预览初始账本上限 32 MiB，扫描副本主库和临时索引页分别最多 48、4 MiB；这不是进程内存上限。密集输入超限返回 `PreviewLimit`，不返回前几批的汇总。
- **专项证据。** [8 项回归](../../src-tauri/tests/sync_once/scan.rs)中，Kimi 终态与晚到模型跨段且终态重投，操作为新增 1、补正 1，净新增仅 1 笔已知 27，模型已补。Codex 明确连续且不重叠的累计 120→129 只计 9；中间有坏行或回退到 20 则待核对。另验半行在预览时补齐 CRLF 留到下次、取消后重开只读库、同长前缀改写、其他连接写账、18,000 个不同长标识触发容量保护，以及可确认的小文件入口仍拒绝超限输入。

#### 分段扫描资源实测

Mac18,5，arm64，macOS 27.2.1，Rust 1.95.0，未优化测试构建。三档都从空的隔离账本开始。每行 1,024 字节，32 行中 1 条为有独立身份的 Kimi 步骤（120 Token），其余非计量；按行生成，不缓存整份文件。每档串行启动 3 个独立进程。`Instant` 只计调用预览至返回，含副本、汇总与完整前缀复核，不含造样。峰值 RSS 为 `/usr/bin/time -l` 测得的整个测试进程，含造样和运行时。未清系统缓存，不推算发布版性能或 AC4-03 热查询指标。

| 文件 | 行数／批次 | 首次进度（µs，三次） | 总耗时（µs，三次） | 总耗时中位数 | 峰值 RSS（字节，三次） |
| --- | --- | --- | --- | --- | --- |
| 1 MiB | 1,024／4 | 12842 / 5998 / 6156 | 50379 / 31738 / 31173 | 31.738 ms | 7307264 / 7274496 / 7208960 |
| 8 MiB | 8,192／32 | 6149 / 5920 / 6068 | 252529 / 245893 / 251946 | 251.946 ms | 7585792 / 7487488 / 7585792 |
| 64 MiB | 65,536／256 | 6411 / 6035 / 6421 | 2061292 / 1992758 / 2038313 | 2,038.313 ms | 8830976 / 8896512 / 8945664 |

按上表顺序，三档输入的 SHA-256 分别为 `fd370177abe39d90877872e962f32a04283e53d82123c6f42db56900069b4468`、`37335e15698029b8122252fe0241de721651c8af450a91bc452225ed4595544e`、`862fa564b0384f04979f7b9435583c225ad183fbdbd8e0b8292146f2fcf919ae`。按[本机离线复验](#local-offline-check)设置环境，执行：

```bash
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once scan::
bin=$(cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once --no-run --message-format=json | python3 -I -B -S -c 'import json,sys; paths=[x["executable"] for x in map(json.loads,sys.stdin) if x.get("target",{}).get("name")=="sync_once" and x.get("executable")]; assert len(paths)==1; print(paths[0])')
for n in 1 8 64; do
  for trial in 1 2 3; do
    AUM_SCAN_MIB="$n" /usr/bin/time -l "$bin" --exact scan::synthetic_scan_profile --nocapture
  done
done
```

<a id="m1-multi-preview"></a>
### M1-02：多文件联合只读预览（隔离合成环境）

[联合入口](../../src-tauri/src/preview/scan.rs) `preview::scan_files(&ledger, selections, progress)` 只接收可信 Rust 调用方显式选择的 Kimi、Codex 文件和计量证据。按输入顺序逐份扫描，每份文件首次读取时固定自己的末端，不假设所有文件同时冻结。与普通同步的逐批轮转不同，联合预览**不会提交**，也不生成可确认计划。Claude 返回 `Unsupported`，不影响其他文件。单文件 `scan` 使用同一实现并保留原错误返回方式。

- **共享一份账本副本，每份文件一个事务。** [选择检查](../../src-tauri/src/sync.rs)在读取前拒绝全部重复的 `(来源, 流键)`，不同来源可以同名。[副本事务](../../src-tauri/src/ledger/preview.rs)跨批保留已接受的文件；某份文件缺失、不可读、严格解码拒绝或计量证据冲突，就撤出该文件全部批次及其证据，其他文件继续。失败文件只留输入序号和安全原因，可有拒绝行偏移；临时进度不算覆盖或入账。可隔离的坏行与严格拒绝不同：记录缺口，保留能独立确认的计量。普通同步仍保留已提交批次。
- **按来源核对，而非相加各文件预览。** `effects()` 是已纳入批次的操作次数；按原账本与最终副本的稳定键比较，分别报告净新增、补正后的整笔值、撤销前的旧值。`pending` 是该来源最终待核对数，包含旧待定；没有文件纳入时为未知。`coverage()` 分列纳入、排除、发生追加的文件数，以及纳入文件本次完整行／字节、隔离行和尾部未完成字节。`status()` 区分未选、全部失败、读取不全、读至末端。即使读完，仍有待定就需要核对。
- **整组拒绝条件。** 取消、共享副本超限、原账本变化，或发布前复核任一已纳入文件身份和固定前缀失败，都不发布部分结果。复核含半行，纯追加只标记，不扩大本次范围；文件逐个复核后再核对原连接版本，不等于对所有文件加原子锁。初始账本和副本容量沿用[分段限制](#m1-scan-preview)，不按文件倍增。关闭后不保存预览断点，不开放桌面路径或写入。

**复验。** 按[本机离线复验](#local-offline-check)设置环境，执行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once --test kimi_sync_effects multi_preview`，共 11 项：

- [跨文件与失败隔离](../../src-tauri/tests/sync_once/multi_preview.rs)：Codex 同一响应重扫归档不重复，等量异键仍计两笔共 180。子累计 120 缺父时待定；显式父子证据齐备后，两种顺序及归档都只计父 100、子 20。父文件第 257 行拒绝时，撤回前 256 行及其基线，子仍待定，其他 Codex 和 Kimi 分别计 90、120。另测证据冲突、旧待定、重复选择、缺文件、非普通文件、半行与追加、取消、前缀失效和同／跨连接写账。
- [Kimi 跨文件补模型](../../src-tauri/tests/sync_once/preview.rs)：先到终态再到提示，原账无此步则净新增一笔已知 27，已有则只补正，不再加 27。[换账](../../src-tauri/tests/kimi_sync_effects.rs)：缺步骤保留旧 30；齐全后分列撤销一笔 30、新增两笔 10 和 20。成功输入另与普通同步及重开读回核对。
- [共享容量](../../src-tauri/tests/sync_once/scan.rs)：两份各 9,000 个长标识的文件，第二份触发 `PreviewLimit`，均不推进原游标。改为每文件事务后，按上节相同命令和输入哈希重测**单文件** 1／8／64 MiB，各三次，首次进度中位数 6.331／6.215／6.211 ms，总耗时中位数 32.574／253.617／2,033.883 ms，整进程最高 RSS 7.31／7.48／8.77 MiB。不是联合目录扫描或发布版性能结论。

<a id="m1-discovery"></a>
### M1-02：限定目录发现与联合预览（隔离合成环境）

[Rust 入口](../../src-tauri/src/discovery.rs) `discovery::discover(Roots { kimi, codex })` 只接收显式指定的客户端绝对根目录。未指定就不扫描；不解析 HOME，不创建缺失目录或账本。发现只取目录项和文件元数据，按 Kimi、Codex 当前、Codex 归档分组，组内按相对路径排序。下面是本轮[枚举器](../../src-tauri/src/discovery/unix.rs)接受的合成布局，不代表实测客户端版本或全部历史格式：

| 分区 | 根目录内的相对位置 | 读取状态 |
| --- | --- | --- |
| Kimi | `sessions/wm_<工作区>/session_<会话>/agents/<智能体>/wire.jsonl` | 仅匹配固定层级和文件名；忽略隐藏目录、凭据类目录、同名备份及其他分支。 |
| Codex 当前 | `sessions/YYYY/MM/DD/rollout-<标识>.jsonl` | 年月日定宽且日期有效；若主目录缺失但归档可读，保留归档结果并标不完整。 |
| Codex 归档 | `archived_sessions/rollout-<标识>.jsonl` | 只读直接子文件。归档未找到单列 `NotFound`，不降低正常当前会话的状态；归档存在但无权读取则标不完整。 |

- **筛选与限制。** 可变名段限非空 ASCII 字母、数字、下划线和短横。逐级通过目录句柄相对打开，不跟随符号链接；[文件复核](../../src-tauri/src/ingest/kimi/wire_file.rs)只接受单硬链接的普通文件，拒绝管道和伪装成文件的目录。每个分区最多枚举 16,384 个目录项（含被忽略项，不含 `.`、`..`），`discover_bounded` 可下调。超限撤出该分区，不发布依赖文件系统遍历顺序的半份清单；其他分区继续。诊断无原始路径和流键。
- **从候选到预览。** `Discovery::preview` 在[联合只读预览](#m1-multi-preview)前为每个候选绑定显式证据。文件代用设备、inode 和可用的创建时间生成不含路径的游标键，不是响应身份；没有映射或来源不符则报 `Unsupported`。按发现时各自的文件长度封顶，后续追加留给下轮。解码前再次核对文件代和已确认前缀，发布前复核已扫前缀；发现本身没有读取内容，不保证发现至首次读取之间同一文件代的未读字节不变。`DirectoryPreview::status` 和 `needs_review` 合并目录与文件状态，空目录可读不等于用量为零。
- **复验。** 按[本机离线复验](#local-offline-check)设置环境，运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once discovery::`。[9 项隔离测试](../../src-tauri/tests/sync_once/discovery.rs)通过。Codex 先正式记一笔，再追加同量异键并复制两笔至归档；重开只读库只新增一笔 90，正式游标和成功时间不动。Kimi 跨文件补模型后仅一笔已知 27。另验权限差异、缺目录与空目录、链接和特殊文件、发现后追加与同名替换、上级目录被换成指向原文件的链接以及枚举上限。
- **未放行。** 以上只在 macOS 合成目录验收，未验证 Windows 读取、真实客户端版本、定时发现或自动跟进。未新增桌面命令，不开放路径选择、跨文件确认或实际历史导入。

<a id="m1-directory-rounds"></a>
### M1-02：多轮目录发现与增量对账（只读、隔离合成环境）

在本轮 `Discovery::preview` 的结果上调用[对账入口](../../src-tauri/src/discovery/reconcile.rs) `DirectoryPreview::reconcile(source, previous)`。`previous` 是可选的上轮发现清单，不是上轮账本或待提交计划。对账只比较已有结果，不再打开文件、申请证据或写库。没有目录级写入入口。测试通过已有 `sync_once` 在临时库建立正式断点，关库后用只读连接验收。

- **文件去了哪里。** `change` 按同一来源的物理文件代优先匹配，再看同一路径是否换代。分列原位、迁移、同名替换、新出现和未比对。`Same` 只说明路径和文件代相同，不代表内容未变。`index` 对应本轮清单，`previous` 和 `missing` 中的序号对应上轮清单；不输出路径或原始流键。两次枚举都完整且选的是同一来源、同一根目录，才能判断上轮哪些文件本轮没发现。没发现只提示核对，不推断删除、不撤账。没有上轮清单、换根、未选或目录不完整时 `missing=None`，不是「无缺失」。目录枚举不是跨分区的原子快照。
- **从哪里读。** `read` 由本次预览实际核验的正式断点决定，与上轮预览进度无关。`FromStart` 从零起步，`Resumed` 从正式位置续读，`CaughtUp` 表示非零断点已到本轮末端且未发现后续追加。即使没有新行，仍要核验已确认前缀。首次或重开可传 `None`，不保存上轮清单。以上全部是历史预览，不产生在线完成或测速样本。
- **何时停止。** 截短、换代或前缀失效导致文件被拒时标 `RepreviewRequired`。不清零旧断点，不拿旧证据给新文件解码。原前缀恢复且核验通过才可续读；可信新文件代须有自己的证据。其他拒绝原因见 `Excluded`；已纳入文件在最终复核时失效仍拒绝整组结果。枚举只读元数据，未确认的字节不能仅凭上轮长度证明连续。
- **进度与覆盖分开。** [分段和联合预览](../../src-tauri/src/preview/scan.rs)将正式断点关联的旧隔离记录数 `prior_isolated` 和本轮 `flagged_lines` 分列。Kimi 按[正式断点的文件来源](../../src-tauri/src/ledger/kimi_store.rs)查隔离记录，Codex 按流查缺口；被排除的文件不报旧缺口数。即使本轮 `ReadThrough`，旧缺口仍会触发 `needs_review`，不会重复计入新隔离行。判断两轮间的缺失另看对账结果的 `needs_review`，而不是只看本轮预览状态。

按[本机离线复验](#local-offline-check)设置环境，运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once -- discovery::rounds:: scan::a_clean_read`。[8 项目录回归](../../src-tauri/tests/sync_once/rounds.rs)及 [1 项单文件回归](../../src-tauri/tests/sync_once/scan.rs)通过：

- Codex 活跃文件先记 90，再保持修改时间追加另一笔 90。预览后移入归档，仍只解码后者；单独同步该归档文件再重开，账本为两笔各 90，预览无新行。复制件从头读，同键重放不增加用量。同名新文件无映射被拒，补齐新映射后同量异键新增 90。
- 原位截短、同长改写、改写后继续增长均保留原账、断点及成功时间，其他文件可以预览。原件移出再移回时，虽是本轮新出现，仍从原断点恢复。
- Kimi 同修改时间追加，UTF-8 撕裂、CRLF 尚缺 LF 时均不解码该行，下一轮补齐后预览新增 80，旧隔离 1、本轮新增隔离 0。Codex 坏行前累计 90，移入归档重开后累计 99，跨缺口的差额 9 不归给下一笔；该区间待核对，独立响应 90 可计。单独预览同来源的正常文件不继承另一份文件的缺口。

<a id="m1-recent"></a>
### M1-02／AC2-02 部分：最近完成的准入与中位数（合成文件、虚拟时钟）

[Rust 入口](../../src-tauri/src/recent.rs) `Recent::new(&ledger)` 绑定一个账本连接。`sync_once(files, pass, clock)` 复用[显式单次同步](../../src-tauri/src/sync.rs)，按批实际写入所选文件的历史并返回原同步回执；`summary(now, source)` 仅读内存，不会从账本补造最近完成。测试只写临时账本，目录预览、普通同步、桌面命令不自动启用这一入口。

- **先追平，再跟进。** 首次选择时即使传 `Follow` 也只补历史；`CatchUp` 表示追赶或补扫。以每份文件首次读取的长度为上限。读至末端且本轮无隔离行，才记录文件代、正式断点和本轮结束时刻。后续 `Follow` 需由可信调用方明确证明是连续在线跟进，且文件代不变、读取起点等于上轮断点。每轮给出完整跟进集合，漏选、换代、外部推进游标或失败都会打断连续性。重开不恢复内存状态；唤醒或重建须显式 `reset()`。时钟无效或回拨清空内存读数，不影响已提交的历史。
- **按新终态，不按新增笔数。** [Kimi 账本](../../src-tauri/src/ledger/kimi_store.rs)只为首次插入的独立步骤暂存候选，提交且该文件读取成功后才发布。重投、补模型、整轮兜底及拆分换账均不算新完成。文件后批失败，已提交前批仍入历史，但该文件本轮不发布样本；同来源其他正常文件不受影响。尾部半行之前已提交的完整行可入选；半行补齐的下一轮保守按追赶处理。
- **按源完成时刻取样。** 当前仅支持有可靠时间和 `llmStreamDurationMs` 的合成 Kimi 独立步骤。源完成时刻须晚于追平时刻且不晚于本轮开始；本轮结束时间只表示观察时间，不参与速度计算。输出须大于零、生成时长至少 100 ms，总耗时和首字等待不能代替生成时长。取 `(now−5 分钟, now]` 内最新 5 个合格样本，同刻按稳定键升序；每笔算 `输出×1000/生成毫秒`，取中位数，偶数取中间两值平均。无样本返回 `None`。每文件临时候选和全局摘要各最多保留 5 笔，按全部／来源查询，暂未支持模型或其他范围筛选。
- **复验。** 按[本机离线复验](#local-offline-check)设置环境，运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once recent::`。[9 项集成测试](../../src-tauri/tests/sync_once/recent.rs)通过。首扫和跟进的两笔嵌套终态重开后都在历史中，只有后一笔按 `18/1.5=12 tok/s` 入选。另组 `10/1、90/3、60/1` 的中位数为 **30 tok/s**，最早一笔满五分钟后为 **45 tok/s**，全部到期无值。还覆盖同名替换空文件、第 257 行拒绝、只读库拒写、时钟回拨、重开、乱序和过期。
- **未放行。** 未接系统休眠通知、常驻调度、桌面 `readLive` 或实际客户端。Codex、Claude 未提供已验证的单次生成时长，本入口不报其速度。以上不是首页进行中测速、历史范围平均或 AC2-02 全项验收。

<a id="macos-alpha"></a>
## macOS Alpha · 隔离合成采集与单窗口

**运行。** 从仓库根执行 `python3 -B scripts/alpha_macos.py`。要求已登录的 macOS 图形会话和下节构建的 debug 可执行文件。启动器创建独立的 `.work/alpha-<随机值>/`，写入 36 条合成步骤，启动应用；检测两个来源均已追平后，分别约在第 1、3、6、9 秒追加计数、计数、终态和计时样本。演示使用系统时钟。可以关闭历史轮询观察实时行；翻页或向下阅读会冻结历史，可点「刷新至最新」。如跨过本地午夜，可切换「过去 24 小时」。按 `⌘Q` 退出，启动器清理本次目录。需要验证同账本重启时，运行 `python3 -B scripts/smoke-alpha.py collection`，它会在清理前重开同一隔离目录。直接运行二进制仍进入既有只读模式。

- **进程与文件。** [AlphaHome](../../src-tauri/src/alpha.rs) 仅编入 macOS debug。启用要求专用标志、仓库 `.work` 的直接子目录、对应的 HOME、CFFIXED_USER_HOME、TMPDIR 和私有数据目录同时匹配；失败即拒绝启动。数据目录独占锁，账本 `data/usage.sqlite3` 权限 0600；复核账本与边车，拒绝链接，SQLite 打开使用 NOFOLLOW。隔离运行只接受 `kimi`、`codex` 下的[限定布局](#m1-discovery)，不自动发现 Claude。每次启动以单独运行代隔开历史令牌。保持 v6 schema 和既有迁移、事务接口。仅为合成 `kimi/alpha` 激活固定测试价（新增／读／写／输出每百万 2／0.2／2.5／10 USD）。
- **写入与进度。** [后台线程](../../src-tauri/src/alpha/runtime.rs)约每秒运行一次 [Collector](../../src-tauri/src/collector.rs)，窗口自动验收用 120 ms 节拍和虚拟时钟。Alpha 小目录每轮重新发现、核验文件代及前缀；冻结文件末端后采样时钟。合成行的 `alpha.{session,agent,response}` 是独立身份证据，约定响应键来源内唯一。复用 Kimi 平铺步骤与模型补证、Codex 会话头及独立响应解码；按批提交后报进度，轮次确认有效账行改变才更新版本。目录缺口、半行和失败不推进对应来源的成功时间。退出时停止调度并等待在途批结束。跟进与目录预览保持独立。
- **读接口。** [Rust 契约](../../src-tauri/src/monitor.rs)和 [TypeScript 桥](../../src/lib/monitor.ts)复用主窗口 `read_dashboard({request})`，按 `query` 选择 `collection`、`history` 或 `live`。拒绝额外顶层写参数、SQL 或路径。原有三项 Tauri 权限、两份锁文件和能力登记保持基线。历史用 [Ledger::history](../../src-tauri/src/ledger/history.rs) 在短读事务内执行，`[start,end)`、时区、筛选、运行代、修订、水位和内容摘要固定；纯新增不挤入冻结页，补正等不可重放时返回 `snapshot_expired`。应用与来源一一对应；模型键含来源，未知单列。时间支持 UTC（0001–9999）、上海（1992–2099）及纽约（2007–2099，按现行规则）；重复或跳过的本地分钟拒绝歧义输入，Rust 另接受带 offset 的 RFC 3339。趋势只返回存在有效事件的桶。金额、大计数以字符串传输，全缺项返回 `null`。
- **实时与页面。** [Live](../../src-tauri/src/live.rs) 仅读内存。合成在线计数使用 5 秒源时间窗，活跃证据有效期为 10 秒；轮次间隔超过 10 秒或时钟回拨时重置，补读不产生新测速。半行补齐可撤掉匹配的活跃行。写入侧按账本响应键排除重开后迟到的计数。最近完成仅取符合准入的 Kimi 步骤，每个原模型保留最近 5 笔，按筛选再取最新 5 笔求中位数。历史速度使用可信生成区间的总输出／总时长。页面可见时每 450 ms 读实时、750 ms 读状态版本；历史默认 30 秒，可设关／5／10／30／60 秒。固定历史隐藏进行中与最近完成，最近完成仅在用量记录区显示。轮询偏好存 WebView localStorage，隐私窗口跨进程保留未验。
- **阶段说明。** 以上为 Alpha 验收时的实现。当前启动器沿用相同隔离目录、调度器和合成数据，新增行为见下节。

<a id="macos-beta"></a>
## 本机 Beta · 隔离运行与授权范围

**运行。** 完成[本机离线复验](#local-offline-check)中的构建后，从仓库根执行 `python3 -B scripts/alpha_macos.py`。主窗口显示「Beta · 合成采集」。启动器输出本次临时价目相对路径；关窗隐藏，`⌘Q` 退出并清理。重新运行启动器会新建隔离根；同一根的二次启动和重开用 `python3 -B scripts/smoke-lifecycle.py` 核对。直接运行编译好的 `src-tauri/target/debug/examples/import_demo` 可用独立临时账本体验导入确认。以上均无需个人文件。

**取证与版本。** [observe_meters](../../src-tauri/examples/observe_meters.rs) 由操作者指定 `kimi` 或 `codex` 及版本，仅从标准输入读取一个绝对路径。只允许专门授权的 `wire.jsonl` 或 `rollout-*.jsonl`，逐段拒绝符号链接、非普通文件与多硬链接，限制 2 MiB 文件、256 KiB 行，未结束行不参与计数。只输出[结构计数](../../src-tauri/src/observation.rs)，不打印路径、原文、模型、标识或具体时间。静态报告 `verifiedVersion=false`；版本参数只标识本次请求，不从文件自行认定客户端。独立执行 `node scripts/check-fixtures.mjs --capabilities kimi 0.1-test macOS`，在登记整体验证通过后按来源、精确版本、平台分别展示四项结论；未匹配保持 `unverified`。一次静态检查不足以证明稳定身份、真实计量包含关系与终态前可读性。本次两份指定文件已各检查一次。新登记的 `staticCheck` 只表示版本由用户提供的离线观察，不等于 AC0 的原路由在线观察。用下列命令检查登记即可，不需要再次访问测试文件：

```bash
node scripts/check-fixtures.mjs --capabilities kimi 1.7.1 macOS
node scripts/check-fixtures.mjs --capabilities codex 26.1212.42035 macOS
node scripts/check-fixtures.mjs --capabilities codex 26.1215.22330 macOS
```

**B1 版本核对。** [普通任务跟读](standalone-usage-acceptance.md#b1-observations)按用户提供的版本分别登记。Kimi 1.7.1 有带模型和完整四元键的终态，开始标记缺完整键，提示首次读取晚于终态源时间 26 ms。Codex 26.1215.22330 有带模型、回合和响应标识的 `payload.usage`，同轮读到的 `token_count` 缺响应标识，两者首次读取晚于任务完成源时间 21 ms。两个版本各有一轮取得有效计量线索，当前四项能力均待验证；旧版 Codex 26.1212.42035 仅登记静态检查。优先核对 Kimi 终态和 Codex 响应计量在重放中的稳定性与缓存口径，生成区间和实时计数单独验收。

**字段验证。** [Kimi 统计](../../src-tauri/src/observation/kimi.rs)分别检查终态及顶层提示，比较明确四元键，拆分写缓存两个候选字段和正值覆盖。合成回放的 [IndependentWithModel](../../src-tauri/src/ingest/kimi/nested.rs) 需要显式证实步骤身份与直接模型字段的语义，才能采用同一终态的 `event.model`；仅提供 `Independent` 仍保留未知模型。[Codex 统计](../../src-tauri/src/observation/codex.rs)分开核查本次、累计和两类响应字段；相邻五项差分只检验算术，在会话头和未解析行处重置对照。实际结果见[分版本证据](standalone-usage-acceptance.md#version-static)。

<a id="beta-round"></a>
### B1.3–B1.8 · 下一轮操作卡

**当前安排。** Kimi 双主会话已取样，操作者随后反馈两份均已归档。此前仅留匿名汇总，无法回溯逐键对照，未再次读文件。无需恢复、复制或移动这些会话。后续自然产生可对照的记录且另获授权时再核对。未验证的跨档合并继续隔离。

1. **一次只做一个客户端、一种模式。** 操作者先核实 macOS 客户端版本、原有路由、测试窗口与文件对应关系。按选择顺序给出 1–4 份已存在的专用文件及角色。不要提供正文、认证信息或其他会话。用下列文字限定授权，将括号替换为本次实际信息。

   > 我授权本轮在 macOS 对（客户端及精确版本、原路由）做一次（父子任务或两窗口并发）跟读，已就绪。仅限（各专用文件绝对路径和角色），从当前末端开始 120 秒，只核对下述结构与相对时序，结束即止。

   观察范围为类型、会话和父引用、智能体及响应或步骤身份、回合、模型有无及一致性、输入与缓存、输出与推理、总量、计时字段及相对读取时间。按下节限量，只保留匿名结构汇总。没有列出的文件不查找。收到授权和就绪后协调人建立基线，所有文件就绪再发 `READY`。**收到 READY 后**才发送以下任务。

2. **父子任务提示词**（Kimi、Codex 各自单独执行，适用于已有子代理功能的测试会话）。

   > 请用两个独立子代理并行完成一次纯文字任务。甲写一段约 100 字的雨夜车站描写，乙写一段约 100 字的清晨码头描写。主任务等两份结果都返回后，再用自己的话写一句比较，不逐字转录。不要读写文件、联网或运行命令。若无法调用子代理，只回答“本次未启动子代理”，不要模拟。

   如果已准备两个独立测试窗口，可改为近同时分别发送「只用文字写一段约 150 字的雨夜车站描写，不读写文件、不联网、不运行命令。」与「只用文字写一段约 150 字的清晨码头描写，不读写文件、不联网、不运行命令。」只按实际覆盖记录。请反馈是否真正并发、子任务是否启动和任务是否在时限内完成。只有主文件时，不能推断子文件内容。

3. **到期先核对退出码。** 每份报告记录行数、坏行类别、残行、可比键分母、父引用与缺失、缓存字段正值覆盖、同一响应源时间和首次读到时间。失败或时限内没写完不补读。新生成的子文件、重放和归档整份快照都另行指定并授权，使用下节 snapshot 模式，同一轮同时选中原件和副本。不要移动、复制、改写真实历史来制造对照。
4. **登记逐项放行。** 历史和父子归属分别记录本项 `identityBasis` 与 `replayBasis`，历史另列已证字段和缓存语义。完成计时实测与估算均要求 `timingScope=response_generation`，并给出排除工具及等待的依据。活跃、终态前同响应累计计数、五秒窗口分别核对。任务级计数、首字等待、相邻时刻或相同数量不证明可归属。登记校验只检查证据结构，任何缺证项继续待验证。

<a id="beta-set"></a>
### B1 · 并发与重放的单次多文件核对

**执行顺序。** 先在仓库根按[本机离线复验](#local-offline-check)构建并运行 `python3 -B scripts/smoke-set.py`，全程使用合成文件。实际观察按客户端分轮，记录版本、平台、原调用路径、测试范围、要核对的字段、指定文件和时限。操作者明确本轮使用的专用文件后才可读；仅允许显式列出的 1–4 个现存文件，不按目录发现子代理。上一轮的别名与授权均不延用。[判据](standalone-usage-acceptance.md#m0) · [隔离证据](standalone-usage-acceptance.md#b1-set)。

1. **并发跟读**：`observe_set kimi|codex VERSION follow COUNT SECONDS`，从标准输入逐行给出 `COUNT` 个绝对路径，再输入一整行 `FOLLOW_SET`。每份只观察本轮末端基线之后新增的完整行，排除跨基线半行。全部就绪后发出 `READY`，再请操作者发送测试任务。建议在两个已准备好的测试窗口同时发出两条独立的短写作任务，或在专用主会话发起一个含两个子任务的父子样本；用户反馈开始和完成，1–120 秒内限时跟读。只覆盖实际选中的文件。新生成的子文件需要另行指定。
2. **静态核对**：`observe_set kimi|codex VERSION snapshot COUNT`，标准输入指定本次获准整份检查的测试文件，加单独一行 `SNAPSHOT`。核对已有父子或活动与归档副本，记录选定角色和顺序。若文件已移动且原件不可用，单凭两轮报告不能证明跨归档稳定性。静态核对只提供字段与键的证据，刷盘时序取自动跟读。
3. **证据复核**：按 `files` 输入顺序定位每份报告。跟读共享毫秒零点，按实际读到各文件的时刻分别打点，多文件代号如 `f1-r1` 只在相应时间线内有效。`comparison` 独立核对同次运行的显式键和父引用。结果只用于逐版本登记，人工核实字段语义、相对可读性和计数连续性后再按 AC0 逐项判定。

**核对规则。** [输入](../../src-tauri/src/observation/tail.rs)要求同工具、同版本参数，按设备号与 inode 拒绝重复，逐段拒绝链接、越界和特殊文件。每文件基线／新增／整份静态各限 2 MiB，行 256 KiB，512 个时间标记（含缺口）。静态读取固定每份初始大小、身份与时间元数据，解析后复读比对摘要和路径，末尾再检查全部路径。这里的 mtime 只检查文件变化。任一文件失败整组放弃。复核无法排除检查间已恢复的瞬时变化。跟读保留 [B0](#beta-follow) 的时钟和增量限制，在每份文件轮询前及读到本批后还检查本轮较短的单调时钟期限。`failures` 仅累计超长、UTF-8、语法、完整行中的截断 JSON、字段结构及解码 I/O 类别。限量错误按入口整组拒绝，未换行尾部另列 `partialTail`。

- [Kimi](../../src-tauri/src/observation/kimi.rs)：仅 `step.end` 进入键对照，候选四元键仍为智能体、回合、消息和步骤。单列顶层 `sessionId + agentId` 及同会话 `parentAgentId` 的候选线索；实际版本是否提供这些字段待核。模型、两种写缓存字段和流时长保留各自的缺失状态。
- [Codex](../../src-tauri/src/observation/codex.rs)：两种响应计量逐字段观察，`token_count` 不进响应对照。`response_id` 是候选键，段内会话头须与线程及会话一致；`forked_from_id` 只作父引用线索。坏行重置会话头，任务时长不填响应计时。
- [比较](../../src-tauri/src/observation/comparison.rs)：`records` 是候选记录数，`keyedRecords` 是有键子集；`repeatedKeys` 包含文件内重复。`crossFileKeys` 只计至少两份文件出现的键；`crossFile` 以它为分母，分为一致、冲突、待核。计量、模型、时长相同的键另列，要求该项非空且整组一致。全字段一致要求上下文、回合、模型与至少一项计量齐备，各已选字段及缺项形状都相同。任意两份已知值相异则整键冲突。父关系按子节点去重，缺父待核，自指、环路和多父记歧义。字段一致只能说明本次选定范围内的结构，独立增量、转录及父级是否含子用量须另证。只输出汇总、文件内匿名时间线和相对时刻；原生标识及摘要不写入报告。

<a id="beta-archive"></a>
### B1.5 · 同一文件前后对照（可选）

仅用于尚未发生的操作，由操作者自愿选择。先指定 Kimi 精确版本、原路由和 1–4 份已存在的专用文件，明确同意在一次窗口内分别于操作前后各做一次静态核对及一致性复读。每次每份限 2 MiB，行 256 KiB，512 个标记。除上节结构字段外须说明会比较两次整份内容有无变化，仅输出布尔值。不能复用跟读或单次快照许可。

1. 在私有离线子 shell 中运行 `src-tauri/target/debug/examples/observe_set kimi <版本> archive <份数> <1–120 秒>`。标准输入逐行传入绝对路径并单独确认 `ARCHIVE_SET`，不要将路径放入参数或仓库。
2. 第一组完整快照通过复核后才在标准错误发出 `READY <本轮码>`。等操作者在客户端完成操作并确认后，协调人单独输入 `AFTER <本轮码>`。码为本进程新生成的 16 位小写十六进制数，与文件内容无关。预填固定回答或沿用上次的码均会拒绝。等待期间不轮询文件。超时、输入关闭、路径变化、换 inode、链接、超限或任何成员复核失败均放弃整组。普通跟读仍用原来的 `READY`。
3. [两次快照](../../src-tauri/src/observation/archive.rs)在同一进程持有同一组只读文件句柄，分别对照各文件自己的前后候选键，不跨主会话配对。输出各次汇总、内容有无变化、前后独立键数、共有键数与一致／冲突／证据不足分类。无身份原值、内容摘要、路径或原文。相同字节只说明该样本在两次读取间没有内容变化。该工具不能证明操作者实际执行了归档，也不能证明跨路径重放稳定性。客户端移走或替换文件时不跟随新路径。

<a id="beta-review"></a>
### B2 · 双来源格式核对（离线部分）

**操作。** 构建后运行 `python3 -B scripts/alpha_macos.py`，点击「合成导入预览」→「格式核对」。新旧样例分开统计，收起时仍可查看原有 27 / 73 Token 示例。返回采集看板后使用原筛选。专测命令：`python3 -B scripts/smoke-alpha.py format_review`。运行环境见[本机离线复验](#local-offline-check)。

**输入及证据。** [review::file](../../src-tauri/src/preview/review.rs) 仅供获准的 Rust 调用方显式选择一个绝对路径（Unix，`wire.jsonl` 或 `rollout-*.jsonl`）。从根逐级打开，拒绝软链接、特殊文件、多硬链接和越界路径。每份 ≤1 MiB、按换行切分 ≤256 段、单行 ≤256 KiB。解析后重新打开比对设备、inode 和整份字节。大小超限拒读，超出段数整份报告 `windowLimit`；超长行、残行及异常另列。对账对象是读取当时的快照；每份读完后若有追加，需重新读取。该入口没有发现目录、保存游标或启动跟读的行为。

- [Kimi](../../src-tauri/src/preview/review/steps.rs)：会话来自受信 `Profile`，仅显式匹配 `agentId + event.turnId + event.messageId + event.uuid` 的独立步骤可参与。`Independent` 只证明身份，`IndependentWithModel` 可采信同终态的模型；提示没有单行绑定时单列。新增输入及生成计时分别依赖 `input_other_is_new`、`stream_is_generation`，缓存创建和写入候选保留未知。
- [Codex](../../src-tauri/src/preview/review/responses.rs)：有效会话头、响应、回合、`usage` 或 `token_usage` 字段与调用方的 `PayloadEvidence` 对照。计量重复通过既有 `Fact::merge` 和投影核对；响应键不同的等量调用分开。缺少配对的 `token_count` 按问题行报告，累计不并入单响应。任务耗时、首字等待不进入单响应生成区间。两端合成核对均不发布在线信号。
- [净变化](../../src-tauri/src/preview/review.rs)：`review::compare` 接受 1–8 个核对快照，通过 `Ledger::preview_copy` 固定同一账本代（原账 ≤32 MiB），只在 SQLite 内存副本重放通过的事实。复用 Kimi 步骤、Codex 计量投影及 `ImportTotals`，按键区分新增、补正前后、撤销。输入问题数与投影账本中尚待解决的记录数分开。单份同键冲突排除该键；同来源其他快照再提供该冲突键则拒绝组合对账。仅返回汇总，无确认句柄。
- [窗口](../../src-tauri/src/preview/review/packaged.rs)：`read_sample_preview({})` 在原样例旁追加 `review`，使用编译期嵌入的[合成文件](../../src-tauri/tests/fixtures/b2/)与独立外部证明，先将 Codex 部分响应投影为合成基线，再计算两来源差异。[共享预期](../../src-tauri/tests/fixtures/b2/preview.json)仅供 Rust、Node 验收，不参与运行时计算。版本为 B1 参照标签，测试对照 macOS 精确登记；前端校验计时、覆盖及汇总结构。WebView 仍只收聚合，不传文件路径、标识、正文或模型名。

[实测结果和待验证范围](standalone-usage-acceptance.md#b2-review) · [后续依赖](standalone-usage-roadmap.md#beta-parallel)。

<a id="beta-follow"></a>
### B0 · 受控跟读的离线准备

[任务分工](standalone-usage-roadmap.md#beta-parallel) · [AC0 证据要求](standalone-usage-acceptance.md#m0)。本阶段只用合成追加做回归。具体版本的在线观察需明确原路径、专用会话文件和观测时限。用户可明确授权复用指定测试会话，每次跟读重新建立文件末端基线。操作前先确认测试任务已准备好，用户在收到 `READY` 后发送并反馈完成情况。[B1 观测记录](standalone-usage-acceptance.md#b1-observations)按客户端版本和轮次单列覆盖。普通任务、并发／父子、重放或归档分别记录覆盖范围。在线观察、个人历史预览、正式写账、持续跟进是四项独立授权。

- 操作入口：`observe_follow kimi|codex VERSION SECONDS`。从标准输入提供单个绝对路径和单独一行 `FOLLOW`；在 1–120 秒内限时跟读，使用单调时钟调度。路径不进命令行参数，外部调用者负责确认授权范围。仅在隔离回归中运行下方 `smoke-follow.py` 即可验收此入口。
- [文件跟进](../../src-tauri/src/observation/tail.rs)：只选择 `wire.jsonl` 或 `rollout-*.jsonl`。保留原文件句柄，每轮按路径重新核对设备号、inode、单硬链接与基线末字节的 LF 状态。启动前的内容只检查末字节，原半行补齐后跳过；启动后的已见范围按 SHA-256 复核，基线及累计新增各限 2 MiB，单行 256 KiB。每轮读取量随已追加内容增长。不能检测基线内部改写或两次检查之间已恢复的瞬时替换。
- [相对时序](../../src-tauri/src/observation/follow.rs)：每约 100 ms 发起一轮，先冻结本轮文件末端，完成读取即为该批打同一个时间戳，再校验和解析。`polls` 包括空轮，`lastReadTimeMs` 是最后成功读到的相对时刻，`maxPollGapMs` 为含启动到首轮的最大实际间隔；最后一轮之后的追加不在报告内。时间线仅接收完整行，最多 512 个标记。`timeBasis` 区分 `inRun`、`beforeStart`、`afterRead`、`missing`，仅 `inRun` 给出同一时基的 `sourceTimeMs`。本机时间回退、与单调时钟相差超过 100 ms、跟读时越过 120 秒上限、文件检查失败或超限均终止并放弃报告。
- 证据处理：Kimi 只比较显式完整的步骤键；Codex 只比较显式响应标识。`token_count` 中会话累计、任务完成、步骤用量和单响应计量各自保留其原有层次。标识完整与否、输出字段有无和读到记录的时刻分开说明。即使匿名代号相同，也需另证字段含义、响应范围、累计连续性与实际终态。静态报告与跟读报告均不自动改写版本登记。
- Codex 续写核对：在复用会话中，原会话头和期初累计通常在观测基线之前。仅当新增范围内有可核对的会话头时判断 `matchingContext`，仅在同一连续段出现可比较的两次累计后才报告差分。`tokenCount` 的 `hasOutput` 对应 `info.total_token_usage.output_tokens`；`task_complete` 只用于核对任务层时序。

### Beta 账本与桌面

**确认范围。** [preview::files](../../src-tauri/src/preview/file.rs) 为可信 Rust 调用者提供 1–8 份显式选择的 Kimi/Codex 文件计划；每份 ≤1 MiB、≤1,024 条新完整行，原账本 ≤32 MiB。使用同一个 SQLite 内存副本，按来源稳定键比较新增、补正前后、撤销和待定量。拒绝重复流或任何不合格输入。消耗计划时在[单个立即事务](../../src-tauri/src/ledger/preview.rs)内复查账本代、重放固化批次、核对写入效果、净变化与全部文件前缀，任一不符整组回滚。纯追加留待下一次预览。历史导入不刷新跟进成功时间；原单文件接口保留单文件同步语义。未确认直接丢弃。终端仅内嵌合成夹具，输入完整一行 `IMPORT` 才确认；WebView 维持三项只读权限。正式个人账本、窗口写入权限和实际版本映射分开确认。

**价格。** [本地价目](../../src-tauri/src/local_prices.rs) 固定读取私有 `data/model-pricing.json`（≤1 MiB），启动和写入线程每轮采集前重读。无配置用合成内置价；有配置按严格字段校验，合并后的规范价目按内容取版本。无效文件先查账本最后有效版，首次无有效版暂不估价。价目删除标记阻断下层，删除整个配置恢复内置版。已估价记录保持历史版本，缺价补估另行执行。支持 `write_atomic` 校验后原子替换；手工测试也应先写同一目录私有临时文件再替换。窗口折叠区显示内置／本地／沿用／无有效价。示例中四项为新增输入、缓存读、缓存写、输出的 USD／百万 Token，均为字符串：

```json
{"entries":[{"source":"kimi","model":"alpha","rates":["2","0.2","2.5","10"]},{"source":"codex","model":"alpha","delete":true}],"multipliers":{"kimi":"1.5"}}
```

**桌面进程。** [隔离根](../../src-tauri/src/alpha.rs)与 `owner.lock` 双重独占；同根第二进程验证冲突后用私有数据目录上的短时共享锁通知首实例，首实例通过[主线程恢复窗口](../../src-tauri/src/desktop_lifecycle.rs)。显式退出停止监听并等待采集线程。[AppKit 睡眠与唤醒通知](../../src-tauri/src/macos_power.m)只接入 macOS debug 合成进程；睡眠即时清理实时与最近完成，暂停后续轮次；唤醒重建跟进基线，首轮只补历史。跨通知的在途批保留已提交账目、舍弃过时的在线观测。窗口测试 `power_cycle` 只调用本进程的同一回调，不操作系统电源。

**性能。** [历史查询](../../src-tauri/src/ledger/history.rs)走现有时间索引，按 UTC 倒序跨桶才做时区换算；摘要保持原编码、按块计算。仅在单次查询内复用字节相同的计量字段解码，费用与 Token 各至多 256 项、单项 ≤256 字节。大文件按借用切片查换行，正式批次逐次核验完整前缀。[实时状态](../../src-tauri/src/live.rs)按观测水位清理过期响应和收缩过窗队列，写线程每轮查账后过滤已持久化终态对应的输入键。未确证取消和终态仍保留指纹防止重放。实测、适用范围与未验项目见[验收记录](standalone-usage-acceptance.md#beta-evidence)。

<a id="beta-stability"></a>
### B1–B4 集成复核与隔离复验

**真实版本门禁。** [Kimi 两个主会话的两轮结果](standalone-usage-acceptance.md#kimi-concurrent)分开登记。历史用量放行要求独立响应身份、字段和缓存解释、重放依据及对应版本的样本覆盖。历史不依赖计时、实时或父子放行。计时只接受单响应生成区间，任务时长与首字等待单列。父子需独立身份、归属及重放依据。实时保留活跃与可归属计数两道检查。

[Kimi 诊断](../../src-tauri/src/observation/kimi.rs)只在严格解析失败且类别为 `shape` 时做固定字段的二次结构检查。可选汇总 `kimiShape` 按外层无法识别、其他类型、事件结构、步骤用量、顶层提示用量、其余字段互斥计数。只报告最先失败的分组，不能定位具体字段或证明语义。每条仍是一个缺口，不从失败行提取任何计量、键或模型。此改动仅用合成文件验证，不回读已结束的真实轮次。

**B2 只读核对。** [audit](../../src-tauri/src/preview/review.rs)在同一账本代的内存投影上分来源核对。有效计量数等于独立键数加文件内同键合并数，再加跨文件重复出现次数。账本未变数仅计原有行与最终行相同的键。缺证、冲突、未解析和无换行尾部分列，不计入有效计量。显式 Kimi 会话与外部证明不一致时拒绝。原 `read_sample_preview` 仅返回内置合成样例的聚合。模型及计时覆盖以已证明的独立键为分母，新增、补正前后与撤销各自按行统计有估价笔数，已知免费计入，缺价不计。当前固定样例每端一份输入，新增、补正后与未变之和须等于独立键数。

[Codex 解码](../../src-tauri/src/ingest/codex/rollout.rs)在调用方绑定计量前统一检查字段位置。顶层额外计量、同时出现两种响应计量、非计数事件携带计量明细或错位的完成响应均拒绝。[格式核对](../../src-tauri/src/preview/review/responses.rs)向账本内存副本同时投影明确的分叉父键。父键只约束身份一致性，不增加响应数、合并数和计量覆盖。不同父键引发账本证据冲突时，核对和预演均返回 `BatchRejected`。

**B3 隔离确认。** 只读核对不能直接确认。重新生成严格文件计划时，按来源与流键拒重，并以实际打开句柄的设备号与 inode 拒绝同一物理文件的路径别名。分段预览也拒绝后一种重复组合。真实复制件继续按事件身份核对。每层路径拒绝软链接，文件仅允许一个硬链接，确认前复开验证身份及完整前缀，纯追加留给下一轮。取消直接丢弃计划。

[确认有效期](../../src-tauri/src/preview/file.rs)从生成严格计划后开始，当前隔离默认上限五分钟。`confirm_within` 只能缩短。单调时钟和系统时间都需在有效期内，墙钟早于创建时拒绝。[事务](../../src-tauri/src/ledger/preview.rs)在回滚日志模式先等待排他锁，在 WAL 下与单写者行为一致。取锁后校验时间、账本代和价目相关变化，应用冻结批次，核对预演效果及每键最终行，复核所有文件及时间，再发起提交。过期或冲突回滚并要求重新预览。没有把时限当成物理刷盘完成时限。隔离确认不推进来源最近成功时间。

**B4 采集与长期运行。** 断段后受影响来源重新积累计数，其他来源保留独立滑窗。补完半行的轮次保守过滤活跃和计数。已提交且整份回执可信的取消及终态仍用于撤行。发现文件期间也检测时钟倒退和超过十秒的中断，补读只恢复历史。隔离价目在合并后按实际查价路径试算四桶各一个 Token，拦截单价和倍率组合溢出及超出支持精度的配置。极端用量仍由入账事务检查。

隔离桌面运行时通过已验证的临时目录句柄独占创建 0600 文件并立即解除目录链接。取消及未确认终态前 4,096 个指纹在内存保存，超出部分使用[匿名索引](../../src-tauri/src/live/replay.rs)。65,536 个桶按完整 SHA-256 比较，每条 48 字节含前向记录号与校验，损坏链保守抑制活跃。文件只存摘要和索引，退出由系统释放。初始化或写失败回退内存，普通 `Live::default` 不访问磁盘。匿名文件按该代不同指纹数增长，回退路径的内存仍可能增长。

[窗口复现](../../scripts/smoke-alpha.py)的 `hidden_trio`、`hidden_no_counter` 先隐藏自己的隔离窗口并确认页面已停止实时展示，再写入第二点并检查原速率断言。合成 Alpha 烟测同时检查系统窗口状态与 `document.hidden`。任一不可见时，每个要求可见的断言最多请求一次重新显示，原五秒期限不重置，不主动激活应用。超时只输出后端速率及原因、相对时间、页面可见性和游标是否到末。常规桌面行为与生命周期断言不使用此恢复逻辑。`timing_soak` 在一个进程执行 120 轮，每 12 轮采样该原生进程的 RSS 和 CPU 时间。

**专项运行。** 在下节独立离线子 shell 中执行。原生窗口等调试构建完成后逐个运行。性能复验避免其他窗口、批量构建及并发写入。

```bash
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test live_memory -- --nocapture
for size in 1 8 64
do
  AUM_WIRE_PROFILE=1 AUM_WIRE_PREFIX_MIB="$size" cargo test --release --manifest-path src-tauri/Cargo.toml --locked --offline --test wire_read_profile -- --exact synthetic_prefix_recheck --nocapture
done
python3 -B scripts/smoke-alpha.py hidden_trio hidden_no_counter timing_stress
python3 -B scripts/smoke-alpha.py timing_soak
python3 -B scripts/smoke-lifecycle.py in_flight
cargo build --release --manifest-path src-tauri/Cargo.toml --locked --offline --example history_bench --example history_ipc_bench
src-tauri/target/release/examples/history_bench
python3 -B scripts/bench-history-ipc.py
```

直调和 WebView 共用[固定种子](../../src-tauri/examples/support/history_fixture.rs)。[IPC 启动器](../../scripts/bench-history-ipc.py)创建一次性隔离目录、禁网运行 release 示例。通过原 `read_dashboard` 请求解码、后台线程、只读查询和回包序列化。固定请求和账本身份由示例绑定，正式应用不装配该回调。每次调用实际经过 WebView，完整返回后才停止单调计时，页面绘制和数据准备单列。见[专项证据与原始样本](standalone-usage-acceptance.md#b4-isolated)。

<a id="beta-offline-development"></a>
### 本机 Beta · 离线开发与集成

本批先完成实现及可执行用例，再做[集中验收](standalone-usage-acceptance.md#beta-offline-queue)。沿用 SQLite v6、现有依赖和锁文件。主窗口仍只有 `read_dashboard`、`read_sync_status`、`read_sample_preview` 三条只读命令。

#### 版本、预览和导入

- [版本判定](../../src-tauri/src/client_capabilities.rs)由可信调用方逐项调用 `client_capabilities::check`。精确匹配来源、客户端名、版本、平台和约定路由，来源存疑或登记歧义时拒绝。Kimi 1.7.1 与 Codex 26.1215.22330 的已观测能力仍未放行，Codex 26.1212.42035 仅有静态证据。历史用量、实测与估算计时、终态前活跃与输出计数、实时速度和父子归属各有判据。完整登记只在测试端对照。后续放行须同步审核原登记、代码中选取的字段和对应断言。即使某项通过，仍须单独获得文件授权和单条计量依据。
- [目录分组](../../src-tauri/src/discovery/import.rs)在一次显式发现结果上调用 `import_groups(max_files)`。目录未读全、同代文件重复或单文件过大时拒绝，可选归档不存在允许继续。每组按顺序单独预览与确认。上一组提交后下一组从实际账本重新计算，旧的并行预览会失效。取消当前组不会回滚已确认的其他组。
- [大文件预演](../../src-tauri/src/preview/file.rs)的 `plan_import` 每组最多 64 份文件，包含旧前缀和未完成尾行共 64 MiB，最多 32,768 条新增完整行、32,768 个净变化键、32,768 个外部覆盖成员，重复引用也计入。源账本最多 64 MiB，内存投影的主库和临时库分别限 96 MiB、8 MiB。原小文件接口仍限 8 份，每份 1 MiB、1,024 行。超过行数或成员上限可缩小分组，单文件仍超限时拒绝，不能跳过部分内容。
- 预演按批报告暂定进度，回调可取消。滚动计算前缀摘要，返回前和确认事务内都重新读取完整冻结前缀，并再次检查路径指向。五分钟内一次确认，计入锁等待和休眠。`confirm_cancellable` 在事务中只读原子标志，批次之间、逐组核对变更、逐文件复核和提交前均检查。已成功提交后才到达的取消不撤账。新增尾部留给下轮，历史导入不写最近同步成功时间。
- [合成终端](../../src-tauri/examples/import_demo.rs)支持 `--batch`，只在新建隔离目录生成固定夹具。两份大于 1 MiB 的 Codex 日志覆盖当前与归档重复键，另有一份 Kimi 文件。只有精确输入 `IMPORT` 才在该临时账本提交。

#### 桌面与价格

1. [来源与导入](../../src/features/dashboard/SourceGuide.tsx)按来源解释文件、处理行数、缺口、最近成功时间和八类问题。切换诊断来源不会改变历史筛选。可直接进入多来源合成预览，返回时保留诊断与价目草稿。
2. macOS 调试版合成进程的原生「采集」菜单提供暂停、恢复和立即补扫。暂停仅在本进程生效，当前已开始的轮次可以完成，在线信号与最近速度清空。系统唤醒不解除手动暂停，睡眠中恢复仍等唤醒。多个补扫请求合并，刷新历史只重查账本。只读状态新增可选 `paused`，默认运行时省略。菜单不接受网页下发命令。
3. [价目草稿](../../src/features/dashboard/PricingDraft.tsx)仅保存在页面内存。可编辑原始模型名、四桶单价和来源倍率，区分移除草稿行、屏蔽匹配及明确免费。以十进制文本和整数运算检查精度，提供只读 JSON。关闭应用后丢弃，未授权写入配置。
4. [历史补价](../../src-tauri/src/ledger/backfill.rs)用 `backfill::start` 绑定来源、价目版本、账本变化计数和首入序号上限。每页检查 1–256 行，`preview` 汇总冻结、未解决、可补笔数、零金额和本页新增估价。`confirm` 在写锁内重新计算，整页提交或回滚。首次成功估价后冻结，已冻结但因补正暂时无金额的行不随新价改变。取消可重试，发生其他写入后须重新开始。

#### 本地账本与维护

- [独占目录](../../src-tauri/src/local_store.rs)只接受显式给出的现有私有绝对根目录。初始化与打开分离，根目录独占，固定新建 `local-data/usage.sqlite3`。已有库不自动创建、升级或修复。要求目录 0700、文件 0600，逐级拒绝链接，核对设备和 inode。常规打开仅接受独立、完整、无边车的 v6 库。涉及 WAL 或热日志时须另行恢复。[隔离 Beta 启动](#beta-owner)支持初始目录与后续活动代。个人用户的启动路径尚未启用。
- [备份与恢复](../../src-tauri/src/ledger/maintenance.rs)由可信协调方先停采集和价目编辑。SQLite 的 IMMEDIATE 写入屏障和独立读事务固定时点 T0，在线备份 API 包括已提交的 WAL 内容。输出到全新的私有 `backup-*` 目录，核对应用标识、schema 定义、完整性、外键、有效价目和覆盖文件。最后写入 `manifest.json`，含 T0、来源统计、修订号及摘要。摘要用于发现损坏和变更，不能鉴定外来备份的来源。中断留下的目录不自动复用或删除。
- `inspect` 仅返回单次恢复计划。确认 `restore_into` 后重新核对并写入新的 `candidate-*`，不读取原客户端会话。恢复只包含 T0 已提交的数据，后续提交和调价保留在原库。新目录不覆盖现有目录。
- [Codex 重建](../../src-tauri/src/ledger/rebuild.rs)提供两种起点。`preview` 从明确选定的快照生成候选。`prepare_current` 先为独占账本新建备份，确认时持源库写锁并复核原连接、价目和账本版本，任一来源的中途写入都会使计划失效。重建仅接受一组完整的 Codex 输入，从空账独立重放，逐项核对旧事实与旧事件。拒绝缺键、冲突、未解决计量、不可归属缺口、半行、文件变化和空结果。可证补全走原冻结计价逻辑，保留首入序号和其他来源。
- `build_into` 五分钟内一次使用，重建候选只替换副本内的 Codex 状态，清除其旧同步成功时间，提高来源和历史修订号。清单的 `rebuilt_from_sha256` 标出原账本摘要，T0 表示基础快照时点。候选的发布标志只表明文件齐备。后续[账本切换与回退](#beta-owner)在可信 Rust 入口完成。正式窗口命令和个人数据接入仍待授权。

<a id="candidate-build"></a>
#### 集中验收与本地候选包

快照导出时先关闭备份写入连接，重新打开尚未发布的副本，在读取页头之前设置独占锁，再把副本切换到 DELETE 日志模式。该顺序避免 macOS 留下共享内存文件。发布前仍检查主文件身份、所有边车、完整性及价目。原库继续使用原有日志模式。

仓库根目录的 [accept-offline.sh](../../scripts/accept-offline.sh) 自行建立私有离线 Bash 子进程。无参数仅显示帮助。`--macos` 已包含 `--core` 的工作，只选一种。已有依赖可直接复用，显式追加 `--install-offline` 才从项目缓存冻结安装。原生模式由 Tauri 的 `beforeBuildCommand` 构建前端，随后按顺序运行只读账本、采集看板、本机统计和生命周期四个窗口套件。各阶段报告 Git 和临时目录条目数，首错停止，不自动重试。

```bash
sh scripts/accept-offline.sh --macos
```

[macOS 候选包](../../scripts/package-macos.py)独立于集中验收。需要另行决定构建时，在[下节私有离线 Bash](#local-offline-check)完成环境设置后使用以下命令。每次分配新槽位和独立构建目录，需预留完整 release 构建空间。

```bash
slot=$(python3 -B scripts/package-macos.py prepare)
CARGO_TARGET_DIR="$PWD/.work/$slot/target" pnpm exec tauri build --no-bundle \
  --config "$PWD/src-tauri/packaging/macos.json" -- --locked
python3 -B scripts/package-macos.py assemble "$slot"
python3 -B scripts/package-macos.py verify "$slot"
```

若还需磁盘映像，在 `assemble` 命令末尾加 `--dmg`，同一槽位只组装一次。候选标识另加 `.candidate`。产物位于 `.work/$slot/output/`，包含 `payload/Agent Usage Monitor.app`、清单和 SHA-256 摘要。构建前后对照项目输入、架构与最低系统版本，不安装、不启动、不执行分发签名或公证。`verify` 依赖同槽原始构建产物、组装记录和未变化的源码指纹，检查完整目录、权限、链接、清单和内容一致性。它不会挂载镜像或执行候选应用。清单描述打包时状态，后续独立检查不改写清单。

另行执行 `python3 -B scripts/smoke-candidate.py "$slot"` 可在临时 HOME 禁用 IP 通信并按子进程核对启动、外部隐藏与恢复、正常退出。用 `--interactive` 时只提供三分钟交互窗口，须在窗口中手动核对并按 ⌘Q 退出。仅匹配 NSBundle 与已取得进程注册标识两种证据分开记录。外部隐藏不能代替 ⌘W 和 Dock 重新打开。干净环境、系统睡眠、回退及安装版负载仍按 AC4 单列。

<a id="local-offline-check"></a>
### 本机离线复验

在仓库根目录先启动 `bash --noprofile --norc` 子 shell，**只在该子 shell 中**粘贴整块，结束后退出，不在父 shell 执行或 `source`。前提是本机工具和缓存已备妥，`.work/bin/pnpm` 已指向真实的 pnpm `10.32.1`，不依赖全局安装。

```bash
set -e
export HOME="$PWD/.work/native/tool-home"
export RUSTUP_HOME="$PWD/.work/native/rustup" CARGO_HOME="$PWD/.work/native/cargo"
export PATH="$PWD/.work/bin:$PWD/.work/native/cargo/bin:$PATH"
export CARGO_NET_OFFLINE=true COREPACK_ENABLE_NETWORK=0
test "$(command -v cargo)" = "$PWD/.work/native/cargo/bin/cargo"
test "$(command -v pnpm)" = "$PWD/.work/bin/pnpm"
pnpm install --frozen-lockfile --offline --store-dir "$PWD/.work/m0-js/store"
pnpm run build
pnpm run check:fixtures
node --test --test-reporter=tap scripts/tests/*.test.mjs
shasum -a 256 -c src-tauri/tests/fixtures/ledger/SHA256SUMS
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --offline --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline
cargo build --manifest-path src-tauri/Cargo.toml --locked --offline --example seed_dashboard_smoke --example import_demo --example observe_meters --example observe_follow --example observe_set
python3 -B scripts/smoke-import.py
python3 -B scripts/smoke-follow.py
python3 -B scripts/smoke-set.py
pnpm exec tauri build --debug --no-bundle -- --locked
pnpm run smoke:macos
python3 -B scripts/smoke-alpha.py
python3 -B scripts/smoke-lifecycle.py
```

**本批开发前的[隔离集成复验](standalone-usage-acceptance.md#beta-integration)** 通过 Rust 421/421、Node 179/179、13 项哈希、五个示例、合成导入、单文件跟读 4 组和多文件核对 8 组。Tauri 离线构建后串行完成主窗口 5 场、采集看板 10 组、生命周期 6 组。另见[时序诊断、资源采样和 IPC 基准](standalone-usage-acceptance.md#b4-isolated)。

此前 B1 多文件取证工具复验通过 Rust 395/395、Node 172/172、13 项哈希、五个示例、合成导入、单文件跟读 4 组和多文件核对 7 组。Tauri 离线构建、主窗口 5 场、采集看板 10 组及生命周期 5 组最终通过。[验收证据与 `power_cycle` 首次失败记录](standalone-usage-acceptance.md#b1-set)。

**B2 离线格式核对复验**：Rust 367/367、Node 172/172、13 项哈希，四个示例、两套终端烟测、Tauri 离线构建、主窗口 5 场、采集看板 10 组及生命周期 5 组通过。新增 `format_review` 已纳入 `smoke-alpha.py` 默认运行集合。[验收证据](standalone-usage-acceptance.md#b2-review)。

**B0 隔离跟读后复验**：Rust 348/348、Node 166/166；四个示例、两套终端烟测、Tauri 离线构建、主窗口 5 场、采集看板 9 组及生命周期 5 组通过。[本轮证据与限制](standalone-usage-acceptance.md#follow-evidence)。

**指定版本静态取证后复验**：Rust 330/330、Node 161/161，当时两个指定版本的 `--capabilities` 均返回「仅静态取证」。

**前轮本机 Beta（隔离部分）**：Rust 327/327、Node 160/160，格式、全目标 Clippy、三来源静态校验、9 项哈希、离线构建、终端确认、旧窗口 5 场、采集与看板 9 组及生命周期 5 组通过。复验所需工具链同上。另可在相同子 shell 运行以下独立专项；若再做窗口烟测，先重新执行上面的 Tauri 调试构建以装入前端产物。

```bash
src-tauri/target/debug/examples/observe_meters kimi 0.1-test <<< "$PWD/src-tauri/tests/fixtures/kimi-nested/wire.jsonl"
node scripts/check-fixtures.mjs --capabilities codex 0.1-test macOS
cargo run --manifest-path src-tauri/Cargo.toml --locked --offline --example history_bench
AUM_SCAN_MIB=8 AUM_WIRE_PROFILE=1 cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test sync_once --test wire_read_profile -- --nocapture --test-threads=1 --exact scan::synthetic_scan_profile synthetic_large_append
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --test live_memory -- --nocapture
```

**此前 macOS Alpha**：306 项 Rust、157 项 Node 全部通过；格式、Clippy、三来源静态检查、9 份夹具哈希、前端构建、准备程序、Tauri 离线调试构建、原 5 场和新增 7 组窗口验收通过，详见[证据表](standalone-usage-acceptance.md#alpha-evidence)。新增烟测使用系统 `sandbox-exec`、`lsof`、`osascript`。macOS debug 构建使用已有 Xcode 命令行工具编译[仅取本应用 WebView 的快照探针](../../src-tauri/tests/support/alpha_snapshot.m)。如需保留本次截图，运行 `AUM_KEEP_ALPHA_PROOF=1 python3 -B scripts/smoke-alpha.py speeds`，文件以 0600 写入 `.work/`，默认随临时目录清理。

此前最近完成通过 **264 项 Rust、140 项 Node**，0 失败、0 忽略。格式、Clippy、三来源静态检查、7 份夹具 SHA-256、前端类型与生产构建、Tauri 离线调试构建通过。5 场隔离 macOS 窗口通过既有只读回归，账本和边车未变。新能力由 Rust 集成测试验收，不是桌面测速。未读取个人日志，未修改锁文件、v6 库格式、客户端能力登记或桌面权限。

此前多轮只读对账通过 **255 项 Rust、140 项 Node**，无失败或忽略。格式、Clippy、三来源静态检查、7 份夹具 SHA-256、前端类型检查和生产构建、Tauri 离线调试构建均通过。5 场隔离 macOS 主窗口通过原有只读回归，账本及边车未变。目录对账只由 Rust 集成测试验收，未读取个人日志，未改锁文件、v6 库格式、能力登记或桌面权限。

此前限定目录发现通过 **246 项 Rust、140 项 Node**，0 失败、0 忽略；格式、Clippy、三来源静态检查、7 份夹具 SHA-256、前端与 Tauri 离线构建通过。5 场隔离 macOS 主窗口回归通过，账本及边车未变。目录能力仅在 Rust 验收，未修改锁文件、v6 库格式、客户端能力登记或桌面权限，未访问个人日志。

此前多文件联合预览通过 **237 项 Rust、140 项 Node**，无失败或忽略；格式、Clippy、三来源静态检查、7 份夹具 SHA-256、前端及 Tauri 离线构建通过。5 场隔离 macOS 主窗口回归通过，账本和边车未变。联合入口仅由 Rust 测试验收；未访问个人日志，未改变锁文件、v6 库格式或桌面权限。

此前分段只读预览通过 **226 项 Rust、140 项 Node**，另通过格式检查、Clippy、三来源静态检查、7 份夹具哈希、前端和 Tauri 离线构建。5 场隔离 macOS 窗口均通过既有只读回归，未改动隔离账本和边车。新增分段能力由 Rust 直接验收，不是桌面文件导入。没有更改依赖、v6 库格式或桌面权限，未访问个人日志。

上轮单文件预览对账通过 **218 项 Rust、140 项 Node**，另通过三来源静态检查、7 份夹具哈希、格式检查、Clippy、前端与 Tauri 离线构建。5 个隔离 macOS 主窗口均通过既有内置样本与本机历史回归，窗口未改动隔离账本或边车；新文件确认入口由 Rust 集成测试验证，不在桌面开放。锁文件、v6 库格式及桌面权限不变。

上轮合成预览通过 **206 项 Rust、140 项 Node**，包括新增的 9 项 Rust 预览回归和 4 项页面／窗口探针回归。三来源登记及合成样本静态检查、7 份夹具 SHA-256、前端类型检查与构建、Rust 格式检查、Clippy、Tauri 构建和五个隔离 macOS 窗口均通过。账本仍为 v6，未新增依赖或改动锁文件。仅为本地主窗口增加内置预览的只读命令；未读取个人日志。

此前的聚合核验只更新文档与能力登记。离线通过三来源登记与合成样本静态检查、136 项 Node 测试和 5 份夹具的 SHA-256 校验，未重跑 Rust 或原生窗口。

此前 Codex 多计量实现的完整离线检查通过 **197 项 Rust、136 项 Node**，其中新增 8 项 Codex 多计量回归、1 项窗口探针回归；格式检查、Clippy 和 Tauri 构建通过。五个隔离 macOS 窗口分别验收无库、预置一笔 43 Token、分段 Codex 两笔 92 Token、分段 Kimi 一笔已知 66 Token、Codex 多计量两笔 100 Token。第五场[准备程序](../../src-tauri/examples/seed_dashboard_smoke.rs)读前三行后关闭账本，重开再追加两条明细；回执为补正一笔、新增一笔。在「全部」及「Codex」均显示 `synthetic-meters` 两笔，各 50 Token，其中缓存读 16、输出 10，估价覆盖 0/2，只有 Codex 有成功时间。各场切换样例再返回结果不变，账本及边车未被窗口改动，五次原生退出码均为 0。账本仍为 v6，未新增依赖或改动锁文件、桌面权限。离线复验不执行结构抽样或限量聚合核验，不读取真实客户端会话。

烟测需要已登录的 macOS 图形会话，不需要开发服务器、屏幕录制或辅助功能授权。其他机器须先准备锁定的工具与依赖，不能照搬本机缓存假设。

## CI 与未来运行入口

[现有 CI](../../.github/workflows/ci.yml) 已配置 macOS 的样本校验、Node 回归、锁定依赖构建、Rust 格式检查与离线测试，尚无远端运行结果；Windows 对账矩阵待补。未来命令在对应工单落地后从仓库根目录执行，使用隔离用户或临时应用目录和合成日志根。需备妥锁定的 Node／pnpm／Rust（含 rustfmt、Clippy），以及 macOS 的 Xcode 工具或 Windows 的 MSVC／SDK、WebView2 与打包工具。首次拉取依赖或打包工具如需联网，另行授权。

| 何时可运行 | 未来命令及条件 |
| --- | --- |
| M2–M3，前端与故障契约 | M2-02 引入 Vitest 后用 `pnpm exec vitest run`；故障和网络路径用替身／网络隔离验证。 |
| M4，真机与本地候选包 | `pnpm exec tauri build --bundles app,dmg -- --locked`；隔离用户中用 `open "src-tauri/target/release/bundle/macos/<实际应用名>.app"` 打开默认构建产物。M4-01 落地基准后用 `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --release --test dashboard_perf -- --ignored --nocapture` 测账本，实际 IPC 另在候选包测。 |
| M5，Windows 候选包 | `pnpm exec tauri build --bundles nsis -- --locked`；隔离测试机从产物目录运行 `Start-Process -Wait -FilePath '.\<实际安装包名>.exe'`，完成安装、重新打开、退出与卸载验收。准备好 WebView2 与离线安装前提后再跑。 |

CI 编译成功不能替代真机门禁或性能记录。本地候选包构建不等于发布：正式签名、公证、上传、发版或启用分发网络都需另行授权，并与不带签名凭据的检查作业隔离。
