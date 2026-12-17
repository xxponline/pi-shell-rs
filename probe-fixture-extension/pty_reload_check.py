#!/usr/bin/env python3
"""Task 5.3：真实 pi + PTY 端到端验证 /reload（change reload-pi-resources-via-extension）。

流程（trusted cwd 临时项目，跑在真实 alt-screen TUI 里；pyte 还原屏幕文本）：
  1. 启动前落 skill-a → 启动 TUI → 键入 /pskill → 补全应含 skill:pskill-a（启动拉取）
  2. 磁盘新增 skill-b → 输入 /reload 回车 → 等绿条「pi 资源已重载」
  3. 键入 /skill:pskill-b → 菜单应出现 skill:pskill-b（重拉生效）→ 回车提交
  4. 等 skill 正文标记 PTY-RELOAD-MARKER-B-42 出现在消息区（调用展开生效）
  5. /quit 退出
任一步超时即失败并打印已还原屏幕。
"""
import os, pty, re, fcntl, struct, termios, select, subprocess, sys, time, shutil, tempfile
import pyte

HOME = os.path.expanduser("~")
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(REPO, "target", "debug", "pi-shell-rs")
MARKER_B = "PTY-RELOAD-MARKER-B-42"

screen = pyte.Screen(120, 40)
stream = pyte.Stream(screen)
raw = bytearray()

def screen_text() -> str:
    """从 pyte 单元格缓冲重建可见文本（绕开 display 对空 data 的断言崩溃）。"""
    lines = []
    for y in range(screen.lines):
        row = screen.buffer[y]
        chars = []
        for x in range(screen.columns):
            if x not in row:
                chars.append(" ")       # 未写入的空白格
                continue
            data = row[x].data
            if data == "":
                continue                # 宽字符占位格（前一格已产出本体）
            chars.append(data)
        lines.append("".join(chars).rstrip())
    return "\n".join(lines)

def pump(timeout):
    """读一段 PTY 输出喂给 VT 解析器。"""
    r, _, _ = select.select([master], [], [], timeout)
    if r:
        try:
            chunk = os.read(master, 65536)
        except OSError:
            return False
        if not chunk:
            return False
        raw.extend(chunk)
        stream.feed(chunk.decode("utf-8", "replace"))
    return True

def wait_for(needle, seconds):
    deadline = time.time() + seconds
    while time.time() < deadline:
        if needle in screen_text():
            return True
        if not pump(0.1):
            break
    return needle in screen_text()

failures = []
def check(cond, label):
    print(("PASS " if cond else "FAIL ") + label)
    if not cond:
        failures.append(label)
        print("--- screen ---")
        print(screen_text())

def send(data: bytes, delay=0.06):
    os.write(master, data)
    time.sleep(delay)
    pump(delay)

def clear_input():
    """Esc 只关菜单不清输入 → 连续退格清空输入框。"""
    send(b"\x1b", 0.2)
    send(b"\x7f" * 30, 0.3)

def make_skill(root, name, marker=None):
    d = os.path.join(scratch, root, "skills", name)
    os.makedirs(d, exist_ok=True)
    body = f"\n\n# {name}\n\n{marker}\n" if marker else f"\n\n# {name}\n"
    with open(os.path.join(d, "SKILL.md"), "w") as f:
        f.write(f"---\nname: {name}\ndescription: pty reload probe skill {name}\n---{body}")

scratch = tempfile.mkdtemp(prefix=".pi-reload-pty-", dir=HOME)
make_skill(".pi", "pskill-a")          # 启动前就有 → 验证启动拉取
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))

env = dict(os.environ)
for k in ("PI_SHELL_TOOL_BRIDGE_ADDR", "PI_SHELL_TOOL_BRIDGE_TOKEN"):
    env.pop(k, None)
env.setdefault("TERM", "xterm-256color")

proc = subprocess.Popen(
    [BIN], cwd=scratch, stdin=slave, stdout=slave, stderr=slave,
    env=env, close_fds=True,
)
os.close(slave)

try:
    # 1) 启动 + 启动拉取的补全（过滤输入使 skill 项落在首屏 5 行内）
    time.sleep(3)
    pump(0.5)
    send(b"/pskill")
    ok = wait_for("skill:pskill-a", 30)
    check(ok, "启动补全含 skill:pskill-a（启动拉取）")
    clear_input()

    # 2) 新增 skill-b → /reload → 绿条
    make_skill(".pi", "pskill-b", MARKER_B)
    time.sleep(0.3)
    send(b"/reload")
    send(b"\r")
    ok = wait_for("pi 资源已重载", 30)
    check(ok, "/reload 绿条「pi 资源已重载」")

    # 3) 重载后的补全含 skill:pskill-b（菜单出现即重拉生效）
    clear_input()
    send(b"/skill:pskill-b")
    ok = wait_for("skill:pskill-b", 10)
    check(ok, "重载后补全含 skill:pskill-b（重拉生效）")

    # 4) 回车：先应用选中补全再提交 → pi 展开 skill 正文进模型
    send(b"\r")
    ok = wait_for(MARKER_B, 120)
    check(ok, "skill 调用展开（正文标记进消息区）")

    # 5) 退出
    time.sleep(0.5)
    clear_input()
    send(b"/quit\r")
    for _ in range(50):
        if proc.poll() is not None:
            break
        time.sleep(0.2)
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
finally:
    if proc.poll() is None:
        proc.kill()
    try:
        os.close(master)
    except OSError:
        pass

# ── 降级路径：PI_BIN 包装器剥掉 -e（注入扩展缺席）→ 黄条如实降级 ──
wrapper = os.path.join(tempfile.gettempdir(), f"pi-noext-{os.getpid()}.sh")
with open(wrapper, "w") as f:
    f.write(
        "#!/bin/bash\n"
        "filtered=(); skip=0\n"
        "for a in \"$@\"; do\n"
        "  if [ $skip -eq 1 ]; then skip=0; continue; fi\n"
        "  if [ \"$a\" = \"-e\" ]; then skip=1; continue; fi\n"
        "  filtered+=(\"$a\")\n"
        "done\n"
        "exec pi \"${filtered[@]}\"\n"
    )
os.chmod(wrapper, 0o755)

screen = pyte.Screen(120, 40)
stream = pyte.Stream(screen)
raw.clear()
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
env2 = dict(os.environ)
env2["PI_BIN"] = wrapper
for k in ("PI_SHELL_TOOL_BRIDGE_ADDR", "PI_SHELL_TOOL_BRIDGE_TOKEN"):
    env2.pop(k, None)
proc2 = subprocess.Popen(
    [BIN], cwd=scratch, stdin=slave, stdout=slave, stderr=slave,
    env=env2, close_fds=True,
)
os.close(slave)
try:
    time.sleep(3)
    pump(0.5)
    send(b"/reload")
    send(b"\r")
    ok = wait_for("pi 侧资源未重载", 30)
    check(ok, "扩展缺席时降级黄条「pi 侧资源未重载，仅本地缓存已失效」")
    time.sleep(0.5)
    clear_input()
    send(b"/quit\r")
    for _ in range(50):
        if proc2.poll() is not None:
            break
        time.sleep(0.2)
    if proc2.poll() is None:
        proc2.terminate()
        try:
            proc2.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc2.kill()
finally:
    if proc2.poll() is None:
        proc2.kill()
    try:
        os.close(master)
    except OSError:
        pass
    try:
        os.remove(wrapper)
    except OSError:
        pass
    shutil.rmtree(scratch, ignore_errors=True)

print("RESULT:", "ALL PASS" if not failures else f"{len(failures)} FAILURES: {failures}")
sys.exit(1 if failures else 0)
