# PoolAIDesk 独立质量服务

仅由专用 Jenkins 手动任务加载本目录的 Jenkinsfile（可信 main）。不是客户端发布入口，不修改目录开关、hbbr、用户配置或防火墙。缺少下列前提时保持阻断。不要在现有容器、共享站点或未核实来源的 hbbs 上就地替换。

## 一次性受管节点准备

- 构建节点 `sub-ci-release`：Linux、Python 3.11+、systemd-analyze、Git、Rust 及 hbbs 编译依赖，能读取本仓库和固定上游，能独立访问三个 UDP/21117 及信令 TCP/21115、21116。部署节点与构建环境必须满足相同 CPU 和运行库 ABI。先在隔离环境验证，不用生产节点试错。
- 专用、单执行器、仅信任本任务的 Linux 节点名与标签都为 `poolaidesk-quality-1`、`poolaidesk-quality-2`、`poolaidesk-quality-3`、`poolaidesk-signal`。部署账号非 root，只有对应服务的 `current` 和 `rollback` 目录可写；父目录不可替换，不能使用符号链接。Python 3.11+。只准无交互操作对应 unit 的 restart；探测端首装及回退另需 enable/stop/disable。没有通用 sudo、没有运行任意特权脚本的授权。
- 质量端固定 `/opt/poolaidesk-quality/{current,rollback}`，由平台预置本目录原样的 `poolaidesk-quality.service`，首次 inactive/disabled，`current` 为空。`/etc/poolaidesk-quality/node.conf` 必须恰为 `INTERFACE=` 和 `MBPS=` 两行，分别填面向实际线路的接口和核准的有效带宽上限（整数 Mbps），不能拿网卡标称速率推算；文件受管只读。已部署则须 active/enabled，旧 `current/agent.py` 摘要与清单一致。
- 东京容器信令：仅通过 [受管容器契约](CONTAINER.md) 分流，专用节点只持有本地受管接口访问权，不使用原生路径、系统服务权限或 Docker 套接字。
- 原生信令端固定 `/opt/poolaidesk-hbbs/{current,rollback}`，仅接管已验证的 **原生非 root** `rustdesk-hbbs.service`，已启用且运行 `current/hbbs`，可核对 `/proc/<MainPID>/exe`。核准单元摘要、无 drop-in、原参数、工作目录、数据和密钥存放不变。不同路径、需迁移的服务或仍有活跃会话均先停止发布；单独安排兼容验证与维护窗口。不把只读健康检查当作停机授权。

## 受控清单模板

Jenkins 文件凭据 `poolaidesk-quality-approved-plan` 仅绑定本任务。配置由发布管理员核准，不在 Git 中保存真实目标。`revision` 必须等于待上线的完整 main/自动标签提交，`previous` 是旧安装文件 SHA256，仅空槽首次部署为 null。模板故意不可直接用。任何不匹配须重新核实，不能跳过检查。

```json
{
  "revision":"<40 hex>",
  "nodes":{
    "quality-1":{"address":"<IPv4>","interface":"<verified>","mbps":0,"previous":null},
    "quality-2":{"address":"<IPv4>","interface":"<verified>","mbps":0,"previous":null},
    "quality-3":{"address":"<IPv4>","interface":"<verified>","mbps":0,"previous":null},
    "signal":{"address":"<IPv4>","previous":"<64 hex>","unit_sha256":"<64 hex>"}
  }
}
```

## 复现、验收与回退

- 本地执行 `python -B -m unittest discover -s deploy/quality -v` 和 `bash -n deploy/quality/build.sh`。受管构建执行上游锁定依赖测试及编译、服务单元检查和制品摘要校验。Jenkins 按全量预检、逐节点切换、外部复测顺序执行，信令最后。任务并发关闭，批准文件摘要、远端 main、标签与构建提交发生变化时中止。
- 本地检查 systemd 状态、制品和运行信令摘要；独立节点检查每条线路 8/8 及信令主端口和 NAT 响应。**这不验证线上 51021 转发**。还要独立验收信令透传、三个节点的实际带宽及外网可达性、目录能力和真实同账号双端对照，之后再考虑客户端正式发布。
- 失败时本机优先回退，Jenkins 按已触及节点逆序恢复，首次部署停用并恢复空槽，升级只恢复本次留存的旧文件，再验状态、摘要和本机健康。若期间出现第三方漂移、离线、清单变更或控制器中断，保留 `rollback/<revision>-<build>`，冻结后续发布；不得手工覆盖文件。人工恢复必须经受控 Jenkins 恢复流程，确认旧包摘要及变更窗口；长期回退走还原提交、新不可变标签及重新验收。当前不承诺断电场景的自动恢复。


## 中断后的单节点恢复（容器另须满足 CONTAINER.md）

- 默认 `RECOVER_BUILD` 为空且 `RECOVER_TARGET=none`，仍为正常手动发布。只填一项直接阻断。自动回退按触及顺序逆序执行，原有服务恢复后还在构建机复测；首装回退只以本机未安装、未运行、未启用为证，UDP 无响应不是可用性证据。
- 本次起在切换前归档 `approved-plan.sha256`、`revision.txt` 和制品 `SHA256SUMS`。保留原批准清单的受控版本，不归档清单内容。控制器中断或原清单轮换后，暂停其它发布，确认原构建、最新槽位、设备空闲及维护窗口；若已开放能力，先撤销目录能力并等待至少 180 秒且确认在途请求结束。此路径不处理历史无日志部署或版本已漂移的服务。
- 从受控版本恢复**原始字节**到独立文件凭据 `poolaidesk-quality-recovery-plan`。管理员依据原回执另批 `poolaidesk-quality-recovery-approval`，包含下列字符串字段：`job`（完整 Jenkins JOB_NAME）、`action`（固定 recover）、`build`（原编号）、`target`（单一节点）、`revision`（原部署提交）、`plan_sha256`、`payload_sha256`（该节点原本要上线的新文件摘要）。另须 `original_tag`（远端不可变轻量标签，必须指向原提交）、`executor_revision`（当前 main 及自动标签提交，必须包含原提交）、`executor_build`（本次恢复构建号字符串）。容器另加整数 `restore_start`、`restore_end`，详见 CONTAINER.md。不得用重新编译的摘要。用同一手动任务设置这两个恢复参数，按已触及节点逆序逐个处理；完成后撤回临时凭据。
- 只恢复分支不构建、不切新版本。目标先核对运行环境、最新槽位、原清单和摘要。恢复途中断在文件替换和重启之间，重入会再次重启并验活；已成功恢复的槽位仅验活，不重复重启。备份或配置不符、已有更晚部署、执行器主线漂移、独立复测失败都需停止并重新核实。此机制处理进程中断，不承诺磁盘掉电恢复。
