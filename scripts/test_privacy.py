"""Exercise the privacy scanner and the actual hooks in isolated Git repositories."""

import io
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
import zlib


ROOT = Path(__file__).resolve().parents[1]
SCANNER = "scripts/check_privacy.py"
TERM = "FictionalGlyph"


def png(with_metadata):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    # One RGB pixel. Store the DEFLATE block uncompressed to guarantee a literal match.
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
        + (chunk(b"tEXt", b"Comment\0Qxz") if with_metadata else b"")
        + chunk(b"IDAT", zlib.compress(b"\0Qxz", level=0))
        + chunk(b"IEND", b"")
    )


class PrivacyTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo = Path(temp.name) / "repo"
        self.repo.mkdir()
        self.env = {
            k: v for k, v in os.environ.items()
            if not k.startswith(("GIT_", "GITHUB_", "EPT_PRIVACY_"))
        }
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Test Contributor")
        self.git("config", "user.email", "contributor@example.invalid")
        for path in (SCANNER, ".githooks/pre-commit", ".githooks/commit-msg"):
            (self.repo / path).parent.mkdir(exist_ok=True)
            shutil.copy2(ROOT / path, self.repo / path)
        self.git("config", "core.hooksPath", ".githooks")
        self.terms = self.repo / ".git" / "privacy-terms"

    def command(self, *args, cwd=None, reject=None):
        result = subprocess.run(args, cwd=cwd or self.repo, env=self.env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.assertEqual(result.returncode, int(reject is not None), result.stdout)
        if reject is not None:
            self.assertTrue(result.stdout.strip())
            self.assertNotIn(reject.lower().encode(), result.stdout.lower())
        return result.stdout

    def git(self, *args, **kwargs):
        return self.command("git", *args, **kwargs)

    def scan(self, *args, **kwargs):
        self.command(sys.executable, str(ROOT / SCANNER), *args, **kwargs)

    def stage(self, data=b"public", name="sample"):
        (self.repo / name).write_bytes(data)
        self.git("add", "--", name)

    def test_commit_checks_index_and_message(self):
        self.terms.write_text(TERM.lower() + "\n", encoding="utf-8")
        self.stage(TERM.encode())
        (self.repo / "sample").write_bytes(b"public")
        self.git("commit", "-m", "Add sample", reject=TERM)
        self.stage()
        (self.repo / "sample").write_bytes(TERM.encode())
        self.git("commit", "-m", "Add " + TERM, reject=TERM)
        self.git("commit", "-m", "Add sample")
        self.assertEqual(self.git("show", "HEAD:sample"), b"public")
        self.scan("--history")

    def test_filename_and_binary(self):
        self.env["EPT_PRIVACY_TERMS"] = "unrelated\n" + TERM.upper()
        self.stage(name=TERM)
        self.scan("--staged", reject=TERM)
        self.git("rm", "--cached", "-q", TERM)
        for encoding in ("utf-8", "utf-16le", "utf-16be"):
            with self.subTest(encoding=encoding):
                self.stage(b"\xff\0" + TERM.encode(encoding) + b"\0")
                self.scan("--staged", reject=TERM)

    def test_png_pixels_and_metadata(self):
        self.env["EPT_PRIVACY_TERMS"] = "qxz"
        self.assertIn(b"Qxz", png(False))
        self.stage(png(False), "sample.png")
        self.scan("--staged")
        self.stage(png(True), "sample.png")
        self.scan("--staged", reject="Qxz")

    def test_builtin_patterns(self):
        for value in (
            "/ho" + "me/synthetic/notes",
            "-----BEGIN " + "PRIVATE KEY-----",
            "gh" + "p_" + "A" * 36,
            "https://" + "login:sample@example.invalid",
        ):
            with self.subTest(pattern=value[:4]):
                self.stage(value.encode())
                self.scan("--staged", reject=value)
        self.stage()
        self.stage(name=".env." + "local")
        self.scan("--staged", reject=".env.local")

    def archive(self, content=b"public", name="sample", comment="public"):
        path = self.repo / "source.tar.gz"
        with tarfile.open(path, "w:gz", pax_headers={"comment": comment}) as archive:
            member = tarfile.TarInfo(name)
            member.size = len(content)
            archive.addfile(member, io.BytesIO(content))
        return path

    def test_archive_scans_paths_metadata_and_binary_content(self):
        self.scan("--archive", self.archive())
        home = "/ho" + "me/" + TERM
        self.scan("--archive", self.archive(name=home), reject=TERM)
        self.scan("--archive", self.archive(comment=home), reject=TERM)
        windows = "Z:" + "\\Users\\" + TERM
        for content in (
            b"\xff<dc:title>" + windows.encode() + b"</dc:title>",
            home.encode("utf-16le"),
            b"-----BEGIN " + b"PRIVATE KEY-----",
        ):
            self.scan("--archive", self.archive(content), reject=TERM)
        self.env["EPT_PRIVACY_TERMS"] = TERM
        self.scan("--archive", self.archive(TERM.encode()), reject=TERM)

    def test_archive_scans_compressed_design_metadata(self):
        design = io.BytesIO()
        with zipfile.ZipFile(design, "w", compression=zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("metadata", "/Us" + "ers/" + TERM)
        self.assertNotIn(TERM.encode(), design.getvalue())
        self.scan("--archive", self.archive(design.getvalue(), "sample.figcraft"), reject=TERM)

    def test_archive_rejects_incomplete_or_unreadable_input(self):
        path = self.archive()
        path.write_bytes(path.read_bytes()[:-1])
        self.scan("--archive", path, reject=str(path))
        self.scan("--archive", self.archive(b"invalid", "sample.figcraft"), reject=TERM)

    def test_identities(self):
        self.stage()
        address = "test@" + "fictional-mail.local"
        for variable in ("GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"):
            with self.subTest(variable=variable):
                self.env[variable] = address
                self.scan("--staged", reject=address)
                del self.env[variable]

    def test_history_includes_removed_content(self):
        self.stage()
        self.git("commit", "-m", "Start")
        self.stage(TERM.encode())
        self.git("commit", "-m", "Change sample")
        self.stage()
        self.git("commit", "-m", "Restore sample")
        self.scan("--history")
        self.env["EPT_PRIVACY_TERMS"] = TERM
        self.scan("--staged")
        self.scan("--history", reject=TERM)

    def test_history_includes_message_and_pull_request_ref(self):
        self.stage()
        self.git("commit", "-m", TERM)
        self.env["EPT_PRIVACY_TERMS"] = TERM
        self.scan("--history", reject=TERM)
        self.env["EPT_PRIVACY_TERMS"] = "synthetic-branch"
        self.env["GITHUB_HEAD_REF"] = "review/synthetic-branch"
        self.scan("--history", reject="synthetic-branch")

    def test_annotated_tag_at_head(self):
        self.stage()
        self.git("commit", "-m", "Start")
        self.git("tag", "-a", "preview", "-m", TERM)
        self.scan("--history")
        self.env["EPT_PRIVACY_TERMS"] = TERM
        self.scan("--history", reject=TERM)

    def test_shallow_history_fails(self):
        self.stage()
        self.git("commit", "-m", "Start")
        shallow = self.repo.parent / "shallow"
        self.git("clone", "--no-local", "--depth=1", ".", str(shallow))
        self.scan("--history", cwd=shallow, reject=str(shallow))


if __name__ == "__main__":
    unittest.main()
