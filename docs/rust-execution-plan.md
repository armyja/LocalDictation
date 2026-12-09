# LocalDictation Rust 迁移执行计划

> 本文档与 [`rust-p2-acceptance.md`](rust-p2-acceptance.md)（30 项验收矩阵）由 Worker 一号独占维护；W2 只提供实现证据，不改这两份文档。
>
> 路线图依据：[`rust-cpui-refactor.md`](rust-cpui-refactor.md) 第 3–8 节；验收条目：`rust-p2-acceptance.md`。

## 1. 总体流程

```mermaid
flowchart TD
    subgraph P1["P1 回放基线（已完成）"]
        p1["P1 回放/ASR 对拍 + Windows 归档<br/>状态：完成（3 份报告 JSON + README）"]
    end
    subgraph P2["P2 Windows 听写闭环（不带设置窗口）"]
        hook["W1：MOUSE5 低级钩子<br/>状态：完成（退出竞态已修，Windows 复验 6/6）"]
        hotkey["W1：热键状态机 ld-core<br/>状态：完成（38 单测）"]
        guard["W1：ld-core 定稿安全门<br/>状态：完成（纯逻辑 14 单测；W2 已接线 SafeEditTarget+CommitGuard）"]
        w2audio["W2：CPAL 音频采集/48k 转换/拔插<br/>状态：进行中（算法单测+2s 48k mono capture smoke 通过；WASAPI 拔插/真机未验收）"]
        w2main["W2：Windows 主流程/上屏/焦点<br/>状态：实现完成；gate18 CLI 驱动标准 Edit E2E 通过（0/1/2.wav session end、无 1460）；物理 MOUSE5/真机验收未做"]
        w2tray["W2：托盘与录音提示<br/>状态：实现已有且活体工作（2026-12-08 图标阻塞已被 gate18 推翻）；人工验收未做"]
        review["W1：P2 复核 + 验收矩阵维护<br/>状态：进行中（2026-12-09 gate18 证据校准）"]
    end
    subgraph P3["P3 个性化 + CPUI"]
        p3core["P3 core 移植（纯数据/召回，W1）<br/>完成；CPUI 设置垂直切片已开工（最小版完成）"]
        p3a["个性化模块迁移（词库/格式化/消歧/模板）"]
        p3b["CPUI 设置窗/词库/导入导出"]
    end
    subgraph P4["P4 发布"]
        p4["测量、打包、回滚"]
    end
    p1 --> hook
    p1 --> guard
    p1 --> w2audio
    hotkey --> guard
    guard --> w2main
    w2audio --> w2main
    hook --> w2main
    w2main --> w2tray
    w2main --> review
    w2tray --> review
    review --> p3a
    p1 --> p3core
    p3core --> p3a
    p3a --> p3b
    review --> p3b
    subgraph P0["P0 跨应用验收（独立推进，不阻塞 P4）"]
        insert_entry["W1：debug 仅插入入口（不播种、不弹纠错条，复用正常上屏与预检）"]
        w3cross["W3：P0 跨应用基础插入实测（gate48/49/51 线）"]
        chanabc["A 合成插入 / B 真实 ASR / C 可验证替换<br/>三通道分别验收，互不抵扣"]
    end
    w2main --> insert_entry
    insert_entry --> w3cross
    w3cross --> chanabc
    chanabc --> p4
    p3b --> p4
    classDef done fill:#c8e6c9,stroke:#2e7d32
    classDef active fill:#fff9c4,stroke:#f9a825
    classDef pending fill:#eceff1,stroke:#90a4ae
    class p1,hook,hotkey done
    class guard,w2audio,p3core active
    class w2main,w2tray,review active
    class insert_entry,w3cross,chanabc active
    class p3a,p3b,p4 pending
```

## 2. 节点明细（负责人 / 依赖 / 状态 / 证据）

| 节点 | 负责人 | 依赖 | 状态 | 证据 / 验收去向 |
|---|---|---|---|---|
| P1 回放基线与 Windows 对拍归档 | W1 | — | 完成 | `benchmarks/rust-port/` 3 份报告 JSON + README（2026-12-08） |
| 热键状态机（Idle/Recording/Finalizing） | W1 | — | 完成 | `crates/ld-core/src/hotkey.rs`，38 项单测通过 |
| MOUSE5 低级钩子（WH_MOUSE_LL） | W1 | 热键状态机（事件类型） | 完成 | `apps/ld-windows/src/mouse_hook.rs`；退出竞态修复（队列预建 + 手动复位 shutdown 事件）后 Windows 原生 6/6（含 `immediate_drop_after_start_does_not_hang`、`stop_is_idempotent_and_clean`） |
| 定稿安全门（commit guard） | W1 | 热键状态机 | 完成（纯逻辑+已接线） | `crates/ld-core/src/commit_guard.rs`，14 项单测（含 `confirm_own_write` 自写推进 baseline）；W2 已接线 SafeEditTarget+CommitGuard；真机验收未做 |
| CPAL 音频采集（48k 双声道/拔插/溢出） | W2 | P1 | 进行中 | 算法单测已通过；W2 报告 2s 48k mono capture smoke 通过；WASAPI 拔插/真机未验收；矩阵第 1 节 |
| Windows 主流程/上屏/焦点 | W2 | 音频、钩子、安全门 | 实现完成；gate18 部分验收 | `main.rs` + SafeEditTarget/CommitGuard 接线已就位；**标准 Edit 初始选区支持完成；W2 最新 Windows shared snapshot（2026-12-08）：`cargo fmt --check`、workspace 180/180（core 153、parity 1、replay 4、hook 6、app 15 passed/1 ignored）、两个 release build、真实模型 worker 流式 partial/final 定向测试、2 秒音频采集 smoke 全部通过（自动集成测试级别）**；真实前台 SendInput 选区注入仍待人工——SSH 会话下 MOUSE5 `SendInput` 返回 Windows error 5，需交互桌面复测；W2 的 1 个 ignored 测试为交互环境限制所致；**2026-12-09 gate18 实况（supersedes 上述待复测部分）**：Debug 门禁 374 passed/0 failed/2 ignored；W3 以 CLI+VB-CABLE+标准 Edit 完成 0/1/2.wav 三个完整会话 session end、1460 未复现；样本 2 词差异记为输入波形/ASR 差异；物理 MOUSE5/物理麦克风/交互桌面其余矩阵项未验收，CLI TriggerDown 不等同物理热键验收；矩阵第 3、4 节 |
| 托盘与录音提示 | W2 | 主流程 | 实现已有且活体工作（人工验收未做） | 2026-12-08「图标初始化阻塞」被 gate18 推翻（进程完整运行、会话正常结束）；矩阵第 5 节人工验收项未做，不标完成 |
| P2 复核 | W1 | 全部 P2 实现 | 进行中 | 2026-12-09 gate18 证据校准完成一轮；矩阵 30 项逐条核对并更新状态 |
| P3 core：letters/numbers 移植 | W1 | P1（无 P2 依赖，可并行） | 完成 | `crates/ld-core/src/formatting.rs`，34 项单测 + 5000 条 Python 差分样本全等（3000 数字/2000 字母，含 operators 双模式） |
| P3 core：phonetic 召回 | W1 | P3 core 基础已就绪；不依赖 P2 | 完成（有已记录差距） | `crates/ld-core/src/phonetic.rs` + 生成的 `pinyin_table.rs`（41923 字首读音）；ld-core 97/97、1512 条 `han_pinyin` 差分全等；差距：① 短语多音（重庆/银行/长度等 pypinyin 短语消歧未移植，表取每字首读音）② jieba 未移植（`extract_context_tokens`/召回用 ImportError 回退分词，与 Python 无 jieba 路径一致）③ NFKC 仅近似全角子集 |
| P3 core：stability/typing_delta/selection 移植 | W1 | 无 P2 依赖，可并行 | 完成 | `crates/ld-core/src/{stable_preview,typing_delta,selection}.rs`；122 项单测 + 144 条 Python 差分（112 typing_delta / 25 selection / 7 stable_preview）全等；selection 仅移植纯数据 `parse_uia_selection`；平台半部 `read_selection`（UIA/剪贴板/浏览器自绘）按用户决定 2026-12-08 降为后续 backlog，首版只做标准 Edit 选区路径 |
| P3 core：smart_correct/finalize 移植 | W1 | stability/typing_delta/selection 完成 | 完成 | `crates/ld-core/src/{smart_correct,finalize}.rs` + 生成的 `gb2312_table.rs`（7573 码点）；ld-core 136/136；smart_correct 差分 47 条（queries/gb2312/entities/candidates/disambiguate/smart_correct）全等；HTTP 阶段（Wikipedia/Gemini/OpenAI/Ollama）为可注入缝；默认 HTTP 客户端按用户决定 2026-12-08 为未来可选节点（离线首版只保留可注入接口，家庭内网版另行决定）；jieba 差距同 phonetic |
| P3 core：lexicon/utterances 纯逻辑 | W1 | smart_correct/finalize 完成 | 完成 | `error_classify.rs`：levenshtein/classify_han_pair/classify_error/difflib opcodes/pronunciation_channels/pronunciation_index；145 单测 + 138 差分全等 |
| P3 core：lexicon SQLite 持久层 | W1 | 纯逻辑完成；Lead 批准开工 | 完成 | `lexicon_store.rs`：rusqlite 0.43 bundled；schema v3 逐字移植（7 表 + schema_meta）；confirm/forget/add_hotword/remove_entry/touch/prune/observe/record_event/list_events/confirmed_examples/list_entries/edit_term/rebuild/export/import/context_evidence/candidate_suppression/demote/personal_stats 全量 CRUD；8 单测 + 20-op Python 全量差分（建库/升级/读写/dump/export/stats 全等）；Windows 原生复验通过 |
| P3 core：utterances SQLite 持久层 | W1 | lexicon 持久层完成 | 完成 | `utterance_store.rs`：`utterances` 单表（22 列）+ 2 索引逐字移植；save_utterance（WAV 写入 + 保留预算裁剪）/get/list（errors 展开）/label_utterance（复用 error_classify）/delete_app/attach_correction（按 id 或 15 分钟内文本）/utterance_stats；`encode_wav_bytes` RIFF 封装；5 单测 + 20-op Python 全量差分（假时钟/假 uuid，表 dump + 音频文件集 + stats 全等）；Windows 原生复验通过 |
| P3 core：corpus_workbench_html | W1 | utterances 持久层完成 | 完成 | `corpus_workbench.rs`：`utterances.corpus_workbench_html()` 静态 HTML 逐字节移植（脚本生成 raw-string 字面量，内容无反斜杠/`"#`）；esc 转义、空数据回退卡片、端点引用均在静态串内；2 单测（结构 + 与 CPython 输出逐字节差分）；Windows 原生复验通过 |
| P3：CPUI 设置窗最小垂直切片 | W1 | P3 core 完成；Lead 指派 2026-12-08 | 完成（自动验证；交互桌面待验） | `apps/ld-settings`（独立 crate，不碰 W2 文件）：cpui 0.1.4（Windows 10 Verified，MSVC 构建通过）；统一设置窗 + 侧栏导航（个人词库/关于）；词库列表/搜索/新增/编辑/删除复用 `lexicon_store` + 新移植 `lexicon_editor.rs`（_group/_valid/_lines/conflicts/save 路径，55 条 Python 差分全等）；4 单测含 `cpui::doctest::run` 离屏两帧冒烟；Windows 原生 210/210 全绿，GUI 二进制 SSH 启动驻留 31 MB；无 WebView/Python/Node/云端；交互桌面项（IME 组合、候选窗、键盘导航、DPI、滚动、反复开关内存）待人工 |
| P3：设置窗导入/导出页 | W1 | CPUI 切片完成；Lead 指派 2026-12-08 | 完成（自动验证；交互桌面待验） | `apps/ld-settings` 新增「导入/导出」页：复用 `export_bundle`/`import_bundle` 现有格式与合并语义（无新 schema）；CPUI 原生文件对话框（`show_file_dialog`/`file_dialog_outcome`，保存/打开 + JSON 过滤器）；导出写 pretty JSON；导入前摘要（分节计数 + 当前词库计数）+ 默认合并 + 显式「替换现有词库」复选框 + 确认/取消，不静默覆盖；成功/失败状态消息；8 单测（round-trip/合并冲突/替换/错误状态/离屏帧）+ 2 跨语言互操作测试（Python 导出→Rust 导入、Rust 导出→Python 导入均验证）；Mac 207/207、Windows 216/216 全绿（另 1 ignored） |
| P3：旧配置迁移 + learning_enabled 控件 | W1 | 设置窗切片完成；Lead 指派 2026-12-08 | 完成（自动验证；交互桌面待验） | `crates/ld-core/src/config_migration.rs`：migrate_config 逐字移植（Personalization 全字段校验先于任何写入、learned 优先、hotwords strip+去重、clear_manual_corrections 计数/清空/幂等、initialize_settings DEFAULTS 逐字 + legacy JSON→TOML 转换、原子替换）；13 单测 + 5 例 Python 差分（migrated/removed/corrections/entries 全等；config 文本 4/5 逐字节等，1 例为 toml_edit 删键带走表内注释的已知边缘差异，带语义回退）；`settings_write.rs`：save_boolean_setting/read_learning_enabled（Python 机制 + learning_enabled 扩展，7 单测）；`apps/ld-settings`：首次打开检测旧配置并提示、导入/导出页「迁移旧配置」按钮、词库页「启用个人学习」开关即改即存；Mac 234/234、Windows 243/243 全绿（另 1 ignored），GUI 驻留 23.8 MB |
| P3：离线运行时 core 接口（session setup + postprocess） | W1 | 设置窗切片完成；Lead 指派 2026-12-08 | 完成（自动验证；W2 接线已完成，见 gate16–18 行） | `crates/ld-core/src/runtime_profile.rs`：`RuntimeProfile::build`（Personalization `_load_lexicon`/`_set_corrections`/`_compile_corrections` 逐字：learned 优先、缩写提取、最长优先 + ASCII 边缘边界、空格垫高别名、contextual_aliases/证据/抑制装入 finalize Profile）；`session_terms_for_app`（`_nearby_terms` 姓名标题扫描 + rfind 排序 + code 进程分支 + 24 上限 + 字母词表）；`format`（space-padded→corrections→letters→spaced-uppercase→numbers→CJK 标点，on_match 回调）；`RollingContext`（deque maxlen 5）与 `scene_hint_for`；10 单测 + 16 format/8 session Python 差分全等（含姓氏引导姓名规则、垫高别名、最终句号等实测语义）；Mac 245/245、Windows 260/260 全绿（另 1 ignored）。W2 接线：profile 组装→每次捕获 `session_terms_for_app`→`engine.open`→每事件 `finalize::finalize_text(&profile,…)`→StablePreview/typing_delta |
| P3：离线纠错候选层 suggestions_with_scores | W1 | Lead 指派 2026-12-08 | 完成（自动验证；候选 UI 已接：`--correction` 协议 + 主进程接线，见纠错条行） | `crates/ld-core/src/runtime_profile.rs`：`RuntimeProfile::suggestions_with_scores(wrong, context, now_ns)` + `suggestions()`；召回=PhoneticIndex（内建词表+learned+别名读音+nearby/session 词）；加分=exact-alias 0.12/nearby 0.18/freq（min(0.12,(f-1)*0.025)×recency，>90 天×0.25）/历史例句 0.08×sides/搭配 min(0.24,0.08×pos)；减分=rejected-context min(0.44,0.22×neg)/suppressed≥3 −0.20；三档 auto_replace(≥0.98 且无 neg 且 ignore<3)/suggest(≥0.70 且 ignore<4)/keep；(-score, casefold) 排序取前 5；纯数据进候选出，不改写文本、无 HTTP/LLM；6 误伤/负例单测 + 13 例 Python 差分全等（含压制、负例阻断 auto、同分 tie-break、陈旧频率衰减、top-5 截断）；Mac 252/252、Windows 我负责包 240/240 全绿（ld-windows 编译错误为 W2 进行中重构，非本任务） |
| P3：F9 纠错选择离线反馈 API（edit_learning 移植） | W1 | Lead 指派 2026-12-08 | 完成（自动验证；F9/纠错条 UI 已接：`--correction` 子进程协议 + apply/remember 接线，见纠错条行） | `crates/ld-core/src/edit_learning.rs`：纯函数 correction_candidate / infer_commit_correction / detect_reverted_rule / is_safe_auto_promote_pair / expand_span_in_sentence（无 jieba 回退路径）/ extract_teacher_hotwords / extract_teacher_safe_corrections；RuntimeProfile 新方法 remember / remember_hotword / learn_from_post_voice_edit（撤销→forget+负证据；推断→正证据+热词；晋升门槛=安全对+observe_edit_pair≥2，单次任意编辑不造全局替换）/ f9_correction（仅改这次=只验证返回替换不写入；改这次并记住=remember→confirm）/ touch_matched_hotwords；LearnOutcome 带 db_changed 供 UI 展示学习状态；10 单测 + 35 pure/11 场景 Python 差分全等（含 DB 状态与语境证据）；Mac 263/263、Windows 我负责包 251/251 全绿 |
| Windows release：X-ASR 模型目录纯路径解析 model_path | W1 | Lead 指派 2026-12-08（最高优先级） | 完成（待 W2 集成 main.rs） | 新增 `apps/ld-windows/src/model_path.rs`（仅新文件 + lib.rs 两行导出；未碰 main.rs/win32.rs）：`resolve_model_dir(explicit, exe_dir, cwd)` 纯函数——--model-dir 优先→exe 同目录 models→exe 有限祖先（6 级、近先）models→cwd/models 开发态兼容；无全盘搜索；错误消息与原 main.rs 一致；`MODEL_DIR_NAME`/`MAX_ANCESTOR_LEVELS`/`candidate_dirs` 公开。10 单测（显式有效/无效、旁置、release 祖先布局 repo/target/canonical-gate/release→repo/models、最近祖先优先、cwd 回退、无模型错误消息、祖先上限、纯函数顺序×2）全过；`cargo test -p ld-windows` 22/22；fmt/工作区 check 干净；模型不随 release 携带已在文档注明 |
| P3：设置窗试句预览（只读离线 finalize 预览） | W1 | Lead 指派 2026-12-08（恢复暂停任务） | 完成 | 新增 `crates/ld-core/src/settings_read.rs`：共享 `read_runtime_settings`/`load_runtime_profile`（与 Windows 二进制 loader 逐键同语义同错误消息；缺文件=运行时默认而非冒充；7 单测）；SettingsApp 新增 `PreviewState` + `run_preview`（复用已加载 db + 真实 settings.toml → RuntimeProfile → format(on_match) + 离线语境 finalize 尾段；只读：不写学习事件/不改词库/不持久化候选）+ 个人词库页「试句预览」卡片（不新增顶层菜单）；对照 Python `_preview`（试句最多 1000 字。/a → b/dict.fromkeys 去重）与 Go GUI 文案（试句预览/查看结果/本句未命中词库规则/命中）；8 UI/规则单测（实测 CPython 期望：用瑞迪斯测试→用Redis测试。+命中 瑞迪斯 → Redis；活动词库 confirm 后即时生效；只读断言；无文件=运行时默认；1000 字/空输入/无路径；离屏渲染）；workspace 288/288、fmt 全绿 |
| Mac (W1) | 词库编辑「缩写」分支 | W1 | 完成（自动验证） | `SaveRequest.abbreviation` + `save_entry` 缩写分支移植：2–32 ASCII 字母校验（`abbreviation_term_valid`，含 2/32 边界与 `A`/`MA9`/`马拉`/`M A`/`MAVE!`/33 字母错误消息）、spaced 变体（`M A S`）进自动匹配并从候选剔除、全新缩写查询路径；CPython 实测分歧照实移植——共享词条路径因 Python `groups()` 携带 display-only `configured` 键致 `edit_term` CAS 永不匹配，必报「词条已变化，请重新载入后再编辑。」；`ld-settings` 编辑卡「缩写」复选框 + learning_enabled 门禁（照 Python server 行为）；4 单测 + 差分语料扩至 63 op（20 save op，备份 `.bak`）；`cargo test -p ld-core --lib lexicon_editor` 8/8、`-p ld-settings --lib` 24/24 |
| Mac (W1) | 托盘菜单回归修复（W3 验收缺陷） | W1 | 完成（待 Windows 重建复验） | W3 报告 release 右键菜单缺「设置」（发布 SHA 6CA0EA2…AAC5109D 不在本仓任何分支，apps/ld-windows 全部未提交，推断旧快照构建；当前源码 `show_menu` 本已含四项）。修复：规格抽为 lib `tray_menu` 纯模块（`tray_menu_items()` 五项顺序/文案/ID + `tray_command()` ID→command 映射，Mac 可见），`win32::show_menu`/`WM_COMMAND` 改为消费规格（行为不变，删本地 ID_TRAY_* 常量），「条目缺失」与「ID 映射断裂」两类回归 Mac 可测；4 回归测试（精确条目顺序钉死「设置」在位置 2、条目↔command 双向映射、ID 唯一、未映射 ID→None）全过。settings 链路确认：只找主程序同目录 `ld-settings.exe`，失败/launcher 退出均 notify 可见、主循环不退出。Mac：`-p ld-windows` 26/26、workspace 298/298、fmt 全绿；`cargo check --target x86_64-pc-windows-msvc` 0 错误（host CC/AR wrapper 仅验证不入库）。注意：win32.rs 的 cfg(windows) 设置路径测试只能在 Windows 跑，Dev3 随构建执行；W3 的「左键无菜单」为既有行为（tray 只处理 RBUTTONUP/RBUTTONDOWN/0x007B），未改动 |
| Mac (W1) | 2026-12-09 目标能力分层与键盘注入通用路径（gate28） | W1 | 完成（待 D3 gate28 + W3 实测矩阵） | `text_target::classify` 三层（native/uia/keyboard-only）替代类白名单；类名不再硬门；硬拒绝五理由（no-foreground/no-focus/own-app/password/read-only）；`KeyboardTarget` 聚焦 HWND 对身份门 + 修饰键 + SendInput unicode/delta + 写后焦点稳定检查；`EditTarget` 枚举分派，main.rs 切换；UIA metadata 直接 windows 0.62.2 COM（target-gated，windows-future 仅 Windows 编译）；diag tier/refusal 行；5 纯测试。workspace/cross 绿（**380/380**，磁盘 139Mi 触发 ENOSPC，清 incremental 948M 后复跑全绿）。残留盲点：opaque 无读回验证、无 UIA 时 password/readonly 不可知、UIA COM 成本。 |
| D3 (gate27) | gate27 Windows 验证：冻结快照 f79c15a 的 Debug 全量门禁 | D3 | **未完成（环境/资源嫌疑，非确认产品回归）** | STEP5 一次 lzma-sys/rustc 0xc0000409 于 0.4GB 空闲 RAM，同 target 重跑通过；STEP7 触 14 分钟上限时 `win32::settings_launch_tests::settings_process_start_failure_reports_path_and_os_error` 仍运行 >60s；其余 16/17 harness 370 过 0 败；docs 未开始；无 ZIP，Team 共享仍为 gate26/25/24。源码核查：该测试与 `spawn_settings_executable` 均无无界等待（仅 `Command::spawn`，不 wait），悬挂在 CreateProcess/系统层资源压力，判环境嫌疑、未判定产品回归。f79c15a 不重打包；gate28 起保留 14 分钟上限且复发时 D3 先报现场（harness 名/空闲 RAM/进程树）再杀。 |
| Mac (W1) | 2026-12-09 Store Notepad 缺口收口 + 候选 3 看门狗（gate30/31） | W1 | 完成（gate31 待跑） | 缺口判定=旧实例持管道应答（包带新架构证据：README Build HEAD=bbafd23 + 3 exe）；InputSite 三形状入纯回归测试（uia/keyboard-only/keyboard-only）；fixture 拒绝行带自身 pid；候选 3 `focus_watchdog` 有界重试+逐次诊断+响亮过期、不抢前台，两提交点接线；gate30 Mac 394/394 + Win 绿但 D: 盘 os error 112 致 pack MISSING exe ⇒ 清旧 gate target 后随 gate31 重跑。 |
| Mac (W1) | 2026-12-09 gate31 共享失败路径：transient HWND 身份三元组 + 死句柄键盘退化（gate32） | W1 | 完成（gate32 待跑） | `focus_identity` 稳定三元组 + 纯 `identity_verdict`/`keyboard_span_strategy`（+2 测试）；KeyboardTarget 身份/matches/check_guard 改三元组、CommitGuard 钉顶层；`is_window` 死句柄退格退化 + `diag window liveness:` 行；native 档不动。 |
| Mac (W1) | 2026-12-09 gate32 分支判定：guard control==0 恒拒修正为 window 钉住契约（gate33） | W1 | 完成（gate33 待跑） | `allow_commit` control==0 语义改为 window 钉住（window 零值/漂移仍拒；control 漂移归身份三元组）；native 严格检查不变；+1 纯测试、既有零值测试改契约；workspace 398/398。W3 序列修正=隐藏控制台客户端+目标保持前台。 |
| Mac (W1) | 2026-12-09 gate33 分支判定：native 选区核验整文档 vs 切片缺陷 + 固定诊断（gate34） | W1 | 完成（gate34 待跑） | `replace_span_via_control` 的 gate26 缺陷：读回元组首元素为整文档却与期望切片比较 ⇒ 恒 mismatch、apply 恒拒（1460 非因果，commit 阶段已恢复）；改为纯 `replace_span_selection_verified`（切片+偏移核验，+1 测试含缺陷回归钉）；失败分支加固定诊断行（span/observed/长度，无文本）；acceptance 补 CLI `LD_SETTINGS_DIR` 调用约定。workspace 399/399。 |
| Mac (W1) | 2026-12-09 gate34 判定：apply 按 tier 分派 + 夹具前置 + 诊断接线（gate35） | W1 | 完成（gate35 待跑） | 纯 `corr_apply_mechanism`/`keyboard_span_deletion`/`fixture_preflight_verdict`（+3 测试）；`KeyboardApplyState`+`apply_keyboard_span`（identity/焦点恢复/UIA 选区证明，缺失响亮失败）；控制线 `corr <pid> <class>` + 夹具前置在任何 SendInput 前停；`injected_len`+`readback=` 语义；span-check 诊断 note()；workspace 402/402。 |
| Mac (W1) | 2026-12-09 gate36 Store Notepad apply 缺口：目标派生身份 + 诚实读回 provenance（gate36 包） | W1 | 完成（gate36 待跑） | identity 改目标顶层窗口+pid+线程+线程焦点存在（纠错条夺前台不再破身份，纯测试钉）；`readback_provenance_label` 长度感知（+1 测试）；workspace 402/402+1。 |
| Mac (W1) | 2026-12-09 gate37 apply 身份时序：先焦点恢复后评身份 + 数值/布尔身份诊断（gate37 包） | W1 | 完成（gate37 待跑） | `apply_keyboard_span` 改为恢复前台在前、身份三元组+线程焦点在后；`format_identity_diag` 纯诊断（+1 测试）；workspace 404/404。gate36 不能证明 native apply（harness 该轮 keyboard-only）已记录。 |
| Mac (W1) | 2026-12-09 gate38 坐标映射：错文相对 span 经写入偏移换算文档坐标（gate38 包） | W1 | 完成（gate38 待跑） | 纯 `absolute_span`（+1 测试）+ `absolute_correction_span`（native prefix_len / keyboard written_start）；不可映射响亮出诊断不出条；workspace 405/405。 |
| Mac (W1) | 2026-12-09 gate39 EM_REPLACESEL 常量钉住 + 后读回诊断 + 候选绑定纯回归（gate39 包） | W1 | 完成（gate39 待跑） | `EM_REPLACESEL=0x00C2`/`EM_SETRECTNP=0x00B4` 常量+映射+测试；`diag replace readback:` 数值诊断；`select_candidate` 纯方法+测试（UIA Invoke=CUA 能力问题记录）；workspace 407/407。 |
| Mac (W1) | 2026-12-09 gate47 Unique 后拒绝分支拆实：重复引用折叠 + resolve/focus 诊断（gate47 包） | W1 | 完成（gate47 待跑） | ResolveOutcome+归属折叠；resolve element/focus precheck 诊断。 |
| Mac (W1) | 2026-12-09 gate46 arm 身份捕获经焦点 HWND 直接绑定 + ensure_com + 阶段诊断（gate46 包） | W1 | 完成（gate46 实测：bound+Unique 仍拒绝=重枚举重复计数） | ElementFromHandle(焦点 HWND) 绑定+双重归属证明；ensure_com 幂等初始化；capture stage 诊断。 |
| Mac (W1) | 2026-12-09 gate45 候选控件类型扩 Document/Text + 去重 + 一次性判别诊断（gate45 包） | W1 | 完成（gate45 实测：Document 候选存在但 saved=false） | 候选搜索 {50004,50030,50020}；RuntimeId 去重；identity 携带 ct/tp/vp；capture/candidates 诊断。 |
| Mac (W1) | 2026-12-09 gate44 阶段化只读诊断 + GA_ROOT 子控件定点（gate44 包） | W1 | 完成（gate44 实测：staged 全 0、50032=Window、树探针 none、candidates=2 None） | staged_probe HRESULT/线程诊断；focused pin 改根祖先比较；Cargo windows features 补齐。 |
| Mac (W1) | 2026-12-09 gate43 同元素安全绑定 + 树探针 + Value 整值路线（gate43 包） | W1 | 完成（gate43 实测：探针全 none，写前拒绝） | RuntimeId 保存/唯一解析/焦点归属重验；纯 resolve/route verdicts（+1 测试）；ValueWholeSplice 路线；树探针诊断。 |
| Mac (W1) | 2026-12-09 gate42 文档读取窗口路由 + 片段锚定（gate42 包） | W1 | 完成（gate42 实测：Notepad 两路 TextPattern 均 false，写前安全拒绝） | 焦点路由回退窗口路由（ElementFromHandle+Edit 搜索）；纯片段锚定 verdict（+1 测试）；能力探针诊断。 |
| Mac (W1) | 2026-12-09 gate41 键盘 apply 改可核验 UIA 通道：precondition/post 读回 + 能力不足拒绝（gate41 包） | W1 | 完成（gate41 待跑） | 纯 `apply_precondition_verdict`/`apply_post_verdict`（+1 测试）；`observe_document_text`/`select_document_span`；precondition/post 诊断。 |
| Mac (W1) | 2026-12-09 gate40 键盘 span 按键计划：LEFT/Shift+LEFT/单退格替代退格移动（gate40 包） | W1 | 完成（gate40 待跑） | 纯 `caret_key_plan`（+1 测试）+ `send_caret_plan_then_text`；apply 改用计划发键；workspace 408/408。 |
| D3 (gate28) | gate28 Windows 验证：冻结快照 978a23f 的 Debug 全量门禁 + 目标能力分层实测支持 | D3 | 待执行 | 14 分钟上限保留；STEP7 复发悬挂按上行口径报现场；W3 实测矩阵每目标记录 `diag target tier` 与上屏/纠错/取消结果（用户支持矩阵证据）。 |
| D3 (gate27-old) | gate27 Windows 验证（原行） | D3 | 进行中 | 归档 SHA-256 AE37E4BD…（TS 20261209-153619），变更 input.rs/win32_ops.rs/docs；新 target\gate27 跑 Debug 门禁、bat ERRORLEVEL deadline 与 ZIP 团队盘交付。 |
| Mac (W1) | 2026-12-09 目标拒绝焦点诊断（gate27） | W1 | 完成（待 D3 gate27 + W3 取证） | `SafeEditTarget::open` 拒绝时记 `diag focus state` 行：focused/foreground 的 HWND/PID/class；focus=0 显式记 0；纯格式化 `format_focus_diag` + Mac 测试；不记标题/文本/词条。安全门与用户可见行为不变。 |
| D3 (gate26) | gate26 Windows 验证：冻结快照 391480c 的 Debug 全量门禁 | D3 | 进行中 | 归档 SHA-256 2D2BE4CF…（TS 20261209-151129），变更 win32.rs/input.rs/win32_ops.rs/docs；全新 target\gate26 跑 Debug 门禁 + 无模型 ZIP/Team 盘交付。 |
| Mac (W1) | 2026-12-09 纠错 apply 改 EM_REPLACESEL（gate26） | W1 | 完成（待 D3 gate26 + W3 复验） | gate25 根因=前台锁：调用进程非前台时 SetForegroundWindow 不稳定。apply 注入改 EM_REPLACESEL（wParam=1 撤销、有界 75ms、跨进程封送=同步调用期局部 null 结尾缓冲、替换后整篇读回核对纯函数钉住）；移除 refocus_target/SendInput 纠错路径；选区核对、失败不记忆、close=false 语义保留；1 新纯测试。workspace 全量绿、cross check 0 错误。 |
| D3 (gate25) | gate25 Windows 验证：冻结快照 eefd3a1 的 Debug 全量门禁 | D3 | 进行中 | 归档 SHA-256 D453A57F…（TS 20261209-144659），变更 win32.rs/main.rs/input.rs/win32_ops.rs/docs；全新 target\gate25 跑 Debug 门禁、三 exe、无模型 ZIP 与 Team 盘交付。 |
| Mac (W1) | 2026-12-09 纠错 apply 焦点恢复（gate25） | W1 | 完成（待 D3 gate25 + W3 复验） | 根因：纠错条点击抢前台，SendInput 落入条而非 Edit；Python 参照用非激活条避开。修复：replace_span_via_control 在注入前 `refocus_target`（顶层父窗 SetForegroundWindow + GUI 焦点回 Edit 子控件，有界 300ms/30ms，纯 `focus_restore_verdict` 钉住「前台==Edit 子 hwnd 不算成功」）；诊断升级 target_foreground 比较顶层父窗、foreground_is_bar/is_other（pid 比对）、replace 失败携带固定文案；焦点恢复失败响亮报错且不记忆。1 新纯测试，workspace 全量绿，cross check 0 错误。 |
| D3 (gate24) | gate24 Windows 验证：冻结快照 0a51139 的 Debug 全量门禁 | D3 | 完成（W3 验收进行中） | 归档 SHA-256 CF3118DD…（TS 20261209-142026）；Windows workspace **400 passed / 0 failed / 2 ignored**；apply/remember 与 InvalidPair 新测试、control_ipc 5 项全绿；Debug 三 exe + 不含模型的独立验证 ZIP + 可复用打包脚本交付。W3 以 gate24 路径逐动作隔离验收 + 设置页验收。 |
| Mac (W1) | 2026-12-09 纠错条 apply/remember 次序修复 + 有界诊断（gate24） | W1 | 完成（待 D3 gate24 + W3 复验） | 只读审查发现 apply 失败后仍执行 remember（Python 为仅替换成功后记忆）；新增纯 `apply_decision`（失败→错误回复且 bar 不关；成功+remember+confirm 失败→「本次已改正；保存词库失败」且关条）+ InvalidPair 请求区分（空/相同词错误回复而非静默丢弃，对齐 Python 守卫前置语义）；Debug 有界诊断 `diag corr action/replace/remember/reply`（名称+布尔，无文本）；W3 文档改 UIA 精确按钮 Invoke + 每步确认 + 不确定记未测。3 新测试，workspace 全量绿；cross check 0 错误。 |
| D3 (gate23) | gate23 Windows 验证：冻结快照 152647e 的 Debug 全量门禁 | D3 | 完成（W3 验收进行中） | 归档 SHA-256 CBDE86CB…（TS 20261209-132136）；Windows workspace **398 passed / 0 failed / 2 ignored**；corr fixture/协议 Windows-only 测试全过；Debug 三 exe 交付。W3 以 `--test-corr-fixture` 验合成纠错管线 + 设置页交互（标准 Edit + 新隔离库 + 四动作证据），真实 WAV 识别另行标注。 |
| Mac (W1) | 2026-12-09 纠错条确定性验收入口（gate23） | W1 | 完成（待 D3 gate23 + W3 验收） | Debug-only `--test-corr-fixture`：控制管道新增 `corr` wire 消息与 `HotkeyEvent::CorrFixture`（machine 忽略、id 不占）；主循环拦截后走生产共享路径：SafeEditTarget::open → offer_preview 真实 final-commit → offer_post_final_correction → spawn/IPC/四动作；夹具常量 `CORR_FIXTURE_TEXT`（唯一错词、尾长 7≤24）+ Mac 单测钉住三门槛与 alias 召回；日志只记 committed_len；Release 拒绝 flag、行为不变。新增 Mac 测试 2（hotkey 忽略 + 夹具召回），workspace **370/370**，windows-msvc 交叉 check 0 错误。验收文档新增 2.1 节（含 learning-disabled 准备、`--correction` 不覆盖主进程集成的声明）。 |
| D3 (gate22) | gate22 Windows 验证：冻结快照 682d475 的 Debug 全量门禁 | D3 | 完成（W3 交互验收进行中） | 归档 SHA-256 56BC5812…（TS 20261209-125136）；Windows workspace **396 passed / 0 failed / 2 ignored**；ld-settings 草稿/跨帧 4 测试与 control_ipc 5 项全过；Debug 三 exe 交付。W3 以 gate22 包重测纠错条与设置页（2.wav + 「不然是」→「不认识」夹具），旧 gate20b 隔离现场保留不复用。 |
| Mac (W1) | 2026-12-09 设置页草稿缺陷修复 + 纠错条触发夹具复核 | W1 | 完成（Mac 门禁绿；待 D3 后续 gate + W3 复验） | 编辑卡 automatic/candidates textarea 改为直接引用 state 字符串（cpui 就地编辑），实时 issues 与保存置灰基于本帧最新草稿；保存消费草稿、取消丢弃且重开从库加载；4 新回归测试（草稿随草稿变更实时更新、save+reopen、cancel+reopen、跨重绘持久）。触发夹具复核：0.wav 错词尾长 33>24 不可用、2.wav「平凡的」重复不可用；主触发改 2.wav+`不然是`→`不认识`（唯一、尾长 22≤24、alias 召回）；验收文档同步含夹具核算表与阻塞声明。门禁：fmt 干净、workspace **368/368**、windows-msvc 交叉 check 0 错误。 |
| D3 (gate21) | gate21 Windows 验证：冻结快照 bd747c7 的 Debug 全量门禁 | D3 | 完成（W3 交互验收待做） | 归档 SHA-256 AD603951…（TS 20261209-114207）；Windows workspace **390 passed / 0 failed / 2 ignored**；`control_ipc` 5 项与 ld-settings 新测试全绿；三个 Debug exe 交付。a6fd49e（j2len 每调用局部修复）保留为下一轮候选、不并入 gate21。 |
| Mac (W1) | 2026-12-09 大词库虚拟列表 + 编辑卡实时校验节点 | W1 | 完成（Mac 门禁绿；待 D3 新 Debug gate + W3 设置窗交互复验） | `crates/ld-core/src/lexicon_list.rs`：`LEXICON_PAGE_SIZE=60`、`page_slice`/`clamp_page` 纯窗口规格（半开区间、越界钳制）、`EditCardIssues` + `validate_edit_card`（term 空/超 64/控制字符/重复、缩写 2–32 字母、变体与候选逐行 valid_alias、候选与 automatic 重叠、缩写模式只看 term/缩写）+ 3 单测；`lexicon_editor::abbreviation_term_valid` 转 pub。`apps/ld-settings`：词库页改为分页窗口渲染（上一页/下一页 + 「第 X–Y 条，共 N 条」状态、refresh 后钳制页码）、编辑卡实时问题行（⚠ 前缀）+ 保存编辑在有问题时 disabled；`lexicon_window/next_page/prev_page/edit_card_issues` 纯接口 + 2 集成测试（130 词分页/钳制、编辑卡实时校验含缩写模式忽略文本域）。门禁：fmt 干净、workspace **362/362**、windows-msvc 交叉 check（ld-windows+ld-edit-harness+ld-settings）0 错误。纠错条语义未动（W3 验收中）。 |
| Mac (W1) | 2026-12-09 纠错条学习暂停门控 + W3 验收步骤文档 | W1 | 完成（Mac 门禁绿；待 D3 gate19 重建 + W3 交互验收） | remember/remember_only 在 `learning_enabled` 关闭时不再静默写入：返回「本地学习已暂停，未写入个人词库」（Python `personalization.remember` 抛错语义）；apply 替换不受门控影响。新增 `docs/correction-bar-acceptance.md`：LD_SETTINGS_DIR 隔离播种（礼拜二/automatic 礼八二）、主/备触发、四动作验证矩阵、学习暂停分支、备份/恢复与通过标准；含 4500 ms 自动消失首版差异照实记录。门禁：fmt 干净、workspace **357/357**、windows-msvc 交叉 check 0 错误 |
| Mac (W1) | 2026-12-09 纠错条节点：correction_protocol 纯协议 + `ld-settings --correction` cpui 纠错条 + 主进程 apply/remember/suggest 接线 + 学习门控/512 字门槛 + touch_matched_hotwords | W1 | 完成（Mac 门禁绿；Windows 待 D3 重建 + W3 交互验收） | `crates/ld-core/src/correction_protocol.rs`：`find_post_final_suggestion` 逐字移植（Python correction_bar：唯一短跨、tail≤24 UTF-16、候选 top≠wrong、known_pair 或 score≥0.85）+ `wrong_span_utf16` + init/reply/request 线协议解析 + apply_result 状态文案；4 单测。`apps/ld-settings/src/correction.rs`：cpui 纠错条（原词/正确词输入、候选按钮、应用并记住/仅应用/仅记住/取消；stdin init + stdout 请求 + stdin 回复；`WAKER` 首帧捕获使回复可唤醒 UI）+ 离屏两帧冒烟测试（ld-settings 26/26）。`main.rs`：Finalized 成功后 `offer_post_final_correction`（nearby context + suggestion → spawn `ld-settings --correction`，diag 只记 wrong 长度与候选数，无音频/转写）；回复线程 apply→`replace_span_via_control`（选区核对、不匹配响亮失败）+ remember→`LexiconDb::confirm`；suggest→运行时 profile `suggestions`；cancel/expand→close。学习门控修正：EditWatchArmed 仅当 `learning_enabled()` 且 ≤512 字（Python 同门槛）；`FinalAccepted` 后 `touch_matched_hotwords` 计数入日志（Python windows.py:1192）。门禁：fmt 干净、workspace **357/357**、windows-msvc 交叉 check 0 错误 |
| Mac (W1) | 2026-12-09 恢复推进：文档校准 + learning_enabled 运行时接线 + 奇数 PCM 运行时校验 | W1 | 完成（Mac 门禁绿；Windows 待 D3 重建复验） | 文档：rust-execution-plan.md 与 rust-p2-acceptance.md 按 gate18 实况校准（2026-12-08 托盘图标阻塞标 superseded；通过/部分/未测三档；实现节点完成率 46/50 与 Windows 真机/交互验收率 5/30 双口径并解释范围；Mermaid 图同步）。代码：新 `crates/ld-core/src/edit_watch.rs`（`EDIT_WATCH_TTL=12s`、`WatchAction`、纯 `watch_action` + 3 测试）；`main.rs` worker 空闲 tick（`recv_timeout(250ms)`）检查 armed watch：焦点保持+文档变化 → `learn_from_post_voice_edit`（source=windows-edit-watch、learning_enabled 门控、结果入 Debug 日志无转写）、过期/失焦清除；主循环 Finalized 成功后发 `WorkerCommand::EditWatchArmed`（control/final/raw/uuid/app_id）；`input.rs` 增 `read_document`/`target_ids`；`RuntimeProfile::learning_enabled()` 访问器；`utterance_store` 奇数长度 PCM 运行时响亮报错（Python 同消息）+ 测试。门禁：fmt 干净、workspace **352/352**（+4）、windows-msvc 交叉 check 0 错 0 警 |
| Mac (W1) | gate18 样本 1/2 捕获重放（hotwords=0）：双因素分辨 | W1 | 完成（据实报告：混合结果；不改码） | 两捕获 SHA/帧数与 Lead 数值一致（10d5b989…01c0 91360 帧/5.71s；7c7fee55…08c9 84480 帧/5.28s），16k mono PCM16，原件未改。ld-replay hotwords=0/greedy/cjkchar 原样重放：样本1 raw=「这是第一种， 第二种叫呃与 always， always 什么意思啊」= Mac 参考 = Windows live ⇒ 三方一致、无分辨信息。样本2 raw=「就是平凡的啊， 不然是记下来， frequently 平凡的」= Windows live（词级一致；空格差异属 finalize/转录层）≠ Mac 参考（不认识/频繁）⇒ 该样本差异为**波形驱动**，83 热词未改变结果。结合样本0（同波形 hw0=礼八二 vs hw83=礼拜二 ⇒ 配置驱动）：两种因素按样本分别成立——热词配置驱动样本0差异、采集波形驱动样本2差异；不存在单一普适归因。判定口径维持：E2E 等价须同热词配置下、以 Mac 重放同一捕获为参考；源 WAV 转写仅作源音频参考。未改 WAV/代码、未扩样本、未接收 83 词文本。 |
| Mac (W1) | gate18 post-resampler 捕获 WAV 的 Mac 重放：音节差异归因收口 | W1 | 完成（收口：输入依赖的 ASR 差异，非产品代码；不改码） | 捕获校验 SHA db2cd8cf…6d、342444 B、16k mono、171200 帧/10.7 s 与 Lead 数值一致；原文件未改写。ld-replay 原样重放：raw final「昨天是 Monday， today is 礼八二， the day after tomorrow 是星期三」，15 条 partial（首 1.6s「昨」）、0 endpoint；runtime finalize 口径补末尾「。」后与 Windows 实际全文「…是星期三。」末标点一致但正文不逐字一致（Windows=礼拜二、Mac=礼八二）。**更正（撤回上一版归因）**：重放热词配置=0（`hotword_count=0`、greedy_search/cjkchar），Windows 活体 hotwords=83 ⇒ 解码配置不同（modified_beam_search/bpe），「同一模型/引擎」不足以推断等价；差异当前首选归因为**热词偏置解码 vs 无热词解码**的配置差异候选，波形差异为次级候选。Mac 侧无 LocalDictation 设置/词库数据（~/Library/Application Support 与 ~/.local/share 均无目录；benchmarks 热词 JSON 为 parity 记录非词表），83 词组无法在 Mac 单独安全恢复；待 D3 导出有效词组后以等价热词复跑同一捕获裁决。判定口径建议：gate E2E 文本等价须**同热词配置**下比较（Mac 重放同一捕获 WAV + 与活体等价的热词组）；0.wav 转写仅作源音频参考。不改产品代码。 |
| Mac (W1) | gate18 1460 输入目标超时窄范围审查 + 有界传输重试 | W1 | 完成（待 D3/W3 gate18 隔离 Debug 验收；该问题轮次 1/3） | 审查结论：1460 唯一来源 `win32::send_message`（SendMessageTimeoutW 75 ms，SMTO_ABORTIFHUNG\|SMTO_ERRORONEXIT）；旧缺口=传输错误经 `?` 上抛不重试。修复：`ld_core::readback::transport_verdict`（纯逻辑+测试）+ `input.rs::snapshot_bounded`（5 处快照点 300 ms/30 ms 有界传输重试，到期响亮报错，mismatch/fail-loud 语义不变，75 ms 预算不放宽）；新诊断 `diag win32 message timeout: op=… window_alive=… foreground=… target_thread_alive=…`（`ld_core::win32_ops::send_message_op_name` 纯映射+测试）与 `diag readback transport retry:`。门禁：fmt 干净、readback 3/3、win32_ops 2/2、workspace 见报告、交叉 check 0 错 0 警 |
| Mac (W1) | gate17 Debug-only per-session WAV 捕获 + 会话安全诊断字段 | W1 | 完成（待 D3 Debug 构建 + W3 只跑 0.wav） | 新增 `crates/ld-core/src/wav_capture.rs`：`capture_path_from`（opt-in 解析）、`wav_header`（RIFF/PCM16/mono/16k 头）、`WavCapture`（create_new 拒覆盖、占位头、增量追加、finish 补长度），3 个 Mac 测试（含顺序回环与拒覆盖）。`main.rs`：`ActiveDecode.capture` 字段 + `Drop` 关闭并记 `diag capture wav: closed samples=…`（所有退出路径一次）；Start 臂 `LD_CAPTURE_WAV` opt-in 打开（open/refused 日志）；`feed_packet` 在 MonoResampler 之后、pending 之前追加原始样本；`recognizer_loop` 增 `model_dir_name` 参数；`diag worker session start:` 扩展 channels/hotwords/model_dir_name（无热词文本）。Release 不启用；日志无音频字节/转写。`docs/debug-recording-control.md` 增 opt-in、清理与 gate17 验收步骤。门禁：fmt 干净、workspace **345/345**（+3）、交叉 check 0 错 0 警 |
| Mac (W1) | gate16 实际 CABLE 回录 WAV 的 Mac 复现与平台路径差异清单 | W1 | 完成（按判定口径：先报告、不盲改码） | 捕获校验：SHA-256 7ca1dd4b…9c2、385744 B、16k mono PCM16、192850 帧/12.053125 s 与 Lead 数值逐字一致；未改写原始 WAV。ld-replay 原样完整重放：raw 最终「昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三」，16 条 partial（首 partial 2.56s）、0 endpoint；运行时口径下 finalize 会补末尾「。」（runtime_profile 既有测试钉住），故 Windows 实际「…礼八二…。」与 Mac 参考差异 = 拜→八 + 后处理句号两点。分块对齐敏感性测试（新增 `audio::tests::cable_capture_chunk_alignment_sensitivity`，11 变体：chunk ±64/128/256、前置静音 80/160/320、默认重跑）全部「礼拜二」且确定性 ⇒ 分块对齐非翻转因子。按判定口径列出可证明的平台路径差异（先报告、不改码）：① 保存捕获为 16k mono，绕过产品活体链路 cpal 44.1k stereo → MonoResampler → 16k（0.wav 线性上采样实验未翻转，但 Windows SRC(waveOut 16k→44.1k)+产品重采样组合对本捕获未测）；② 活体 hotword 偏置：产品会话经 session_terms_for_app 注入词库热词，ld-replay 为 hotword_count=0（OpenedSession 事件仅 cfg(test)，Windows 侧未留痕）；③ 实时到达抖动已被对齐实验在本捕获上排除。门禁：fmt 干净、workspace **342/342**（+1 对齐测试）、交叉 check 0 错 0 警 |
| Mac (W1) | gate16 首样本 0.wav 差异窄范围对照：归因结论 + 产品路径回归测试 | W1 | 完成（判定口径见报告；待 D3 取保留 WAV 做最后确证） | 对照实验（Mac，同一 Rust ASR 实现）：`audio.rs` 新测试 `resampled_44k_path_replay_of_zero_wav_matches_native`——0.wav 经 16k→44.1k 线性上采样后走产品 `MonoResampler` 回 16k（mono 与立体声平均两变体），重放最终文本与原生 16k 基线**逐字相同**（「昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三」）；分块两侧同为 CHUNK_BYTES。结论 1（末尾「。」）：产品后处理——`runtime_profile` 的 CJK 标点规范化在 is_final 且末字符为 CJK 时补「。」（既有测试 runtime_profile.rs:1425-1426 钉住）；Mac ld-replay 基线是 RAW 文本 ⇒ 参考定义不一致，非缺陷。判定口径：Windows 最终文本应与 Mac `finalize(raw)`=raw+「。」 比对，而非 raw。结论 2（礼拜二→礼八二）：产品代码路径（重采样/声道平均/分块/引擎）在 Mac 上复现基线逐字 ⇒ 差异来自 Windows 实际采集音频内容本身（VB-CABLE 回环源带宽/内容与 0.wav 不同）下的 ASR 声学差异；同一喂入序列下 ASR 输出稳定（native/mono/stereo 三路径逐字一致、跨进程复跑一致）。非产品代码缺陷。确证建议：W3 保留的该次采集 WAV 交 D3 取回，Mac 原生重放；若同样出「礼八二」即闭环。门禁：fmt 干净、workspace **341/341**（+1 重采样回归）、交叉 check 0 错 0 警 |
| Mac (W1) | gate15 Windows 集成测试 interactive-only 分层（session 0 夹具失败） | W1 | 完成（待 D3 gate16 前复跑 + W3 覆盖） | D3 gate15 唯一失败：`input::tests::consecutive_cumulative_replacements_land_once_and_verify` 在 session 0（WMI/SSH）`SetForegroundWindow` error 1400（win32.rs 夹具），隔离重跑 2/2 同错；bin 其余 31 pass + 1 ignored、其余 19 targets 全绿 ⇒ 该测试与 main.rs:1684 SendInput smoke 同属必须有交互桌面者（SetForegroundWindow/SendInput 在 session 0 无前台）。分层：按项目既有口径加 `#[ignore = "requires an interactive Windows desktop; SendInput is denied in SSH sessions"]` + 运行期 `ProcessIdToSessionId` 会话 0 跳过并打印原因（windows-sys `Win32_System_RemoteDesktop` feature 新增）；session 0 workspace 门禁恒绿；产品读回逻辑（readback 有界重试）未削弱。执行说明（D3/W3）：交互桌面（session 1）运行 `cargo test -p ld-windows --bin ld-windows consecutive_cumulative -- --ignored --nocapture`；或 gate14/16 的 W3 真实 Edit+ASR E2E 覆盖同一路径。门禁：fmt 干净、主机 check 0 错 0 警、windows-msvc 交叉 check 0 错 0 警、workspace 全量见交付报告 |
| Mac (W1) | gate14 E2E 第 1 轮：标准 Edit 预览写入/读回校验路径修复（有界重试读回） | W1 | 完成（待 D3 Debug 重建 + W3/集成测试复测） | 证据：0.wav hash 匹配；worker 诊断正常（session start→first packet 882 samples/2ch→progress 64/128 包）；Edit 仅「昨」后于 ~1.87s 音频首因 cancel「Windows 输入结果与预期不一致」，随后 disconnect resolved as cancel（gate13b 生命周期修复生效）、无 unexpected mic disconnect。定位：首提交 SendInput 后目标线程尚未派发合成按键，跨进程 WM_GETTEXT/EM_GETSEL 立即读回仍见发送前文档 → 核对失败取消（仅首字上屏）。非 audio/capture 问题，非 RichEdit。修复：`crates/ld-core/src/readback.rs` 纯逻辑（`READBACK_RETRY_DEADLINE=300ms`/`INTERVAL=30ms`、`readback_verdict` Match/Retry/Mismatch，2 个 Mac 测试）；`input.rs` 发送后校验读回改有界重试循环，真差异仍响亮失败；语义不变、仅标准 Edit。回归：Windows Edit 控件集成测试 `consecutive_cumulative_replacements_land_once_and_verify`（真实 Edit + SendInput 两次累积替换，断言最终文档等于最后一次替换、无重复前缀）+ `win32::show_and_focus`（cfg(test)）；交 D3 在 Windows 跑。门禁：fmt 干净、主机 check 0 错 0 警、windows-msvc 交叉 check 0 错 0 警、workspace **340/340**（+2 readback） |
| Mac (W1) | gate13b E2E 第 1 轮：生命周期/诊断修复（A 迟到 Failed 门控 + B 受控 Finish EOF + 诊断补齐） | W1 | 完成（待 D3 Debug 重建 + W3 复测） | D3 完整日志时序（supersedes 先前概括）：session2-4 = 主因 cancel（1460 / 上屏不一致）后 ~51ms 迟到 generic failed；session1 = 0.wav 完整 11.2s，TriggerUp→Finish 后才 disconnect。A：`CANCEL_GENERATION` 线程内单调计数；Failed 分支在会话已拆时记 `diag worker late failed ignored: session=… cancel_generation=… message=…` 而非再发 generic failed / 覆盖原因；cancel_session 改为先发 `WorkerCommand::Cancel` 再停采集（worker 在音频通道存活期间静默拆会话）。B：`finish_flow.rs`（纯逻辑 + 2 个 Mac 测试）+ worker `handle_stream_disconnect`：Disconnected 时先排空缓冲音频（不丢全文），有界 250ms 宽限内匹配 queued Finish → 正常 EOF 定稿（`disconnect resolved as finish`）、匹配 Cancel → 静默、宽限过期 → 保留响亮 `麦克风音频流意外断开`（`disconnect without finish`）。诊断：worker 线程启动 `diag worker thread started`、首包/progress 改走 `note()` 入文件日志（gate13b 二进制里是 eprintln 仅控制台 ⇒ 文件缺失根因）；cancel 行带 generation。独立记录未修：session2 主因 Edit 消息超时 1460（SendMessageTimeoutW 75ms）；session3/4 主因上屏结果与预期不一致——均仅标准 Edit 范围，待后续轮次。门禁：fmt 干净、`-p ld-windows` 主机 check 0 错误 0 警告、windows-msvc 交叉 check 0 错误；workspace 全量见交付报告 |
| Mac (W1) | 控制 IPC 单测启动竞争第 1 轮（gate13 唯一失败） | W1 | 完成（待 D3 复跑 Windows 单测） | gate13 全量门禁唯一失败 `control_ipc::tests::control_pipe_round_trip_accepts_start_and_stop`：start 立即「无法连接控制管道」（0.00s，3/3），而真实实例 IPC 逐项实测通过 ⇒ 仅测试/启动同步竞争，管道语义未改。变更：`spawn_control_server` 改返回 `(JoinHandle, Receiver<()>)`，首次 `CreateNamedPipeW` 成功后发 server-ready 握手；新增 `spawn_control_server_over`/`send_over`/`connect_pipe_over` 带管道名参数；客户端连接加有界短重试（`CONTROL_CONNECT_RETRY_DEADLINE=2s`、间隔 50ms，覆盖生产侧实例刚启动的同类 race，到期仍响亮失败）；无裸固定长 sleep。确定性回归测试 3 个（Windows 跑）：round-trip 改等 server-ready 握手；`connect_retry_is_bounded_and_fails_loudly_without_a_server`（无服务端：退出 1、消息含「无法连接」、耗时∈[deadline, deadline+500ms)）；`late_server_is_absorbed_by_the_bounded_connect_retry`（服务端晚 200ms 出现，重试窗口内吸收 race）。门禁：fmt 干净、`-p ld-windows` 主机 check 0 错误、windows-msvc 交叉 check 0 错误；workspace 全量见交付报告。不推断/宣称产品链路故障 |
| Mac (W1) | Debug-only 本地 CLI 录音控制通道（`--test-recording-start/stop`） | W1 | 完成（待 D3 Debug 隔离 gate 构建 + Windows 测试 + W3 唯一实例验收） | 用户要求：W3 无法可靠模拟物理按住/松开。实现：`control.rs` 纯逻辑（协议行、flag 切分、唯一实例选择/陈旧锁过滤、实例锁 RAII、客户端退出码与消息，6 个 Mac 测试）+ `control_ipc.rs`（cfg(windows)：命名管道 `\\.\pipe\LocalDictation.Control.v1` 服务端、`OpenProcess`+`GetExitCodeProcess==259` 存活检查、客户端；Windows 管道往返测试交 D3 跑）+ main.rs 接线（客户端模式先于 --open-settings/模型/hook/托盘；Release 打印「仅 Debug 构建可用」退出 1；Debug 下锁文件 `%LOCALAPPDATA%\LocalDictation\instances\<pid>.lock` + 管道服务端；`MouseHook::start_with` 返回控制 sender，热重载后跟随）。语义复用 `HoldHotkeyMachine`：重复 start / 无会话 stop 忽略；不注入 keybd/SendInput；不记音频或转写；不另起第二常驻实例。门禁：fmt 干净、`-p ld-windows` 39 lib + 10 bin、windows-msvc 交叉 check 0 错误；文档 `docs/debug-recording-control.md` 含 D3/W3 测试用法与唯一实例验收步骤。gate12 已验收包不受影响 |
| Mac (W1) | gate12 采集链路第 1 轮：缓冲 96→240 + 消费/溢出有限诊断 + 可重复流量测试 | W1 | 完成（待 D3 gate13 Debug 原生构建 + W3 复测） | 证据：gate12 有效 CABLE 信号（RMS 基线 118/播放 1302/恢复 2096）F9 全链路到 `session start 1` + `status recording=true`，~1.65s 后 `麦克风缓冲已满` cancel、无上屏；1.65s/96 包 ≈ 包时长×容量 → 消费速率近零或显著慢于实时，与 gate10 资源耗尽原因不同源。实现：`audio.rs` 抽 `AUDIO_QUEUE_CAPACITY=240`（4 倍头部空间；溢出仍 cancel+气泡，不静默丢音）+ 首次 Full 单条 `diag audio overflow: queue capacity …` 诊断；worker 新增有限消费诊断（session start 容量/采样率、首包 samples/channels、每 64 包 progress packets/elapsed_ms，无转写与音频内容）；`ActiveDecode` 加 consumed/started_at。新 Mac 可重复流量测试 `slow_consumer_overflows_loudly_and_fast_consumer_drops_nothing`：慢消费 3×容量 → 溢出置位且恰收容量包（响亮丢弃）、消息为「麦克风缓冲已满」；快消费 400 包零丢失零溢出。门禁：fmt 干净、`-p ld-windows` 33 lib + 10 bin、workspace 330/330、windows-msvc 交叉 check 0 错误 |
| Mac (W1) | `--open-settings` 命令行设置入口（绕开 Win11 托盘/原生菜单 CUA 限制） | W1 | 完成（待 D3 建 gate12） | 新 `apps/ld-windows/src/cli.rs`：`split_open_settings`（识别 `--open-settings`、移除全部出现、保留其余参数原样）+ `open_settings_result`（成功 0 + 确认文案；失败 1 + 原错误）；3 个 Mac 单测（单独/组合/重复标志、无标志不变、退出码与消息）。`app::main` 顶部在 parse_args/模型/hook/托盘之前预处理：仅 `win32::launch_settings(runtime_settings_path())`（复用托盘「设置」的 sibling 解析与「未找到设置程序」诊断，不走 PATH）→ 打印结果 → exit(code)；不启动第二个常驻实例、不要求模型目录；多余参数打印「已忽略多余参数」。托盘「设置」行为不变；`--help` 用法行加入 `--open-settings`。门禁：fmt 干净、`-p ld-windows` 33 lib + 9 bin、workspace 329/329、windows-msvc 交叉 check 0 错误 |
| Mac (W1) | gate10 三事实修复：harness 真实显示+聚焦、麦克风断开细节优先、状态转换入日志 | W1 | 完成（待 D3 建 gate11 验证） | ① 麦克风意外断开：`WorkerEvent::Failed` 现优先取 capture 侧细节（溢出/消费者断开/WASAPI 错误原文）作为取消消息与日志（`diag session failed: … (detail: …)`）；纯优先级逻辑 `audio::fault_message` 移入 bin audio 模块并加 Mac 单测（溢出→消费者→WASAPI 顺序）。按指示不据单次断开认定 CPAL 故障，待专家 VB-CABLE 示范。② harness：主窗加 WS_VISIBLE + 显式 `ShowWindow(SW_SHOWNORMAL)` + 创建/聚焦/失败 eprintln 诊断（含 GetLastError）——gate10 的 MainWindowHandle=0 即隐藏顶层窗所致；Windows 用例：进程存活 ⇒ MainWindowHandle≠0 且可见窗口存在。③ 状态可见性：`set_status` 每次转换写 `diag status set: <text>` 入日志；失败分支顺序确认为 set_status 先于 notify，notify 复原 flags 不触碰 tip；gate11 日志可判「状态是否真的被设置」。门禁：fmt 干净、`-p ld-windows` 30 lib + 9 bin、workspace 326/326、windows-msvc 交叉 check（ld-windows+ld-edit-harness）0 错误 |
| Mac (W1) | gate9 Notepad 拒绝判定：标准 Edit 范围内预期拒绝 + 可见失败反馈 + 标准 Edit 测试靶 | W1 | 完成（待 D3 建 gate10 / W3 用靶验证） | 判定：gate9 错误正是 `with_readable_edit_snapshot` 的类名门（焦点控件类 ≠ "edit" 即拒绝）；`focused_target` 经 GetGUIThreadInfo 取焦点子控件、判定逻辑正确 → Win11 新版记事本正文控件非标准 Edit 类，属首发范围（用户选定标准 Edit）内的预期拒绝，不扩 RichEdit/自绘。为让 gate10 日志自证：拒绝消息改为带目标控件类（`ld_core::selection::edit_class_rejection`，纯函数、Mac 11/11 单测含大小写/空串/含类名）；若 gate10 显示类为 "Edit" 仍拒或显示宿主窗口类，再判分类 bug。可见反馈：四个启动失败分支（未 ready/上屏目标/上下文/麦克风）在 notify 之外加 `set_status`，toast 被系统抑制时托盘 tooltip 仍可见失败原因。新 `apps/ld-edit-harness`：最小标准 Edit 测试靶（主窗 + 类 "EDIT" 的多行 Edit 子控件、启动即 SetFocus），Mac 编 stub、windows-msvc 交叉 check 0 错误；W3 可点入靶内按住 F9 验证标准目标会话。门禁：fmt 干净、ld-core selection 11/11、ld-windows 30 lib + 8 bin、ld-settings 25+2、workspace 325/325、windows-msvc 交叉 check（ld-windows+ld-edit-harness）0 错误。**收口（D3 核实）**：Store 新版 Notepad 子控件为 NotepadTextBox/RichEditD2DPT、无 `Edit` 类 → 安全拒绝符合首发范围，不扩 RichEdit/浏览器；传统 `C:\Windows\System32\notepad.exe` 含标准 `Edit` 控件，W3 以其补测 session start/上屏。分类任务关闭 |
| Mac (W1) | gate8 段间诊断 + Debug 自动文件日志（不依赖 BAT 重定向） | W1 | 完成（待 D3 建 gate9 验证） | gate8 证据把故障收窄到 hook 回调之后：send/recv/machine/ready/session 哪段没走未知。补段间诊断行：hook send ok/full/disconnected、loop recv、machine action、start gate ready/session、target/context/audio 失败、session start/end/cancel、ready true/false、hook delivery stopped；全部同时进 eprintln 与 Debug 文件日志。新 `crates/ld-core/src/debug_log.rs`：Debug-only 自动文件日志（`%LOCALAPPDATA%\LocalDictation\logs\ld-windows-debug.log`、设置窗单独 `ld-settings-debug.log`）；行格式 `<时间戳> <级别> <消息>`、逐行 flush、目录自动创建、1 MiB 上限轮转单个 `.1` 兄弟文件、写失败降级 stderr 不崩溃、release 为 no-op 保持出货行为；内容只含路径/绑定/安装与发送结果/状态机动作/会话生死/错误，不含音频、完整转写、凭证。5 个 Mac 单测（格式/路径/限量轮转/stderr 降级/disabled 静音）。ld-settings 保存/错误进同一 logs 目录单独文件。门禁：fmt 干净、ld-core debug_log 5/5、ld-windows 30 lib + 8 bin、ld-settings 25+2、workspace 324/324、windows-msvc 交叉 check 0 错误。新增 bin 测试（action_name/note）在 cfg(windows) 模块内，由 Windows 门禁执行 |
| Mac (W1) | gate7 热键仍不生效：A/B 两环节静态审查均自洽，补最小运行时诊断以区分 | W1 | 完成（诊断包待 D3 重建 gate8） | 静态审查：A 环节（Tick→mtime→read_hotkey_binding→hook 替换）与 B 环节（hook_thread 内 HOOK_STATE 线程局部→WH_KEYBOARD_LL→QS_ALLINPUT 泵→DispatchMessage→classify_key）在源码上均自洽，parse_old_config 对 hotkey 字符串宽容、未知键忽略；故 gate7 失败无法仅凭源码定因（候选：ready 门控「暂时无法听写」、hook 投递、或 mtime 监视未触发）。交付：新增 `apps/ld-windows/src/diag.rs` 纯函数诊断行（startup/reload/hook installed/hook failed/key-mouse match），1 Mac 单测锁格式与单行；main.rs 启动行 + reload 行；mouse_hook.rs 安装失败/成功行 + key/mouse 匹配行。全部 eprintln 进既有 stdout/stderr 重定向文件，无音频/转写/凭证内容。门禁：fmt 干净、`-p ld-windows` 30 lib + 8 bin、workspace 319/319、windows-msvc 交叉 check 0 错误 |
| Mac (W1) | gate6 听写键运行时不生效根因：设置窗与主进程配置文件路径不一致 | W1 | 完成（待 D3 重建 + Windows 复验） | 根因：`ld-settings` 的 `default_settings_path()` 默认写 `APPDATA/LocalDictation/settings.json`，而主进程 `runtime_settings_path()` 与 Python 契约都是 `LOCALAPPDATA/LocalDictation/settings.toml`——GUI 保存 F9 写进 Roaming 的 json，主进程盯的 Local toml 不存在（mtime None）→ 永不热重载 → 运行时仍是 MOUSE5，F9 按住无响应、无停止通知（与 gate6 全部观察吻合）。最小修复：`ld-core::settings_read` 新增纯函数 `settings_path_from(ld_settings_dir, local_app_data, user_profile)` + env 包装 `default_settings_path()`（Python 契约 LOCALAPPDATA/…/settings.toml，LD_SETTINGS_DIR 为测试接缝，USERPROFILE/HOME 回退）；`main.rs::runtime_settings_path` 与 `ld-settings::default_settings_path` 均改为委托。MOUSE5 缺省兼容不变（文件缺失→默认 MOUSE5）。门禁：fmt 干净、`-p ld-core --lib settings` 18/18（新路径契约 5 例）、`-p ld-settings` 25/25、`-p ld-windows` 29+8、workspace 318/318、windows-msvc 交叉 check 0 错误 |
| Mac (W1) | gate5 托盘菜单打开路径审计 + 右键双击开菜单缺陷最小修复 | W1 | 完成（待 D3 重建 + W3 复验） | 只读审计：菜单唯一打开路径=WM_TRAY(0x8011) 且 lParam 低字 ∈ {0x0204 RBUTTONDOWN, 0x0205 RBUTTONUP, 0x007B} → show_menu（CreatePopupMenu→按 tray_menu 规格 AppendMenuW→GetCursorPos→SetForegroundWindow→TrackPopupMenu(TPM_RETURNCMD|TPM_RIGHTBUTTON)）；图标注册（NIM_ADD+NIF_MESSAGE、NIM_SETVERSION v4）独立于菜单；主线程泵消息（SetTimer 50ms）为前置。确认缺陷：shell 一次物理右键同时投递 0x0204+0x0205，两者都触发 show_menu → 模态菜单关开后被排队的 up 消息再开一次；CUA/原生自动化下表现为菜单闪一下或截图窗口错过（gate5「#32768 未出现」与之相容）。最小修复：`tray_menu::tray_menu_event(event)` 纯谓词——仅 0x0205/0x007B 开菜单（0x0204 不再触发），win32 WM_TRAY 改用它；1 Mac 单测（release 开、down 不开、左/双/中键不开）。门禁：fmt 干净、`-p ld-windows --lib` 29/29、workspace 317/317、windows-msvc 交叉 check 0 错误 |
| Mac (W1) | 听写键绑定设置（设置窗可查看/修改/保存 + 运行时实际使用） | W1 | 完成（待 D3 Windows 门禁 + W3 GUI 验收） | 对照 Python 基线（settings.py DEFAULT_HOTKEY=MOUSE5 + `hotkey` 键；windows.py GUI 校验集 {MOUSE4, MOUSE5, right ctrl, F1–F12} + 错误消息；win32.py install_hotkey 按钮映射 mouse4/xbutton1→1、mouse5/xbutton2→2）。实现：ld-core 新纯模块 `hotkey_binding.rs`（`DictationBinding` 枚举 + parse/canonical/is_mouse/xbutton_code/vk_code + 共享校验消息，5 单测）；`settings_read::read_hotkey_binding`（缺文件/缺键=MOUSE5 默认，非法值=校验消息逐字）+ 1 单测；`settings_write::save_hotkey_setting`（先校验后以 canonical 形式 in-place 写、注释与其他键保全）+ 1 单测；`mouse_hook.rs`：`MouseHook::start_with(binding)`——鼠标绑定装 WH_MOUSE_LL（按 xbutton 过滤），键盘绑定装新 WH_KEYBOARD_LL（`key_ll_proc` + `classify_key` 自动重复抑制），`start()` 保持 MOUSE5 默认兼容；4 单测更新 + 2 新；`main.rs`：启动读绑定（非法→气泡「听写键配置错误」+ 回退 MOUSE5 默认）、空闲 Tick 按 settings.toml mtime 重载（会话存活时不打断）、绑定变化停旧 hook 起新 hook、失败气泡「听写键切换失败」；状态/错误文案改用绑定 canonical 名；`cancel_session` 增 binding 参数；`ld-settings`：新「通用」页听写键卡（当前绑定显示 + 输入 + 保存 + 状态行）+ `refresh_general`/`save_hotkey` + 1 单测（含离屏渲染）。门禁：`-p ld-core` settings 17/17、`-p ld-settings` 27/27+2、workspace 316/316、fmt 全绿、windows-msvc 交叉 check 0 错误。Windows 待验：WH_KEYBOARD_LL 实机（F 键/right ctrl hold 语义、自动重复）、hook 重启切换、GUI 输入保存链路 |
| Mac (W1) | 「听写已停止」气泡反复弹出修复（用户 Windows 实测） | W1 | 完成（待 D3 重建 + W3/W 用户复验） | 源码审计：唯一发出点 `main.rs::cancel_session`（notify「听写已停止」+ message），12 个调用点；单实例重复源=WM_TRAY 每次右键都 post `UiEvent::Cancel`（空闲右键也弹、右键+点「取消听写」=两泡），且旧逻辑只要 message 非空就弹、不检查是否真有会话被停；多实例叠加=每个实例独立 hook/会话/气泡，进程内 gate 不可修（另行跟踪）。修复：新增 lib `stop_notice.rs::StopNoticeGate`（纯、Mac 可测）——`stop(had_session, message)` 仅当确有会话被拆且 message 非空且同 epoch 内未弹过相同消息才弹；`session_started()` 在新会话创建时重新武装（重复同故障的下一次听写仍弹）；`cancel_session` 改收 gate 参数、以 `had_session` 决策，12 调用点机械加参；6 新单测（真停弹/同 epoch 重复只弹一次/新会话重武装/空闲连点不弹/空消息不弹/异消息同 epoch 弹）。门禁：`-p ld-windows` 34/34（lib 26 + bin 8）、workspace 306/306、fmt 全绿、windows-msvc 交叉 check 0 错误。缺复现信息（用户机实例数、气泡时机=右键时还是听写结束时）已列明待补 |
| Mac (W1) | 托盘菜单第 2 轮复核：像素审计推翻「缺设置」前提 + `tray_profile_tag` 实例标识诊断 | W1 | 复核完成（待 W3 点击验收） | 核对：D3 树三文件哈希与 worktree 全等（win32.rs ae9991…、tray_menu.rs 762e60…、lib.rs 9f9ce614…）；gate2 exe 20:53 构建晚于 20:22/20:27 同步；PID 100996 CreationDate 20:56:36 晚于 exe mtime → 运行镜像即新源码；gate2\release 内 ld-settings.exe 在位。像素审计：W3 全部 7 张菜单截图（02@20:16 首 release、10@20:56、20/21@21:00、30/31@21:01、32@21:04、34@21:05）均显示四项+分隔线且含「设置」、顺序与规格一致（20=21=31 字节全等 156,995B）；首 release 截图亦为四项 → 「缺设置」无像素支撑，分歧在观测/枚举侧。实例审计：3 个 ld-windows.exe 在跑（274156@20:07、288060@20:13 = canonical-gate；100996@20:56 = gate2）→ 3 个托盘图标，易混淆。产品侧最小诊断补充：`tray_menu::tray_profile_tag`（纯函数，识别 cargo `target/<profile>/{debug,release}` 布局取 profile 名）+ `win32::tray_tip` 在创建与 set_status 拼接「LocalDictation · <状态> · <profile>」提示，测试者可悬停识别实例；2 新单测。门禁：`-p ld-windows` 28/28（lib 20 + bin 8）、workspace 300/300、fmt 全绿、windows-msvc 交叉 check 0 错误。结论：菜单链源码/构建/运行时一致，无产品缺陷可解释「缺项」；下一验收步骤应为点击「设置」→ 设置窗打开（ld-settings.exe 已旁置）；建议验收前清掉两个旧 canonical-gate 实例 |
| P3 个性化迁移 + CPUI | W1/W2 分工另定 | P2 复核 + P3 core | 未开始 | 设计文档第 5 节；CPUI 集成等 P2+core 完成 |
| P4 发布、测量与回滚 | 待定 | P3 | 未开始 | 设计文档第 7–8 节 |

## 3. 自动接续规则

1. 每完成一项并自测（`cargo fmt` + 相关 cargo tests）后，**立即领取自己负责且依赖已满足的下一项**，不等 Lead 再派。
2. 被阻塞时改做可并行的复核/测试（复核已完成节点、补验收矩阵证据、补单测），不停等。
3. W2 只给实现证据（文件 + 测试输出）；路线图与验收矩阵仅 W1 修改。
4. 每个节点状态变化同步更新本文档表格与 Mermaid 图，并在给 Lead 的报告中注明。
5. 验收矩阵中「单测通过」只证明纯逻辑，真机条目必须拿到 Windows 人工/真机证据才可标完成。

## 4. 当前快照（2026-12-08，含审查修订）

- P1 完成并归档；热键状态机 38 项通过；MOUSE5 钩子退出竞态修复后 Windows 原生 6/6 通过。
- 定稿安全门完成纯逻辑实现：`allow_commit` + `confirm_own_write`（ASR 自写推进 baseline，用户漂移仍拒绝）；guard 不可 Clone（同一 session 不会派生多个可提交副本）；Windows 主循环集成待 W2。
- W2（2026-12-08 报告，最新快照 supersedes 此前快照）：`main.rs` + SafeEditTarget/CommitGuard 接线、tray/recording icon 代码已就位；**标准 Edit 初始选区支持完成；最新 Windows shared snapshot：`cargo fmt --check`、workspace 180/180（core 153、parity 1、replay 4、hook 6、app 15 passed/1 ignored）、两个 release build、真实模型 worker 流式 partial/final 定向测试、2 秒音频采集 smoke 全部通过**；整条真实 MOUSE5→麦克风→ASR→前台输入框：**2026-12-08 交互桌面证据（Tester，supersedes SSH-only 快照）**——Session 1 运行 `installed_mouse_hook_intercepts_native_mouse5_down_and_up` 通过（WH_MOUSE_LL 收到并拦截 SendInput MOUSE5 down/up，exit 0），Chrome/Edge 实际导航仍未验；音频 smoke 95520 输入帧通过；**托盘在图标初始化处阻塞（高置信候选序列化错误，待 W2 修复）**：Rust app 在 tray 初始化前因 `CreateIconFromResourceEx` error 0 退出、`Shell_NotifyIconW` 未执行；源码对照候选缺陷：Python `tray_visual.py` BITMAPINFOHEADER `<IIIHHIIIIII>` = 40 bytes，Rust `create_mic_icon` 11 项全写 u32 生成 44-byte header（planes/bitcount 宽度错误）；C probe 1813 不证明系统级故障（NULL module 搜当前测试 EXE 缺资源时 1813 是正常结果），DIB/CreateIconIndirect 可用不构成反证，GameViewer 虚拟显示因果未验证（A/B 需 UAC，用户取消）；**系统根因未证实**；**完整 P2 主链路仍在图标初始化处阻塞**，待 W2 修复 + Windows HICON smoke 后重测（不更改虚拟显示设置、不注销、不重启，P2 不标完成）；W2 的 1 个 ignored 测试为交互环境限制所致；selection 平台半部（read_selection）按用户决定降 backlog。P2 主流程不标完成（自动主组件已验证；交互桌面 hook 项通过；主链路被图标资源阻塞）。选区接线主链路 review（W1，2026-12-08）：初始选区在 open 时捕获并校验（start≤end≤len），首次写入替换初始选区、后续仅替换本会话预览；空首结果不发输入、保留原选区（与 Python suffix-only delta 一致）；guard arm→allow_commit→confirm_own_write 全链接线，漂移检测升版本；UTF-16 单元安全（≤64K-1、单次≤4096、控制字符拒绝）；密码/只读在读取前拒绝；未见阻塞主链路问题，真实前台 SendInput/UIPI 仍为人工项。
- W1（本工作树）：P3 core 移植与 P2 并行——letters/numbers（5000 差分）、phonetic（1512 差分）、stability/typing_delta/selection（144 差分）、smart_correct/finalize（47 差分）、error_classify（138 差分）均完成；**lexicon SQLite 持久层完成**（`lexicon_store.rs`，schema v3 逐字移植，全量 CRUD，20-op 差分全等）；**utterances SQLite 持久层完成**（`utterance_store.rs`，单表 22 列 + 2 索引逐字移植，save/get/list/label/delete/attach/stats/音频裁剪全部移植，`encode_wav_bytes` RIFF 封装，5 单测 + 20-op Python 差分全等——表 dump/音频文件集/stats 均全等，含 Windows 反斜杠路径归一化修复）；差分样本总计 6983 条全绿（formatting 3000 + letters 2000 + phonetic 1512 + core-diff 329 + smart-correct 47 + lexicon 20 + utterances 20 + lexicon-editor 55），另有 workbench HTML 逐字节差分；P3 core 纯数据/持久层节点全部完成；**corpus_workbench_html 完成**（`corpus_workbench.rs`，静态 HTML 逐字节移植，2 单测：结构 + 与 CPython 输出逐字节差分）；Mac `cargo test --workspace` 192/192，**Windows 原生 bb_wj 复验 201/201 全绿（另 1 项 ignored，W2 交互环境限制）**，`cargo fmt --all -- --check` 干净；**CPUI 设置窗最小垂直切片完成**（`apps/ld-settings`：cpui 0.1.4，统一窗口 + 侧栏 + 个人词库列表/搜索/新增/编辑/删除，复用 `lexicon_store`；新移植 `lexicon_editor.rs` 纯编辑器逻辑，55 条 Python 差分全等；4 单测含离屏两帧冒烟；Mac workspace 197/197、Windows 原生 210/210 全绿（另 1 ignored）；GUI 在 Windows SSH 会话启动驻留 31 MB 内存；交互桌面验收项待人工）；**设置窗导入/导出页完成**（复用 export_bundle/import_bundle 现有格式与合并语义，CPUI 原生文件对话框，导入前摘要 + 默认合并 + 显式替换复选框，不静默覆盖；8 单测 + 2 跨语言互操作测试；GUI 驻留 23.5 MB）；**旧配置迁移 + learning_enabled 控件完成**（config_migration.rs 逐字移植 + 13 单测 + 5 例 Python 差分；settings_write.rs 7 单测；设置窗首开检测 + 迁移按钮 + 学习开关即改即存；GUI 驻留 23.8 MB）；**离线运行时 core 接口完成**（runtime_profile.rs：session_terms_for_app + format + finalize Profile 组装 + RollingContext/scene_hint；10 单测 + 24 例 Python 差分全等）；**离线纠错候选层完成**（suggestions_with_scores：三档语义 + 可解释 reason/score；6 单测 + 13 例 Python 差分全等）；**F9 纠错选择离线反馈 API 完成**（edit_learning 移植：仅改这次/改这次并记住 + 观察式编辑晋升门槛；10 单测 + 46 例 Python 差分全等；Mac 263/263、Windows 我负责包全绿）；**model_path 纯路径解析完成**（release 模型目录查找与 cwd 无关、有限祖先覆盖；10 单测全过；待 W2 集成）；**设置窗试句预览完成**（共享 settings_read + 只读 finalize 预览卡片；15 新测试；288/288）；**缩写分支完成**（save_entry 缩写移植 + CPython 实测共享词条 CAS 分歧照实移植 + 设置窗复选框；63 op 差分；294→含下项）；**托盘菜单回归修复完成**（lib tray_menu 纯规格 + win32 消费 + 4 Mac 回归测试；workspace 298/298、windows-msvc 交叉 check 0 错误；待 Dev3 从当前源码重建 + W3 复验）。按 Lead steer 暂停新功能，等 Windows gate 与 W3 UI 验收。

## 4.5 当前快照（2026-12-09，gate18 证据校准）

- **gate18 实况**：Debug Windows 门禁 374 passed / 0 failed / 2 ignored；W3 以 CLI（`--test-recording-start/stop`）+ VB-CABLE + 标准 Edit 测试靶完成 0/1/2.wav 三个完整会话，均正常 session end，1460 未复现（有界传输重试包生效）。样本 0/1 与源 WAV Mac 参考一致；样本 2 两处词差异在 Mac 以同一捕获 WAV + no-hotword 重放复现 ⇒ 输入波形/ASR 差异，不指向产品代码。
- **2026-12-08「托盘图标初始化阻塞」标记为已解除（superseded）**：gate16/17/18 进程完整运行、会话正常结束；历史根因候选记录保留。
- **进度双口径（范围不同，不可混用）**：
  - **实现节点完成率 57/61（93%）**。范围=第 2 节节点表全部 61 行（含 2026-12-09 新增的恢复推进、纠错条、学习暂停门控、大词库虚拟列表、gate21、gate22、纠错夹具入口、apply 次序修复、焦点恢复、EM_REPLACESEL、能力分层十一行）；gate28 冻结快照=978a23f（含快照完整性提交：补录此前未跟踪的产品源文件/测试/文档）；gate31 待跑（缺口收口+候选 3）；Windows 真机/交互验收率待 W3 的 gate22 纠错条与设置页验收证据后更新；计为完成=实现落地且 Mac/Windows 自动化门禁绿（含「实现完成」「实现已有且活体工作」「复核完成」）；未完成 4 行=CPAL 音频真机拔插（进行中）、P2 复核（gate18 后待重评）、P3 个性化迁移+CPUI 伞行（其子节点多数已单独完成）、P4 发布。
  - **Windows 真机/交互验收率 5/30（17%）**。范围=`rust-p2-acceptance.md` 30 条矩阵；仅计具备 Windows 真机或交互桌面证据（人工或交互桌面自动化）者：浏览器后退 hook 拦截（交互桌面）、实时链路（gate18 CLI+VB-CABLE+Edit 活体）、选区（活体+自动集成）、状态机（活体日志）、音频采集（活体）。纯单测 ✅ 项（状态机语义、模型目录缺失、回调不阻塞等）只计入实现口径，不计入本率；CLI TriggerDown 不等同物理热键验收。
- **仍缺实现（在范围内）**：无——大词库虚拟列表与编辑卡实时校验已完成（`lexicon_list.rs` + 设置窗接线，2026-12-09）；剩余为真机/交互验收项与 P2 边角。已补齐：learning_enabled 运行时门控与 `learn_from_post_voice_edit`/`touch_matched_hotwords` 接线（提交 f1d85e0 及后续门控修正：watch 仅在学习开启且 ≤512 字时 arm，touch 在 FinalAccepted 后计数入日志）；F9/纠错候选 UI 连接（`crates/ld-core/src/correction_protocol.rs` 纯协议 + `ld-settings --correction` cpui 纠错条 + 主进程 apply/remember/suggest 接线，提交 7cb401b）；utterance 奇数长度 PCM 运行时校验（f1d85e0）。
- **W3/用户手验清单**：物理 MOUSE5 按住/松开与物理麦克风、设置窗交互（IME 组合/候选窗/键盘导航/DPI/滚动/内存）、托盘点击行为（用户自验）、UIPI/密码框/浏览器导航等矩阵 ⬜ 项。
- **用户暂缓范围维持（2026-12-08 口径，部分已被 P0 取代）**：~~不扩 RichEdit/浏览器自绘输入框~~（**superseded by 第 6 节 P0 核心能力口径，2026-12-09**：RichEdit/浏览器自绘/现代客户端输入框进入 P0 验收范围；历史标识保留）；不加 smart_correct HTTP 客户端；托盘点击/菜单项行为不自动化；不做 Release 发布/打包；`--open-settings` 单实例窗口复用保持 backlog。
- **P0 核心能力口径（2026-12-09 新增，详见第 6 节）**：「Windows 尽可能支持所有可编辑输入框的听写输入」为最核心能力与 P0 验收目标。核心指标=听写正确写入目标输入框。三条独立证据通道分别记录：A 合成插入（需目标实际正文）、B 真实麦克风/ASR 端到端（实际正文）、C 可验证替换/纠错（全文与确认记录）。**基础插入验证分母 10，已验证 2（20%）**；纠错 C 通道：多行 Edit 已验证、Store Notepad 待 gate47 最终证据；B 通道 0/10。**原 93%（57/61）为实现节点移植口径，不代表新范围**（见第 6 节说明），不作为新总体完成率。

## 5. 优先级 Backlog（P0 主流程 / P1 重要功能 / P2 兼容性边角）

- **P0（阻塞主链路）**：物理 MOUSE5/麦克风真机完整链路验收；P2 矩阵 17 条 ⬜ 真机执行（gate18 已覆盖 5 条交互证据、2 条单测口径）；设置窗交互桌面验收（中文 IME 组合与候选窗、键盘导航、100%/150%/200% DPI、列表滚动、反复开关后内存无单调上涨）。
- **未来可选节点 / 待讨论（用户决定 2026-12-08，现在不实现）**：① Windows 离线首版只支持标准 Edit 输入框——`read_selection` 的 UIA/剪贴板平台扩展（win32/clipboard/subprocess）与浏览器自绘输入框支持降为后续 backlog，标准 Edit 选区路径维持首版范围；② smart_correct 默认 HTTP 客户端（Gemini/OpenAI/Wikipedia/Ollama）暂缓——离线首版只保留现有可注入接口，家庭内网版以后另行决定。③ **低优先级 backlog（gate12 观察，2026-12-09，现不实现）**：`ld-windows.exe --open-settings` 重复调用会再创建一个 `ld-settings` 窗口/进程（W3 记录为非阻塞观察项）；单实例聚焦/窗口复用留待以后决定，当前每次调用独立 spawn 属预期行为。
- **P1（重要功能）**：托盘人工验收（用户自验）；物理 MOUSE5 交互桌面复测与 W2 的 ignored 测试；UIPI/密码框/IME 组合等矩阵人工项；设置窗后续节点：大词库虚拟列表、编辑卡实时校验（**唯一仍缺实现的在范围节点**）；学习接线与 F9/纠错条 UI 连接已完成（f1d85e0、7cb401b），纠错条待 D3 重建 + W3 交互验收（按住说话→定稿后若命中高置信近音词应弹出纠错条）；缩写分支、试句预览、导入/导出页、配置迁移、learning_enabled 控件/持久化已完成。
- **P2（兼容性/边角，记录不阻塞）**：jieba 未移植（extract_context_tokens 回退）；phonetic 词组多音字消歧未移植；NFKC 在 phonetic 中为近似实现（error_classify 用精确 NFKC）；casefold≈to_lowercase；Python dict/set 迭代序≈BTreeMap 序；find_longest_match 的 j2len 携带问题已收口（2026-12-09）：当前 CPython 的 j2len 为每调用局部变量，旧移植误做跨调用携带，在 "abba" vs "aaaababa" 上产出 size-4 假块；改为每调用局部后与 CPython 及暴力 LCS 差分一致，并新增边界不变量 + 暴力对照两测试；pron_index 同音键下替换值顺序受 dict 迭代序影响（已按序无关比对，键集合差分一致）；rare-Han 无 pypinyin 条目时 initial/final 回退为 ("") 而 Python 回退为字符本身（边缘，待差分确认）；Python `sqlite3 timeout=0.5` 忙等待未复刻（rusqlite 默认忙超时，单写者场景影响极小）；edit_term 的 entries aliases_json 解析在 Python 为硬失败、Rust 为容错回退（边缘）；utterance save_utterance 奇数长度 PCM 在 Python 报 ValueError("PCM16LE requires whole samples.")、Rust 仅 debug_assert（release 静默写入，边缘，待 IO 节点补运行时校验）；utterance_stats by_status Python 为 dict、Rust 为保序 Vec（差分已按 pair 序列比对一致）；设置窗文件对话框在交互桌面的实际行为（默认目录/过滤器显示/Unavailable 回退路径）待人工验证；`import_bundle` 只经 corrections 重建词条，无纠正规则的独立热词条不过 export→import round-trip（Python 合同，已在测试注释记录）；导出 JSON 为 serde pretty 格式（Python json.load 兼容，已验证），与 Python json.dumps 缩进风格不同（格式合同为 JSON 语义而非字节）。config_migration：清空 [corrections] 时，toml_edit 删键会带走键上附着的注释，Python tomlkit 保留（键/语义全等，仅注释保全差异，差分测试带语义回退）；hotwords 键缺失时 tomlkit 追加到文档尾、toml_edit 插入根键区末尾（语义等）。settings_write：Python `save_boolean_setting` 允许集为 {join_spaced_uppercase, recording_indicator}，无 learning_enabled 写路径（用户手工编辑 TOML）；Rust 侧扩展允许集以支持设置窗控件，写机制不变。
## 6. P0 核心能力：Windows 支持所有可编辑输入框的听写输入（2026-12-09 新增）

**目标与核心指标**：听写正确写入目标输入框。分别记录、互不替代：

- **A 合成插入**：CLI 合成正文注入目标，需目标**实际正文**读回/截图证明。
- **B 真实麦克风/ASR 端到端**：物理麦克风→ASR→前台输入框，实际正文证明。
- **C 可验证替换/纠错**：纠错条 apply/remember，全文精确读回 + 隔离库确认记录。

Notepad 的纠错阻塞（gate38–47 线）**不阻塞**其他输入框的 A/B 基础输入验证。

### 6.1 代表性矩阵（分母 10；安全拒绝单列不宽放）

| # | 目标 | A 合成插入（实际正文） | B 真实 ASR 端到端（实际正文） | C 可验证替换/纠错（全文+确认） |
|---|------|----------------------|------------------------------|-------------------------------|
| 1 | Win32 Edit 多行（LDEditHarness） | 已验证（W3 全文截图 g39/g41/g43/g46） | 未测 | 已验证（g41/g43/g46 全文+confirm+关条） |
| 2 | Win32 Edit 单行（传统 Notepad/搜索框类） | 未测 | 未测 | 未测 |
| 3 | RichEdit / Store Notepad | 已验证（g40–g47 注入全文截图/读回） | 未测 | gate47 实测：route=TextPatternSpan 但选区读回不符、未替换无确认；gate48 包待复测 |
| 4 | Explorer 地址栏 | 注入日志+画面变化、未逐字核证=未验证 | 未测 | 未测 |
| 5 | 浏览器地址栏（Edge omnibox） | 已验证（g48：UIA 值精确「不然是记下来，」+Escape 恢复无导航） | 未测 | 未测 |
| 6 | 网页 input | 仅日志、未验实文 | 未测 | 未测 |
| 7 | 网页 textarea | 能力未判定（g48：UIA 点击未真实聚焦，fixture 写进同窗 omnibox） | 未测 | 未测 |
| 8 | contenteditable | 仅日志、未验实文 | 未测 | 未测 |
| 9 | 现代编辑器（VS Code 类） | 未测 | 未测 | 未测 |
| 10 | Electron 客户端输入框 | 未测 | 未测 | 未测 |

**安全拒绝单列（不宽放安全门）**：密码框、只读文档、无前台/失焦、自有窗口。拒绝判定为单元+日志口径已验证；真机复测（密码框/只读）待排期。

**已验证数量/分母**：A 通道 3/10（30%，gate48 登记：多行 Edit+Store Notepad+Edge omnibox）；C 通道 1 已验证 + 1 待证据；B 通道 0/10。确有不支持：暂无（尚无目标被证明确不支持；Explorer/Edge/HTML 为未验实文而非确不支持）。

### 6.2 为什么原 93% 不代表新范围

93%（57/61）= 第 2 节实现节点移植口径（Python→Rust 模块移植+门禁绿），分母是**实现节点**；新 P0 范围的分母是**输入目标×证据通道**（10×3），衡量的是机上实际写入。两者不可混用：移植全绿不等于任一目标上写入被正文证明。93% 保留为历史口径，不作新总体完成率。

### 6.3 gate47 W3 终态登记（2026-12-09）

Store Notepad 实拍与 UIA 再证合成插入正文「不然是记下来，」；arm bound、Unique、
focus precheck=true、anchor=Proceed、route=TextPatternSpan，但**选区读回与错文不符**：
未替换、无确认、原文不变（%TEMP%\g47-round-seg.txt、g47-notepad-injected/after.png）。
W3 源码建议已采纳两项：ResolveOutcome 的 distinct_count 在 pop 前取值（现场 raw=2
distinct=0 却放行）；选区不符诊断记 expected_len/observed_len（长度/偏移口径，不记正文、
不弱化校验）。锚定改读**已解析元素自身文档**（同元素证据）。gate48 包待复测。

### 6.4 gate48 §6.4 登记与 fixture 验收边界（2026-12-09）

Edge omnibox 已验证（A 通道 3/10）；Explorer 保留未验证；textarea 能力未判定（点击未
真实聚焦、fixture 误写同窗 omnibox）。**fixture 验收边界（gate49）**：合成夹具在进程内
注入前比对真正焦点的可验证元素标识（UIA AutomationId；网页控件暴露 DOM id），身份不符
或不可核验即写前拒绝（`diag fixture child focus:`）；Chrome 顶层 class/PID 不能区分
omnibox 与网页字段。**正常生产听写继续遵循用户实际焦点**，安全门不宽放。离线测试页
`tests/fixtures/input-targets.html`：独立 input/textarea/contenteditable（id
ld-input-1/ld-textarea-1/ld-ce-1）+ 页内焦点/值状态条，可可靠观察真实焦点与值。
回归：纯 `child_focus_verdict`（omnibox 焦点时期望网页字段=Mismatch；无期望=Skip）。

### 6.5 gate49 W3 终态登记与 gate51 归属证明（2026-12-09）

本地测试页 input/textarea/contenteditable 页内 focus= 证实真实 DOM 焦点，但三次
`expected_present=true actual_present=false verdict=Mismatch` 写前拒绝：字段与 omnibox
无变化、无错写、零实例。A 仍 3/10；三项网页基础插入未进入，**不从安全拒绝推断产品不能写**。
W3 源码核对：服务端 corr 协议已有第三 automation_id，官方 CLI 当时只带 PID/class
（gate50 已补 `--test-fixture-focus-id` 与 wire 第三 token；W3 该轮用同名管道按协议
发送完整字段）。gate51：`focus_probe` 无文本诊断区分 COM/焦点元素返回/native handle=0/
归属（根祖先匹配**或子树相等证明**，Chromium 跨进程提供者可能 handle=0 或非本窗子 HWND）/
AutomationId 属性；归属经根祖先或子树 RuntimeId 相等证明后才取 AutomationId；不可核验仍
写前拒绝；不从树中按 ID 找到元素视作焦点，不靠页面 focus 状态替代进程内安全门。离线页
随 debug 包 `fixtures\input-targets.html` 交付。

### 6.6 gate51 W3 证据登记与 gate53 向上归属（2026-12-09）

textarea 页面真实聚焦；产品 probe：`com=true focused_present=true handle_is_zero=true
handle_root_match=false subtree_match=false automation_id_present=true control_type=50004`，
写前拒绝。源码审查结论：子树归属失败属**视图+方向**共因（自顶向下 control-view 子树遍历，
深度 6/预算 3000 对 Chromium DOM 不足），API 错误与真不匹配当时不可区分。gate53 改为
**自真实 focused 元素经 RawViewWalker 向上**：任一祖先的 native handle 根==目标窗口即证明
归属；RawViewWalker 含全部节点绕开 control-view 视图问题；向上遍历天然避开深度预算；API
失败/预算耗尽/真不匹配在 probe 中可区分（后续行记录 steps/exhausted）。不可验证仍不写；
不按 ID 找任意元素、不盲加预算。`id_matches_expected` 布尔入 child focus 行（不记文本）。
另登记：native 多行 Edit 回归可见正确；Explorer 前后图完全相同⇒未验证，edit-messages 标签
不当内容确认；VS Code 空白临时文件被 Release Notes 抢占未发输入；Electron 无独立实例；
A 仍 3/10。harness 增 `--single-line` 可选模式（默认多行保留）。

### 6.7 gate53 W3 实测登记与 gate54 护栏端到端（2026-12-09）

A=7/10 有正文证据：Edge 离线网页 input/textarea/contenteditable 各正确写入且其它字段/
omnibox 未被污染；单行 Edit 正确；原 3 项仍在。本轮证明实际插入与 UIA 向上归属
（subtree_match=true），但**没有证明 fixture 子控件安全门**：显式传 CLI pid/class/id，
服务端却 recv InsertFixture(None,None,None)，child expected_present=false verdict=Skip。
源码缺陷：客户端期望仅在 `CorrFixture` 分支构造且 `send_over` 仅对 CorrFixture 序列化，
InsertFixture 两路皆丢。gate54 修复：三种期望命令统一构造+`wire_payload` 统一序列化；
服务端 `parse_wire_line` 统一解析，格式错误响亮拒绝而非丢期望继续；
`parse_test_target_expectation_strict` 对显式提供的限制缺值/无效报错退出（不退化为无期望注入）；
新增 `--test-insert-dry`（wire `dry`）只读预检命令（完整 preflight+子焦点判定，不写入）；
端到端测试覆盖 CLI 参数→严格解析→wire→服务端解析→preflight 判定：正确 id 放行、
错误 id 拒绝、字段丢失显式 Skip、格式错误报错。
**DELIVERY 清单为 Team 侧 ZIP 旁车文件**（`LocalDictation-<gate>.DELIVERY.txt`，与 ZIP 同目录），
不在 staging 内；验收说明以此为准。VS Code 隔离新窗仍停 Welcome/Chat 未发输入；
独立 Electron 与 Explorer 仍无正文证据；A=7/10。

### 6.8 gate54 W3 专项终态与 B 通道预演文档（2026-12-09）

gate54 专项：官方参数正确透传；dry 正/错两例均不写；真实入口错 ID 明确 Mismatch 无修改；
正确 ID 仅 textarea 实际正文正确（%TEMP%\g54-round-seg.txt 34 行 + g54-step*.png，零实例）。
A 保持 7/10：本轮补 fixture 安全门证据，不新增覆盖项。W3 下轮先补 Explorer / VS Code /
可用的独立 Electron，不为这些目标先开新包。B 通道预演：`docs/virtual-mic-acceptance.md`
给出路线 V（VB-CABLE 受控基准，MANIFEST 期望转写）与路线 M（物理麦克风，无固定基准、
人工目检）的最短步骤与判据；应用采集=系统默认录音设备（无选择 UI），路线切换靠改默认。

### 6.9 gate54 剩余短轮登记与针对性启用排期（2026-12-09）

gate54b 短轮：Explorer 点击后仍面包屑、dry 只见 Window 50032、无可读文本、未发 insert；
VS Code 文件标签已选中但文件 Edit 报不可访问且 bounds 0、未写；独立 Electron 无实例。
A 仍 7/10。W3 下一小轮只做针对性启用真 editable 态：Explorer 明确聚焦编辑地址栏
（Ctrl+L / Alt+D 进入编辑态而非点面包屑）；VS Code 隔离 profile 按页面提示开
screen reader optimized mode 后再验文件 Edit；沿用 gate54 包，不建新包。
B 通道证据分列（路线 V 受控音频**不要求人在场**；路线 M 才要求）：实际识别全文与
MANIFEST 基准逐字对照，差异原文记录不静默接受（见 docs/virtual-mic-acceptance.md）。

### 6.10 gate54c 登记（A=9/10）与采录设备隔离评估（2026-12-09）

gate54c：Explorer **Alt+D 真正编辑态**后 UIA TextBox 精确读回、未导航；Escape 未恢复且
仅留在专用 Temp 测试窗（%TEMP%\g54c-round-seg.txt + 截图）。VS Code 隔离 profile
`editor.accessibilitySupport=on` 后编辑区精确写入确认，未保存、磁盘 0 字节。独立
Electron 无实例未测。**A=9/10**（10/10 缺独立 Electron 正文）。
下一轮 W3 只读核 VB-CABLE 实际默认输入/输出；不匹配**不改全局路由**。
Mac 评估（不新构建）：现状采集设备仅 `cpal::default_host().default_input_device()`
（audio.rs:187），无按应用/进程选择；cpal 支持 `host.devices()` 枚举+按名选取，进程内
最小改动为 env 设备名覆盖（如 `LD_CAPTURE_DEVICE=`，仅影响本进程，不动全局默认）；
Windows 11 另有按应用输入设置但属系统级每应用路由、影响同名应用其它实例；VB-CABLE 当
全局默认只在测试窗期间改回属全局路由改动（本轮避免）。结论：**现有代码无按进程隔离**，
评估期不构建；env 覆盖为未来最小候选，待 Lead 排期。B 证据继续分列：受控 WAV（路线 V）
与物理麦克风（路线 M）分别记录，首条路线 V 证据待只读核后登记。

### 6.11 gate54r B 路线 V 首轮分流与 gate55 采录设备诊断（2026-12-09）

gate54r：0.wav 正式 start/stop 经 VB-CABLE；dry/child Proceed；**实际完整正文空**；
worker 44100Hz 双声道 1920 packets；capture closed samples=308992；session end 正常无 1460；
未重试、零实例、音频默认未改。Mac 只读分流结论：
- 捕获处于**重采样后**阶段（16 kHz mono，618028B=44+308992×2，19.31s 与 elapsed 一致）；
- 波形**缺言语**：仅首 1s 内有 burst（peak 8373；>−50dBFS 仅 916/308992 帧），其余 18.3s 数字全零；
- 同模型/参数离线解码（ld-replay）：原始 0.wav → 完整转写（14 partials）；本次 capture →
  **空 final、0 partials**；capture SHA `9A1F43F9…7BE49` 与 W3 报告一致；
- 故失败阶段在**音频送达捕获端点**（路由/播放器写入端点），非 ASR、非 commit 接线：
  空 final 被正确传播（空提交、无 1460、session end 正常）；synthetic 夹具绕开音频故不受影响。
- 播放器脚本显式 waveOut→"CABLE Input"；捕获端点名称当前构建不记录 ⇒ 下一包补
  `diag capture device:`（显式覆盖/默认+设备名）与 `LD_CAPTURE_DEVICE` 进程内覆盖（找不到响亮报错）。
- **A=9/10 登记；B 仅此代表目标未通过；物理麦克风未测。** B 证据分列：受控 WAV 与物理麦分别记录。
- Windows 交付文档随包说明：包内 README.txt + SHA256SUMS + Team 侧 DELIVERY 清单钉 HEAD/SHA；
  docs 不随包，按 DELIVERY 的 head 在仓库 checkout `docs/` 对应读取（ld-package.ps1 README 增说明）。

### 6.12 gate55 W3 终态与 B 路线 V 第二轮排期（2026-12-09）

gate55：独立 WinMM VB-CABLE 波形验证完整（g55-cable-loopback.wav SHA
`E31D731145C815D616250F65DC0286B10EA4483DC64C56D37313BB20816FD3C9`，源/捕获 RMS
1642.82/1619 ⇒ 虚拟声卡路由本身完整）；产品未开录：短名 `CABLE Output` 精确匹配失败
（真实设备名非该短名）且正式 start 瞬间终端抢前台。**B 仍无正文证据**；两端默认 GUID
仍对应 VB-CABLE，路由未改，零实例。
排期（沿用现有 gate55 包，不为该失败新构建、不改包含匹配、保持精确选端）：
1. 先只读取得 cpal 默认输入设备的**完整精确名**（loopback.log/设备枚举旁证），
   以完整名设 `LD_CAPTURE_DEVICE`；或沿用已核默认端点并记录产品实际端点行对照。
2. 播放器准备在先（READY 后再发 start），发 start 瞬间核目标焦点未被终端抢占。
3. 若下一轮仍有明确产品缺口再集中处理（一轮一缺口）。

### 6.13 gate55b 正文缺陷登记与 gate56 预览替换策略（2026-12-09）

gate55b：受控 0.wav 经默认 CABLE Output 播放全 0、PLAYED_OK 160850 帧；产品捕获 16k mono
408192 帧/25.512s peak10526；正常 session end；目标全程 Edge textarea。**正文缺陷**：每次
预览更新把累积 partial 全文重复追加（昨/昨天/…/整句再追加一次）；`to morrow` 差异。
Mac 只读分流：同模型离线解码本次捕获（SHA `4F6F55C5…3D53` 先核）→ final 含 to morrow、
17 partials ⇒ 事件为正常累积快照，差异属识别侧（无证据不改识别）；追加缺陷在 commit 侧：
web 目标不应 window selection 消息，set_selection/snapshot 核对失败后 delete=false ⇒ 光标处
追加累积快照。
gate56 修复（原则：只更新自身可证明的预览片段；部分重叠/回改/final 正确处理；不可安全替换
则一次定稿写入；已写入且不可确认不整篇补写；保留原文/焦点漂移保护/纠错护栏）：
- `preview_write_policy(written_empty, replaceable, is_final)`：FirstWrite/ReplaceSpan/Defer/
  SingleFinal 四态纯函数 + 回归测试（空起步、连续累积快照、中途改词、final 不重复、非空原文保留）。
- 不可证明跨度时 UIA TextPattern 选区证明（select_document_span+选区文本==自身片段）作为
  web 目标替换通道；证明失败标记 preview_unreplaceable：partial 延写（Defer），final 一次
  定稿写入（SingleFinal：再证一次，不证则光标处单次追加，不整篇补写）。
- `diag preview policy:` 与延写/单次写入日志行；idle flush 传 is_final=false。
**B 分列：链路通（捕获含言语、识别出非空 final）、正文正确性失败（gate55b 追加缺陷，gate56
修）、物理未测。A 仍 9/10。** W3 只复测该真实音频代表目标。

### 6.14 gate56 核验缺口与 gate57 写入序列证明（2026-12-09）

Lead 核验要求：gate56 的 SingleFinal 在"已有可见预览+证明丢失"时仍会光标处单次追加整段
final ⇒ 重复且 caret 不确定。对照调用路径确认缺口属实（FirstWrite 已写 → 证明失败追加该
partial → 后续 partial Defer → final SingleFinal 追加 ⇒ 正文=预览+partial+final 重复）。
gate57 修复（一包合并）：
- 纯函数 `preview_write_step(advance_replaceable, visible_written, is_final, proof)`：
  不可预证替换能力的目标**首个 partial 起仅产品内部显示**、final 一次写入；已有可见预览时
  final 仅在同元素自有片段原位置证明下替换；证明丢失 ⇒ **响亮拒绝**（不追加、不误删）；
  partial 证明丢失 ⇒ 延写。
- `own_span_start`：arm 快照优先，否则观察文档中**唯一**出现定位（歧义=不可证）；
  `proof_own_span`：UIA 选区证明优先、window selection 消息次之。
- 回归测试覆盖**实际写入序列**（首条预览已写→证明丢失→多 partial→final）断言零重复零
  意外改写；另覆盖 advance 不可证目标 final 仅一次、改词替换与非空原文保留。
- `diag preview step:` 日志取代 policy 行。415/415。

### 6.15 gate57 B 实测登记与 gate58 内部预览+定稿上下文门（2026-12-09）

gate57 W3：Edge textarea 正确持焦、VB-CABLE 播放完整、捕获有言语（capture SHA
`F005E317…ACCFDA`）；日志 127 行：WriteFirst→Defer×15 span unproven→RefuseUnproven；
实际仅「昨天」，无重复无误写、**无完整 final**；零实例。缺陷：web 路线首写外置后证明即丢失，
final 被拒 ⇒ 正文停在首 partial。
gate58 最小可交付修复：
- **演示制替换能力**：`advance_replaceable = document_readable`（native window-message 路线
  arm 时即应答选区读回=已实证可校验预览能力，保留）；**TextPattern 存在不资格化路线**；
  web/keyboard-only 无消息应答 ⇒ 首 partial 起预览留产品内部、final 一次写。
- **定稿上下文门** `final_context_verdict(identity_stable, initial_document,
  observed_document, initial_selection, observed_selection)`：final 写前核同一目标、
  可验证文档/选区与 arm 初始上下文一致；非空原文、用户选中原文、焦点移动、文档不可读 ⇒
  响亮拒绝（不写）；不用全局焦点或任意文本出现位置放行。`own_span_start` 改在**钉住元素
  自有文档**内唯一出现定位。
- 回归：15 条累积 partial 零外部写、完成仅 1 次 final、非空前后缀保留、失焦/原文变化/
  选区变化/文档不可读零写入；gate57 不重复保证复核不变（417/417）。
- 现场 span unproven 列为**独立实时预览能力调查**，不再阻塞核心 B 网页定稿上屏。
- B 分列：上屏完整性（gate58 后待 W3 复验）与 ASR 转写差异（to morrow 等）分列登记。

### 6.16 下一轮基础插入实测排期（不等全纠错支持）

W3 一轮基础插入矩阵（合成插入+实际正文证明），顺序：① 多行 Edit 回归；② 传统 Notepad 单行；③ 离线页 input/textarea/contenteditable（带期望 AutomationId）；④ Explorer 地址栏逐字核证；⑤ VS Code 类/Electron。Edge omnibox 已验证不再重跑错误用例直至子控件可确认。每目标：注入合成夹具→读回或截图精确全文→记日志行。纠错 C 通道证据随 gate47 包单独收口，不与 A/B 排期互相阻塞。

### 6.17 gate59 W3 真机终态登记：B 网页代表目标完整上屏（2026-12-09）

gate59（HEAD `4bbac33`）W3：空白 Edge textarea 经 VB-CABLE 播放受控 `0.wav` 真实 ASR，
15 条 partial 全部留在产品内、零外部写入（gate58「先写首 partial 再 RefuseUnproven」
缺陷已消除）；final 经同元素（RuntimeId 绑定）+同全文+同选区位置证明
`Allow same_element=true`，恰好一份全文上屏：
「昨天是 monday, today is 礼拜二， the day after to morrow 是星期三。」
- 与 MANIFEST 期望转写的差异单列、不计写入缺陷：`Monday→monday` 大小写、
  Monday 后 `，→,` 标点、「tomorrow→to morrow」拆词；正文完整、无重复、无截断。
- 证据：`%TEMP%\g59-round-seg.txt`、`g59-mid-target/textarea-after.png`；
  capture SHA-256 `404B5BF9F5120E1A3707493B2A4E91A79A7FFAF0B0D0E3217412456935B77034`；零实例。
- 物理麦克风（路线 M）未测；独立 Electron 未测（后续另验，不绑本轮）。
- A 通道：网页 input 独立回归通过，覆盖仍 9/10（不新增覆盖项）。
- W3 后续以 gate59 包做已有正文与换焦点小矩阵（同窗换字段、重复选区位置等），结果另行登记。

### 6.18 gate59 短轮登记：换焦点安全拒绝与已有正文追加观察（2026-12-09）

- 换焦点（同浏览器窗口另一空白字段）：`Refuse same_element=false`，两字段与地址栏
  均未写入，安全验收通过——同窗兄弟字段不再冒充原元素。
- 已有正文场景（`前缀AAA后缀BBB`）：只观察到原文后追加一份 final；原定中点没有
  可信 caret 证据，中点未测，不判错位产品缺陷、也不判通过。
- W3 将以 gate59 本地夹具副本补具可见 DOM 选区偏移的中点测试：不建新包、不改产品。
- 证据：`%TEMP%\g59s2-round-seg.txt`、`g59s2-switched/after.png`、`g59s-textarea-after.png`。
- 状态不变：A 9/10；B 空白网页受控音频完整上屏通过；物理麦克风与独立 Electron 未测。

### 6.19 gate59 中点终态登记：代表场景关闭（2026-12-09）

- 中点场景（已有正文网页目标）：DOM activeElement 与 `sel=5..5` 在 start 前和 stop 前
  均已证实，原文「前缀AAA后缀BBB」不变；写入序列
  Defer→WriteFirst→final context `Allow same_element=true`→session end。
- 最终文档精确为「前缀AAA昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三。后缀BBB」
  （`sel=59..59`、`len=64`）：确认恰好一份完整 final 插在前缀与后缀之间，不再是 §6.18 的
  「原文后追加」观察。§6.18「中点未测」至此关闭，本代表场景验证完成。
- 证据：`%TEMP%\g59mid-before.png`、`g59mid-before-stop.png`、`g59mid-after.png`、
  `g59mid-round-seg.txt`（105 行）；播放器成功，零实例。本轮无 LD_CAPTURE_WAV 独立录音
  落盘，不引用旧捕获冒充本轮证据。
- 与已过的空白网页完整上屏、同窗换字段安全拒绝同列登记；以上仅代表本网页代表目标，
  不扩为所有浏览器或物理录音通过。A 仍 9/10，B 空白网页受控音频完整上屏通过。

本代表场景收尾后的剩余验收（明确未关项，先不开新 gate）：
1. 独立 Electron：样本可用性未证——先取得可用独立实例（隔离 profile／真 editable 态）再测 A/B；
2. 真实听写（B 通道）扩大目标：其它浏览器／网页控件、Explorer 地址栏编辑态、VS Code 类编辑面等
   逐目标真机上屏（§6.16 基础矩阵剩余项）；
3. 物理麦克风（路线 M）：人在场念固定脚本 + 目检截图，未测；
4. Notepad 等目标的纠错（C 通道）：纠错替换与记忆的真机证据未在本轮覆盖。

### 6.20 gate59 B-V 扩代表终态登记：Store Notepad 通过、VS Code 有条件落点（2026-12-09）

- Store Notepad（新空白标签）：控件起始与途中均为空，`Allow` 同元素，一份完整 final
  落在可见正确位置，实际全文「昨天是 monday， today is 礼八二， the day after tomorrow 是星期三。」
  与 MANIFEST 对照分列：`Monday→monday` 大小写与句末标点为表层差异；`礼拜二→礼八二`
  是识别错词，不作表层格式归类。完整上屏与落点判通过，错词不归因于写入链路。
  证据：`%TEMP%\g59np-round-seg.txt`、`g59np-before/after.png`、
  `g59np-capture.wav` SHA-256 `74DB928E544D9111B98F03282160BFA18512E4F5868FFC430429B8F9E9960563`。
- VS Code（隔离 profile）：PowerShell UIA 确认文件 Edit，真实识别全文只追加一份到旧恢复前缀；
  初始化真空白未独立确认，进程沿用已存在 capture 路径故无本轮 WAV。仅登记有条件的编辑区
  落点证据，不算空白基线通过。证据：`%TEMP%\g59vs-before/after.png`、`g59vs-round-seg.txt`。
- 零实例收口，W3 不立即复测。复用经验已写入手册 `windows-edit-target-ui-playbook.md`：
  每目标用新临时文件并核编辑器内存全文（不只看磁盘 0 字节）；每目标独立进程、启动前设唯一
  不存在的 `LD_CAPTURE_WAV` 路径，运行中改调用方 env 不影响已启动进程。

### 6.21 gate59 VS Code 补测登记（2026-12-09）

- 补测（新 profile + 0 字节新文件）：已证明 `native-edit-context` 是文件编辑器。
- 但 ValuePattern/TextPattern 均读回单个换行（len=1），未开录；不能推定该换行是恢复内容，
  初始化字面空串仍未独立确认，不算空白基线通过。
- 独立 Electron：无安全样本，未测。
- 后续口径（沿用已有 gate，不为严格空串反复开轮）：以明确非空测试正文 + 核实光标位置 +
  精确全文判定落点。

### 6.22 gate60 交付：UIA End 端点移动方向修复（待 W3 真机纠错一次判定）

- 修复 gate41/43 两处 End 端点以 `+(len-end)` 前移钳位文末的符号错误：共享核心改为 End 按
  `end-len` 负数后移，Start/End 均须回 reported 实际移动量全额（不足即不可证、返回 None），
  纯逻辑计划/判定入 ld-core 并有回归测试（含 end<len、end==len、折叠 caret、越界/溢出拒绝）；
  选区文本与替换后读回校验不变，诊断统一 UTF-16 长度并记录坐标与实际移动量（不记正文）。
- 交付 HEAD `46f276e`，包 `LocalDictation-gate60-debug.zip` SHA-256
  `5046355c04e4200487ec65292f60bcb32f1a216f005dbb41255fa294bf293f71`；Mac 422 passed，Windows
  参数化门禁 FINAL_GREEN。
- 待 W3 以 gate60 一次真机 Notepad 纠错判定（同元素/anchor/route、选区读回、后读全文）；
  本节不预判通过。覆盖边界：纯测试不驱动 COM 提供者，`TextUnit_Character` 与 UTF-16 的等价性
  及 RichEdit 实际移动量符号约定待真机 diag（`diag uia select span` 的 moved_start/moved_end）证实。

### 6.23 gate60 W3 终态与 gate61 确定性 Apply 入口交付（2026-12-09）

- gate60 W3：Notepad 注入精确「不然是记下来，」、纠错条正常 offered，但 CPUI 窗口
  `LocalDictationP2Window` 无标准 UIA 子元素，OCR 坐标 SendInput 未观察到任何
  `diag corr action`（CUA STALE_SNAPSHOT），选区修复未到达、正文与隔离词库原样。
  该结果不登记为替换失败、选区修复无效或物理点击已坏——动作事件根本未进入产品。
- gate61：Debug 专用确定性入口 `--test-corr-apply`（无载荷谓词）：仅对已注册 pending 夹具
  转发预置首候选 `Apply{remember:false}`，进入与 UI 点击相同的请求/证明/读回/回复链；
  无活动夹具、重复、过期（条会话结束 liveness 清除）均响亮拒绝，真实 ASR 条不注册、
  Release 不开放。代码 HEAD `706b564`，包 `LocalDictation-gate61-debug.zip` SHA-256
  `f392399cb02892f439e6dc632025e18de50a04620c9c21e7ff0791da01c6d50e`；Mac 423 passed，FINAL_GREEN。
- 待 Lead 安排 W3 以 gate61 一次真机判定处理链（received→forwarded→corr action→replace ok→
  reply close，文档精确「不认识记下来，」且词库无新增）；GUI 点击可达性独立登记，不随本通道判定。

### 6.24 gate65 Notepad 纠错处理链验收通过（2026-12-10）

- gate61 的命令未通过管道分发。gate62 修复分发后，请求到达但待处理夹具随事件泵轮次丢失。
  gate64 使待处理夹具跨轮次保留，选区移动和实际替换成功，首次写后核验却报告不匹配。
- gate65（代码 `78db6e5`）从锚定时选定的同一元素读回全文，在 300 ms 的核验窗口内仅重读，
  每次仍须全文精确一致。Windows 门禁全绿，Mac 423 项测试通过。
- W3 真机合成「仅应用」：选区 `0..3`，End 移动 `-4`，第 3 次读回得到预期全文
  「不认识记下来，」。`post_ok=true`，纠错条按 HWND 确认已关闭，隔离词库无新增，
  重复命令返回 `refuse_no_active_fixture`。证据为
  `%TEMP%\g65-round-seg.txt`、`g65-after.png` 与两次 CLI 输出。
  本轮范围为纠错处理链。按钮点击及「应用并记住」另行验收。
- Edge 合成插入回归：正确 ID 仅写入 textarea，错 ID 写前拒绝，其他字段保持原值。
  VS Code 受控听写的已知正文场景仍待验，物理麦克风未测。
