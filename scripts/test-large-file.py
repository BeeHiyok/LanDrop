"""Verify an existing file with two real Core endpoints and an empty disposable target."""
from pathlib import Path
import argparse
import hashlib
import os
import shutil
import subprocess
import tempfile
import threading
import time

import psutil


def digest(path, zeros=False):
    buf = bytearray(4 * 1024**2)
    zero_block = bytes(len(buf))
    hasher = hashlib.sha256()
    total = 0
    with path.open('rb', buffering=0) as file:
        while n := file.readinto(buf):
            chunk = memoryview(buf)[:n]
            if zeros and buf[:n] != zero_block[:n]:
                raise AssertionError(f'nonzero data, offset {total}')
            hasher.update(chunk)
            total += n
    assert total == path.stat().st_size
    print('sha256', hasher.hexdigest(), 'bytes', total, 'all_zero_checked', zeros, path)
    return hasher.hexdigest()


def monitor(child, done, stats):
    try:
        process = psutil.Process(child.pid)
        while not done.is_set():
            m = process.memory_info()
            stats['peak'] = max(stats['peak'], m.rss, getattr(m, 'peak_wset', 0))
            io = process.io_counters()
            stats.update(read_bytes=io.read_bytes, write_bytes=io.write_bytes)
            done.wait(0.05)
    except psutil.NoSuchProcess:
        pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('probe', type=Path)
    parser.add_argument('source', type=Path)
    parser.add_argument('scratch', type=Path)
    parser.add_argument('--zero-gib', type=int, default=None)
    args = parser.parse_args()
    exe, source, scratch = [p.resolve(strict=True) for p in (args.probe, args.source, args.scratch)]
    assert source.is_file() and scratch.is_dir()
    size = source.stat().st_size
    if args.zero_gib is not None:
        assert size == args.zero_gib * (1 << 30)
    assert shutil.disk_usage(scratch).free > size + (1 << 30)
    digest(exe)
    started = time.perf_counter()
    with tempfile.TemporaryDirectory(prefix='verified-tcp-', dir=scratch) as tmp:
        dest = Path(tmp) / 'receiver'
        cmd = [str(exe), str(source), str(dest)]
        print('cmd:', subprocess.list2cmdline(cmd))
        done = threading.Event()
        stats = {'peak': 0}
        with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              creationflags=subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0) as child:
            sampler = threading.Thread(target=monitor, args=(child, done, stats), daemon=True)
            sampler.start()
            try:
                for line in iter(child.stdout.readline, b''):
                    print(line.decode('utf-8', 'replace').rstrip())
                print('probe exit', child.wait(timeout=10))
                assert child.returncode == 0
            finally:
                done.set()
                sampler.join()
        print('transfer wall seconds', round(time.perf_counter()-started, 3), 'peak_rss_MiB',
              round(stats['peak']/1048576, 2), 'sampled_process_io', stats)
        received = dest / 'in' / source.name
        assert received.stat().st_size == size
        assert not os.path.samefile(received, source), "destination is not an independent file"
        assert [received] == list((dest / 'in').iterdir())
        assert digest(source, args.zero_gib is not None) == digest(received)
        print('PASS: full source and independent destination have equal size and SHA-256')
    assert not Path(tmp).exists() and source.is_file()
    print('receiver scratch cleaned, original retained:', source)


if __name__ == '__main__':
    main()
