"""Install the ZIP from stdin on the mounted web volume."""

import hashlib
import os
from pathlib import Path
import shutil
import sys
import tempfile
import zipfile


def install(root, version):
    releases = root / "releases"
    releases.mkdir(exist_ok=True)
    destination = releases / version
    with tempfile.TemporaryDirectory(dir=root) as temp:
        work = Path(temp)
        archive = work / "web.zip"
        with archive.open("wb") as output:
            shutil.copyfileobj(sys.stdin.buffer, output)
        with archive.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()

        if not destination.exists():
            staged = work / "release"
            staged.mkdir()
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(staged)
            index = staged / "index.html"
            if not index.is_file() or index.stat().st_size == 0:
                sys.exit("ZIP 루트에 비어 있지 않은 index.html이 필요합니다.")
            (staged / ".sha256").write_text(digest)
            try:
                staged.rename(destination)
            except OSError:
                # A concurrent upload may have published the same version.
                if not destination.is_dir():
                    raise

        if (destination / ".sha256").read_text() != digest:
            sys.exit(f"같은 버전에 다른 ZIP이 이미 있습니다: {version}")
        link = work / "current"
        link.symlink_to(Path("releases") / version)
        os.replace(link, root / "current")
        print(f"웹 배포 완료: {version} ({digest})")


if __name__ == "__main__":
    install(Path(sys.argv[1]), sys.argv[2])
