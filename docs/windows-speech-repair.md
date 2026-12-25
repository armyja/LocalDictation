# 停顿试算与改口整理的验证方法

## 运行边界

桌面开关为 pause_precompute 与 speech_repair，默认关闭，按次加载。后者不依赖已有的 polish_enabled。内置模型只接收提示词和候选片段前后各最多 12 字符的特征，在本地给出是否接受删除的判断。没有下载、在线学习、录音上传或后台服务。对正在说话的用户，预览继续走原有路径。只有最终结果可能采用改口。单个试算结果由当前识别会话持有，无独立投递队列，取消或换会话时直接销毁。

识别器的终止操作会消耗流状态，所以试算只做纯文字计算。音量稍大就丢弃暂存内容，可能多算一次。若恢复说话时能量很低，最终还会对照完整原文。上下文在单次流中只能过期缩短，跨应用或开启下一次听写会创建新会话。与原文不符、上下文已过期、尚无预览或文本太长时回到原有定稿路径。不会拼接两份声学结果。

## 模型与保护

scripts/train_speech_repair.py 使用 Python 标准库在手写的中文上下文组合上训练带正则化的逻辑回归。训练使用 2304 行合成特征，包含修订、转述和询问。输入为两侧字符、一对相邻字符和改口提示。导出整数权重用于 Rust 端打分，阈值 2200 对应放大 1000 倍的模型原始分数。分数未经真实语料校准，不能当作正确率。模型会拒绝部分结构合格的候选。

apps/ld-windows/src/app/repair.rs 只允许从原句中删除已被撤回的同类内容和紧邻的提示词。不会自由生成或替换姓名、金额、日期和其他正文。多次改口需要逐步通过，超出范围时保留完整输入。练习句、引用、否定、含糊的币种和不明确的指代都需要单独验证。规则无法覆盖所有自然语言。可识别的姓氏和城市有限，模型也无法恢复已经听错的名字或被识别器漏掉的“不”字。

实际输出由桌面线程在定稿时核对。自动改口与原生编辑观察分开。语音模板和 WS 不会调用改口模型，启用任何一个新选项都不会启动 WS 或修改其端口。程序不在日志中输出改口正文或试算草稿。

## 复测入口

使用项目配套的 Windows x64 运行时、隔离设置、临时目录与原配 X-ASR。测试样本不包含用户录音。请先确保测试使用的 TEMP、TMP、TMPDIR 和 LD_SETTINGS_DIR 都指向本轮的独立目录。以下命令省略本机的编译目标和 DLL 启动器选项。

1. 在仓库根目录执行 python -B -S -X utf8 scripts/train_speech_repair.py --check，校验重新训练的权重与仓库文件一致。去掉 --check 可重新生成权重。
2. 执行 cargo test -p ld-windows --bin ld-windows authored_cases -- --nocapture。对 cases.tsv 中的手写句对照相同约束下只用规则和加入模型的结果。第三列的等号表示应当保留原句。正例按整句严格比较，分别报告漏改、改错和负例误改。句子由开发者设计，训练和评测的上下文有交集。不能把开发集当成独立盲测。
3. 把 LD_MODEL_DIR 指向含 test_wavs 的 480 毫秒模型目录。将 LD_REPAIR_SAMPLES 设为一个全新的绝对目录，在 Windows PowerShell 5.1 运行 scripts/windows/make-speech-repair-samples.ps1。它用本机已有的中文 Huihui 语音输出单声道 16 kHz 文件，不播放声音。然后执行 cargo test -p ld-windows --bin ld-windows retraction_acoustic_probe -- --ignored --nocapture。实际识别器以队列方式消费音频，在应用焦点核对前记录建议。按相同数字格式处理参考句，忽略大小写、空格和大部分标点，保留数字小数点、百分号和冒号。这是合成语音经过真实解码的开发回归，不包括麦克风或真实写入。
4. 同样设置 LD_MODEL_DIR，设置 LD_PAUSE_ROUNDS 为 5，执行 cargo test --release -p ld-windows --bin ld-windows pause_replay -- --ignored --nocapture。使用原配 4 条 WAV 和构造的尾部安静间隔，在实际采样时钟上交换开启和关闭次序。比较 20 对实际解码的样本序列、端点、原稿、格式化结果、整理建议和松键到模拟接收用时。pause 数组三项依次代表准备、废弃和复用次数。时间从模拟触发或停止命令起计，不含屏幕渲染。另测中间停一秒再续说、取消和下一句。
5. 将 LD_WS_TEST_MODEL_DIR 设为同一个公开模型目录。执行 cargo test -p ld-windows --bin ld-windows live_server_speaks_protocol_and_commits -- --ignored，使用隔离回环端口比较直接解码与 WS 输出。
