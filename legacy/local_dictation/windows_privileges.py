"""Explicit, user-confirmed Windows elevation support for the portable app."""

import ctypes
import os
import subprocess
import sys


class ElevationLaunchError(RuntimeError):
    def __init__(self, code: int):
        self.code = int(code)
        self.cancelled = self.code in (5, 1223)
        description = "管理员授权被取消" if self.cancelled else f"Windows 错误 {self.code}"
        super().__init__(f"无法以管理员身份重新启动 LocalDictation：{description}")


def launch_spec(*, argv=None, executable=None, frozen=None, cwd=None, extra_args=()):
    """Return a safely quoted ShellExecuteW launch specification."""
    argv = list(sys.argv if argv is None else argv)
    executable = executable or sys.executable
    frozen = bool(getattr(sys, "frozen", False)) if frozen is None else bool(frozen)
    parameters = list(argv[1:] if frozen else argv)
    if extra_args and not any(
        arg == "--settings" or arg.startswith("--settings=") for arg in parameters
    ):
        subcommands = {"live", "serve", "wav", "config", "lexicon", "corpus"}
        first_argument = 0 if frozen else 1  # argv[0] is the source entry script otherwise.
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
