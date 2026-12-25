"""Run with python + psutil, a release loopback.exe and an isolated scratch directory."""
from pathlib import Path
import hashlib, os, subprocess, sys, tempfile, time, statistics
import psutil

def digest(file):
    with file.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()

exe, scratch = [Path(s).resolve(strict=True) for s in sys.argv[1:3]]
mib = int(sys.argv[3]) if len(sys.argv)>3 else 512
repeat = int(sys.argv[4]) if len(sys.argv)>4 else 3
data = bytes(range(256))*4096
print("probe", exe, "sha256", digest(exe))
speeds, memory = [], []
with tempfile.TemporaryDirectory(prefix="landrop-bench-", dir=scratch) as tmp:
    src = Path(tmp) / "payload.bin"
    with src.open("wb") as file:
        for _ in range(mib):
            file.write(data)
    original=digest(src)
    print("source", src.stat().st_size, "sha256", original)
    for i in range(repeat):
        with tempfile.TemporaryDirectory(dir=tmp) as run:
            output=Path(run)/"fresh"
            child=subprocess.Popen([exe,src,output], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            proc=psutil.Process(child.pid)
            peak=0
            while child.poll() is None:
                try:
                    m=proc.memory_info()
                    peak=max(peak, m.rss, getattr(m,"peak_wset",0))
                except (psutil.NoSuchProcess,ProcessLookupError):
                    break
                time.sleep(.01)
            text=child.communicate(timeout=10)[0].decode("utf-8").strip()
            print(i+1,text, "exit",child.returncode, "peak_rss_MiB",round(peak/2**20,2))
            assert child.returncode==0
            result=digest(output/"in"/src.name)
            assert original==result
            print("received sha256",result)
            speeds.append(float(text.split("MiB_per_s=")[1].split()[0]))
            memory.append(peak/2**20)
print("median_MiB_per_s",statistics.median(speeds),"max_peak_rss_MiB",round(max(memory),2))
