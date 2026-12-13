# MangaShelf（漫画书架）

**MangaShelf** 是基于 **Tauri v2 + Rust + React 19** 构建的 Windows 桌面漫画书架管理、专业阅读与可选连载追更客户端。支持纯离线本地书库管理，也支持按需开启多站点连载增量追更与同名去重。

仓库：https://github.com/qingyou0420/MangaShelf

## 核心特性

### 1. 本地书库、实时监听与高阶编目
- **目录监听和增量扫描** 支持主书架与多个附加目录。单本文件变化按路径查询索引，扫描期间的新事件排队补扫。附加盘离线时保留其书目和阅读记录，连接恢复后可重新扫描。
- **全格式归档流式直读、AVIF/EPUB 排页与 WebP `.cbz` 无损瘦身**：支持文件夹漫画、`zip` / `cbz` / `epub`（`comic://` 4 槽并发 ZIP 句柄池与 `?v=` 指纹零落盘秒开，支持 EPUB OPF `<spine>` 排页与纯 Rust AVIF 尺寸嗅探，自动解析 `ComicInfo.xml`），以及 `rar` / `cbr` / `7z` / `cb7`（7-Zip `-sccUTF-8` / WinRAR）；支持新下载章节自动无损封包为内嵌 `ComicInfo.xml` 的 `.cbz`，并提供整库/单书 **WebP `.cbz` 无损画质瘦身工坊**。
- **局域网 OPDS 与手机阅读** 默认端口 `18765`，可设置 PIN 和进度回写。手机书架每批加载 60 本，同一漫画收到新位置时，桌面阅读器可选择跳转或保留当前页。已有 CBZ 分块发送，散图先写入临时包再发送。单章下载上限为 256 MiB。
- **书单、书签与备份** 支持自定义书单、批量编目、剪贴板封面、阅读时长统计和便携 JSON 备份。读写同一份备份的大小上限为 128 MiB。
- **结构化搜索语法与虚拟化视图**：支持多词交集检索及前缀过滤：`author:作者`、`tag:标签`、`source:cp|mhg|local`、`is:unread`、`is:reading`、`is:completed`、`is:favorited`、`is:updated`、`is:bookmarked`；书库封面网格与章节目录均采用按需虚拟窗口渲染，封面（`480px`）与阅读页微缩图（`220px`）持久化确定性缓存。

### 2. 阅读器 2.0
- **三种阅读模式**：单页翻页、韩漫/条漫视口级虚拟化无缝滚动（`ResizeObserver` 自适应测高与单图局部重试）、日漫双页跨页（基于预知图片宽高零跳变排布、自动识别横版跨页、支持 `Shift+P` / `O` 一键奇偶错位修正）。
- **单书全维度阅读档案与精准操控**：支持按单书记忆阅读模式、方向、适配、缩放与跨页偏移偏好；`Ctrl + 滚轮` 或防误触双击画面以光标为中心无级缩放并带边界平移钳制；`G` 键打开 `220px` 缩略图概览；底部进度条悬停实时预览微缩图。
- **页级书签、画质滤镜与无障碍交互**：`B` 键一键添加/移除页级书签并跨章节直达；内置「原画 / 暖色护眼 / 锐化去灰」零开销画质滤镜；长条模式末尾提供阻尼切章提示；全站弹窗与下拉控件全面支持 Focus Trap 焦点陷阱与键盘导航。

### 3. 在线发现防重入库、连载追更与同书去重（支持一键纯离线）
- **「发现新漫」一级工作台与 2-gram 常驻防重**：支持拷贝漫画与漫画柜双站聚合的热门排行、最近更新、分类筛选（地区/题材/连载状态）、全站搜索与批量多行链接导入；内置基于 2-gram 倒排与繁简/异体字归一化的常驻防重索引，自动隐藏书库与队列已有作品，并在入库前弹出相似漫画确认提示，支持单本与多选批量一键入库。
- **按书架保存离线与下载策略** 可选择纯离线、自动跳过单行本和自动封包。切换书架后，后台检查会等待当前书架的策略加载。
- **下载队列** 支持拷贝漫画、漫画柜、动漫屋、包子漫画，可将单本置顶，按章节或整本取消下载。
- **跨源去重与批量绑源** 去重前备份并校验章节对应关系，复制、复核缺失章节后再提交合并。进度、书签和书单随书目迁移。整理期间需要足够的临时磁盘空间。

## 整理和恢复

- 清理缓存会保留各书架下的 `.manga-library/dedup-trash` 和旧版 `.dedup_trash`。需要恢复时请先核对目录中的清单和原路径，避免覆盖新文件。自动修复归档失败时会保留原件，处理同名冲突后再重试。
- 批量打包与 WebP 瘦身会跳过含附件、子目录或链接的散图目录。仅在像素校验通过且整章变小时转换。已有 CBZ 会原位替换，请先备份原文件。散图会优先移入系统回收站，回收站不可用时，瘦身需要单独确认才能永久删除已验证的原散图。
- 换盘时请先扫描目标书架，再选择 JSON 备份，核对匹配数量并确认恢复。遇到多本同名或多条记录指向同一书目的歧义时，导入会停止。未能匹配的章节记录会跳过并计数。JSON 只保存书库数据，漫画原件需另行备份。
- 清理缺失书目会一并删除关联记录。请先连接全部书架并完成扫描。

## 默认路径

- 本地书架：`E:\书架`（可在设置页任意切换或拖入文件夹）
- 统一单库（Schema v12）：`<书架目录>\manga-library.sqlite`（进程级 `UnifiedDbPool` 读写分离池）
  - 书库索引、阅读进度、书单书签、连载追更收藏与下载队列已统一收口至各书架 `manga-library.sqlite` 单一数据库，实现跨表 ACID 事务一致性。
  - 首次打开若检测到旧版 `%LOCALAPPDATA%\MangaCon3\MangaCon.dat` 或 `%LOCALAPPDATA%\MangaShelf\MangaCon.dat`，将自动先热备原库并无损迁移全部追更与队列数据至 `manga-library.sqlite`。

## 版本与安全更新

- 当前版本为 [MangaShelf 4.2.2](https://github.com/qingyou0420/MangaShelf/releases/tag/v4.2.2)，提供 [Windows x64 安装包](https://github.com/qingyou0420/MangaShelf/releases/download/v4.2.2/MangaShelf_4.2.2_x64-setup.exe) 和 [SHA-256 校验文件](https://github.com/qingyou0420/MangaShelf/releases/download/v4.2.2/SHA256SUMS.txt)。
- 支持通过系统代理或自定义代理检查 GitHub Releases 更新与本地安装包目录发现；在线自更新强制采用 Fail-Closed `SHA256SUMS.txt` 完整性校验，摘要缺失、不可达或哈希不匹配时立即拒绝执行并清理临时文件。

## 开发与验证

```powershell
npm ci
npm run verify
npm run tauri build
```

## 架构概览

```text
MangaShelf React 19 UI (按需分包) ◄── Tauri Commands / comic:// / Event Bus ──► Rust 核心后端
 ├─ features/library   (虚拟网格 / 书单 / 批量编目 / 结构化检索 / 剪贴板封面)   ├─ db.rs (SQLite Schema v12 UnifiedDbPool 单写多读池 / 便携备份)
 ├─ features/discover  (双站榜单 / 全站搜漫 / 2-gram 常驻防重批量入库)          ├─ archive_stream.rs & bookshelf.rs (comic:// 4 槽流式直读 / WebP .cbz / .7z)
 ├─ features/reader    (阅读器 2.0 虚拟条漫 / 预知宽高双页 / 遥测 / 热键栈)     ├─ lan_server.rs (局域网 OPDS v1.2 订阅源 & 响应式 Web 轻阅读器)
 ├─ features/insights  (阅读统计 / 真实阅读时长与标签足迹洞察面板)              ├─ watcher.rs & cover.rs (Win32 实时监听 / AVIF 封面 / 480·220·320px 缓存)
 ├─ components/update-center & hooks/useModalFocusTrap (网络诊断 / 队列 / A11y) ├─ mangacon/{migration,database,discover,dedup_index,batch_bind,sources/*}.rs
 └─ features/settings  (离线策略 / 局域网 OPDS / WebP 瘦身 / 缓存与库压缩)      └─ update.rs (代理感知与 Fail-Closed SHA256SUMS.txt 安全更新器)
```
