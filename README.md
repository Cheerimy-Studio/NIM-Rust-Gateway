# NIM Rust Gateway

OpenAI 与 Anthropic 兼容网关。聚合 NVIDIA NIM 与任意 OpenAI 兼容上游，单文件二进制，Web 控制台内嵌，无运行时依赖。

## 界面

| 管理后台 | 模型广场 |
| :---: | :---: |
| ![管理后台](docs/images/admin.png) | ![模型广场](docs/images/model-square.png) |

## 功能

- 账号池：LRU 轮换、按「渠道 + 模型」成功率路由、新账号预热、模型不存在负缓存；账号按渠道隔离导入与去重
- 模型路由：链路（故障回退 / 轮询）与多个 Auto 虚拟模型在同一页面配置；Auto 可设独立价格与内容分支，按关键词或是否带图片选择目标，响应与日志只显示 Auto 名称
- 限速与保护：账号 RPM / TPM / 日限额、渠道并发上限、分级冷却、错误分类、模型熔断、失败封禁阶梯
- 请求处理：失败自动换号重试、429 吸收、同号快速重试、无可用账号时排队等待
- 流式：SSE 逐块透传，慢推理心跳保活，首字节与空闲超时分开控制；兼容 ptero.pro 等站点的 phase/token/done 自定义 SSE
- 协议：OpenAI Chat / Completions / Embeddings / Responses 与 Anthropic Messages，含流式事件转换
- 多用户与计费：用户与 API Key（可限定免费 / 付费 / 全部模型）、按次 / token / 输入长度档位定价、并发预占、用户级限速、调用日志与模型广场；注册要求 6–16 位用户名与唯一邮箱，登录支持用户名或邮箱
- 模型广场：按供应商 / 分组 / 计费方式筛选，支持 /1M 与 /1K 价格切换，展示上下文、输出上限、延迟、吞吐与最近 20 次请求热力图
- 账本：赠金与充值分开记账，优先扣赠金；累计调用与消费持久累计
- 每日签到：可选开启，赠金与余额统一入账
- 管理后台：账号、渠道、限额、日志、排队、拦截规则、训练资料、用户、模型接入、模型路由、调用看板与定价、配置导入导出；渠道支持完整接口前缀（如 `/v1/happy`）、拉取上游模型清单与单模型测速，可设每小时 / 5 小时请求配额
- WebClaw：浏览器内 Agent 工具循环，支持本机文件读写、GitHub 仓库读写与 Actions 查看、思考强度选择；兼容原生 tool_calls、`<tool_call>` 与 DeepSeek DSML 文本工具格式
- 安全：管理端与用户会话带签名、有效期与会话 ID，退出或改密即时失效；登录注册只接受 JSON 并校验 Origin；密码重置固定使用 `public_origin`；默认禁止上游 Base URL 指向本机/内网；页面带 CSP / X-Frame-Options / Referrer-Policy；更新地址仅允许 HTTPS，下载与解压设大小上限，可用 `NGW_UPDATE_SHA256` 固定校验和
- 自动更新：GitHub Releases 正式版，手动或定时检查，带备份与一键回滚

## 构建

使用当前 Rust stable 工具链与仓库中的 `Cargo.lock`：

```bash
cargo build --locked --release
```

产物：`target/release/nim-gateway`（Windows 为 `nim-gateway.exe`）。

## 运行

```bash
./run.sh          # Linux / macOS
run.bat           # Windows
```

默认端口 8100。首次启动在控制台打印随机生成的管理员密码，访问 `http://127.0.0.1:8100/admin` 登录。

| 环境变量 | 说明 | 默认 |
|---|---|---|
| `NGW_PORT` / `PORT` | 监听端口 | 8100 |
| `NGW_DATA_DIR` | 数据目录（db.json 所在位置） | `./data` |
| `NGW_ADMIN_PASSWORD` | 启动时同步管理员密码；密码变化时使旧会话失效 | 首次启动随机生成 |
| `NGW_UPDATE_URL` | 自建更新源 | GitHub Releases |
| `NGW_UPDATE_REPO` | 更新仓库名 | `Cheerimy-Studio/NIM-Rust-Gateway` |

忘记后台密码：`nim-gateway --reset-password 新密码`。

## 自动更新

当前公开源码构建 **1.8.22-Opensource**。官方版和开源版共用发行列表，各自只接收对应后缀的三段式正式版本。更新时按版本号比较，跳过预发布、草稿和旧式标签。下载后校验平台、发行版标识和发行页提供的 SHA-256。自建更新源也必须提供带匹配标识的程序。

旧版官方实例先更新到 **v1.8.21 官方过渡版**，重启后再检查更新。已自行构建旧开源版的用户请手动安装一次 **v1.8.22-Opensource**，以免旧版只根据 Latest 选择官方包。建议升级前备份数据目录。

发布开源版时先更新 Cargo.toml 和 Cargo.lock，然后推送与版本匹配的标签（如 v1.8.22-Opensource）。GitHub Actions 只为开源标签构建 Linux x86_64（glibc 2.17）和 Windows x86_64 附件。要从 CI 发布，在 Release 工作流中选择对应开源标签手动运行。工作流只创建新发行页，保留已有附件及 Latest 指向。官方二进制独立构建，公开标签下的源码均为开源版。

在后台手动检查更新，或设置自动检查间隔（0 表示关闭）。

更新流程：下载、备份到 `backup/`、原子替换、自动重启。回滚备份保留一份，可在后台一键回退。

## 数据存储

数据按表分文件存放于 `data/db/`，落盘只写有变化的表：

```
data/db/config.json       配置与渠道预设
data/db/keys.json         账号池
data/db/upstreams.json    渠道
data/db/logs.json         请求日志
data/db/training.json     训练资料
data/db/sessions.json     会话审计
data/db/intercepted.json  拦截记录
data/db/queue.json        排队
data/db/metrics.json      统计、限速窗口、熔断与负缓存
data/db/users.json        用户、调用 Key、调用日志、限速窗口
data/db/signs/            旧版每日签到记录
data/db/reward_journal.json 奖励事务恢复日志
```

从旧版单文件升级：首次启动自动拆分迁移，原 `db.json` 改名 `db.json.migrated` 留存。更新/回滚会整目录备份与还原数据。

## 接口

```
POST /v1/chat/completions      流式 / 非流式
POST /v1/completions
POST /v1/embeddings
POST /v1/responses             含流式事件转换
POST /v1/messages              Anthropic，含流式事件转换
GET  /v1/models、/v1/models/{id}
GET  /admin                    管理后台
GET  /webclaw                  WebClaw 测试台（后台 / 用户中心共用）
GET  /user                     用户中心
GET  /queue                    公开排队页
```

鉴权：用户在用户中心生成 API Key（`sk-usr-` 前缀），以 `Authorization: Bearer <Key>` 调用；也可在后台生成访问令牌。

## 独立选择上游接口

在管理后台「上游」中设置「发送到上游的接口」。`Base URL` 只填公共前缀，例如 `https://api.example.com/v1`。

| 渠道 `api_endpoint` | 上游对话接口 |
|---|---|
| `chat/completions` | `/chat/completions` |
| `responses` | `/responses` |
| `messages` | `/messages` |
| `completions` | `/completions` |
| `auto` 或缺失 | 对话走 Chat，文本补全走 Completions |

明确选择接口后，下游仍可调用 Chat、Responses、Messages 或字符串 prompt 的 Completions，网关转换请求、JSON 响应和 SSE 事件。Embeddings 始终调用 `/embeddings`。对话、文本补全与向量的负缓存、熔断状态相互隔离。

渠道 `auth_mode` 可选 `auto`、`bearer`、`x-api-key`。自动模式按上游协议选择：Messages 使用 X-API-Key，其余使用 Bearer；Messages 同时携带 `anthropic-version: 2023-06-01`。不跟随上游重定向。

这是无状态的协议适配，不是任意原生 API 透传。`previous_response_id`、后台任务、Responses 服务端内置工具、音频/文件内容、带签名的 Messages 思考历史等无法安全转换的功能会明确拒绝；没有等价参数的字段（如 Responses 的 stop/seed、Messages 的 JSON 格式）会报错而不是静默丢弃。Responses/Messages 不支持跨协议 `n>1`。

非流式上游响应（含解压后的错误体）上限 20 MiB；SSE 按单事件 1 MiB 限制。API 请求和上游响应必须为有效 UTF-8。

## 流式行为

流式响应以完整 SSE 事件为单位转发，单事件上限为 1 MiB。真实 usage 优先，缺失时仅对生成内容估算。收到 `[DONE]`，或在所有 choice 都有 `finish_reason` 且没有残缺事件时关闭连接，才视为正常结束；中断、错误事件与残缺 JSON 会返回协议对应的流内错误，记为失败且不扣费。

## WebClaw 测试台

`/webclaw` 是独立的模型测试页，后台与用户中心共用同一页面。管理员使用后台访问令牌，模型来自 `/v1/models` 与渠道配置；普通用户使用自己名下的测试 Key，模型来自模型广场，调用计入本人余额与限流。项目存在浏览器 `localStorage`，按身份分键，可新建、切换、重命名、删除与导入导出；支持流式请求、停止与请求诊断。

## 验证

```bash
cargo test --locked --all-targets
node tests/frontend-console.cjs
node tests/frontend-user-init.cjs
node tests/frontend-webclaw.cjs
node tests/frontend-webclaw-send.cjs
python tests/webclaw_e2e.py
python tests/console_e2e.py
python tests/billing_e2e.py
```

浏览器回归需要 `pip install -r requirements-dev.txt` 和 `python -m playwright install chromium`，然后执行 `python tests/console_e2e.py --ui`。接口测试使用临时数据目录。

## 许可

[AGPL-3.0](LICENSE)
