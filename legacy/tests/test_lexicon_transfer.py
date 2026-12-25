import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from local_dictation import lexicon, lexicon_transfer
from local_dictation.personalization import Personalization


class LexiconTransferTests(unittest.TestCase):
    def test_clean_transfer_restores_hotwords_and_rules_without_overwriting_local_data(self):
        with TemporaryDirectory() as directory:
            settings = Path(directory) / "settings.toml"
            settings.write_text("", encoding="utf-8")
            target = lexicon.lexicon_path(settings)
            source = Path(directory) / "home.sqlite3"
            lexicon.add_hotword(source, "林景辰", alias="林景晨", original_text="家里的完整录音转写")
            lexicon.confirm(source, "瑞迪斯", "Redis")
            lexicon.confirm(source, "本地词", "家里写法")
            lexicon.confirm(target, "本地词", "公司写法")

            file = lexicon_transfer.export_file(source)
            self.assertEqual(set(json.loads(file)), {"format", "version", "entries", "corrections"})
            self.assertNotIn("家里的完整录音转写", file.decode())
            self.assertIn("林景晨", file.decode())

            self.assertEqual(lexicon_transfer.import_file(target, file), (3, 1))
            self.assertEqual(lexicon_transfer.import_file(target, file), (0, 0))
            profile = Personalization(settings)
            self.assertIn("林景辰", profile.session_terms(""))
            self.assertEqual(profile.format("测试瑞迪斯"), "测试Redis")
            self.assertEqual(profile.format("本地词"), "公司写法")
            self.assertEqual(profile.format("今天开会"), "今天开会")

            self.assertTrue(lexicon_transfer.undo_import(target))
            self.assertFalse(lexicon_transfer.undo_import(target))
            profile = Personalization(settings)
            self.assertNotIn("林景辰", profile.session_terms(""))
            self.assertEqual(profile.format("测试瑞迪斯"), "测试瑞迪斯")
            self.assertEqual(profile.format("本地词"), "公司写法")
            self.assertEqual(len(lexicon.list_events(target)), 1)

    def test_rejects_invalid_file_and_preserves_new_local_learning(self):
        with TemporaryDirectory() as directory:
            target = Path(directory) / "work.sqlite3"
            with self.assertRaises(ValueError):
                lexicon_transfer.import_file(target, b'{"corrections":{"a":"b"}}')
            self.assertFalse(target.exists())
            source = Path(directory) / "home.sqlite3"
            lexicon.confirm(source, "瑞迪斯", "Redis")
            lexicon_transfer.import_file(target, lexicon_transfer.export_file(source))
            lexicon.confirm(target, "林景晨", "林景辰")
            with self.assertRaisesRegex(ValueError, "已有新改动"):
                lexicon_transfer.undo_import(target)
            self.assertIn("林景晨", lexicon.load_corrections(target))
