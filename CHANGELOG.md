# CHANGELOG

## [v1.10.3] - 2026-12-30

### 变更

- **参考文件夹提示词支持多条**：成片流程里展开参考文件夹时，提示词由单条文本框改为可增删的列表（「添加提示词」/「删除」），每轮生成开始时从列表里随机抽取一条；抽中的提示词写入该轮 `task_rounds.prompt_snapshot`，轮次详情可查看本轮实际用的是哪条。
- `folder_profiles.json` 的 `prompt` 字段升级为 `prompts` 数组：逐条去首尾空白、丢弃空条目、去重；列表为空时仍回退项目提示词 `prompt.txt`。旧配置的单条 `prompt` 在读取时自动合并进列表并清空，写回文件后只保留 `prompts`；文件夹改名迁移会一并搬迁提示词列表。
- 暂停后「继续执行」沿用该轮已记录的提示词快照，不会重新抽取。
- **成片流程默认轮数改为 10**：展开参考文件夹配置面板时「轮数」初始值为 10；「批量生成」为每个文件夹创建任务也使用 10 轮（原 2 轮）；输入框清空后点「开始生成」同样按 10 处理。
- **默认值改为 1 张**：设置里「每轮参考图数量（全局默认）」「每轮预期生成张数（全局默认）」未设置时的默认值由 5 改为 1；后端缺省/非法值回退与参考图抽取兜底数量同步改为 1，项目页占位提示与说明文字同步更新。
- **豆包风控验证码暂停与恢复**：生成页（进入新对话、上传提交后等待生成、恢复探测页面）出现验证码/人机验证等风控特征时，任务改为 `paused`（`interrupted_status = captcha_required`），弹出通知提示用户在豆包浏览器中完成验证码；成片流程里暂停/需人工处理的任务行显示「恢复」按钮。点击「恢复」后清除风控标记，当前轮次直接走完整流程新开对话重新开始（不沿用被风控打断的页面与已抽取参考图）。
- 等待生成循环顺带检测风控特征文本，避免风控页空等到超时。
- **真实豆包风控 DOM 检测**：真实风控验证码弹层为 `#captcha_container`（display:block）+ 跨域 iframe（`rmc.bytedance.com/verifycenter/captcha`），验证码文案在跨域 iframe 内，`document.body.innerText` 读不到，旧文本特征会漏检（历史上因此被误判为 `generation_timeout`）。新增 `hasVisibleCaptchaWidget`（检测可见的 `#captcha_container` 或验证中心 iframe），在进入新对话、等待生成轮询、恢复探测、等待前检查四处接入；`detectors.js` 新增 `isCaptchaFrameSrc` 纯函数与 4 条单元测试。

### 验证

- `cargo test workspace::` 16 项通过（新增 2 项：旧 `prompt` 字段迁移、提示词列表规范化与随机抽取）；`cargo check`、`npx tsc --noEmit` 通过。
- **真实风控真机测试（「羊驼绒裤」项目的 4-裤腿 文件夹，账号 4，10 轮任务 #145）**：第 1 轮提交后豆包返回真实风控验证码（`#captcha_container` 显示，内嵌 rmc.bytedance.com 验证中心图片选择验证弹窗）；本应用 24 秒内识别并暂停任务（`paused` / `captcha_required`，诊断文件 `captcha_required_*.png/html` 已保存），通知中心弹出风控提示，任务行显示「已暂停，待恢复」和「恢复」按钮。用户手动完成验证码后点击「恢复」：日志记录「风控验证已处理，恢复执行：当前轮次新开对话重新开始」，为第 1 轮新建轮次记录（id 344）并新开豆包对话重新执行，45 秒后成功下载 1 张；之后 2~10 轮连续全部完成（共 10 轮 10 张，最终 `completed`）。
- `cargo test task_scheduler::` 通过（`captcha_required` 归类改为 `paused`，默认预期张数改为 1）；`node --check sidecar/src/index.js`、`detectors.test.js`（38 条，含新增 4 条真实风控 iframe 特征用例）通过。
- **真机测试（「羊驼绒裤」项目，4-裤腿 文件夹）**：设置页两个默认输入框初始值均为 1；展开文件夹配置「轮数」初始值 10；1 轮任务正常生成。向豆包页面注入模拟风控文本后约 10 秒任务转入 `paused`（`interrupted_status=captcha_required`），轮次标记 `failed/captcha_required`，通知中心弹出「遇到豆包风控，请完成验证码」；任务行显示「已暂停，待恢复」并提供「恢复」按钮。移除风控文本、点击「恢复」后，任务跳过被打断的轮次、新开对话重新执行当前轮（新建轮次记录 id=342），45 秒后整轮完成下载并完成任务。测试用的调试端口补丁已还原，`.temp` 下的驱动脚本已清理。

## [v1.10.2] - 2026-12-29

### 新增

- **参考文件夹「批量生成」**：参考文件夹模块标题右侧（「刷新」左边）新增「批量生成」按钮，可为每个参考文件夹各创建一个生成任务（与逐个点「开始生成」等价）：参数沿用各文件夹已保存的配置，轮数用默认 2、账号自动选择；任务按创建顺序在队列中串行执行。自动跳过正在生成和没有参考图的文件夹，创建前弹出确认，完成后汇总创建/跳过/失败明细。

### 变更

- **单个文件夹生成的默认轮数改为 2**：展开文件夹配置面板时「轮数」默认为 2（原为 1）；输入框清空后点「开始生成」也按 2 处理。
- **参考图页「导入小红书笔记图」**：参考图标签页「打开目录」左侧新增导入按钮，选择小红书笔记图的下载目录后，按文件名中的页号（最后一个数字段）自动复制到 `references/页号-标签` 文件夹。标签取文件名从页号段起的原文（`001_<id>_01_封面` → `1-01_封面`；`001_<id>_01` → `1-01`），不写死「封面」。复制保留源目录；目标已有同名文件一律跳过不覆盖；无法识别页号的图片列入跳过明细；拒绝把项目目录自身当作下载源。

### 变更

- **单个文件夹生成的默认轮数改为 2**：展开文件夹配置面板时「轮数」默认为 2（原为 1）；输入框清空后点「开始生成」也按 2 处理。
- **应用名改为「作图鸡」**：`productName` 设为「作图鸡」，主程序文件名改为 `zuotuji.exe`（`mainBinaryName`），窗口标题、界面标题与欢迎语、安装包名、开始菜单/桌面快捷方式名称同步更新；安装目录变为 `%LOCALAPPDATA%\作图鸡`。应用标识符（`com.doubao.batchimage`）与数据目录（`%LOCALAPPDATA%\DoubaoBatchImage`）不变，账号、项目、任务数据不受影响。旧版「doubao-batch-image-generate」需卸载后改用新版安装包。
- **去掉参考图根目录支持，只支持 `references/` 子目录**：成片流程、组装、孤立文件夹迁移均不再把 `references/` 根目录（"."）当作工作单元；参考图页保留展示根目录图片并标黄提示「不参与生成」。`project_reference_stats` 新增 `root_images` 字段单独计数（`total_images` 仍包含根目录）。
- 创建任务必须指定参考文件夹：`task_create` 不传 folder 直接报错，旧「不绑定文件夹」的流程（往 `output/` 根写产物、递归扫全 references）停用，随之删除 `write_task_meta` 与旧任务命名等死代码。
- 添加参考图时子目录必填：`project_ref_add` 拒绝空子目录，前端提示同步更新。
- `output/待筛选`、`output/成片库` 根目录下的残留文件一律忽略（不删除、不展示、不参与组装）。

### 验证

- `cargo test` 90 项通过（含成片库根目录用例；导入小红书新增 3 个用例：页号解析、文件夹命名、同名跳过与子目录递归）；`npx tsc --noEmit`、`npm run build` 通过。
- 批量生成：自动跳过正在生成与没有参考图的文件夹；任务创建成功后由队列按创建顺序串行执行。

### 修复（打包）

- 中文产品名「作图鸡」导致 WiX/MSI 打包报 LGHT0311（代码页 1252 无法表示中文字符）：`bundle.windows.wix.language` 设为 `zh-CN`，MSI 改为中文语言包（`作图鸡_x.y.z_x64_zh-CN.msi`），中文名正常写入安装数据库。本地 NSIS + MSI 双格式打包验证通过。

## [v1.10.1] - 2026-12-25

### 新增

- **组装实况批次：文件夹级「每组抽取张数」**：勾选某个文件夹后可直接设置该文件夹每组抽取的张数（默认 1，按项目保存在本机，重启后保持）。例如 1-xxx 每组 2 张、2-xxx 每组 3 张、其余各 1 张、组数 2 → 每组 8 张、共 16 张，仍按文件夹顺序轮转并连续编号 001…。
- 组装上限改为各文件夹「剩余数量 ÷ 每组抽取张数」的最小值；新增「本次共 N 张」预览；某文件夹成片不足「组数 × 每组抽取张数」时阻止组装并标明缺口。

### 验证

- `cargo test`（workspace 13 项含新增 2 个用例）通过；`npx tsc --noEmit` 通过。
- 全部文件夹取默认 1 张时行为与旧版完全一致。

## [v1.10.0] - 2026-12-15

### 新增

- **豆包生图额度用完自动换号**：生图页面出现「今日图片生成免费额度已用完」时，本轮记为失败并持久化该账号当天已用完；软件关闭该账号浏览器，按账号顺序切换到其他可用账号重试同一轮。当天不再使用该账号（次日自动恢复），账号页显示「今日额度已用完」标记；没有其他可用账号时暂停任务并提示。排队中/继续执行的任务若绑定账号当天已用完，也会先换号再执行。

### 验证

- `node sidecar/src/detectors.test.js` 34/34 通过；`cargo test` 86 项通过；`npx tsc --noEmit`、`npm run build` 通过。
- 真实账号额度用完的端到端验证未执行（会消耗真实额度，需用户确认后运行）。

## [v1.9.0] - 2026-12-13

### 新增

- **文件夹成片工作流**：按参考文件夹生成，每个文件夹可单独配置提示词、生图参数、参考图数量与预期张数；结果写入 `output/待筛选/<文件夹>/`，筛选后移动到 `output/成片库/<文件夹>/`。
- **项目级实况批次**：从成片库按文件夹顺序轮转组装，按 `001…` 命名移动到 `output/_livephoto/<项目名-MMDD-hhmm>/`，清单写入数据库；成功后由 AI Image Process 删除输入目录，失败保留原样且只允许原样重试。
- **参考图数量三级配置**：全局默认 → 项目 → 文件夹依次覆盖（默认 5 张）。
- **参考文件夹改名迁移**：成片流程页识别孤立文件夹，可把旧配置、待筛选与成片库迁移到新的参考文件夹（只移动，不删除图片）。
- 新「成片流程」页；参考图页按文件夹分组；待筛选/成片库查看器支持放大缩略图与全屏预览。

### 变更

- 移除「任务队列」页面与项目详情「任务」标签页；生成中的暂停/取消操作移到成片流程页。
- 生成实况时直接把 AI Image Process 的默认输出根目录作为 `-o`，由 AIP 创建本次运行的子目录，避免 `<默认目录>/<批次名>/<AIP 子目录>` 的双层嵌套。

### 验证

- `cargo test` 84 项通过；`npx tsc --noEmit`、`npm run build`、sidecar 测试全部通过。
- 真实豆包账号 E2E：按文件夹生成一轮，5/5 张下载校验成功。
- AI Image Process 真实转换：3 张图 → 3 组 JPG+MOV，`rc=0`，输入目录被删除。

## [v1.8.6] - 2026-12-12

### 修复

- **参考图抽取文件夹覆盖不足**：某文件夹的图片已在历史轮次全部用过时，旧逻辑会跳过该文件夹并用其他文件夹的图片重复补位（如 `1-xxx` 抽两次、`2-xxx` 没抽）。现改为每个文件夹每轮优先出一张，图片都用过时复用该文件夹的图，保证 `1-xxx`、`2-xxx`… 各一张，上传顺序也按编号排列。

### 验证

- `node sidecar/src/scanner.test.js` 10/10、`node sidecar/src/pool.js` 5/5 通过。
- 真实账号 E2E（项目「兔耳帽」，预期 5 张一轮）：抽取 5 张参考图，`1-xxx` 到 `5-xxx` 各一张且按编号顺序上传；豆包生成并提取 5 张，下载校验 5/5，轮次 `completed`。

## [v1.8.5] - 2026-12-12

### 改进

- **下载图片编号与页面生成顺序一致**：提取生成图后按豆包页面上的展示顺序重排（同一底图去重），不再依赖网络响应的到达顺序；保存的 `001.png`、`002.png`… 与页面上看到的生成顺序一一对应，DOM 中暂未渲染的图片保持原顺序排在最后。

### 验证

- `node sidecar/src/extractor.test.js` 7/7、`node sidecar/src/response-capture.test.js` 11/11 通过；`cargo test --offline --target-dir target3` 70/70 通过（本版本无 Rust 代码改动）。
- 真实账号 E2E（项目「兔耳帽」，预期 5 张一轮）：参考图按编号文件夹顺序优先抽取 5 张；豆包生成并提取 5 张，下载校验 5/5，轮次 `completed`。

## [v1.8.4] - 2026-12-11

### 改进

- **参考图按编号文件夹顺序抽取**：`references/` 下的子文件夹以 `1-xxx`、`2-xxx` 这类数字前缀命名时，抽取按序号升序进行（数值比较，`10-xxx` 排在 `2-xxx` 之后）；编号文件夹优先于普通文件夹，超过 5 个文件夹时优先取序号靠前的编号文件夹。
- **参考图抽取数量与预期张数一致**：每轮从 `references/` 抽取的参考图数量改为与「预期生成张数」相同（默认 5；预期未启用时仍为 5），不再固定 5 张。

### 验证

- `node sidecar/src/scanner.test.js` 9/9、`node sidecar/src/pool.js` 5/5 通过；`cargo test --offline --target-dir target3` 70/70 通过；`npx tsc --noEmit` 通过。
- 真实账号 E2E（项目「兔耳帽」；预期 5 张一轮）：抽取 5 张参考图，顺序为 `1-上身效果 → 2-平面展示 → 3-立体正面 → 4-立体侧面 → 5-立体背面`；豆包生成并提取 5 张，下载校验 5/5，轮次 `completed`。此前预期 4 张的一轮同样只抽取 4 张（顺序 1-4）。真机 GUI 未做额外视觉回归。

## [v1.8.3] - 2026-11-28

### 改进

- **图片完整显示，方便筛选**：「生成详情」页的图片网格原先固定在正方形容器内用 `objectFit: cover` 裁剪，非正方形图片会被裁掉四边，导致无法判断是否达标。现改为按原始比例完整显示；点击任意图片可打开不裁剪的大图预览，支持 `←` / `→` 切换上一张/下一张、`Esc` 或点击空白处关闭。项目管理页展开后的参考图缩略图、项目工作台「参考图」标签页的缩略图也一并改为完整显示。

### 验证

- `scripts/run-tests.ps1` 全部离线检查通过：Rust 69/69、各 Node 测试全部通过（headless Chromium 用例因本机未安装 Playwright 跳过）、Tauri IPC 参数命名检查通过、`npx tsc --noEmit` 与 `npm run build` 通过。真机 GUI 视觉回归未执行。

## [v1.8.2] - 2026-11-28

### 修复

- **迁移项目根目录后任务队列不显示新任务**：任务队列页原先对所有项目用 `Promise.all` 扫描任务文件夹，只要有一个项目的旧路径失效，整个加载就会失败并把列表清空（含新项目的新任务）。现改为逐个项目隔离失败，其余项目正常显示，并只提示一次失效项目名单。

## [v1.8.1] - 2026-11-28

### 修复

- **v1.8.0 删除项目报 `invalid args 'remove_disk' for command 'project_force_delete'`**：前端 IPC 传了 camelCase 的 `removeDisk`，而 Rust 命令按 snake_case 声明参数为 `remove_disk`。现改为传 `remove_disk`，并在一键离线脚本中加入 IPC 参数命名静态检查，防止回归。

## [v1.8.0] - 2026-11-28

### 修复

- **项目删除失败 `FOREIGN KEY constraint failed`**：`project_delete` 原先只删 `projects` 一行，任务/轮次/图片/图片池等关联记录仍引用它，SQLite 拒绝删除（根目录迁移后旧记录尤其容易触发）。现改为事务内按依赖顺序级联清理，并新增删除确认弹窗展示影响范围；可选勾选「同时永久删除磁盘项目文件夹」（默认不删，删除前做项目目录安全校验，校验失败仍清库并提示）。新增 `project_delete_preview` / `project_force_delete` 命令与单测。
- **保存按钮点击后无反馈**：项目工作台「提示词与参数」页保存成功后按钮旁显示约 2.5 秒「✓ 已保存」；项目管理页提示词/生成参数弹窗保存成功后页面标题旁显示同样提示。新增共享 `useSaveHint` Hook。
- **豆包会话删除失效**：删除时改为复用生成时的标签页并按会话 id 精确匹配（不再取上下文第一个页面），「更多」按钮/菜单/确认框改为多候选选择器 + 位置打分，兼容页面结构变化；任何一步失败都落诊断快照（截图+HTML+JSON），并在执行日志与软件内通知中显示失败原因，绝不盲点危险按钮。

### 验证

- `cargo test --offline --target-dir target3` **69/69 通过**（含新增外键级联删除与磁盘删除安全校验用例）；`npx tsc --noEmit`、`npm run build` 通过；`scripts/run-tests.ps1` 全部离线检查通过（已执行 172 项）。
- `sidecar/src/deleter.test.js` URL 纯函数 9/9 通过；headless Chromium 夹具因本机未安装 Playwright/Chromium 跳过，尚未真机验证删除按钮选择器。
- 真机 GUI 测试在本机受阻：当前进程位于 session 0（services），交互桌面在 session 1，Tauri 启动报 `WebView2 error: 无效的窗口句柄`。按项目约束不标记为 PASS。

## [v1.7.2] - 2026-11-25

### 修复

- **项目工作台「参考图」页「打开目录」**：改为打开该项目的 `references` 参考图目录（缺失时自动创建），不再打开项目根目录；页面右上角的「打开目录」仍打开项目根目录，两者通过悬停提示区分。

### 验证

- `npx tsc --noEmit`、`npm run build`、`cargo test` 67/67 全绿；新增 `ensure_references_creates_and_resolves_root_references_dir` 单测。

## [v1.7.1] - 2026-11-25

### 修复

- **二次确认不再“未确认就执行”**：Tauri/WebView2 下 `window.confirm` / `window.alert` / `window.prompt` 不阻塞，会立即返回并让后续操作抢先执行，导致确认框与报错框同时弹出。全部改为 `@tauri-apps/plugin-dialog` 的异步 `ask` / `message`；文本输入改为应用内弹窗（Enter 提交、Esc 取消）。
- **设置页保存按钮冗余**：设置项改为实时保存（输入失焦或选择变更即写入），去掉各配置项旁及页面底部的重复保存按钮，仅在标题旁显示“已保存”。
- **软链接任务文件夹**：`output/` 下通过软链接 / junction 挂载的任务文件夹不再被误判为“路径不在项目输出目录内”；打开目录、查看详情、删除图片均可正常使用。安全边界改为词法校验，仍拒绝绝对路径与 `..` 逃逸。
- **中文路径导致实况生成误报失败**：AI Image Process 在中文 Windows 下 `--json-summary` 的 stdout 可能是 GBK 字节，原先按 UTF-8 读取会报 `stream did not contain valid UTF-8`，但产物其实已生成。改为 UTF-8 优先、GB18030 兜底解码，stderr 进度日志同样按字节解码。

### 验证

- `cargo test` 66/66、`npx tsc --noEmit`、`npm run build` 全绿；新增 GBK 解码与路径词法校验单测。

## [v1.7.0] - 2026-11-25

### 新增 / 重构

- **项目工作台 / 文件夹即任务**：项目管理页新增「进入项目」，进入后任务列表直接来自该项目 `output/` 目录下现存的文件夹（一个文件夹 = 一条任务记录，含 `task.meta.json`）；删除文件夹后记录自动消失，不再堆积历史。任务名改为唯一目录名「项目名-日期-时分秒-毫秒」，同名自动递增后缀；新建任务落盘清单文件。全局「任务队列」页改为仅显示运行中或需人工处理的任务。
- **筛选图片**：任务详情页支持按轮次预览与逐张删除，删除后同步磁盘文件、轮次元数据与账号统计。
- **生成实况图片闭环**：接入 AI Image Process 0.10.1 的 `--delete-originals`，设置页新增「转实况成功后自动删除任务文件夹」（默认开启，永久删除、不进回收站）。软件在确认 `originals_deleted>0` 且任务文件夹已不存在后，事务清理 `task_images`/`task_rounds`/`tasks`；AIP 因安全规则跳过删除时保留任务记录并提示原因；旧版 AIP（<0.10）自动回退为保留原件。
- **一次性维护**：项目页「回填任务清单」为老任务文件夹补写 `task.meta.json`；设置页「清理失效任务记录」只删除文件夹已不存在的数据库记录，不动磁盘文件。

### 变更

- 账号成功图片数/完成轮次改为每轮完成时持久化到 `accounts`，任务记录清理后统计不归零；执行日志与通知写入任务名快照；数据库增量迁移 `user_version` → 6。

### 验证

- `cargo test` 64/64、`npx tsc --noEmit`、`npm run build` 全绿。
- 合成 E2E：AIP 0.10.1 对 3 张测试图产出 3 组 JPG+MOV 并删除任务文件夹（`success=3`、`originals_deleted=1`）；`cleanup_task_records` 用临时 DB 验证任务行/轮次/图片行清理通过；临时数据已清除。

## [v1.6.0] - 2026-11-23

### 新增

- **生成实况图片**：任务详情页新增「生成实况图片」按钮（与「打开目录」并排），调用外部 [AI Image Process](https://github.com/mufeng510/ai-image-process) CLI 把该任务所有轮次的图片批量转为 Apple Live Photo（JPG + MOV，本地动态）。设置页新增「AI Image Process 目录」配置项（含目录选择与「测试」按钮）；产物输出到该软件自己配置的默认目录，本软件不保留副本。隐藏图片等步骤沿用用户在 AI Image Process 中的设置，失败时按其报错原样展示。新增 `live_photo_generate` / `live_photo_probe` 命令、`live-photo-progress` / `live-photo-finished` 事件及 `live_photo.rs` 模块（含 CLI 路径解析、路径安全校验、后台子进程、通知）。详见 `docs/LIVE_PHOTO_INTEGRATION.md`。
- **删除质量不好的图片**：任务详情页图片网格每张图右上角新增「删除」按钮，确认后同时删除磁盘文件与数据库记录并重算轮次成功数。新增 `task_image_delete` 命令，含「图片路径必须位于该轮次 output_dir 内」的安全校验。

### 变更

- 创建任务即入队：队列空闲时自动开始（开启调度闸门，调度器下一轮拣取）；已有任务执行中时保持 `pending`，按创建顺序串行执行。任务队列页增加对应说明。
- 新建项目不再填写路径：以设置页「项目根目录」为工作区，按项目名称创建同名文件夹（含 `references/`、`output/`）；同名文件夹已存在、工作区未配置或名称含非法字符时给出明确提示。
- 导入项目改为从工作区子文件夹列表中选择（新增 `project_import_candidates` 命令），已导入的文件夹不再列出；仅允许导入配置根目录下的文件夹。
- 重命名项目时同步移动本地文件夹，并在事务内改写 `projects.prompt_path`、`task_rounds.output_dir`、`task_images.saved_path`、`image_pool_records.image_path` 中指向旧目录的绝对路径；目标文件夹已存在、项目有未结束任务时拒绝改名；数据库失败时回滚文件夹移动。

### 验证

- `cargo test` 60/60（新增 `live_photo::tests` 3 例）、`npm run build` 均通过。
- 实况图片 CLI 实测：目录输入（含非图片文件）递归扫描正确；真实运行产出 JPG + MOV 配对，`--json-summary` 的 `outputs` 可解析；用本机真实 AIP 配置合并后 `--dry-run` 预检通过。

## [v1.5.0] - 2026-11-12

### 新增

- 设置页新增开关「下载完成后删除对应豆包会话（不可恢复）」（默认关闭）：每轮图片完整下载并校验后，自动删除该轮对应的豆包会话；仅在图片完整下载且任务未暂停/取消时执行，少图/未完整下载不会删除；删除失败仅记录日志，不影响轮次结果。新增 `delete_conversation` sidecar 命令（`sidecar/src/deleter.js`：只删当前 `/chat/<id>`，任何目标元素找不到即跳过不猜）+ deleter 离线夹具测试 10 项（接入 `scripts/run-tests.ps1`）；Windows 下 sidecar 进程以 CREATE_NO_WINDOW 启动，不再弹出 Node 控制台窗口。

### 修复

- 修复下载的生成图带「豆包AI生成」水印的问题（2026-11-11，用户报告下载图带水印 + 实测 `20261110_113417_631` 输出）：根因是 `probeAndExtract` 用 `page.content()` 正则找 `image_ori_raw` 内嵌 JSON——聊天页消息快照不内嵌于静态 HTML（仅骨架，`messages: []`），历史库 85 张 `verified` 图片中 84 张实际走 DOM 兜底抓到渲染用 `<img>` 的 `cgen_lwm3`/`cgen_dwm3`/`cthumb_*` rendition（豆包对展示 rendition 烘焙水印），仅 1 张走原图路径。改为按 ihmily/doubao-nomark 扩展（MIT）的方式做网络拦截：新增 `sidecar/src/response-capture.js`，`page.on('response')` 捕获 `/chat/completion`（EventStream，解析 `data:` 行的 `patch_op`/`event_data`）与 `/im/chain/single`（`pull_singe_chain_downlink_body.messages[].content_block`），从 creations 取 `creation.image.image_ori_raw.url`（`/rc_gen_image/` + `image_raw` 过滤、底图 key 去重、PNG>JPG>HEIC>WEBP 优先）。`probeAndExtract` 改为「网络拦截缓存 → 静态内嵌 JSON 次选」，**取不到原图时直接 `no_original_image` 报错停下**（诊断照旧落盘，Rust 侧映射为 `needs_manual_intervention`），不再静默下载水印图；DOM `<img>` 扫描路径从主流程移除（`extractor.js` 保留函数仅供离线测试）。新增 `sidecar/src/response-capture.test.js`（12 例，含 headless Chromium route-mock 的拦截接线测试，无浏览器时接线用例跳过），已接入 `scripts/run-tests.ps1`；新一轮 `generate_images` 开始时清空捕获缓存，避免跨轮混入。

### 验证

- `scripts/run-tests.ps1` 全绿（exit 0）：`sidecar: response-capture` 12/12（含 headless Chromium 拦截 `/chat/completion` + `/im/chain/single` 接线用例）、`sidecar: extractor` 5/5、`sidecar: smoke` 19/19、`sidecar: deleter` 10/10、Rust 54/54、`tsc --noEmit`、`vite build`。
- **真实生图端到端（2026-11-12，doubao-main，镊子项目借鉴/商品 5 张参考图，task_id=9101）**：sidecar 直驱（与应用相同的命令链 start_browser → generate_images → extract_images → download_images）——提交一次（`[data-testid*="send_button"]`）→ 5/5 出图 → `/chat/completion` 拦截 5 张原图（日志「网络拦截：从 /chat/completion 捕获 5 张无水印原图」）→ `extract_images` URL 全部为 `image_raw.png` rendition → 5/5 下载成功至 `.tmp\demo-project\output\verify-e2e-2026-11-12T07-09-17\`，逐张打开确认无「豆包AI生成」水印；历史对话 `/im/chain/single` 拦截 1 张并与历史干净样本 SHA-256 一致（`B6B00F72...`）。测试未走应用入口、不落库（task_images 无新增）。
- 应用更新端到端闭环验证（B13，2026-11-09，用户授权发布 v1.3.0）：CI Release run 全绿（20m17s），GitHub Release v1.3.0 发布（NSIS 247MB+sig、MSI 343MB+sig、latest.json 三目标）；本机装机版（1.0.0，与 dev 共享 app.db）→ 设置页「检查更新」发现 1.3.0 →「下载并安装」→ 安装程序静默完成 → 应用自动重启；设置页显示 1.3.0；更新前后数据快照逐项一致（app.db 294912 B、tasks 20、task_images verified 41、execution_logs 236、accounts 及计数/状态、cursor=6、账号目录 7506 文件/563 MB、输出根 208 文件/148 MB 全一致）。验收 #21 ✅。

## [v1.4.0] - 2026-11-09

### 新增

- 生成完成等待支持「预期张数」：全局默认（设置页「每轮预期生成张数」，默认 5，1–20，留空 = 关闭按数量等待）+ 项目级覆盖（项目 → 生成参数，留空 = 沿用全局；项目 > 全局 > 默认 5）。等待逻辑按底图标识去重计数，**满预期才提取**；未满但 20 秒不再增长则按已出张数继续（避免豆包只出部分图时空等）；未知预期时稳定窗口放宽到 10 秒。
- 提取不足时自动重提取并按 `identity` 去重合并（最多 3 次、间隔 12 秒，晚生成的图可被补提取）。
- 缺图时不再暂停等人工：轮次标注「部分成功」（`partial`，保留 `incomplete_images: 仅获取 N/M 张`），保留已下载内容并继续后续轮次；轮次详情显示「已获取 N/M 张」（少图红色高亮）。
- 输出目录按任务归档：`output/<任务名>/<yyyyMMdd_HHmmss_fff>/`，任务名非法路径字符自动清洗为 `-`（截断 80 字符）；任务专属目录各轮共享。
- 任务进入终态（完成/失败/取消）后自动关闭该账号浏览器；`paused` / `needs_manual_intervention` / `waiting_confirmation` 保留浏览器以便人工恢复。

### 修复

- 修复豆包渐进出图时程序被「数量稳定」误判完成、导致轮次少于预期的问题（本次重写等待/提取逻辑；第 1 轮 4/5 复现实例，第 2/3/4 轮原有 5/5 不受影响）。
- 修复轮次详情「成功/总数」的总数恒等于成功数的笔误（`success_count / success_count`），现显示真实预期值。

### 迁移

- 无数据库破坏性变更：`projects.expected_images_per_round`、`task_rounds.expected_count` 自动增量迁移（user_version → 4），旧轮次显示与行为按缺省兜底。回滚到 v1.3.0 无害（新列保留，v1.3.0 不读）。

### 验证

- `scripts/run-tests.ps1` 全绿：Rust 54/54（新增 `merge_expected_images_*`、`merge_extracted_images_*`、`terminal_task_status_matrix`、`sanitize_dir_component_*`、迁移测试升 v4）、`tsc --noEmit`、`vite build`、sidecar 测试套件全绿；devkit verify PASS。缺图端到端场景未对豆包实页验证（需真实生图额度）。

## [v1.3.0] - 2026-11-09

### 新增

- 新增验证码/人机风控页检测：sidecar 在登录检查后识别风控特征文本（`请完成…验证`/`拖动滑块`/`滑动拼图`/`人机验证`/`安全验证`/`人脸验证`/`访问频繁`/`操作频繁`/`captcha`，避开登录页「验证码登录」），检测到 → 保存诊断快照（截图+HTML+JSON 落 `output/diagnostics/`）→ `reason=captcha_required` 直接返回（不提交、不点击，绝不自动绕过）；Rust `classify_gen_failure` 映射为 `needs_manual_intervention`（通知「需要验证码/人机验证，请在可见浏览器中手动完成后继续」）。新增 `sidecar/src/detectors.js` 与 `detectors.test.js`（24 例，接入 `scripts/run-tests.ps1`）+ Rust 单元测试。

### 验证

- 验证码检测对照实测（task #19，doubao-b7-test，1 轮）：新检测器就位后真实豆包页面无误判，任务正常完成（5/5 `verified`）。真实验证码无法可靠触发（用户确认），注入测试记录跳过原因；检测路径为命中即停 + 诊断快照 + `needs_manual_intervention`，无绕过动作；网页结构变化走既有 `submit_button_not_found` 等兜底 + 诊断快照路径（未真实注入，B9 复核）。
- 日志 CSV 导出实际对账（task #18 筛选 + 全量，B10）：GUI 导出 → 系统保存对话框（人工保存，open-computer-use 对该对话框无效）→ Python csv 解析与 DB 同序/同 WHERE 逐单元格核对 **0 不符**（筛选 21/21、全量 225/225）；UTF-8 BOM 中文正常（Excel COM 实测 A1=时间、E3 中文整句一致）；含逗号/引号/换行的巨型消息原样往返；公式注入 `=/+/-/@` 前缀 `'` 中和（新增 3 个 Rust 单元测试，共 45/45）；5000 行上限为前端 buildFilter(5000)+后端 clamp（未以 >5000 行数据实测，按代码与文案核对）；验收 #19 ✅。
- wait_result 计时路径确定性测试（B11）：新增 `[dev-dependencies] tokio test-util` 与 3 个 `start_paused` 用例（无匹配事件 → Timeout、迟到旧 request_id 被忽略、匹配 result → Result、取消优先 → Interrupted），并补 `generation_timeout → needs_manual_intervention` 分类断言；`cargo test` 48/48（冻结时间、无真实等待、离线可跑）。
- Playwright Trace 真实任务验证（B12，task #20）：设置页开启「启用 Playwright Trace」→ 1 轮镊子任务完成（5/5 verified，SHA-256 5/5 一致），轮次目录落 `trace.zip`（62 MB，1332 项：trace.trace/network/stacks + screencast 947 帧 + resources 382），`playwright show-trace` 回放通过（headless chromium 实测 viewer：时间线缩略图 + actions + 豆包页面截图 + Network 896）；验证后开关恢复默认关闭。
- 失败诊断复现验证（task #17/#18，B9）：两次真实失败场景（login_required、generation_timeout）诊断三件齐全——截图+HTML+`diagnostics/*.json`{tag,url,timestamp}（url 含具体 chat 页地址）；extract 失败路径确认同写三件；执行日志 0/225、通知 0/6、诊断 HTML 无 Cookie/密码/token 实值；失败轮次目录保留 prompt.txt+references.json；验收 #18 ✅。
- 登录失效故障注入实测（task #18，B7）：新建未登录临时账号 doubao-b7-test → 任务触发 `login_required` → 任务落 `needs_manual_intervention`、round 1 `failed`、通知中心 kind=`needs_manual_intervention`（「登录失效，请在可见浏览器中手动登录后继续」）；用户重新登录后「继续执行」→ resume 探测「页面未提交过」→ 全新执行 → completed（4/4 `verified`）。无重复提交、日志无敏感信息；验收 #17 登录失效部分 ✅。

## [v1.2.0] - 2026-11-09

### 新增

- 轮次详情页新增「打开目录」按钮（轮次表格行内 + 图片详情头部各一处）：直接用系统文件管理器打开该批次的生成输出目录（`output/时间戳/`）；后端新增 `round_open_output_dir` 命令（按 `task_rounds.output_dir` 打开，目录不存在时报错），界面双语（打开目录 / Open folder）
- 新增「默认账号每日生图额度」设置（`default_account_daily_quota`，设置页可编辑，0 = 不限制）：作为账号阈值 = 0 的兜底——按账号在本地自然日内已校验图片（`download_status='verified'`）计数，auto 选号达到上限会跳过该账号、轮次开始前任务暂停并通知（不是平台额度，仅本软件分配参考，实际以豆包实际为准）；账号自定义阈值（>0，累计总额度）优先生效，阈值为负数（如 -1）表示完全不限制、忽略默认值。新增 `effective_account_limit` 纯函数（含单元测试），账号轮换过滤与暂停检查统一走有效额度判断

### 修复

- 修复 fresh 浏览器档案首次访问豆包弹出「下载电脑版」推广弹窗（Radix `role=dialog`，全视口固定定位）拦截提示词输入框、导致 `locator.click` 30s 超时的问题（task #16 首轮失败）：遮罩关闭逻辑抽取为 `sidecar/src/overlays.js`；新增 `waitAndDismissOverlays`——持续关闭并轮询直到连续 `stableMs` 内页面无可见遮罩（覆盖弹窗晚于 hydration 出现的时序）；应用在打开新对话页、输入提示词前、提示词已输入后均改为该等待式关闭；输入框点击增加「关闭遮罩后重试一次」兜底（与发送按钮一致）；Radix 关闭按钮选择器补充 `[data-slot="dialog-close"]` / `[data-slot="alert-dialog-close"]`
- 修复「提交后等待生成超时」落 `failed` 与验收预期不符的问题（验收 #16）：页面状态未知时任务现落 `needs_manual_intervention`（`classify_gen_failure` 拆分 `generation_timeout`、两条 `wait_result` 超时路径同步修改），恢复路径统一由「继续执行」页面探测，绝不自动重复提交；`goto_failed` 保持 `failed`（提交前失败）
- 修复 DOM 兜底提取把同一底图的缩略图（`cthumb_*`）与高清图（`cgen_*`）各算一张、导致每轮多下载一倍图片且缩略图与高清图重复的问题（task #17 输出 10 张、画面相同）：去重改按底图路径为键（忽略 CDN 域/查询签名/`~tplv` 缩放后缀），同键只保留一张、cgen 高清图优先；新增 `sidecar/src/extractor.test.js`（5 项，含 #17 实测 URL fixture）并接入 `scripts/run-tests.ps1`
- 修复软件内（轮次详情页）生成图片不显示的问题：`RoundDetail.tsx` 改用 `convertFileSrc()` 加载本地图（原 `file://` 被 Tauri CSP 的 img-src 拦截，CSP 仅放行 asset:/http://asset.localhost）
- 修复应用整体被文档级滚动条切割、底部（含侧栏底部语言切换）不可见的问题：`index.css` 清理 Vite 模板残留样式（`#root` 的 max-width:1280px/margin/padding:2rem/text-align:center——2rem 内边距让 100vh 整体超出视口），改为 `html, body, #root { height: 100% }`；应用现占满窗口，main 区域按需内部滚动
- 修复软件内时间按 UTC 原文显示、看起来“乱乱的”的问题：新增 `src/utils/datetime.ts`（`formatDateTime`，RFC3339 容错解析并按本地时区格式化为 `YYYY-MM-DD HH:mm:ss`），轮次详情/执行日志/通知中心/账号管理（最近使用时间）/项目任务历史统一使用；通知中心保留分钟精度
- 修复 dev 模式 vite watch 误扫 scratch 构建目录 `target3/` 导致启动崩溃（EBUSY）：`vite.config.ts` watch.ignored 增加 `**/target3/**`，`.gitignore` 忽略 `target3/`

### 验证

- 2026-11-08/09 验收实测（B 系列）：重启恢复（B1，验收 #15 ✅）、元数据抽查（B2，P0-7 ✅）、auto 选号轮换闭环（B3，验收 #7 ✅）、真实生图中取消（B4，task #14，验收 #14 ✅）、B5 串行压测（验收 #13 ✅）；详见 task.md 23.5 与 docs/TESTING.md
- 2026-11-08 B5 多项目队列串行压测（task #15/#16，镊子 vs 奶瓶收纳盒测试项目，各 1 轮，auto 选号）：按创建顺序串行执行（`ORDER BY created_at ASC`），#15（doubao-main）21:39 完成 8/8 verified，#16（doubao-second）被自动拣取；#16 首轮因豆包 fresh 档案推广弹窗（「下载电脑版」Radix 对话框遮挡输入框）30s locator 超时落 `needs_manual_intervention`（未提交），人工清障后「继续执行」经 fresh 探测完整重跑并完成（1/1 verified）。9/9 图 SHA-256 与 DB 一致；accounts 计数回写；rotation cursor 2→4
- 新增 `sidecar/src/overlays.test.js`（headless Chromium 离线夹具，4 项：识别/关闭推广弹窗、晚于 hydration 出现弹窗的关闭、干净页不误判/快速返回），已接入 `scripts/run-tests.ps1`
- 2026-11-09 B6 断网注入实测（task #17，镊子，auto→doubao-main，cursor 4→5）：提交后切断网络 → sidecar 180s 判 `generation_timeout` → 任务落 `needs_manual_intervention`（本次对齐后的新分类；此前会落 `failed`）、通知中心 kind=`needs_manual_intervention`；`submit_count` 不增加、无重复提交；恢复网络「继续执行」→ resume 探测 `chat/<id>` 已生成 → 提取→下载→校验 → completed。验收 #16 ✅。本轮另发现并修复 DOM 兜底去重重复下载（10 张→去重后高清优先）与轮次详情页图片不显示两处问题；#17 的 5 张缩略图及记录按用户确认删除

## [v1.1.0] - 2026-11-08

### 新增

- 设置页新增「自动拣取队列中的待执行任务」开关（`scheduler_auto_run_get` / `scheduler_auto_run_set`）：关闭后调度主循环停止自动拣取 pending 任务，新任务需手动点「开始」；不影响正在执行和已排队的任务；应用重启后默认关闭

### 清理

- 移除死代码与未使用项（构建现 0 warning）：`TaskStatus` / `ErrorClass` 枚举（仅被测试使用，实际状态机用字符串）及其 Display 测试、`Scheduler::stop_sidecar`、`sha256_hex`（仅测试用，标记 `#[cfg(test)]`）、前端从未调用的原型 IPC 命令 `task_create_round` / `task_add_image` / `task_update_round` 及其注册与 payload 结构
- 验证：`cargo build --offline` 0 warning；`cargo test` 40 项全过（原 42，减 2 个被删测试）；`npx tsc --noEmit` 通过；`scripts/run-tests.ps1` 离线全绿

### 修复

- 修复「继续执行」从不点击发送的缺陷：resume 路径的已生成图片探测误将参考图附件缩略图计入，直接跳过提交并提取失败；现只统计 `rc_gen_image` 生成产物
- 修复参考图抽取越权：sidecar 扫描项目根目录（含 `output/` 产物）导致历史生图结果被当作参考图；现优先扫描 `references/`（不存在则回落项目根）
- 修复 dev/打包环境下 sidecar 无法被 Node 执行的问题：spawn 前剥离 Windows `\\?\` 前缀（`lstat 'C:' EISDIR` 根因）
- 重试路径的等待/轮询同步只统计真实生成产物
- 任务状态通知携带失败原因（日志行与通知中心气泡/列表显示「原因：...」，如 `upload_input_not_found`）
- 轮次恢复完成后清空 `failure_reason`（暂停阶段写入的中断原因不再残留在已 `completed` 的轮次上）
- 账号状态与计数回写：生成/提取成功即视为账号会话有效，自动置 `logged_in`（避免 auto 选号把可用账号当未登录跳过）；`submit_count` 在每次成功提交（含人工确认节点的「继续执行」代点发送）时累加；`success_count` 在轮次完成且成功下载 ≥1 张时累加（resume 页面探测路径不重复计数提交）

### 验证

- 2026-11-08 真实账号单轮全链路实测通过（任务 #9）：创建 → 扫描 references/ → 上传 → 提示词 → 提交前确认暂停 →「继续执行」→ 发送 → 生图 → 提取 → 下载 → 校验，产物 `001.png`/`002.png` 均 `download_status='verified'`。
- 2026-11-08 真实账号 3 轮多轮 E2E + 暂停/继续（任务 #10，HEAD 0e281f4）：创建 3 轮 → 生成等待中点击暂停（任务/轮次正确落 `paused`）→「继续」经页面状态探测识别已生成 2 张图并提取下载、**无重复提交** → 第 2/3 轮按 `run_rounds_loop` 自动完成 → 6/6 张 `verified`，本地重算 SHA-256 全部一致；输出目录命名规范、`task_rounds` 3/3 `completed`。
- 2026-11-08 账号自定义阈值暂停实测（任务 #11，threshold=1，账号 #1 已有 9 张 verified 图）：任务在第 1 轮开始前即暂停（`needs_manual_intervention`，`interrupted_status='account_threshold_reached'`），通知中心与执行日志均有记录，全程未消耗生图额度；测后阈值恢复为 0、任务已取消。
- 2026-11-08 修复复验（任务 #12，1 轮）：修复后构建完成一轮真实生图（2/2 `verified`，SHA-256 一致）；`accounts` 计数实测回写——doubao-main `submit_count` 0→1、`success_count` 5→6、`status='logged_in'`。注意：任务创建后无需点「开始」即开始执行——本实例中「开始」启用的 auto_run 闸门在任务 #11 时已打开（v1.1.0 起可在设置页关闭，重启后默认关闭）。
- 2026-11-08 1.0.0 安装包装机冒烟（本机 Win10 IoT LTSC）：MSI 安装 1.0.0 → 安装目录内置 runtime 独立可运行（node v22.20.0、ms-playwright 718MB）→ 净化 PATH 启动 UI 正常、版本显示 1.0.0 ✓。
- 历史数据回填（随上述修复）：doubao-main 置为 `logged_in`、`success_count=5`（按 verified 轮次重算）；`task_rounds` 中已完成轮次的陈旧 `failure_reason` 已清空（任务 #10 round 1）。

## [v1.0.0] - 2026-11-07

### 新增

- 安装包内置完整运行时：随附 Node.js v22（`runtime/node/win-x64/node.exe`）与 Playwright Chromium（`runtime/ms-playwright/`），用户无需安装 Node.js/Playwright/Chromium
- 生图参数：模型/比例/风格三组经真实豆包页面验证的枚举（模型 4 种、比例 9 种、风格 33 种），支持全局默认、项目级覆盖、缺省继承；参数仅在用户手动开启 apply 时写入页面
- 启动不自动恢复上次任务：上次中断任务被标记为需人工处理并保留上次状态，由用户手动「继续执行」
- 安全暂停/取消：暂停/取消真正中断正在执行的自动化（等待生成、上传前、提交前、下载循环均支持中止）；继续执行不重复提交
- 多轮生图：任务可设置轮数（1–999），逐轮串行执行，每轮重新抽图与读取 `prompt.txt`
- 输出目录规范：`output/yyyyMMdd_HHmmss_fff`（同名 `_N` 递增）；图片 `001.png` 起（保留真实扩展名）；每轮目录写 `prompt.txt` / `references.json` / `task.json`
- 人工确认模式：抽图后暂停 / 提交前暂停两个开关；`waiting_confirmation` 状态落地 + 安全继续
- 项目管理补全：导入已有项目、重命名、打开目录、`prompt.txt` 在线编辑、参考图统计与文件夹布局、生成历史、参考图管理器（预览/新增/删除/详情/打开所在目录/SHA-256 校验）
- 账号管理补全：行首拖动排序、按列表顺序自动轮换（跳过未登录或已达自定义阈值的账号）、图片阈值编辑、成功图片数/完成轮次/最近使用时间真实统计、单次任务指定账号、已达阈值暂停保护
- 重试机制：`max_retries` 生效；扫描超时/下载失败可自动重试（下载只重传未完成文件）；超限暂停并通知（`retry-exhausted` 事件）
- 日志筛选导出：按任务/账号/级别/时间区间筛选并导出 CSV；日志自动脱敏（Cookie/Token 等替换为 `[REDACTED]`）
- 通知中心：右上角铃铛 + 未读角标 + 气泡通知，覆盖任务开始/完成/失败/需人工处理/阈值/最大重试；设置页可开启系统通知
- 默认执行模式：「自动连续执行」或「每轮结束后暂停，手动继续」
- 设置页：软件版本、通知开关接线、界面语言持久化（zh-CN/English）、执行模式设置、每轮参考图固定 5 张说明
- 国际化：全部 UI 文案双语（简体中文/English）
- 数据库迁移版本机制（`user_version`）；关键写入（task_images / task_rounds / accounts）单事务
- Playwright Trace 开关（每轮保存 `trace.zip`，仅调试用，默认关闭）
- 失败诊断：保留截图 + HTML + 页面 URL（`extract_*.json`）
- 任务行对「需人工干预 / 失败」状态提供「继续执行」按钮：人工处理后点击可从页面现状继续（已有生成图则直接提取下载；提示词未发送则提示用户确认发送后再点继续；全新页面则完整重跑），绝不盲目重复提交
- sidecar 自动识别并关闭豆包页面上的广告/推广/签到遮罩层（关闭按钮 → Escape → 点击遮罩角落，多轮验证生效），打开登录页时同样生效；提交按钮点击被遮挡时也会自动关闭遮罩后重试一次
- 创建任务不再需要输入任务名称，软件自动以「项目名-日期」生成（如：奶瓶收纳盒生图-2026-11-06）

### 修复

- 「继续执行」此前完全没有入口，且 `task_resume` 把状态改为 preparing 后调度器永远不会捡取，任务卡死；现暂停任务走 `paused → pending` 重跑，「继续执行」走 `resume_task` 安全恢复流程（提取/下载/校验与完整流程共用一套收尾代码）
- 修复同一次应用启动中只有第一个任务能收到 sidecar 事件（事件接收器被首个任务永久取走、sidecar 又只在首次启动时创建通道）导致后续任务误判失败/卡死的问题；事件接收器改为跨任务共享的异步锁
- 任务「已暂停」后点击「继续」此前不生效（状态被改为 preparing，调度器只捡取 pending）
- 安装版应用点击「创建任务」报「未找到 sidecar 入口」：安装包此前未随附 sidecar，且 Rust 端只从环境变量和 `%LOCALAPPDATA%\DoubaoBatchImage\sidecar` 查找（该位置从未被任何脚本写入）。现将 sidecar（src + node_modules）作为 Tauri bundle 资源随安装包部署，`resolve_sidecar_index` 优先从安装目录的 `resource_dir()/sidecar/src/index.js` 解析；环境变量 `SIDECAR_INDEX` 和旧的本地数据目录路径保留为兜底，报错信息列出所有已尝试位置
- sidecar 启动失败时，若缺少 Node.js（spawn 报 NotFound），日志明确提示需要 Node.js >= 20 及 `NODE_EXE` 设置方式

## [v0.1.0] - 2026-11-03

### 新增

- 豆包批量生图桌面软件初始版本
- Tauri 2 + React + Rust + SQLite 桌面架构
- Node.js + Playwright Chromium 自动化运行时（Sidecar）
- 多项目管理：创建、导入、删除、编辑
- 多账号管理：独立 Chromium 用户数据目录，登录状态持久化
- 参考图片递归扫描，文件夹独立抽取，每轮固定 5 张
- 持久化随机池，避免批次内重复
- 任务状态机：pending/preparing/selecting_images/waiting_confirmation/uploading/submitting/generating/downloading/verifying/completed/paused/failed/cancelled/needs_manual_intervention
- 任务暂停、继续、取消，支持异常恢复
- 原始图片提取（image_ori_raw），按实际格式保存
- 图片下载与 SHA-256 完整性校验
- 每轮元数据保存：prompt.txt、references.json、task.json
- 国际化：简体中文、英文
- 执行日志：完整记录任务执行过程
- Windows 安装包打包配置（Tauri）
- 更新检查机制（tauri-plugin-updater）

### 技术栈

- 桌面框架：Tauri 2
- 前端：React + TypeScript
- 后端：Rust
- 数据库：SQLite
- 自动化：Playwright Chromium (Node.js Sidecar)

> AI生成
