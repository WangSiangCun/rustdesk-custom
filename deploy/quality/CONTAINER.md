# 东京 Docker 信令：受管切换契约

**Jenkins 已有清单分流和本地通信客户端；尚未投产。** 仅信令使用该适配，原生质量响应端不变。受管服务端须另行预置；失联、状态未知或未授权均阻断，绝不回落到原生或直接操作 Docker。

## Jenkins 对接

`rollout.py` 只接受以下信令项（占位符非真实配置），拒绝混合原生字段、重复键和未知模式：

```json
{"address":"<公网 IPv4>","mode":"docker","docker":{"revision":"<提交>","original_id":"<原实例>","relay_id":"<中继实例>","relay_sha256":"<中继摘要>","previous_image":"<原镜像>","image":"<目标镜像>","previous":"<旧二进制摘要>","hbbs_sha256":"<目标二进制摘要>","config_sha256":"<配置摘要>","window_start":0,"window_end":0,"rollback_end":0}}
```

沿用专用人工任务，整份清单按原始字节核对摘要。正向检查 `out/SHA256SUMS` 与 hbbs 实际摘要、批准摘要一致。同构建回退用原批准文件的 hbbs 摘要和受管事务状态，不依赖候选二进制。跨构建恢复使用 README 的原清单和独立恢复审批，另要求非空原事务回执；空槽只允许同构建回退时确认无变更。与原生流程一样，恢复后从独立构建机再次检查信令。正向窗口到期只能恢复。传给策略的 `plan` 为上面内层的 `docker` 对象：

```python
from container_signal import ContainerSignal

signal = ContainerSignal(plan, revision, build, hbbs_sha256, broker,
                         plan_sha256=approved_file_sha256)
# 由受控阶段分别调用 signal.preflight()、signal.apply() 或 signal.rollback()。
```

三个方法成功返回 `None`，失败抛 `Blocked`。`build` 为原发布构建号字符串（1–12 位正整数），`plan_sha256` 是外层核对后的**整份**批准文件原始字节摘要，`hbbs_sha256` 来自独立核验过的本次制品。恢复时用原始回执，不重编、不换批准文件。`plan` 严格包含：

- `revision`：与独立传入的完整提交一致，40 位小写十六进制。
- `original_id`、`relay_id`：不同的原 hbbs、hbbr 完整容器 ID。`relay_sha256` 固定 hbbr 镜像、配置及启动实例；即使原 ID 未变，重启也视为漂移。
- `previous_image`、`image`：不同的完整仓库摘要引用，形如 `registry.invalid/group/name@sha256:<64 hex>`。只支持带域名、无端口、无标签的受限格式；不能拿镜像 ID、标签或多架构索引冒充已验证的平台清单。
- `previous`、`hbbs_sha256`：旧、新 hbbs 二进制摘要；`config_sha256`：两者须一致的 `Configuration.digest()`。ID 和裸摘要均为 64 位小写十六进制。
- `window_start`、`window_end`、`rollback_end`：批准的 Unix 秒整数，左闭右开。正向窗口截止于 window_end；自动回退另获 300–3600 秒保护期，截止于 rollback_end。跨构建恢复仅用独立审批的 restore_start 和 restore_end（最多一小时）。每次写前必须仍在窗口内，观察时间在窗口内、无未来时间且不超过 5 秒，权威活动会话数严格为整数 0。未知、断流、仅端口空闲都不是零会话证明。

## 本地通信协议

`signal_broker.py` 只用 Linux `AF_UNIX/SOCK_SEQPACKET` 的固定地址 `/run/poolaidesk-signal/broker.sock`。父目录和服务由平台管理，只向专用任务账号开放；调用者必须非 root，客户端在发送前用 `SO_PEERCRED` 检查服务端 UID 为 0。每次连接只传一问一答，UTF-8 JSON 每包至多 32768 字节、单次 I/O 超时 6 秒，无自发写重试。

- 请求固定字段 `schema=1, job, build, phase, approval_sha, run, operation`。`build` 为本次任务号，`run` 是 `asdict(Run)`，含原构建号；`phase` 为 preflight/apply/rollback/recover。`approval_sha` 仅 recover 阶段为独立审批原始文件摘要（其他为 null），受管端按此摘要查验批准的恢复窗口及目标。`read` 无额外字段；`healthy` 附 `expected`（完整前序 Snapshot）与 `id`；`change` 附 `expected` 与 `action`。仅 apply 可执行正向动作；apply 失败也允许同事务恢复。恢复只能停止候选或重启原实例。
- 回包严格为 `request`（请求的 `fingerprint`）和 `result`（分别为 Snapshot、Health 或布尔 true），数据类按字段递归转对象；关联摘要不替代权限和批准验证。受管服务必须从独立信任源验证调用身份、当前任务和阶段，不得信任客户端自报身份。跨连接的排空、租约和最新事务日志均由受管服务维护。

## 受管 Broker 的必要保证

Broker 是独立的受信边界，不能把请求字段原样回显成证明。仅允许认证过的指定 Jenkins 任务、人工来源、专用单执行器 `poolaidesk-signal` 节点和 `tokyo` 站点；独立核验计划、构建、最新事务及授权动作。禁止向工作区授予通用特权或 Docker 套接字。`Run.binding` 是规范化审批、构建号与完整清单摘要的关联值，**不是认证凭据**。

1. `read(run) -> Snapshot`：在独占租约下读取真实状态及受保护的最新事务记录。`manual`、`exclusive`、`recoverable` 必须为真。后者需证明原容器保留且可重启、格式双向兼容、没有迁移或自动删容器、没有并行编排器/写入者、窗口余量及恢复条件充分。上线路径还需 `image_verified`：平台、来源、签名、提交和镜像内 hbbs 摘要均已独立核对。缺失或不可证明时拒绝，不能猜默认值。
2. 只在受管端归一化实测配置。`Configuration` 的六个指纹分别覆盖 `network`（网络身份、模式、别名、地址与 TCP/UDP 发布）、`command`（入口、参数顺序、工作目录）、`mounts`（持久卷身份、源目标、读写与传播）、`data`（数据路径、持久后端身份、权限及格式）、`key_paths`（持久密钥路径、挂载身份和权限，不读取密钥内容）、`runtime`（其余有效配置，包括用户、环境引用、隔离、资源和安全选项）。拒绝未知字段、路径漂移、匿名临时数据、缺失或可被覆盖的密钥。`data_persistent` 和 `keys_protected` 必须为真。仅支持双方均为 `unless-stopped` 且可证明停用方不会自动复活；其他策略不做转换。摘要使用 `fingerprint` 的排序紧凑 JSON；原始配置、参数、路径、密钥及未脱敏错误均不出受管端，不归档快照。
3. `change(run, action, expected)`：仅以下五个固定动作，严格按 ID 执行。每次在锁内重新比对最新代次、完整状态、操作授权、会话排空及维护窗口，保持阻止新会话的租约，先持久化意图，完成后原子记录结果。调用超时不代表未执行。`generation` 为稳定的状态代次摘要，每次变更必须更新；不得随读时钟变化。空槽 `candidate` 和 `receipt` 均为 `None`，原容器须运行。非空槽回执为 `fingerprint([binding, generation, original.state, candidate.id, candidate.state])`，必须来自该事务持久记录，禁止从当前现场临时补签。若操作中断，先由 Broker 依据持久意图和实测状态核实唯一结果；无法核实时拒绝。摘要只防关联错误，不能替代受保护日志和防重放检查。
4. `healthy(run, expected, container_id) -> Health`：在有界时限内核实同代次、容器 ID、运行中 hbbs 实际摘要、TCP/21116 和 TCP/21115 NAT 协议响应，不能只检查端口。探测后适配器再次回读并比对状态、配置、代次和 hbbr 健康。`stopped` 仅指确认已停止且不会重启，重启中、暂停、未知退出、双运行都阻断。

## 切换和恢复

- 全量预检及 `apply` 都先确认空槽和原实例健康。`stage` 仅创建未启动候选，保留原容器；回读候选全部指纹并再次确认原实例健康。`stop_original` 后确认无双写，再 `start_candidate`，回读和验活。每个动作都要确认代次及预期状态变化。没有删除、重命名、修改重启策略或修改 hbbr 的动作。
- 切换异常先执行 `rollback`，即使恢复通过也判本次发布失败。恢复只依据同一事务重新读到的状态：候选运行则 `stop_candidate`，原实例已停则 `start_original`，最后重验原实例；已恢复只验活。停止后回复丢失、恢复启动后中断，可用同一原始事务重新进入。保留停止的容器和回执，已占槽禁止重复上线。
- 写入仍受窗口和会话约束；只读确认已恢复不要求停机授权。超过恢复保护期仍需写、出现漂移、日志不明、恢复未验活时冻结发布，走另行批准的 Jenkins 恢复流程，禁止直接改窗口、清槽或覆盖。独立恢复授权核验、历史槽位交接、掉电协调、真实 Docker 操作及其审计仍需受管平台实现和演练。

## 本地复现与缺口

仓库根目录执行 `python -B -m unittest discover -s deploy/quality -p test_container_signal.py -v`。10 项仅使用内存 Broker，覆盖批准校验、配置与会话漂移、失败回读、丢失响应、中断重入、拒绝错槽及错误脱敏。未连接任何实际服务。

上线仍缺受管 Broker、可信镜像构建和批准证据、东京实测配置与恢复兼容性证明、会话排空和维护窗口、隔离环境真实切换/恢复演练。另执行 `python -B -m unittest discover -s deploy/quality -v` 覆盖分流和通信模拟。投产前还须从独立节点复测信令和回退结果，另验 51021 转发、三条线路及同账号双端；此模块不启用目录能力，也不代表生产验收。
