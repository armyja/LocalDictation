"""Issue #16 verification harness: run on Windows.

1. Builds launch specs for the real argv shapes from the issue.
2. Executes the generated parameter strings for real (verifies `-m`
   resolution, quoting and that argv[0] is no longer eaten as a script).
3. Fires a real ShellExecuteW "runas" elevation (UAC consent needed on the
   console; guarded by a timeout).
"""
import os
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from local_dictation.windows_privileges import launch_spec, restart_as_admin  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
PYTHON_EXE = sys.executable
OUT = os.path.join(HERE, "elevated-marker.txt")

CASES = [
    # The issue's reproduction shape: `python.exe -m local_dictation ...`
    [os.path.join(HERE, "local_dictation", "__main__.py"),
     "--model", os.path.join(HERE, "models", "m"), "live"],
    # The issue's observed shape: interpreter copy as argv[0] with embedded -m.
    [os.path.join(HERE, "pythonw.exe"), "-m", "local_dictation",
     "--model", os.path.join(HERE, "models", "m"), "live"],
    # Interpreter copy without embedded -m.
    [os.path.join(HERE, "pythonw.exe"), "--model", os.path.join(HERE, "models", "m"), "live"],
]

failures = 0
for index, argv in enumerate(CASES):
    exe, params, cwd = launch_spec(argv=argv, executable=PYTHON_EXE, frozen=False, cwd=HERE)
    print(f"case{index}: exe={exe}\n         params={params}")
    # argv[0] must not ride along as a script argument in any source shape
    # here (entry script excluded: cases use __main__.py / interpreter copies).
    if argv[0] in params:
        print(f"case{index}: FAIL argv[0] leaked into params")
        failures += 1
    result = subprocess.run(f'"{exe}" {params}', cwd=cwd, capture_output=True, text=True,
                            shell=True)
    print(f"         exec exit={result.returncode} out={result.stdout.strip()[:120]}")
    if result.returncode != 0 or "ARGV:" not in result.stdout:
        print(f"         FAIL exec: {result.stderr.strip()[:160]}")
        failures += 1

# Old (buggy) behaviour for comparison: parameters = entire argv. Use the
# real interpreter as argv[0] so python.exe tries to parse a PE file as
# source (the issue's SyntaxError shape).
old_argv = [sys.executable, "-m", "local_dictation", "--model", "m", "live"]
old_params = subprocess.list2cmdline(list(old_argv))
old_result = subprocess.run(f'"{PYTHON_EXE}" {old_params}', cwd=HERE,
                            capture_output=True, text=True, shell=True)
print(f"old-behaviour: params={old_params}")
print(f"               exit={old_result.returncode} err={old_result.stderr.strip().splitlines()[-1][:140] if old_result.stderr.strip() else ''}")
if old_result.returncode == 0:
    print("old-behaviour: FAIL expected the pre-fix shape to die")
    failures += 1

# Real runas: the elevated stub writes a marker file; UAC must be approved on
# the console. Bounded wait so an unattended machine cannot hang forever.
done = threading.Event()


def fire():
    try:
        code = restart_as_admin(
            argv=[os.path.join(HERE, "local_dictation", "__main__.py"), "--model", "m", "live"],
            executable=PYTHON_EXE,
            frozen=False,
            cwd=HERE,
        )
        print(f"runas: ShellExecute returned {code}")
    except Exception as error:  # noqa: BLE001
        print(f"runas: {error}")
    finally:
        done.set()


if os.path.exists(OUT):
    os.remove(OUT)
thread = threading.Thread(target=fire, daemon=True)
thread.start()
marker = done.wait(60)
if not marker:
    print("runas: still waiting for UAC consent after 60s (approve on the console)")
for _ in range(20):
    if os.path.exists(OUT):
        print(f"runas: marker={open(OUT, encoding='utf-8').read().strip()}")
        break
    time.sleep(1)
else:
    print("runas: no marker yet (UAC may still be pending)")

print("HARNESS_DONE")
sys.exit(1 if failures else 0)