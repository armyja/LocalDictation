import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from local_dictation import doubao_bridge


class TestDoubaoBridge(unittest.TestCase):
    def test_scratch_doc_path_uses_persistent_lock_sibling(self) -> None:
        lock = Path("/tmp/example-config/doubao-replay.lock")
        self.assertEqual(
            doubao_bridge.scratch_doc_path(lock),
            Path("/tmp/example-config/doubao-scratch.txt"),
        )
        self.assertEqual(
            doubao_bridge.scratch_doc_path(None),
            doubao_bridge.DEFAULT_SCRATCH_DOC,
        )

    def test_focus_textedit_doc_reuses_existing_window_without_open(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            doc = Path(tmp) / "doubao-scratch.txt"
            doc.write_text("existing", encoding="utf-8")
            calls: list[list[str]] = []

            def fake_run(cmd, *args, **kwargs):
                calls.append(list(cmd))
                return subprocess.CompletedProcess(cmd, 0, stdout="ok\n", stderr="")

            with mock.patch.object(doubao_bridge.subprocess, "run", side_effect=fake_run):
                doubao_bridge.focus_textedit_doc(doc)

            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][0], "osascript")
            self.assertEqual(doc.read_text(encoding="utf-8"), "existing")

    def test_focus_textedit_doc_cleans_stale_and_opens_once(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            doc = Path(tmp) / "doubao-scratch.txt"
            doc.write_text("dirty", encoding="utf-8")
            calls: list[list[str]] = []
            responses = iter(["has_stale\n", "", "", "ok\n"])

            def fake_run(cmd, *args, **kwargs):
                calls.append(list(cmd))
                out = next(responses, "ok\n")
                return subprocess.CompletedProcess(cmd, 0, stdout=out, stderr="")

            with mock.patch.object(doubao_bridge.subprocess, "run", side_effect=fake_run):
                doubao_bridge.focus_textedit_doc(doc)

            open_cmds = [c for c in calls if c[:3] == ["open", "-a", "TextEdit"]]
            self.assertEqual(len(open_cmds), 1)
            self.assertEqual(open_cmds[0][3], str(doc))
            self.assertEqual(doc.read_text(encoding="utf-8"), "")


if __name__ == "__main__":
    unittest.main()
