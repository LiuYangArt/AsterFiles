# AsterFiles 开发说明

Windows 优先的 Rust + Slint 文件管理器。

## 常用命令

```powershell
python tools/build.py setup     # 首次准备固定 Rust（rust-toolchain.toml）与 kache
python tools/build.py run --locked
python tools/verify.py --quick  # 格式、Clippy、架构检查、测试、Debug 构建
python tools/verify.py          # 完整 Debug 验证（含全部无界面场景）
python tools/verify.py --release # 用户确认 Issue 后的本地 Release 构建验证；不发布
./tools/finish-issue.ps1 <编号> -Message '<提交说明>' -Paths @('<文件>')
./tools/publish.ps1             # 正式发布（-DryRun 仅预演）
```

Cargo 命令统一带 `--locked`。完整验证、CI 与发布细节见 [调试与验证](docs/agent/debug-validation.md)，缓存策略见 [构建缓存](docs/agent/build-cache.md)。

## UI 操作禁令

- 严禁 Agent 自动化操控或模拟操作 AsterFiles 真实 GUI（含键鼠模拟、截图点击、浏览器/Computer Use 等）。
- 仅允许编译、自动化测试、无界面场景、日志与状态导出等非 UI 验证。
- 工具不稳定或验证受阻时，不得反复切换其他桌面/GUI 自动化工具绕行。
- 需确认视觉效果或真实桌面窗口交互时，停止 UI 验证，给出简短明确的人工验证步骤交由用户验收。

## 架构红线

- **静态门禁**（由 `tools/check_workspace.py` 自动执行）：五包依赖方向、后台工作模块隔离、UI/回调层禁同步文件系统调用、UI 层禁止新增硬编码中文文案。
- **原始路径身份**：文件/目录身份始终保留为 Rust `PathBuf/OsString` 或稳定 ID；展示文本不得反向承担操作身份。
- **UI 线程零阻塞**：禁止在 UI 线程执行磁盘探测、目录枚举、缩略图提取、Shell/COM 或网络访问。
- **请求隔离与取消**：目录/搜索加载携带 `TabId + RequestId`，只允许最新请求写回；新导航、关标签与退出必须取消旧任务；结果分批提交并严格虚拟化。
- **窗口级快捷键**：统一在 winit 窗口事件入口处理；Slint 焦点域仅处理控件内输入。
- **本地化**：用户可见文案统一进入 `src/i18n.rs`。
- 跨模块长期不变量详见 [架构与长期边界](docs/architecture.md)。

## 协作、构建与发布边界

- GitHub Issues 与 Project `AsterFiles Development` 是任务范围、状态（`Backlog`/`Ready`/`In progress`/`In review`/`Blocked`/`Done`）和验收的唯一来源；不维护第二份本地任务清单。
- Issue 开工前须明确范围、非目标、验收条件与验证方式，信息不足时先补全再实施。
- 开始前确认 Issue 恰有 1 个 `type: *` 和 1 个 `priority: P0–P3` 标签；需人工 UI 验收时进入 `In review`，用户确认前不关闭。默认在 `main` 主线工作；除非明确要求，否则不新建分支或 worktree。
- 每个开发任务完成后必须运行 `cargo build` 更新 `target/debug/asterfiles.exe`（若有本仓库进程占用直接关闭）。日常开发不计算或报告 SHA-256、文件时间等构建指纹。
- 本地 Release 构建不等于发布，回复中必须明确称为“本地 Release 构建”。版本唯一来源为 `Cargo.toml`；版本提交前缀 `chore: release ` 跳过 Windows CI（不用 `[skip ci]`）。用户只要求触发云端打包时，确认脚本触发后即结束，不等待云端构建。
- 不引入非当前里程碑所需的网络协议、插件或索引服务。注释说明目的或平台约束，不复述代码。

## 参考项目

- UI / 交互：Files（`F:\CodeProjects\Files`）
- 网络：WinSCP（`https://github.com/LiuYangArt/winscp`）
