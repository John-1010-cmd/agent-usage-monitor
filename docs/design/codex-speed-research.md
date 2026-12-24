# Codex 本地日志测速

<a id="response-estimate"></a>
## 当前仪表盘

主窗口首次可见时，AUM 自动读取三个来源的本机历史，默认显示今日用量。用户可从主窗口或菜单栏手动刷新。AUM 无需启动 Codex，也不依赖启动顺序、账户凭证、代理或跟踪开关。菜单刷新不会开启后台采集。

[解析器](../../src-tauri/src/usage_snapshot/codex_response.rs)参考 [token-monitor 的计时说明](https://github.com/Javis603/token-monitor/blob/da74fb074f760004c0873ecda1b7638ca878cbb6/docs/providers/codex.md#L112-L118)和其[指定扫描器的请求边界处理](https://github.com/Javis603/tokscale/blob/8ec6738d3badd303a8ec74c15a70ece08afcea45/crates/tokscale-core/src/sessions/codex_timing.rs#L24-L177)。AUM 采用更严格的确认条件。

1. 从同一轮次的本地事件维护请求起点。已观察到模型活动时锁定起点，避免异步工具结果将起点向后推。以单次 `token_usage_record` 时间截止，不用较晚的 `token_count` 作为终点，也不相加扣除并行工具时长。
2. 校验线程、轮次、响应归属与用量。使用后续同一响应的 `last_token_usage` 交叉核对输入、缓存、输出、推理和总量。缺证、矛盾或起止无效时不做估算，原有计费和去重规则不变。
3. [汇总](../../src-tauri/src/usage_breakdown.rs)按至少 100 毫秒的有效响应计算总输出 Token 除以对应总秒数。输出已含推理，不加第二次。长响应峰值取至少 1 秒且输出至少 100 Token 的单次最大值，样本集合较小，可能低于均速。没有合格峰值显示横线。
4. [仪表盘](../../src/features/dashboard/StatsOverview.tsx)按来源分别显示，不拼接不同计时。Codex 优先显示响应估算，缺少估算时依次使用原有响应计时和正文计时。首字只显示明确记录的值。请求明细受保留条数限制，历史汇总无此截断。
5. [图表](../../src/features/dashboard/UsageCharts.tsx)支持切换用量流向与趋势。单日按小时展示，跨日按天展示。图表使用筛选后的本机历史。参考费用仅纳入能计价的记录，无法计价的时段显示横线。缺少时间的用量不分配到推测时段。

**限制**　请求区间包含首个输出前的等待和本地调度。并行工具在首个可见模型事件之前返回时仍可能影响起点。覆盖率只说明可配对比例，缺少独立服务端参考时长的历史无法检验真实解码误差。以下保留历史研究背景，未采用的候选规则不用于当前报表。

<a id="cc-switch"></a>
## cc-switch-kimi 的无代理估算

对照本地同级项目 `cc-switch-kimi` 的 `7255a5f8` 版本。以下均为该项目内的相对路径。AUM 的回放只读会话，不启动参考应用、不写它的数据库。

| 环节 | 参考实现 | 对 AUM 的意义 |
| --- | --- | --- |
| 会话切段 | `src-tauri/src/services/session_usage_codex.rs:214–251,923–1093` 根据用户输入、轮次、工具返回及非零用量事件重新起算。取推理、回复、计划的条目起点或模型输出记录时间中最早的有效值 | 条目起点能近似客户端看到模型活动的时间。输出记录可能在生成后才写入，不能直接当作引擎首 Token |
| 截止和关联 | 先在 `token_usage_record` 处截取时长，通过线程累计输入、缓存和输出三元组查找对应的 `token_count`。回退到工具返回前的最后模型项或计量事件。首条缺起点时可用整轮首 Token 耗时补齐 | 提早截止可排除随后执行的工具。两个累计计数器的基线可能不同，逐响应关联应独立核对 |
| 汇总 | `src-tauri/src/services/sql_helpers.rs:75–102` 和 `src/components/usage/UsageHero.tsx:193–197` 使用正输出、2xx、至少 100 毫秒的响应，将总输出除以总时长。首字缺失时可能用总延迟 | 同一批样本加权计算，分开标明估算来源和覆盖。导入会话行固定写入 200，不能单凭状态码保证成功 |
| 展示 | `src/components/usage/format.ts:154–178` 将 `codex_session` 标为估算，明细显示用时和首字。实时托盘取样见 `src-tauri/src/services/session_usage_kimi.rs` | 托盘的实时速度来自 Kimi，无法据此判断 Codex 引擎速度 |
| 代理分支 | `src-tauri/src/codex_config.rs:1764–1766` 的官方账号接管路径关闭 WebSocket。代理按 `src-tauri/src/proxy/handler_config.rs:50–52` 筛选含 usage 或 response.completed 的 SSE 事件 | 需要本地代理且改变路由。被收集的首个事件不一定是首个输出，不能提供方案 J 的引擎时间 |

### 历史模拟时钟对照

此前使用隔离的模拟服务。每组让内置后端连续完成两个模拟请求，随后退出，才读取本轮临时会话文件。仅复现参考项目中一次响应含一条正文、计数器唯一匹配的分支。每条预设输出 120 Token，按响应 ID 独立校验参考时长。下表为一次回放，操作系统调度会产生毫秒级波动。

| 到达条件 | 预设 1,200 ms、100 tok/s | 预设 2,400 ms、50 tok/s |
| --- | ---: | ---: |
| 正常到达 | 99.50 | 49.83 |
| 首条可见模型项分别晚 800 / 1,600 ms，完成时间不变 | 297.03 | 148.88 |
| 完成事件分别晚 600 / 1,200 ms，起点不变 | 66.45 | 33.26 |

隐藏开头会缩短可观测时间，收尾延迟会拉长时间。此处的延迟为人为构造，不能按这些极值推算真实平均误差。历史中没有引擎参考时间的记录只能测覆盖率。按会话计数时需分别报告至少有一条可估和全部响应可估的会话数。

## OpenAI 官方口径核对

核对版本为 [Codex 0.179.0](https://github.com/openai/codex/releases/tag/rust-v0.179.0)。利用[官方 App Server 的协议生成命令](https://learn.chatgpt.com/docs/app-server#message-schema)交叉检查了 0.179.0 和 0.175.0。历史数据需逐条确认字段是否可用。

| 指标 | 计量对象和边界 | 限制 |
| --- | --- | --- |
| 可见文本速度 | [OpenAI 延迟指南](https://developers.openai.com/api/docs/guides/latency-optimization#process-tokens-faster)按首个文本事件之后收到的文本 Token 数除以首末文本事件间隔 | 首个事件可能包含多个 Token。[常规历史日志](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/rollout/src/policy.rs#L231-L269)不保存完整增量流 |
| F · 消息阶段速率 | [AgentMessage 完成事件](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/protocol/src/protocol.rs#L2264-L2281)的 `content_token_count` 除以该消息的生命周期 | 计数可能包含生成的尾部标记。起止时间由客户端记录，[缺少起点时会用终点补齐](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/session/mod.rs#L3496-L3518)，零时长须剔除 |
| H · 整轮吞吐 | 去重后输出量除以[整轮耗时](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/protocol/src/protocol.rs#L2525-L2544)，包括等待和工具执行 | [整轮首 Token](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/turn_timing.rs#L605-L658)可由推理或工具事件触发，不能分摊成逐请求首字 |
| I · 输出阶段估算 | 单次响应的全部输出除以客户端观测窗口，可能包含网络和本地调度延迟 | [输出量](https://developers.openai.com/api/docs/guides/token-counting#understand-output-token-counts)包括隐藏结构和工具调用，推理只计一次。无法从此窗口推导纯解码速度 |

### 工具调用的时间边界

[Responses API](https://developers.openai.com/api/docs/guides/function-calling#streaming)先报告参数完成，再报告整个工具条目完成。Codex 的[事件解析器](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/codex-api/src/sse/responses.rs#L586-L598)忽略普通函数参数的单独完成事件。收到完整条目后，Codex [先记录再派发](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/stream_events_utils.rs#L364-L396)。记录会[异步入队](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/rollout/src/recorder.rs#L1085-L1097)，直到[写入器准备序列化](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/rollout/src/recorder.rs#L2126-L2148)时才取 JSONL 外层时间。

所以 `call_id` 可以核对调用和返回的归属，却无法确定最后一个参数 Token 的生成时间。[默认流式模式允许工具提前执行](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/config/src/config_toml.rs#L744-L759)，另一种模式会缓冲整次响应。发送 [`token_count` 前还可能等待工具结束](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/session/turn.rs#L4279-L4305)，该事件只用于核对用量。

## 一轮任务花了多久

[CodexBar 的解析器](https://github.com/steipete/CodexBar/blob/6fbcbd9f1e673171d1f4634ceabb757aa6ca5c9c/Sources/CodexBarCore/Vendored/CostUsage/CostUsageScanner.swift#L3677-L3692)从每条 `token_usage_record` 读取 `turn_token_usage.output_tokens`，按轮次[覆盖保存](https://github.com/steipete/CodexBar/blob/6fbcbd9f1e673171d1f4634ceabb757aa6ca5c9c/Sources/CodexBarCore/Vendored/CostUsage/CostUsageScanner.swift#L4143-L4149)，以最后一条的累计值对账。成功的 `task_complete` 提供整轮耗时。同轮去重、归属明确的响应输出之和须与累计值[相等](https://github.com/steipete/CodexBar/blob/6fbcbd9f1e673171d1f4634ceabb757aa6ca5c9c/Sources/CodexBarCore/Vendored/CostUsage/CostUsageScanner+TurnPerformance.swift#L85-L122)。[整轮吞吐](https://github.com/steipete/CodexBar/blob/6fbcbd9f1e673171d1f4634ceabb757aa6ca5c9c/docs/spend-turn-performance-validation.md#L7-L25)包含工具和等待时间，推理已计入输出。缺失首字计时仍可保留整轮样本。

[Tokscale](https://github.com/junhoyeo/tokscale/blob/859b7af80110213ad1434298e35fe6da0b8c2059/crates/tokscale-core/src/sessions/codex.rs#L1686-L1708)计算当前计量事件与上一条已接受计量的时间差，首段可从[轮次起点](https://github.com/junhoyeo/tokscale/blob/859b7af80110213ad1434298e35fe6da0b8c2059/crates/tokscale-core/src/sessions/codex.rs#L1426-L1459)算起。夹在两次计量之间的工具耗时也会落入该段。[ccusage](https://github.com/ccusage/ccusage/blob/1d5e8a8c5b27160a1cbe1e4e4e16aa8524424411/rust/adapters/codex/src/speed.rs#L9-L15)的 Fast 是服务档位，用于[按档计费](https://github.com/ccusage/ccusage/blob/1d5e8a8c5b27160a1cbe1e4e4e16aa8524424411/rust/adapters/codex/src/report/cost.rs#L15-L43)，无法据此推算实测速率。

## 一次响应生成得多快

专项项目 [Wenjun-Mao/codex_usage](https://github.com/Wenjun-Mao/codex_usage/blob/0e89cc444cd1e23cd1a8f03c630490a0bda7a027/src/codex_usage/speed_parser.py#L123-L194)将响应计量与随后 `token_count` 的 `last_token_usage` 配对，检查响应 ID、轮次、模型及时间顺序。两者和入账记录的[六项用量](https://github.com/Wenjun-Mao/codex_usage/blob/0e89cc444cd1e23cd1a8f03c630490a0bda7a027/src/codex_usage/speed_models.py#L9-L12)须一致，包括输入、缓存读取、缓存写入、输出、推理输出和总量。

用输出量除以[模型生成区间](https://github.com/Wenjun-Mao/codex_usage/blob/0e89cc444cd1e23cd1a8f03c630490a0bda7a027/src/codex_usage/speed_parser.py#L73-L122)的秒数。区间从首个推理或助手消息项开始，到最后一个模型项完成或最后一次生成输出为止，取较晚者。生成工具参数可延长终点。若工具执行时间不明，或执行与生成重叠，则[排除受影响的样本](https://github.com/Wenjun-Mao/codex_usage/blob/0e89cc444cd1e23cd1a8f03c630490a0bda7a027/docs/adr/0053-observed-output-speed.md#L33-L44)。[排除规则](https://github.com/Wenjun-Mao/codex_usage/blob/0e89cc444cd1e23cd1a8f03c630490a0bda7a027/docs/adr/0053-observed-output-speed.md#L11-L18)也适用于有推理用量却缺少推理计时的响应。若将整次响应的输出量除以最后一条消息的时长，遗漏了此前推理占用的时间，就会高估生成速率。

[Magpie](https://github.com/yetone/magpie/blob/85cf036e8517b0633d4e5bf65cd9a2599b3cc557/internal/usage/ledger.go#L1105-L1141)对含推理的单次调用，在输出量和时长达标时，用非推理输出除以首个 token 到结束的秒数，给出回答速率下界。其间可能仍有推理，故下界应单列。

[OpenTelemetry](https://github.com/open-telemetry/semantic-conventions-genai/blob/b0f9a325d386ea015f91477c3262219721273489/docs/gen-ai/registry/metrics/gen_ai.server.time_per_output_token.md#L10-L12) 与 [vLLM](https://docs.vllm.ai/en/v0.32.0/api/vllm/benchmarks/serve/) 对成功响应按 `TPOT = (请求耗时 − 首个 token 延迟) / (输出 token 数 − 1)` 计算首个 token 之后的平均生成时间。输出须超过一个 token。若只有整轮首字延迟，就无法还原各响应的 TPOT。建议缺少可靠计时的请求保留用量，速率留空。

## 其他计时口径的候选回测方法

1. **整轮吞吐**只接受归属明确、型号唯一、成功完成的轮次。按 `response_id` 去重，逐条核对累计输出，再用合格轮次的输出总和除以这些轮次的时长总和。单独显示有效轮次占比。跨日按完成日展示吞吐，保留原计费日期。
2. **输出阶段估算**在上述轮次中核对六项用量、事件顺序和生成项 ID。用同轮唯一的 `call_id` 配对工具调用和返回。以工具条目的本地日志时间近似终点。跳过起点缺失、计时冲突、批量回放、工具归属不明或末项与计量相隔超过 250 毫秒的样本。最后一项不能约束网络延迟。
3. **覆盖与偏差**按至少 1 秒的窗口，分别试验 100、250、500 个输出 Token 的下限。报告速率中位数、有效响应数占比及对应的输出 Token 占比。无工具样本与正文计时共享部分字段，差异不能代表真实误差。取得参考计时后，按同一响应分别统计纯文本、单工具、多工具的匹配率、相对偏差及绝对相对偏差的中位数和 P90。
4. **展示**验证前不回填请求速度、首字时间或峰值。测速样本的增减不影响用量、缓存和费用。
