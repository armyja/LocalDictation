import tempfile
import unittest
from pathlib import Path

from local_dictation import lexicon, lexicon_transfer
from local_dictation.lexicon_editor import LexiconEditor
from local_dictation.personalization import Personalization


class LexiconEditorTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "settings.toml"
        self.path.write_text('final_punctuation = false\n', encoding="utf-8")
        self.editor = LexiconEditor(self.path)

    def edit(self, term, automatic="", candidates="", **options):
        return self.editor.request({
            "action": "save", "term": term, "automatic": automatic, "candidates": candidates,
            **options,
        })

    def test_many_variants_preview_and_saved_rule_use_the_same_formatter(self):
        text = "用瑞迪斯和瑞迪思，也试锐迪斯"
        expected = "用Redis和Redis，也试锐迪斯"
        preview = self.edit("Redis", "瑞迪斯\r\n瑞迪思\n瑞迪斯", "锐迪斯", action="preview", text=text)
        self.assertEqual(preview, {"preview": expected, "matches": ["瑞迪斯 → Redis", "瑞迪思 → Redis"]})
        self.assertEqual(self.editor.groups(), [])

        group = self.edit("Redis", "瑞迪斯\n瑞迪思", "锐迪斯")["groups"][0]
        profile = Personalization(self.path)
        self.assertEqual(profile.format(text, final=True), expected)
        self.assertIn("Redis", profile.suggestions("锐迪斯", ""))
        self.edit("Redis", "瑞迪思", "瑞迪斯", previous=group)
        lexicon.rebuild_from_events(profile.lexicon_path)
        self.assertEqual(Personalization(self.path).format(text, final=True), "用瑞迪斯和Redis，也试锐迪斯")
        self.assertEqual(self.editor.groups()[0]["candidates"], ["瑞迪斯"])

    def test_automatic_variant_preserves_literal_edge_spaces_and_transfers(self):
        preview = self.edit("-", " 杠 \n", action="preview", text="A 杠 B 杠 C")
        self.assertEqual(preview["preview"], "A-B-C")
        self.assertEqual(preview["matches"], [" 杠  → -"])

        group = self.edit("-", " 杠 ")["groups"][0]
        self.assertEqual(group["automatic"], [" 杠 "])
        profile = Personalization(self.path)
        self.assertEqual(profile.format("A 杠 B 杠 C", final=True), "A-B-C")
        self.assertEqual(profile.format("A杠B杠C", final=True), "A-B-C")
        self.assertEqual(profile.format("A  杠\u3000B", final=True), "A-B")
        self.assertEqual(profile.format("杠杆和顶杠", final=True), "杠杆和顶杠")

        no_space_preview = self.edit("-", " 杠 ", action="preview", text="A杠B杠C")
        self.assertEqual(no_space_preview["preview"], "A-B-C")
        self.assertEqual(no_space_preview["matches"], [" 杠  → -"])

        other = self.path.with_name("other.toml")
        bundle = lexicon_transfer.export_file(profile.lexicon_path)
        lexicon_transfer.import_file(lexicon.lexicon_path(other), bundle)
        transferred = Personalization(other)
        self.assertEqual(transferred.format("A 杠 B 杠 C", final=True), "A-B-C")
        self.assertEqual(transferred.format("A杠B杠C", final=True), "A-B-C")

    def test_move_requires_confirming_current_owner_and_stale_edit_is_rejected(self):
        old = self.edit("Redis", "瑞迪斯", "锐迪斯")["groups"][0]
        conflict = self.edit("RediSearch", "瑞迪斯\n瑞迪思", "锐迪斯")["conflicts"]
        self.assertEqual(conflict, [("瑞迪斯", "Redis"), ("锐迪斯", "Redis")])
        self.assertEqual(self.editor.groups(), [old])
        self.edit("RediSearch", "瑞迪斯\n瑞迪思", "锐迪斯", move=conflict)
        with self.assertRaisesRegex(ValueError, "已变化"):
            self.edit("Redis", "瑞迪斯", previous=old)
        self.assertEqual(Personalization(self.path).format("使用瑞迪斯", final=True), "使用RediSearch")

    def test_abbreviations_are_whole_runs_and_survive_transfer(self):
        for word in ("MA", "VE", "MAVE"):
            self.edit(word, abbreviation=True)
        profile = Personalization(self.path)
        text = "M A、V E、M A S、MAS、MA VE、M A V E、M A S2"
        expected = "MA、VE、M A S、MAS、MA VE、MAVE、M A S2"
        self.assertEqual(profile.format(text, final=True), expected)
        self.assertEqual(profile.format("请用 M A "), "请用 M A ")
        self.assertEqual(profile.format("请用 M A", final=True), "请用 MA")
        other = self.path.with_name("other.toml")
        lexicon_transfer.import_file(lexicon.lexicon_path(other), lexicon_transfer.export_file(profile.lexicon_path))
        self.assertEqual(Personalization(other).format(text, final=True), expected)
        ma = next(group for group in self.editor.groups() if group["term"] == "MA")
        self.edit("MA", abbreviation=True, previous=ma, remove=True)
        self.assertEqual(Personalization(self.path).format("M A", final=True), "M A")

    def test_manual_configuration_and_meaningful_short_words_are_protected(self):
        self.path.write_text('[corrections]\n"瑞迪斯" = "Redis"\n', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "配置文件"):
            self.edit("RediSearch", "瑞迪斯")
        with self.assertRaisesRegex(ValueError, "单字"):
            self.edit("源", "元")
        group = self.editor.groups()[0]
        self.assertEqual(group["term"], "Redis")
        self.assertEqual(group["automatic"], ["瑞迪斯"])
        self.assertEqual(group["configured"], ["瑞迪斯"])
        migrated = self.editor.request({"action": "migrate_config"})
        self.assertEqual(migrated["groups"][0]["configured"], [])
        self.assertEqual(Personalization(self.path).manual_corrections, {})
        self.assertEqual(Personalization(self.path).learned, {"瑞迪斯": "Redis"})
