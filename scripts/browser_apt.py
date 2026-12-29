"""Share Ubuntu browser dependencies only between jobs in one CI run."""

import hashlib
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile


def missing_packages(status, output):
    if status == 0 and output.strip() == "All system dependencies are installed.":
        return []
    lines = output.strip().splitlines()
    names = [line.strip() for line in lines[1:]]
    if (status != 1 or not names or
            lines[0] != f"Missing system dependencies ({len(names)}):" or
            not all(re.fullmatch(r"[a-z0-9][a-z0-9+.-]*(?::[a-z0-9-]+)?", name) for name in names)):
        raise ValueError("Unexpected Playwright dependency list")
    return names


def download(directory):
    if os.geteuid() == 0:
        raise PermissionError("Download as the runner user")
    plan = subprocess.run(
        ["node", "node_modules/playwright/cli.js", "install-deps", "--dry-run",
         "chromium", "firefox", "webkit"],
        cwd="web", stdout=subprocess.PIPE, text=True, check=False,
    )
    names = missing_packages(plan.returncode, plan.stdout)
    directory.mkdir()
    if names:
        subprocess.run(["apt-get", "download", *names], cwd=directory, check=True)
    print(f"Downloaded {len(names)} Playwright dependencies")


def populate(directory, archives, index):
    source = os.open(directory, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        count = 0
        for name in os.listdir(source):
            package = name.partition("_")[0]
            info = os.stat(name, dir_fd=source, follow_symlinks=False)
            if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or
                    not re.fullmatch(r"[a-z0-9][a-z0-9+.-]*", package) or not name.endswith(".deb")):
                raise ValueError("Unexpected entry in browser downloads")
            version = index[package].candidate if package in index else None
            if not version or version.is_installed:
                continue
            # apt names an optimized binary after its architecture variant,
            # even when the package architecture is still amd64.
            arch = version.record.get("Architecture-Variant") or version.architecture
            expected = f"{package}_{version.version.replace(':', '%3a')}_{arch}.deb"
            if name != expected:
                # A newer candidate may have appeared since preparation.
                continue
            origins = version.origins
            if not origins or not all(o.trusted and o.origin == "Ubuntu" for o in origins):
                raise ValueError(f"Untrusted package origin for {package}")
            # Authenticate the bytes we actually publish. Never copy a path
            # after checking it, and never replace an existing cache entry.
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=source)
            with os.fdopen(fd, "rb") as stream:
                current = os.fstat(fd)
                if (not os.path.samestat(info, current) or current.st_nlink != 1
                        or current.st_size != version.size):
                    raise ValueError(f"Invalid archive for {package}")
                data = stream.read(version.size + 1)
            if len(data) != version.size or hashlib.sha256(data).hexdigest() != version.sha256:
                raise ValueError(f"Package checksum mismatch for {package}")
            with tempfile.NamedTemporaryFile(dir=archives) as verified:
                verified.write(data)
                verified.flush()
                os.fchmod(verified.fileno(), 0o644)
                try:
                    os.link(verified.name, archives / expected)
                except FileExistsError:
                    continue
                count += 1
        return count
    finally:
        os.close(source)


if __name__ == "__main__":
    if sys.argv[1:] == ["download"]:
        download(Path("browser-debs"))
    elif sys.argv[1:] == ["restore"]:
        import apt

        restored = populate(Path("browser-debs"), Path("/var/cache/apt/archives"), apt.Cache())
        print(f"Restored {restored} verified Ubuntu packages")
    else:
        sys.exit("Usage: browser_apt.py download | restore")
