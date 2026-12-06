# AsterFiles 架构与长期边界

本文只维护跨模块、无法直接从局部代码推断的长期不变量；静态依赖与源码门禁由 `tools/check_workspace.py` 自动检查。

## 工作区边界

```text
asterfiles（应用组装、会话、i18n、窗口协调）
  ├─→ asterfiles-ui（Slint 生成代码与只读展示模型）
  ├─→ asterfiles-platform-windows ─→ asterfiles-domain
  ├─→ asterfiles-webdav ──────────→ asterfiles-domain
  └─→ asterfiles-domain（路径/条目/标签/任务模型，零 Windows/Slint 依赖）
```

- `asterfiles` 不直接依赖 `windows*` crate，所有 Shell/COM/凭据/文件系统与隔离辅助进程集中在 `crates/platform-windows`；平台包显式声明所需 Windows API feature，不依赖其他成员隐式补齐。
- `crates/ui` 独立编译 Slint 生成代码，修改应用协调或领域代码不重编 UI；`AppState` 是窗口注册表、任务中心、撤销与缓存的唯一共享锁存储，不复制第二份状态或新增锁层。
- 后台工作模块（`directory_loading`、`file_operation_worker`）只通过消息通道交互，不反向依赖应用协调层或 UI。

## 路径、文案与界面不变量

- **原始路径存储**：条目通过共享 `Arc<Path>` 父路径与原始名称保存，完整 `PathBuf` 在操作边界按需还原；宽字符调用 Windows API，非无损 UTF-8 名称仅在显示层使用替代文本，绝不反向作为操作身份。
- **Slint 区域与文案**：`src/i18n.rs` 的 `ui_texts!` 是固定文案唯一声明源，由 UI 构建脚本生成 `UiTextValues` 并通过 `UiTexts` 一次投影；条件创建的区域不持有应用状态的唯一副本；坐标回调必须使用传入的真实窗口原点。
- **颜色与强调色**：`VisualStyle` 仅按语义命名令牌（不按十六进制色值命名），系统强调色由后台 `UISettings` 线程监听并合并投影，强调文字及选中区详情文字需保证至少 4.5:1 sRGB 对比度。
- **全局文字大小与几何一致性**：详情、紧凑、网格的视觉行距必须与 Rust 滚动、可见区、框选与命中计算共享同一几何来源；调整文字大小或视图模式只改投影，不触发目录枚举或生成新 `RequestId`。
- **面包屑与地址栏**：面包屑按 Slint 实测宽度折叠，保留根与当前层级并按原始索引导航；地址栏编辑收起与 `Escape` 取消搜索分离，外部点击透传原目标不用遮罩拦截。
- **无障碍与改名焦点**：条件改名编辑器不得在 `TextInput.init` 中同步调用 `focus()`（避免与 Windows 无障碍树遍历发生 `RefCell` 重入借用），必须推迟到下一事件轮聚焦；提交接受即退出编辑框，后台失败仅在原目录仍有效且无新编辑器时恢复。

## 目录加载、视口与状态转换

- **统一隔离枚举**：普通目录、UNC 与 Windows Libraries 统一通过隐藏 Windows 辅助进程 + Job Object 执行目录枚举（不保留进程内枚举分支，防止重解析点指向 SMB 时拖垮主进程）。
- **背压与消费确认**：`DirectoryEvent::Batch` 必须携带消费确认；无论接受或拒绝事件都必须归还确认，事件泵等页面回调完成后再投递下一批。
- **状态机单一入口**：`TabSession` 独占目录请求状态转换（批次接受、完成提交、失败/取消保留上次成功快照），重复终态、过期 `RequestId` 和切换搜索后的旧事件一律拒收。
- **按需显示与视口归属**：详情/网格按需生成行模型，选择与身份归属 `TabSession`；纵向滚动与搜索全局偏移归属各自 `TabSession`（同目录多标签互不干扰，不跨重启保存）。
- **图标与缩略图**：详情/列表/小图标视图只用系统/类型图标，不触发内容缩略图；大图标/内容视图的缩略图队列按可见区 + 有限预取调度并按 `TabId + RequestId + 视口计划` 淘汰迟到结果；UNC 条目不进入主进程 Shell 路径图标/缩略图接口，仅按扩展名/目录属性异步查类型图标。

## 文件操作、拖放与网络隔离

- **资源域隔离**：本地操作、网络操作与永久删除后台清理各自独立队列，本地与网络可并行，冲突确认弹窗全局串行；多窗口文件命令在触发时固定 `WindowId + TabId` 与条目快照，后台投影不得改写活动窗口。
- **隔离复制与临时项**：网络隔离复制通过执行上下文传递取消与临时项登记；创建 `.asterfiles-copy` 或 Robocopy 暂存目录前必须先登记，清理仅删除身份匹配的自有记录。
- **标签与文件 OLE 拖放**：标签拖动与文件 OLE 拖放严格分离；标签拖动使用进程内私有格式 + `IDragSourceHelper`（必须保留完整 `FORMATETC` 并用 `CopyStgMedium` 复制介质），落点竖条使用独立、无激活、鼠标穿透且不注册 `IDropTarget` 的原生工具窗口；跨窗交接采用“目标接收后再移出来源”的事务语义；`RevokeDragDrop` 在显式关闭/退出清理阶段按 HWND 至多执行一次，禁止在析构/TLS 阶段调用。
- **WebDAV 独立身份**：WebDAV 使用 `ConnectionId + 经验证服务端路径`，绝不伪装成 Windows 路径；密码只存 Windows 凭据管理器，不入会话或日志；上传先流式 `PUT` 到任务独占临时名再 `MOVE` 提交，删除始终提示远端永久删除且不进回收站；跨源下载重定向必须剥离凭据头并拒绝 HTTPS 降级。
- **SMB 与慢网络**：设备发现、设备根与深层 UNC 均在可终止辅助进程中执行并带空闲超时；“网络位置”（持久化/NetHood 导入）与“网络”（局域网设备发现）保持独立模型，后者仅显示快照或按需刷新。

## Windows 启动、会话与系统集成

- **单实例与外部打开**：支持原始路径、`/select` 及 `IShellWindows` 异步 `SelectItem`。外部启动在短期 STA Shell 窗口（`SWC_BROWSER`，目录 PIDL 必须由桌面 `IShellFolder::ParseDisplayName` 生成）等待选择，通过命名管道转交已运行实例并在发送前授予前台权限；冷启动由 `--shell-ui` 竞争唯一实例。异步选择严格绑定原始 `TabId + RequestId + PathBuf`。
- **原子会话保存（ASTF18）**：会话与偏好在后台线程先写同目录唯一临时文件并落盘，再以 `MoveFileExW`（`MOVEFILE_WRITE_THROUGH` / `MOVEFILE_REPLACE_EXISTING`）原子提交；ASTF18 不向下兼容旧格式。
- **Windows 资源所有权**：`OVERLAPPED` I/O（Everything 管道、目录监听）超时或异常时必须先取消并等待在途请求完成再释放缓冲与事件；Shell PIDL 取得即登记清理；COM/OLE 套间生命周期统一经 `crates/platform-windows/src/windows/com.rs` 的 `!Send` RAII 守卫管理（禁止在其他模块直调 `CoInitialize*`/`OleInitialize`/`*Uninitialize`，由 `tools/check_workspace.py` 门禁检查）。
- **外壳集成边界**：默认文件夹打开仅写入 HKCU，命令模板固定 `"exe" "%1\."`（避免盘符根反斜杠吃掉引号），备份/恢复保留原注册表类型与环境变量占位符；`Win+E` 接管保持独立实验性开关，不与默认打开捆绑。

## 相关文档

- 验证、CI 与发布流程：[调试与验证](agent/debug-validation.md)
- 构建与缓存预算：[构建与缓存策略](agent/build-cache.md)
- 领域参考：[UI 交互](ui-interaction-design.md) · [Everything 集成](everything-integration-design.md) · [Everything 外部依赖](everything-external-dependency.md) · [SMB 方案](network-locations-and-smb-plan.md) · [WebDAV 方案](network-locations-and-webdav-plan.md)
