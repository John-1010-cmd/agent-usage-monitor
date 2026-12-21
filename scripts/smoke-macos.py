import hashlib
import os
import selectors
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
DEBUG = ROOT / "src-tauri/target/debug"
BINARY = DEBUG / "agent-usage-monitor"
SEED = DEBUG / "examples/seed_dashboard_smoke"
LEDGER = Path("Library/Application Support/io.github.john1010cmd.agentusagemonitor/usage.sqlite3")
PHASES = ("preview-open", "review-open", "review-check", "preview-check", "start", "local-kimi", "sample-kimi-entry",
          "local-codex", "sample-codex-entry", "sample-all", "sample-kimi",
          "sample-codex", "sample-all-again", "return")
QUIT_BY_PID = """ObjC.import('AppKit');
function run(argv) {
  const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(Number(argv[0]));
  return app && !app.isNil() && app.terminate ? 'requested' : 'not requested';
}"""


class SmokeFailure(RuntimeError):
    pass


def wait_for_window(proc, scenario):
    ready = f"aum-smoke: {scenario}: dashboard verified; visible=true".encode("ascii")
    failures = {f"aum-smoke: {scenario}: failed at {phase}".encode("ascii"): phase for phase in PHASES}
    deadline = time.monotonic() + 45
    pending = b""
    with selectors.DefaultSelector() as selector:
        selector.register(proc.stdout, selectors.EVENT_READ)
        while selector.select(max(0, deadline - time.monotonic())):
            chunk = os.read(proc.stdout.fileno(), 4096)
            if not chunk:
                break
            *lines, pending = (pending + chunk).split(b"\n")
            for line in lines:
                if line in failures:
                    raise SmokeFailure(f"{scenario}：主窗口未通过 {failures[line]} 阶段的可见内容检查。")
                if line == ready:
                    return
            if time.monotonic() >= deadline or len(pending) > 4096:
                break
    raise SmokeFailure(f"{scenario}：未收到主窗口可见且完成全部对账步骤的信号。")


def ledger_files(ledger):
    return [ledger.with_name(ledger.name + suffix) for suffix in ("", "-journal", "-wal", "-shm")]


def ledger_fingerprint(ledger):
    files = []
    for path in ledger_files(ledger):
        try:
            metadata = path.lstat()
        except FileNotFoundError:
            files.append(None)
            continue
        if not stat.S_ISREG(metadata.st_mode):
            raise SmokeFailure("隔离账本或边车不是普通文件。")
        files.append((metadata.st_dev, metadata.st_ino, metadata.st_size,
                      metadata.st_mtime_ns, metadata.st_ctime_ns, hashlib.sha256(path.read_bytes()).digest()))
    return tuple(files)


def run_scenario(work, scenario):
    with tempfile.TemporaryDirectory(prefix=f"smoke-{scenario}-", dir=work) as dirname:
        root = Path(dirname)
        for name in ("home", "tmp", "kimi", "codex", "claude"):
            (root / name).mkdir(mode=0o700)
        env = {
            "HOME": str(root / "home"), "CFFIXED_USER_HOME": str(root / "home"),
            "TMPDIR": str(root / "tmp") + "/", "PATH": "/usr/bin:/bin", "LANG": "en_US.UTF-8",
            "KIMI_CODE_HOME": str(root / "kimi"), "CODEX_HOME": str(root / "codex"),
            "CLAUDE_CONFIG_DIR": str(root / "claude"), "AUM_SMOKE_TEST": "1",
            "AUM_SMOKE_SCENARIO": scenario,
        }
        ledger = root / "home" / LEDGER
        if any(os.path.lexists(path) for path in ledger_files(ledger)):
            raise SmokeFailure(f"{scenario}：隔离环境在验收前已有账本或边车。")
        seeded = scenario in ("stored", "rollout", "nested", "meters")
        if seeded:
            subprocess.run([SEED], cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=10, check=True)
        before = ledger_fingerprint(ledger)
        if seeded and before[0] is None:
            raise SmokeFailure(f"{scenario}：未生成合成账本。")
        with subprocess.Popen([BINARY], cwd=root, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
            try:
                wait_for_window(proc, scenario)
                if proc.poll() is not None:
                    raise SmokeFailure(f"{scenario}：对账后应用未保持运行至系统退出请求。")
                result = subprocess.run(["/usr/bin/osascript", "-l", "JavaScript", "-e", QUIT_BY_PID, str(proc.pid)],
                                        env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, timeout=10, check=True)
                if result.stdout.strip() != b"requested" or proc.wait(timeout=10) != 0:
                    raise SmokeFailure(f"{scenario}：系统退出请求未被接受，或应用退出码不为 0。")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
        if ledger_fingerprint(ledger) != before:
            raise SmokeFailure(f"{scenario}：只读对账前后，隔离账本或边车发生变化。")


def main():
    if sys.platform != "darwin" or not all(os.access(path, os.X_OK) for path in (BINARY, SEED)):
        raise SmokeFailure("需要 macOS 和已离线构建的 Tauri debug 可执行文件及 seed_dashboard_smoke 示例。")
    work = ROOT / ".work"
    work.mkdir(mode=0o700, exist_ok=True)
    if work.is_symlink():
        raise SmokeFailure("烟测只能使用项目自身的临时目录。")
    for scenario in ("empty", "stored", "rollout", "nested", "meters"):
        try:
            run_scenario(work, scenario)
        except (OSError, subprocess.SubprocessError):
            raise SmokeFailure(f"{scenario}：无法完成隔离准备、应用运行或系统退出。") from None
    print("PASS 五个隔离主窗口均可见。无账本时显示“未运行采集”和五种来源“未观测”。"
          "stored-codex 为 43 Token，三来源均无成功记录；rollout 仅 Codex 显示预置的成功时间，"
          "本机全部与 Codex 均显示两条 synthetic-codex，"
          "每条 46 Token、输出 12，合计 92，估价 0/2（未估价）；增量导入的账本核对每条已知总输入 34；"
          "Kimi 嵌套步骤仅一笔，已知 66 Token（36/12/未知/18），未估价，只有 Kimi 有成功时间；"
          "Codex 三种计量只记两笔，各 50 Token（含缓存读 16、输出 10），合计 100，未估价；"
          "合成导入预览每场均显示 Kimi 已知 27 和 Codex 73，各一笔，各合并一条；待核对分别 1/3 项、未覆盖各 1 项；"
          "Antigravity App 已知 22，合并一条重复记录。IDE 仅知 9，另有一条待核对。"
          "格式核对每场均显示 Kimi 新增 160、Codex 90 补正到 200，两端计时覆盖均为 0/1；"
          "样例汇总及行模型随来源切换正确，返回本机仍正确；"
          "账本及边车未变化，五次按 PID 请求原生退出且退出码均为 0。")


if __name__ == "__main__":
    try:
        main()
    except SmokeFailure as error:
        sys.exit(f"FAIL：{error}")
    except (OSError, subprocess.SubprocessError):
        sys.exit("FAIL：无法准备验收的隔离环境。")
    except KeyboardInterrupt:
        sys.exit("FAIL：验收已中断。")
