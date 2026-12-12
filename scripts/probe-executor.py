"""Exercise local prerequisites without starting an SSH listener or mounting FUSE."""
import os
import shutil
import socket
import subprocess
import sys
from pathlib import Path


def available(name, check):
    try:
        check()
    except OSError as error:
        print(f"UNAVAILABLE {name}: {error}")
    else:
        print(f"PASS {name}")


def pty():
    master, slave = os.openpty()
    os.close(slave)
    os.close(master)


def fuse():
    os.close(os.open("/dev/fuse", os.O_RDWR))
    if not shutil.which("fusermount3"):
        raise FileNotFoundError("fusermount3")


def ssh():
    for tool in ("ssh", "ssh-keygen", "sshd"):
        if not shutil.which(tool) and not os.access("/usr/sbin/" + tool, os.X_OK):
            raise FileNotFoundError(tool)
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        with socket.create_connection(listener.getsockname(), timeout=3):
            listener.accept()[0].close()


available("PTY allocation", pty)
available("FUSE device and helper (mount tested in CI)", fuse)
available("loopback SSH tools and TCP (login tested in CI)", ssh)

binary = Path("target/debug/meta-harness")
if sys.platform != "linux" or not binary.is_file():
    print("UNAVAILABLE nested worker: build --bin meta-harness on Linux and re-run --probe")
    sys.exit(0)

try:
    parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    with parent, child:
        # EOF asks the worker to shut down immediately after its startup handshake.
        parent.close()
        result = subprocess.run([binary, "worker-scope"], stdin=child, capture_output=True, timeout=15)
    if result.returncode or result.stdout != b"\x01":
        detail = (result.stdout[1:] + result.stderr).decode(errors="replace").strip()
        sys.exit(f"FAIL nested worker startup: {detail or 'missing readiness response'}")
    print("PASS nested worker startup and shutdown")
except (OSError, subprocess.TimeoutExpired) as error:
    sys.exit(f"FAIL nested worker startup: {error}")
