# 独立 GPUI 窗口夹具手册（form 3a）

> 本窗口是**验证夹具**，不是产品面：已完成的外观、剪贴板、主题、键位等能力
> **冻结为现状**，后续不再承载新的产品特性。新特性请求按形态分级判定归入
> **宿主组件**（form 3b，`Docs/embedding-usage.md`）或**一等形态**（form 1/4，
> ratatui TUI / headless backend），**不在窗口上追加**——见
> [`Docs/roadmap.md`](roadmap.md)「阶段 5 / 形态分层」。

手册条目与两条构造路径（6.1）、调试台入口（4.5）逐一对应，照抄可跑。

## 1. 构建与启动

```bash
# 构建（仅特性构建存在该二进制）
cargo build --offline --features gpui-support --bin pi-shell-gpui

# 路径 A：默认 = 接管路径（会话按值移交组件，关窗由组件回收 pi）
./target/debug/pi-shell-gpui

# 路径 B：宿主构造路径（会话留在窗口进程，组件只取三件可复制值）
./target/debug/pi-shell-gpui --host-form

# 启动注入（零人工输入复现场景）
./target/debug/pi-shell-gpui \
  --cwd /path/to/project \
  --pi-bin /path/to/pi \
  --prompt "把 README 拆成三节"

./target/debug/pi-shell-gpui --help   # 全部参数
```

| 参数 | 含义 |
|---|---|
| `--host-form` | 宿主构造路径（`from_parts`）；缺省 = 接管路径（`new`） |
| `--pi-bin <路径>` | pi 可执行文件（等价 `PI_BIN` 环境变量） |
| `--cwd <目录>` | 会话工作目录（pi 在该目录下运行） |
| `--prompt <文本>` | 启动即提交初始输入——走与回车完全相同的提交通路，会真正发起对话 |

退出码：参数错误 → **2**（stderr 打印用法）；启动探活失败 → **1**；正常关窗 → 0。

## 2. 两条构造路径（6.1）逐一对照

| 观察点 | 路径 A（默认/接管） | 路径 B（`--host-form`） |
|---|---|---|
| 会话所有权 | 组件 `session: Some` | 窗口进程外持，组件 `session: None` |
| 关窗 | 组件 `on_app_quit` + Drop → **pi 被回收**，进程干净结束 | 组件释放，**会话存活**；事件循环退出后由窗口进程回收 |
| 再次挂载 | 不适用（会话已随组件回收） | **可重挂**：新组件挂同一会话继续用 |
| 会话被外部关闭 | 由组件自身持有，不会外部关闭 | 组件呈现**断开态**（红字「pi 连接已关闭」） |

两条路径的渲染/输入/归约语义**完全一致**（in-crate `both_forms_render_identically`
逐字快照钉住）。

**程序化验证**（`cargo test --offline --features gpui-support --test gpui_embed_contract`）：

- `takeover_form_component_release_recycles_session` — 路径 A 释放即回收
- `host_form_release_allows_remount` — 路径 B 释放后存活 + 重挂出历史
- `host_form_external_close_shows_disconnected_state` — 路径 B 外部关闭 → 断开态
- `dependent_form_restore_then_prompt_reaches_core` — 宿主形态恢复 + 输入提交达核心

## 3. 调试台入口（4.5，与控制面逐项对齐）

打开方式：状态行右端 **`debug ○`** 按钮（点击翻转为 `debug ●`）。开关只翻标志，
**不改变会话内容、输入与运行态**。

单输入框双用途：`input → session_id / body`（切会话时填标识，交付时填正文）。

| 按钮 | 对应控制面方法 | 行为 |
|---|---|---|
| `session_id` | `HostApi::session_id` | 输出当前会话标识 |
| `list_session` | `HostApi::list_session` | 列出会话 |
| `switch_session` | `HostApi::switch_session` | 以输入框内容为标识切会话 |
| `new_session` | `HostApi::new_session` | 新建会话 |
| `lock_input` | `HostApi::set_input_locked(true)` | 接管态：输入闸门关闭 |
| `unlock_input` | `HostApi::set_input_locked(false)` | 释放输入闸门 |
| `wait_state` | `HostApi::wait_state` | 查询等待态（**无组件也可用**） |
| `deliver` | `HostApi::deliver` | 按 `wait_id + 正文` 交付（**无组件也可用**） |

按钮集合与 `HostApi::SURFACE` **逐项对齐**，缺任一即单测红
（`debug_buttons_cover_host_surface_item_by_item`）。

## 4. 夹具冒烟步骤

### 4.1 默认路径（关窗回收 pi）

```bash
./target/debug/pi-shell-gpui &
# 确认窗口打开、会话可交互（输入回车有回复）
# 关窗 → 进程退出；确认无残留 pi：
pgrep -fl "pi" | grep -v grep
```

### 4.2 宿主路径（关窗不杀会话 + 断开态 + 重挂）

```bash
./target/debug/pi-shell-gpui --host-form --prompt "hi" &
# ① 窗口内可见会话已建立并按注入内容发起对话
# ② 外部关闭会话 → 窗口显示断开态（红字「pi 连接已关闭」）
# ③ 关窗 → 会话进程仍存活（宿主回收前）
# ④ 再开一个 --host-form 窗口挂同一会话 → 历史完整可见
```

### 4.3 启动注入（指定目录 + 初始输入）

```bash
rm -rf /tmp/bench && mkdir -p /tmp/bench/wd
cat > /tmp/bench/fake-pi.sh <<'SH'
#!/bin/sh
DIR="$(dirname "$0")"; pwd > "$DIR/cwd.txt"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$DIR/recv.log"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  printf '{"type":"response","id":"%s","success":true,"data":{}}\n' "$id"
done
SH
chmod +x /tmp/bench/fake-pi.sh

./target/debug/pi-shell-gpui --cwd /tmp/bench/wd --pi-bin /tmp/bench/fake-pi.sh --prompt "hello" &
sleep 7
cat /tmp/bench/wd/cwd.txt     # → /tmp/bench/wd（会话建在指定目录）
cat /tmp/bench/wd/recv.log    # → 含 {"type":"prompt","message":"hello",...}
```

> 假 pi 无工具桥扩展，启动会打印「工具桥握手超时」告警——**预期内，非崩溃**。

### 4.4 调试台交付（等待态观测）

1. 触发一次带等待的会话（`/trust` 或等待反馈场景，见
   [`tui-usage.md`](tui-usage.md)「等待反馈（session-wait）GPUI 冒烟步骤」）。
2. 点 `debug ●` 打开调试台 → 点 `wait_state`，观察输出区的等待态。
3. 在 `input → session_id / body` 输入交付正文 → 点 `deliver`。
4. 再点 `wait_state`：等待应已清除，会话继续。

### 4.5 工具结果图片（`read` 一张 png）

1. 准备一张 png（如 `sips -s format png screenshot.png --out /tmp/bench/a.png`）。
2. `./target/debug/pi-shell-gpui --prompt "用 read 读一下 /tmp/bench/a.png"`。
3. 工具卡文本之后应直接显示该图片：宽 ≤ `min(容器宽, 480px)`、高 ≤ 100px、
   等比且小图不放大（如 1000×500 在 800 宽窗口显示为 200×100）；无
   `[Image: …]` 占位文本行（占位行只在终端 TUI / 解码失败回退时出现）。
   图片下方**不应有大块空白**：卡片底部紧贴图片下缘（列容器高 = 图片高）。
4. 点图片本体 → 打开覆盖层预览（全窗半透明遮罩 + 居中 ≤ 窗口 90% 等比大图）；
   预览打开时键入/点击下层无效；再点任意处或按 Esc 关闭；点图片**不切换**卡片
   展开/收起。
5. 再读一张损坏的假 png（`printf 'notpng' > /tmp/bench/bad.png`）：该块位置
   回退为 `[Image: image/png]` 文本行，同卡其余内容与其它图片正常。
6. 连续重绘（流式输出中）不应反复解码卡顿；切会话/清空消息后缓存释放，图片
   来源移除时预览若开着自动关闭。

> 自动化覆盖：`cargo test --features gpui-support --lib tool_card_image` /
> `tool_image_preview`（`tool_card_image_renders_and_cache_is_pruned` /
> `tool_card_image_respects_narrow_container_width` /
> `tool_card_images_keep_order_and_fallback_per_block` /
> `tool_image_preview_opens_closes_and_consumes_interaction`）与
> `app::image::` 显示尺寸/解码/预算单测；手工窗口确认结果由操作者记录于此条。

### 4.6 输入图片附件与预览（change `add-image-attachments-and-preview`）

1. 系统剪贴板放一张图片（macOS：截图到剪贴板或预览 App 拷贝图片）。
2. `./target/debug/pi-shell-gpui`，聚焦输入框按 `ctrl+v`（macOS 亦支持 `Cmd+V`）：
   输入框上方出现缩略图（高 48px、按原图宽高比定宽），**输入框文本不被插入路径**。
3. 点缩略图右上角 `✕` → 该张删除，且不打开预览；再粘一张后点缩略图本体 →
   覆盖层居中显示原图（≤ 窗口 90% 等比），预览打开时键入/点击下层无效；
   再点任意处或按 Esc 关闭。
4. 连续粘贴到 4 张后再粘 → 黄条「附件已达上限 4…」且不新增；按 `ctrl+c` 清空
   输入与全部附件（预览若开着自动关闭）；空输入按 Backspace 删最后一张。
5. 带一张图直接回车 → 提交后附件条清空，消息区用户气泡显示 `[image]` 占位；
   pi 收到的 payload 含 `images: [{type:"image", data:<base64>, mimeType}]`
   （`PI_RUST_TUI_LOG` 或 pi 侧日志可验）。

> 自动化覆盖：`cargo test --features gpui-support --lib attachment`
> （粘贴→缩略图/删除不触发预览/预览开关与吞交互/坏图占位/退格删最后一张/缓存回收）。

## 5. 用途冻结（6.4）

- **冻结**：窗口的外观、主题、剪贴板、键位、滚动、卡片渲染等**已完成能力**
  一律保持现状，不接受在窗口上新增产品特性。
- **允许**：可驱动性（启动注入、构造路径）、可观测性（调试台、断开态、
  线程预算观测）——夹具自身的改进。
- **例外记录**：change `fix-tool-image-card-size-and-preview`（操作者直接确认）——
  修工具卡结果图片高度缺陷（宽 ≤ min(容器宽, 480px)、高 ≤ 100px、卡片高度无
  空白）并新增工具卡图片点击预览覆盖层；不改变冻结条款的其余约束。
- **新特性去处**：宿主组件（form 3b）/ 一等形态（form 1 ratatui、form 4 headless）
  / 资产观测口（form 2 渲染观测口），判定依据见
  [`Docs/roadmap.md`](roadmap.md)「阶段 5 / 形态分层」。
