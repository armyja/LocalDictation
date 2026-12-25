import unittest

from local_dictation.windows_privileges import (
    ElevationLaunchError,
    launch_spec,
    restart_as_admin,
)


class WindowsPrivilegeLaunchTests(unittest.TestCase):
    def test_frozen_launch_uses_executable_and_quotes_user_arguments(self):
        spec = launch_spec(
            executable=r"C:\Local Dictation\LocalDictation.exe",
            argv=[r"C:\Local Dictation\LocalDictation.exe", "--settings", r"C:\User Data\settings.json"],
            frozen=True,
            cwd=r"C:\Local Dictation",
        )
        self.assertEqual(spec, (
            r"C:\Local Dictation\LocalDictation.exe",
            '--settings "C:\\User Data\\settings.json"',
            r"C:\Local Dictation",
        ))

    def test_python_launch_includes_entry_script(self):
        spec = launch_spec(
            executable=r"C:\Python\python.exe",
            argv=[r"C:\repo\packaging\windows\entry.py", "live"],
            frozen=False,
            cwd=r"C:\repo",
        )
        self.assertEqual(spec, (
            r"C:\Python\python.exe",
            r"C:\repo\packaging\windows\entry.py live",
            r"C:\repo",
        ))

    def test_extra_settings_argument_is_added_before_the_subcommand(self):
        spec = launch_spec(
            executable=r"C:\LocalDictation.exe",
            argv=[r"C:\LocalDictation.exe", "--model", r"C:\model", "live"],
            frozen=True,
            cwd="C:\\",
            extra_args=("--settings", r"C:\Users\Sam User\settings.json"),
        )
        self.assertEqual(spec[1],
                         '--model C:\\model --settings "C:\\Users\\Sam User\\settings.json" live')

    # --- issue #16: source-mode relaunch must not pass argv[0] to python.exe ---

    def test_module_launch_rebuilds_minus_m_invocation(self):
        # `python.exe -m local_dictation ...` sets argv[0] to the package's
        # __main__.py; re-executing that file directly breaks relative
        # imports, so the spec must become `-m local_dictation ...`.
        spec = launch_spec(
            executable=r"C:\venv\Scripts\python.exe",
            argv=[r"C:\repo\local_dictation\__main__.py", "--model", r"models\m", "live"],
            frozen=False,
            cwd=r"C:\repo",
        )
        self.assertEqual(spec, (
            r"C:\venv\Scripts\python.exe",
            r"-m local_dictation --model models\m live",
            r"C:\repo",
        ))

    def test_interpreter_argv_with_embedded_minus_m_drops_argv0(self):
        # Observed shape: argv[0] is pythonw.exe and the caller already
        # embedded `-m local_dictation`; pythonw.exe must not ride along as
        # a script argument (the SyntaxError from issue #16).
        spec = launch_spec(
            executable=r"C:\venv\Scripts\python.exe",
            argv=[r"C:\venv\Scripts\pythonw.exe", "-m", "local_dictation",
                  "--model", r"models\m", "live"],
            frozen=False,
        )
        self.assertEqual(spec[1], r"-m local_dictation --model models\m live")
        self.assertNotIn("pythonw", spec[1])

    def test_bare_interpreter_argv0_falls_back_to_package_module(self):
        spec = launch_spec(
            executable=r"C:\venv\Scripts\python.exe",
            argv=[r"C:\venv\Scripts\pythonw.exe", "--model", r"models\m", "live"],
            frozen=False,
        )
        self.assertEqual(spec[1], r"-m local_dictation --model models\m live")

    def test_source_settings_insertion_skips_entry_without_argv0(self):
        spec = launch_spec(
            executable=r"C:\venv\Scripts\python.exe",
            argv=[r"C:\repo\local_dictation\__main__.py", "--model", r"models\m", "live"],
            frozen=False,
            cwd=r"C:\repo",
            extra_args=("--settings", r"C:\Users\Sam User\settings.json"),
        )
        self.assertEqual(
            spec[1],
            '-m local_dictation --model models\\m'
            ' --settings "C:\\Users\\Sam User\\settings.json" live',
        )

    def test_source_parameters_never_contain_argv0_for_executable_shapes(self):
        # Issue #16 acceptance: the relaunch parameters must not include
        # argv[0] whenever argv[0] is not a directly executable script.
        for argv0 in (r"C:\venv\Scripts\pythonw.exe", r"C:\venv\Scripts\python.exe",
                      r"C:\repo\local_dictation\__main__.py"):
            with self.subTest(argv0=argv0):
                spec = launch_spec(
                    executable=r"C:\venv\Scripts\python.exe",
                    argv=[argv0, "--model", r"models\m", "live"],
                    frozen=False,
                )
                self.assertFalse(spec[1].startswith('"' + argv0 + '"'))
                self.assertNotIn(argv0, spec[1])

    def test_restart_uses_runas_and_returns_only_after_success(self):
        calls = []

        def shell_execute(*args):
            calls.append(args)
            return 33

        result = restart_as_admin(
            shell_execute=shell_execute,
            executable=r"C:\LocalDictation.exe",
            argv=[r"C:\LocalDictation.exe", "--model", r"C:\model files"],
            frozen=True,
            cwd="C:\\",
        )
        self.assertEqual(result, 33)
        self.assertEqual(calls, [(
            None, "runas", r"C:\LocalDictation.exe", '--model "C:\\model files"', "C:\\", 1
        )])

    def test_restart_reports_uac_cancellation_without_claiming_success(self):
        with self.assertRaises(ElevationLaunchError) as caught:
            restart_as_admin(
                shell_execute=lambda *_: 5,
                executable="LocalDictation.exe",
                argv=["LocalDictation.exe"],
                frozen=True,
            )
        self.assertTrue(caught.exception.cancelled)


if __name__ == "__main__":
    unittest.main()
