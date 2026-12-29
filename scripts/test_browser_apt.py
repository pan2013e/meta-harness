import hashlib
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

from browser_apt import missing_packages, populate


class BrowserAptTest(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.artifact = Path(tmp.name) / "downloads"
        self.cache = Path(tmp.name) / "archives"
        self.artifact.mkdir()
        self.cache.mkdir()
        self.data = b"official package"
        self.name = "libsample_1%3a2.0-1_amd64.deb"
        self.source = self.artifact / self.name
        self.source.write_bytes(self.data)
        self.version = SimpleNamespace(
            version="1:2.0-1", architecture="amd64", size=len(self.data), is_installed=False,
            sha256=hashlib.sha256(self.data).hexdigest(),
            origins=[SimpleNamespace(trusted=True, origin="Ubuntu")], record={},
        )
        self.index = {"libsample": SimpleNamespace(candidate=self.version)}

    def restore(self):
        return populate(self.artifact, self.cache, self.index)

    def test_dry_run_must_match_playwright_output(self):
        self.assertEqual(missing_packages(0, "All system dependencies are installed."), [])
        self.assertEqual(missing_packages(1, "Missing system dependencies (2):\n  libsample\n  fonts-abc\n"),
                         ["libsample", "fonts-abc"])
        for output in ("failed", "Missing system dependencies (2):\n  liba",
                       "Missing system dependencies (1):\n  --custom-option"):
            with self.assertRaises(ValueError):
                missing_packages(1, output)

    def test_matches_trusted_candidate_and_never_overwrites(self):
        self.assertEqual(self.restore(), 1)
        destination = self.cache / self.name
        self.assertEqual(destination.read_bytes(), self.data)
        self.assertFalse(self.source.samefile(destination))
        destination.write_bytes(b"already present")
        self.assertEqual(self.restore(), 0)
        self.assertEqual(destination.read_bytes(), b"already present")

    def test_same_size_different_contents_are_rejected(self):
        self.source.write_bytes(b"x" * len(self.data))
        with self.assertRaises(ValueError):
            self.restore()
        self.assertFalse(list(self.cache.iterdir()))

    def test_use_only_the_architecture_variant_in_the_signed_record(self):
        self.version.record = {"Architecture-Variant": "amd64v3"}
        self.assertEqual(self.restore(), 0)
        name = "libsample_1%3a2.0-1_amd64v3.deb"
        self.source.rename(self.artifact / name)
        self.assertEqual(self.restore(), 1)
        self.assertEqual((self.cache / name).read_bytes(), self.data)
        self.assertFalse((self.cache / self.name).exists())

    def test_old_candidate_and_untrusted_origin_do_not_enter_cache(self):
        self.version.version = "new"
        self.assertEqual(self.restore(), 0)
        self.version.version = "1:2.0-1"
        self.version.origins[0].trusted = False
        with self.assertRaises(ValueError):
            self.restore()
        self.assertFalse(list(self.cache.iterdir()))

    def test_mixed_trust_cannot_supply_a_digest(self):
        self.version.origins.append(SimpleNamespace(trusted=False, origin="other"))
        with self.assertRaises(ValueError):
            self.restore()
        self.assertFalse(list(self.cache.iterdir()))

    def test_already_installed_packages_do_not_need_an_archive(self):
        self.version.is_installed = True
        self.assertEqual(self.restore(), 0)
        self.assertFalse(list(self.cache.iterdir()))

    def test_directory_link_is_not_a_source(self):
        original = self.artifact.parent / "old"
        self.artifact.rename(original)
        self.artifact.symlink_to(original, target_is_directory=True)
        with self.assertRaises(OSError):
            self.restore()
        self.assertFalse(list(self.cache.iterdir()))

    def test_incorrect_size_is_rejected(self):
        self.version.size += 1
        with self.assertRaises(ValueError):
            self.restore()
        self.assertFalse(list(self.cache.iterdir()))

    def test_linked_input_and_directories_are_rejected(self):
        alias = self.artifact.parent / "alias"
        os.link(self.source, alias)
        with self.assertRaises(ValueError):
            self.restore()
        self.source.unlink()
        self.source.mkdir()
        with self.assertRaises(ValueError):
            self.restore()
        self.assertFalse(list(self.cache.iterdir()))

    def test_symlink_is_never_followed(self):
        target = self.artifact.parent / "outside"
        self.source.rename(target)
        self.source.symlink_to(target)
        with self.assertRaises(ValueError):
            self.restore()
        self.assertFalse(list(self.cache.iterdir()))


if __name__ == "__main__":
    unittest.main()
