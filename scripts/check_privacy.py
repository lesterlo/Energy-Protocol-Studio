"""Check staged Git objects, a source archive, a message or Git history without echoing content."""

import gzip
import io
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import zipfile
import zlib


class Finding(Exception):
    """Only fixed labels, ordinals and Git object IDs may appear in diagnostics."""


def git(*args, data=b""):
    return subprocess.run(
        ["git", "--no-replace-objects", *args], input=data, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, check=True,
    ).stdout


def load_terms():
    path = Path(os.fsdecode(git("rev-parse", "--git-path", "privacy-terms").rstrip(b"\n")))
    try:
        local = path.read_text(encoding="utf-8-sig")
    except FileNotFoundError:
        local = ""
    sources = (local, os.environ.get("EPT_PRIVACY_TERMS", ""))
    return {line.strip().casefold() for source in sources for line in source.splitlines()
            if line.strip()}


RULES = {
    "user home path": re.compile(r"(?:[a-z]:[\\/]+|(?<![\w.-])/)(?:users|home)[\\/]+[\w.-]"),
    "private key": re.compile(r"-----begin (?:[a-z0-9-]+ )*private key-----"),
    "credential in URL": re.compile(r"[a-z][a-z0-9+.-]{0,31}://[^/\s:@]*:[^/\s@]+@"),
    "credential token": re.compile(
        r"gh[pousr]_[a-z0-9]{30,}|github_pat_[a-z0-9_]{30,}|"
        r"xox[baprs]-[a-z0-9-]{20,}|(?:akia|asia)[a-z0-9]{16}\b"
    ),
}
PRIVATE_NAME = re.compile(
    r"privacy-terms|\.env(?:\..+)?|id_(?:rsa|dsa|ecdsa|ed25519)", re.IGNORECASE
)
PUBLIC_EMAIL = re.compile(
    rb"[^\s@<>]+@(?:(?:users\.)?noreply\.github\.com|(?:[\w-]+\.)*"
    rb"(?:example\.(?:com|net|org)|example|test|invalid|localhost))|noreply@github\.com",
    re.IGNORECASE,
)


def without_pixels(data):
    """Skip compressed PNG image chunks only after validating framing and CRCs."""
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        return data
    offset = 8
    metadata = []
    while offset + 12 <= len(data):
        size = int.from_bytes(data[offset:offset + 4], "big")
        kind = data[offset + 4:offset + 8]
        end = offset + 8 + size
        if end + 4 > len(data) or (offset == 8 and (kind != b"IHDR" or size != 13)):
            break
        if zlib.crc32(data[offset + 4:end]) != int.from_bytes(data[end:end + 4], "big"):
            break
        if kind != b"IDAT":
            metadata.append(data[offset + 8:end])
        offset = end + 4
        if kind == b"IEND" and size == 0:
            return b"\n".join(metadata + [data[offset:]])
    return data


def strings(data):
    yield data.decode("utf-8", "replace").casefold()
    # Binary strings may begin at either byte alignment.
    if b"\0" in data:
        for encoding in ("utf-16-le", "utf-16-be"):
            for start in (0, 1):
                yield data[start:].decode(encoding, "replace").casefold()


class Scanner:
    def __init__(self):
        self.terms = load_terms()
        self.objects = {}

    def check(self, data, location):
        for text in strings(data):
            if any(term in text for term in self.terms):
                raise Finding(f"{location} contains a configured private term")
            for reason, pattern in RULES.items():
                if pattern.search(text):
                    raise Finding(f"{location} contains a {reason}")

    def identity(self, data, location):
        self.check(data, location)
        match = re.search(rb"<([^<>]*)>(?: [0-9]+ [+-][0-9]{4})?$", data)
        if not match or not PUBLIC_EMAIL.fullmatch(match[1]):
            raise Finding(f"{location} needs a public noreply or test email")

    def filename(self, name, location):
        self.check(name, location)
        if PRIVATE_NAME.fullmatch(os.fsdecode(name.rsplit(b"/", 1)[-1])):
            raise Finding(f"{location} has a private filename")

    def file(self, mode, oid, name, location):
        self.filename(name, location)
        if mode != b"160000":  # Gitlink contents belong to another repository.
            self.objects[oid] = "blob"

    def archive(self, path):
        # Read through the gzip trailer to validate the checksum before scanning.
        data = gzip.decompress(path.read_bytes())
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as archive:
            files = 0
            offset = 0
            for i, member in enumerate(archive, 1):
                location = f"archive entry {i}"
                self.filename(os.fsencode(member.name), location)
                # Include extended and global PAX headers, not just the resolved name.
                self.check(data[offset:member.offset_data], location)
                offset = member.offset_data + member.size
                if member.isdir():
                    continue
                if not member.isfile():
                    raise Finding(f"{location} is not a regular file")
                files += 1
                content = archive.extractfile(member).read()
                self.check(without_pixels(content), location)
                # Design documents are ZIP containers with compressed metadata.
                if member.name.endswith(".figcraft") or content.startswith(b"PK\x03\x04"):
                    with zipfile.ZipFile(io.BytesIO(content)) as design:
                        for item in design.infolist():
                            self.filename(os.fsencode(item.filename), location)
                            self.check(without_pixels(design.read(item)), location)
            # tarfile otherwise stops silently at the first invalid or zero header.
            tail = data[archive.offset:]
            if not files or len(tail) < 1024 or any(tail):
                raise Finding("invalid or incomplete source archive")

    def staged(self):
        for role in ("AUTHOR", "COMMITTER"):
            self.identity(git("var", f"GIT_{role}_IDENT").rstrip(b"\n"), role.lower())
        entries = git("ls-files", "--stage", "--full-name", "-z", "--", ":/").split(b"\0")
        for i, entry in enumerate(entries[:-1], 1):
            fields, name = entry.split(b"\t", 1)
            mode, oid, stage = fields.split()
            if stage != b"0":
                raise Finding("resolve index conflicts before checking privacy")
            self.file(mode, oid, name, f"index entry {i}")

    def history(self):
        if git("rev-parse", "--is-shallow-repository").strip() != b"false":
            raise Finding("history checks require a full Git checkout")
        for key in ("GITHUB_HEAD_REF", "GITHUB_REF"):
            self.check(os.fsencode(os.environ.get(key, "")), key)
        commits = git("rev-list", "HEAD")
        self.objects.update(dict.fromkeys(commits.splitlines(), "commit"))
        tags = git("for-each-ref", "--points-at=HEAD", "--format=%(objectname)%09%(refname)",
                   "refs/tags")
        for line in tags.splitlines():
            oid, ref = line.split(b"\t", 1)
            self.check(ref, "tag name")
            self.objects.setdefault(oid, "tag")  # Lightweight tags point at a commit.

        # Diff every commit against its parents, keeping every added path even if
        # its blob was seen elsewhere. NUL delimiters preserve arbitrary filenames.
        changes = git("diff-tree", "--stdin", "--root", "-m", "-r", "--no-commit-id",
                      "--no-abbrev", "--no-relative", "--no-renames", "--diff-filter=AMT",
                      "--raw", "-z", data=commits)
        fields = changes.split(b"\0")
        for i in range(0, len(fields) - 1, 2):
            _, mode, _, oid, _ = fields[i].split()
            self.file(mode, oid, fields[i + 1], f"history entry {1 + i // 2}")

    def inspect(self, kind, data, location):
        if kind == "blob":
            self.check(without_pixels(data), location)
            return
        header, message = data.split(b"\n\n", 1)
        self.check(message, location)
        roles = (b"author", b"committer") if kind == "commit" else (b"tagger",)
        for role in roles:
            identity = next(line for line in header.split(b"\n") if line.startswith(role + b" "))
            self.identity(identity, f"{location} {role.decode()}")
        if kind == "tag":
            self.check(header, location)

    def inspect_objects(self):
        # One Git process and one read per distinct object, even across revisions.
        with subprocess.Popen(
            ["git", "--no-replace-objects", "cat-file", "--batch"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        ) as process:
            for oid, kind in self.objects.items():
                process.stdin.write(oid + b"\n")
                process.stdin.flush()
                actual, object_type, size = process.stdout.readline().split()
                if actual != oid or object_type.decode() != kind:
                    raise Finding("unexpected Git object")
                data = process.stdout.read(int(size))
                if len(data) != int(size) or process.stdout.read(1) != b"\n":
                    raise Finding("incomplete Git object")
                self.inspect(kind, data, f"{kind} {oid[:12].decode()}")
            process.stdin.close()
            if process.wait():
                raise Finding("Git object lookup failed")


def main(args):
    scanner = Scanner()
    if args == ["--staged"]:
        scanner.staged()
    elif args == ["--history"]:
        scanner.history()
    elif len(args) == 2 and args[0] == "--archive":
        scanner.archive(Path(args[1]))
        return
    elif len(args) == 2 and args[0] == "--message":
        scanner.check(Path(args[1]).read_bytes(), "commit message")
        return
    else:
        raise Finding("run check_privacy.py --staged | --message FILE | --history | --archive FILE")
    scanner.check(git("branch", "--show-current"), "branch")
    scanner.inspect_objects()


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Finding as error:
        sys.exit(f"Privacy check failed ({error})")
    except Exception:
        # Git and filesystem errors can themselves include sensitive paths or data.
        sys.exit("Privacy check failed (unable to read Git data, terms, archive or message)")
