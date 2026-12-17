#!/usr/bin/env python3
"""Task 1.2 探针：验证 trust.ts 注册的 /reload 命令链路。

流程：trusted cwd 起 pi --mode rpc -e trust.ts → get_commands 基线 →
磁盘新增 skill → prompt "/reload" → get_commands 复查。
断言：① 基线含 reload 扩展命令 ② 基线不含新 skill
      ③ prompt 返回 disposition=handled ④ 复查含新 skill ⑤ 复查仍含 reload 命令
"""
import json, os, subprocess, sys, tempfile, time, shutil, signal

HOME = os.path.expanduser("~")
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))  # 仓根（脚本在 probe-fixture-extension/ 下）
TRUST_TS = os.path.join(REPO, "bridge-extension", "trust.ts")

scratch = tempfile.mkdtemp(prefix=".pi-reload-probe-", dir=HOME)
skill_name = "probe-reload-temp"
skill_name2 = "probe-reload-temp-agents"

def make_skill(root, name):
    d = os.path.join(scratch, root, "skills", name)
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "SKILL.md"), "w") as f:
        f.write(f"---\nname: {name}\ndescription: probe skill for reload test\n---\n\n# {name}\n")
    return d

proc = subprocess.Popen(
    ["pi", "--mode", "rpc", "-e", TRUST_TS],
    cwd=scratch,
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    text=True, bufsize=1,
)

next_id = 0
events = []

def send(obj):
    global next_id
    next_id += 1
    obj = dict(obj, id=f"p{next_id}")
    proc.stdin.write(json.dumps(obj) + "\n")
    proc.stdin.flush()
    return obj["id"]

def wait_response(rid, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError("stdout EOF")
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if msg.get("id") == rid and msg.get("type") == "response":
            return msg
        events.append(msg)
    raise TimeoutError(f"no response for {rid}")

def cmd_names(data):
    return [(c.get("name"), c.get("source")) for c in (data.get("commands") or [])]

def has(data, name, source=None):
    return any(n == name and (source is None or s == source)
               for n, s in cmd_names(data))

failures = []
def check(cond, label):
    print(("PASS " if cond else "FAIL ") + label)
    if not cond:
        failures.append(label)

try:
    # ① 基线
    rid = send({"type": "get_commands"})
    base = wait_response(rid)
    check(base.get("success") is True, "get_commands 成功")
    bdata = base.get("data") or {}
    check(has(bdata, "reload", "extension"), "基线含 reload 扩展命令（trust.ts 注册生效）")
    check(not has(bdata, f"skill:{skill_name}"), "基线不含待新增 skill")

    # ② 磁盘新增 skill（两个根：.pi/skills 与 .agents/skills）
    make_skill(".pi", skill_name)
    make_skill(".agents", skill_name2)

    # ③ 触发 /reload
    rid = send({"type": "prompt", "message": "/reload"})
    resp = wait_response(rid, timeout=60)
    check(resp.get("success") is True, f"prompt /reload 成功: {resp.get('error')}")
    disp = (resp.get("data") or {}).get("disposition")
    check(disp == "handled", f"disposition=handled（实际 {disp!r}）")

    # ④ 复查
    rid = send({"type": "get_commands"})
    after = wait_response(rid)
    adata = after.get("data") or {}
    check(has(adata, f"skill:{skill_name}"), "重载后 get_commands 含新 skill（.pi/skills）")
    check(has(adata, f"skill:{skill_name2}"), "重载后 get_commands 含新 skill（.agents/skills）")
    check(has(adata, "reload", "extension"), "重载后 reload 命令仍在（扩展重启重新注册）")

    # 附：session_start(reason=reload) 事件是否转发
    reasons = [e.get("reason") for e in events
               if e.get("type") == "session_start"]
    print(f"INFO session_start reasons seen: {reasons}")

finally:
    try:
        proc.send_signal(signal.SIGTERM)
        proc.wait(timeout=5)
    except Exception:
        proc.kill()
    # 读剩余 stderr 供诊断
    try:
        err = proc.stderr.read()
        if err.strip():
            print("--- pi stderr (tail) ---")
            print("\n".join(err.strip().splitlines()[-10:]))
    except Exception:
        pass
    shutil.rmtree(scratch, ignore_errors=True)

print("RESULT:", "ALL PASS" if not failures else f"{len(failures)} FAILURES")
sys.exit(1 if failures else 0)
