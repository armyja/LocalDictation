"""Explicit, user-confirmed Windows elevation support for the portable app."""

import ctypes
import ntpath
import os
import subprocess
import sys


class ElevationLaunchError(RuntimeError):
    def __init__(self, code: int):
        self.code = int(code)
        self.cancelled = self.code in (5, 1223)
        description = "管理员授权被取消" if self.cancelled else f"Windows 错误 {self.code}"
        super().__init__(f"无法以管理员身份重新启动 LocalDictation：{description}")


def _package_name():
    """Top-level package that owns this module (used to rebuild `-m` launches)."""
    parent = getattr(__spec__, "parent", "") if __spec__ else ""
    return parent.split(".")[0] or "local_dictation"


def launch_spec(*, argv=None, executable=None, frozen=None, cwd=None, extra_args=()):
    """Return a safely quoted ShellExecuteW launch specification."""
    argv = list(sys.argv if argv is None else argv)
    executable = executable or sys.executable
    frozen = bool(getattr(sys, "frozen", False)) if frozen is None else bool(frozen)
    if frozen:
        parameters = list(argv[1:])
    else:
        # Issue #16: ShellExecuteW pairs `parameters` with `executable`
        # (sys.executable), so argv[0] must never ride along as a script
        # argument unless python.exe can actually execute it. A `-m` stub,
        # an interpreter copy (python.exe/pythonw.exe) or a package
        # __main__.py all need the invocation rebuilt instead.
        arguments = list(argv[1:])
        entry = ntpath.basename(argv[0]) if argv else ""
        if arguments[:1] == ["-m"]:
            # The caller already embedded a `-m <module>` invocation.
            parameters = arguments
        elif entry == "__main__.py" and ntpath.dirname(argv[0]):
            # Started with `-m <package>`; a bare __main__.py path cannot be
            # re-executed (relative imports), so rebuild the module call.
            parameters = ["-m", ntpath.basename(ntpath.dirname(argv[0])), *arguments]
        elif entry.lower().endswith((".py", ".pyw")):
            # Direct-script start (e.g. packaging/windows/entry.py): keep it.
            parameters = list(argv)
        else:
            # argv[0] is an interpreter copy or an unrunnable stub: drop it
            # and relaunch through the owning package.
            parameters = ["-m", _package_name(), *arguments]
    if extra_args and not any(
        arg == "--settings" or arg.startswith("--settings=") for arg in parameters
    ):
        subcommands = {"live", "serve", "wav", "config", "lexicon", "corpus"}
        # In source mode the kept first parameter is the entry script (or a
        # `-m` flag); in frozen mode parameters start at the first argument.
        first_argument = 0 if frozen else 1
        insert_at = next(
            (index for index in range(first_argument, len(parameters))
             if parameters[index] in subcommands),
            len(parameters),
        )
        parameters[insert_at:insert_at] = list(extra_args)
    return executable, subprocess.list2cmdline(parameters), cwd or os.getcwd()


def restart_as_admin(*, shell_execute=None, argv=None, executable=None, frozen=None, cwd=None,
                     extra_args=()):
    """Start this app with the UAC `runas` verb; the caller exits only on success."""
    if shell_execute is None:
        if os.name != "nt":
            raise OSError("管理员模式只能在 Windows 上启动")
        shell32 = ctypes.WinDLL("shell32", use_last_error=True)
        shell_execute = shell32.ShellExecuteW
        shell_execute.argtypes = (
            ctypes.c_void_p,
            ctypes.c_wchar_p,
            ctypes.c_wchar_p,
            ctypes.c_wchar_p,
            ctypes.c_wchar_p,
            ctypes.c_int,
        )
        shell_execute.restype = ctypes.c_ssize_t

    executable, parameters, cwd = launch_spec(
        argv=argv, executable=executable, frozen=frozen, cwd=cwd, extra_args=extra_args
    )
    result = int(shell_execute(None, "runas", executable, parameters, cwd, 1))
    if result <= 32:
        raise ElevationLaunchError(result)
    return result
