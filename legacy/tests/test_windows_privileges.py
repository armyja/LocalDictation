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
