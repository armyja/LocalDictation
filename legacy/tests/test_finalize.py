import unittest
from unittest.mock import patch

from local_dictation.finalize import finalize_text


class _Profile:
    contextual_aliases = {"词": ("Term",)}
    context_evidence = {"Term": {"缓存": 1}}
    suppressed_terms = {"Term": 2}

    def format(self, text, final=False):
        return f"{text}{'。' if final else ''}"


class FinalizeTests(unittest.TestCase):
    def test_finalization_uses_the_shared_context_path_after_formatting(self):
        profile = _Profile()
        with patch("local_dictation.finalize.disambiguate_context", return_value=("Term。", [])) as run:
            result = finalize_text(
                profile,
                "词",
                final=True,
                rolling_context=("前一句",),
                scene_hint="代码/终端",
            )
        self.assertEqual(result, ("Term。", []))
        run.assert_called_once_with(
            "词。",
            profile.contextual_aliases,
            None,
            rolling_context=("前一句",),
            scene_hint="代码/终端",
            context_evidence=profile.context_evidence,
            suppressed_terms=profile.suppressed_terms,
        )

    def test_preview_finalization_skips_contextual_correction(self):
        with patch("local_dictation.finalize.disambiguate_context") as run:
            result = finalize_text(_Profile(), "词", final=False)
        self.assertEqual(result, ("词", []))
        run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
