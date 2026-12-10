# Agent 调试与验证

本文维护常驻的统一验证、Windows CI、发布打包入口与跨版本复用的手工 UI 验收清单。具体 Issue 的单次验证记录与专项日志归属对应 GitHub Issue，不再追加到本文。

## 统一验证

```powershell
python tools/verify.py --quick   # 小改动：缓存准备、脚本测试、架构门禁、格式、Clippy、测试、性能基线、Debug 构建
python tools/verify.py           # 完整 Debug：额外复用同一 Debug 程序跑完 20 个无界面场景（CI 另跑启动探针）
python tools/verify.py --release # 收尾：若工作树指纹未变则复用完整验证，再构建本地 Release
```

- 启动前只关闭路径位于本仓库 `target/debug` 或 `target/release` 的 `asterfiles.exe`。
- 默认首个失败即停（后续步骤标为 `skipped`）；集中诊断多个独立失败时加 `--keep-going`，强制重跑加 `--no-reuse`。
- 依赖本机正在运行的 explorer.exe 的 Shell 选择测试（`LIVE_SHELL_TESTS`）与启动探针 `agent-shell-launcher` 本地默认跳过，避免本机资源管理器状态异常阻塞收尾；CI（`GITHUB_ACTIONS=true`）照常运行（测试为独立步骤 `live-shell-tests`），本地需要时加 `--live-shell`。
- 终端输出 JSON Lines；汇总在 `artifacts/verify/summary.json`，日志在 `artifacts/logs/verify-*.log`，状态导出在 `artifacts/state/`，性能报告在 `artifacts/perf/`。失败时先读 `summary.json` 定位首个失败步骤，再看对应日志。
- Debug 构建的设置页内置“开发工具 / UI 陈列室”，可独立预览进度、删除、冲突与退出确认弹窗（纯演示数据，不改真实文件；Release 不包含）。

用户确认 Issue 验收后运行收尾脚本：

```powershell
./tools/finish-issue.ps1 <编号> -Message '<提交说明>' -Paths @('<文件1>', '<文件2>')
```

脚本只暂存 `-Paths` 指定文件（存在其他未暂存/未跟踪变更时拒绝），默认运行/复用完整 Debug 验证（需要本地 Release 构建验证时加 `-Release`），依次完成差异检查、提交、回写 Issue、移至 Project `Done` 并关闭；不自动推送或发布。

## Windows CI

- `.github/workflows/ci.yml` 在 `main` push、PR 和手动 `workflow_dispatch` 时运行 `python tools/verify.py`。
- 提交说明以 `chore: release ` 开头时跳过 Windows CI（避免与标签打包重复）；禁止使用 `[skip ci]`。
- Runner 固定 `windows-2025`（CopyFile2 稀疏复制依赖 Windows 11 22H2+ 标志，Server 2022 返回 Win32 87）。
- 成功或失败均上传 `windows-verification-<run-id>-<attempt>`（含 `verify/`、`logs/`、`state/`、`perf/`，保留 14 天）。

## 正式发布与本地打包

- 默认发布入口：`./tools/publish.ps1`（读取上一 Release 后关闭且恰带一个 `type: *` 标签的 Issue，自动判定 `feature`/`bugfix` 版本并生成中文 Release Note，递增 `Cargo.toml` 版本、验证、提交、打带注释标签并推送）。
- 人工覆盖版本类型用 `./tools/publish.ps1 major|feature|bugfix`，预演加 `-DryRun`。版本唯一来源是 `Cargo.toml`。
- 本地打包（不发布）：`./tools/release.ps1 -Tag v<版本>`，输出在 `artifacts/release/`。
- 用户仅要求更新版本并触发 GitHub Action 打包时，确认脚本成功触发后立即结束，不等待云端构建。

## 常用人工 UI 验收清单

真实视觉效果与桌面窗口交互由用户启动 `target/debug/asterfiles.exe` 执行，Agent 不操作应用窗口。

### 主题、强调色与布局

- 浅色/深色主题下检查主窗口、标签栏、快速菜单及设置页“UI 陈列室”弹窗的文字对比度与悬停态。
- 更改 Windows 系统强调色（含黄色等亮色与蓝色等深色），确认选中态、焦点边框、框选、磁盘进度条与标签拖动竖条即时同步且文字清晰。
- 切换中英文、调整全局文字大小（90%/100%/115%）及 100%/150%/200% 多屏缩放，确认布局无裁切、状态不丢失。

### 文件操作、删除与弹窗定位

- Explorer ↔ AsterFiles 双向 `Ctrl+C/X/V`（单项、多项、目录、Unicode、长路径、UNC）；同名冲突的覆盖/跳过/保留两者及“对同类全部应用”。
- `Delete` 进回收站与 `Shift+Delete` 永久删除二次确认；大目录删除/复制期间主窗口保持响应，取消或部分失败不删未成功源项。
- 多显示器（含负坐标副屏）与不同 DPI 下触发删除、冲突、退出及网络登录/重命名弹窗，确认居中于发起窗口且不越界。

### Windows 拖放与标签交互

- 桌面/Explorer ↔ AsterFiles 双向拖放，覆盖同盘、跨盘、UNC、无修饰键及 `Ctrl`/`Shift`/`Alt`/`Ctrl+Shift`，按 `Escape` 取消正常清理。
- 单/多标签同窗排序、拖出新建窗口与跨窗插入，确认原生拖动卡片、强调色插入竖条和各标签独立滚动位置正确。

### 改名编辑与多窗口焦点

- 详情/列表/内容/网格下测试 `F2`、右键与选中项名称单击延迟改名，确认快速双击始终打开、框外单击提交原改名并选中新项、`Enter`/`Esc` 正常。
- 多窗口并存时分别触发右键菜单、剪贴板与外部文件夹打开（含 `/select` 与 P4V/FDM 等“打开所在文件夹”），确认焦点与目标标签不串窗。

### 网络位置、SMB 与 WebDAV

- 添加/重命名/排序/移除网络位置，确认凭据保存于 Windows 凭据管理器、重启后保留且不泄露明文密码。
- 浏览深层 UNC/WebDAV 目录、慢连接期间切标签取消、下载到本地打开以及 WebDAV 上传/新建/移动/远端永久删除确认。
