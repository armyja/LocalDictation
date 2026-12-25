"""Exercise failure paths without a model, desktop or GitHub credentials."""
import hashlib
from pathlib import Path
import sys
import tempfile
import unittest
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/windows"))
import package_beta as beta


class DeliveryTests(unittest.TestCase):
    commit = "ab" * 20

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_branch_names_cannot_create_release_filenames(self):
        self.assertEqual(beta.version("refs/heads/v1.0.0-beta.3", self.commit), "snapshot-abababababab")
        self.assertEqual(beta.version("refs/tags/v1.0.0-beta.3", self.commit), "v1.0.0-beta.3")
        for tag in ("v1.0.0", "v1.0.0-beta.0", "v1.0.0-beta.1/test", "v0x1y2-beta.1"):
            with self.assertRaises(ValueError):
                beta.version("refs/tags/" + tag, self.commit)
        with self.assertRaises(ValueError):
            beta.version("refs/heads/dev", "../bad")

    def test_wrong_seed_fails_before_opening_archive(self):
        path = self.root / "seed.zip"
        path.write_bytes(b"bad seed")
        with self.assertRaisesRegex(ValueError, "checksum"):
            beta.payload(path, self.root, self.commit, "test")

    def test_seed_executables_settings_and_unknown_files_are_never_imported(self):
        seed = self.root / "fake.zip"
        expected = [*beta.DLLS, *beta.MODELS, *(f"licenses/{f}" for f in beta.NOTICES),
                    "licenses/COMPONENTS.txt"]
        with ZipFile(seed, "w") as z:
            for name in [*expected, *beta.EXES, "settings.toml", "lexicon.db", "../unknown"]:
                z.writestr(f"{beta.SEED}/{name}", b"seed")
        for name in beta.EXES:
            (self.root / name).write_bytes(b"MZ" + bytes(58) + b"\x40\0\0\0PE\0\0\x64\x86")
        with ZipFile(seed) as z:
            files = beta.assemble(z, self.root, self.commit, "test")
            self.assertEqual(set(files), {*expected, *beta.EXES, "LICENSE.txt"})
            self.assertTrue(all(files[n].startswith(b"MZ") for n in beta.EXES))
            (self.root / beta.DLLS[0]).write_bytes(b"other runtime")
            with self.assertRaisesRegex(ValueError, "runtime"):
                beta.assemble(z, self.root, self.commit, "test")

    def test_archives_have_identical_programs_and_complete_checksums(self):
        files = {name: name.encode() for name in [*beta.EXES, *beta.DLLS, *beta.MODELS]}
        files["licenses/COMPONENTS.txt"] = b"notices"
        for light in (False, True):
            path = beta.write_zip(self.root, files, self.commit, "test", light)
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            self.assertEqual(path.with_suffix(".zip.sha256").read_text().strip(), f"{digest}  {path.name}")
            with ZipFile(path) as z:
                prefix = path.stem + "/"
                members = {n.removeprefix(prefix): z.read(n) for n in z.namelist()}
            sums = members.pop("SHA256SUMS.txt").decode("ascii").splitlines()
            self.assertEqual(sums, [
                f"{hashlib.sha256(members[n]).hexdigest()}  {n}" for n in sorted(members)
            ])
            self.assertIn(self.commit.encode(), members["README.txt"])
            self.assertEqual({n for n in members if n.startswith("models/")},
                             set() if light else set(beta.MODELS))
            for name in (*beta.EXES, *beta.DLLS):
                self.assertEqual(files[name], members[name])

    def test_wrong_machine_type_is_rejected(self):
        stub = self.root / "stub.exe"
        stub.write_bytes(b"MZ" + bytes(58) + b"\x40\0\0\0PE\0\0\x4c\x01")
        with self.assertRaisesRegex(ValueError, "x64"):
            beta.executable(stub)

    def test_debug_fixture_and_publication_boundaries(self):
        workflows = ROOT / ".github/workflows"
        debug = (workflows / "windows-debug-zip.yml").read_text(encoding="utf-8")
        fixture = "apps/ld-edit-harness/fixtures/input-targets.html"
        self.assertIn(fixture, debug)
        self.assertTrue((ROOT / fixture).is_file())
        self.assertNotIn("tests/fixtures/", debug)
        release = (workflows / "windows-beta.yml").read_text(encoding="utf-8")
        build, draft = release.split("\n  draft:\n")
        self.assertNotIn("contents: write", build)
        self.assertIn("git merge-base --is-ancestor", build)
        self.assertIn("github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')", draft)
        self.assertIn("--draft --prerelease --verify-tag --latest=false", draft)
        pages = (workflows / "docs-pages.yml").read_text(encoding="utf-8")
        self.assertIn("github.event_name == 'workflow_dispatch' && inputs.deploy &&", pages)


if __name__ == "__main__":
    unittest.main()
