"""Exercise a dedicated, disposable Android 14 AVD. Never enumerate or target physical devices.
Usage: python android-emulator-e2e.py mobile_lab.exe android-x86_64.apk output_dir
The named AVD must be our headless test instance, with an English DocumentsUI.
"""
import hashlib
import io
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import xml.etree.ElementTree as ET
from PIL import Image, ImageDraw

ADB = [shutil.which("adb") or "adb", "-s", "emulator-5584"]
PACKAGE = "com.landrop.android"
HOST = "LanDrop QA"
LAB, APK, OUT = [Path(arg).resolve() for arg in sys.argv[1:4]]
OUT.mkdir(parents=True, exist_ok=True)
start = time.monotonic()

def log(*args):
    print(f"{time.monotonic()-start:.2f}s", *args, flush=True)

def adb(*args, raw=False):
    out = subprocess.run(ADB+list(args), capture_output=True, timeout=30)
    if out.returncode:
        raise RuntimeError(f"adb {args[0]} exit {out.returncode}: {out.stderr.decode('utf-8','replace')[:120]}")
    return out.stdout if raw else out.stdout.decode("utf-8", "replace").strip()

def shell(cmd):
    return adb("shell", cmd)

def ui():
    data = adb("exec-out","uiautomator","dump","/dev/tty")
    if "</hierarchy>" not in data:
        return []
    tree = ET.fromstring(data.split("</hierarchy>")[0]+"</hierarchy>")
    return [node.attrib for node in tree.iter("node")]

def texts(nodes):
    return [re.sub(r"\d{6}", "[PIN]", n["text"]) for n in nodes if n["text"]]

def rect(node):
    return tuple(map(int,re.findall(r"\d+",node["bounds"])))

def capture(label,nodes=None):
    if nodes is None:
        nodes=ui()
    im=Image.open(io.BytesIO(adb("exec-out","screencap","-p", raw=True)))
    # Session PIN is ephemeral but never publish it in evidence.
    draw=ImageDraw.Draw(im)
    if any(n["text"]=="LanDrop" for n in nodes) or label.startswith("incoming"):
        draw.rectangle((im.width-206,im.height*.115,im.width,im.height*.177),fill="#DBE5F5")
    for n in nodes:
        if re.fullmatch(r"\d{6}",n["text"]):
            draw.rectangle(rect(n),fill="#DBE5F5")
    im.save(OUT/(label+".png"))

def until(fn,what,seconds=20):
    stop=time.monotonic()+seconds
    while time.monotonic()<stop:
        value=fn()
        if value: return value
        time.sleep(.16)
    raise AssertionError("timeout: "+what)

def locate(name=None, *, kind=None, contains=False, desc=None, timeout=16):
    seen=[]
    def seek():
        nonlocal seen
        seen=ui()
        for n in seen:
            if kind and n["class"]!=kind: continue
            if desc and n["content-desc"]!=desc: continue
            if name is not None and not (name in n["text"] if contains else name==n["text"]): continue
            if n["bounds"]=="[0,0][0,0]": continue
            return n
    try:
        return until(seek,name or kind or desc,timeout)
    except AssertionError:
        log("UI at timeout",texts(seen))
        raise

def tap_node(n):
    l,t,r,b=rect(n)
    assert r>l and b>t
    shell(f"input tap {(l+r)//2} {(t+b)//2}")
    time.sleep(.42)

def tap(name=None, **kwargs):
    tap_node(locate(name,**kwargs))

def pair(code):
    tap(kind="android.widget.EditText")
    assert re.fullmatch(r"[0-9]{6}",code)
    shell("input text "+code)
    time.sleep(.3)
    if "mInputShown=true" in shell("dumpsys input_method | grep mInputShown"):
        shell("input keyevent BACK")
    tap("配对并发送")

def digest(path):
    with open(path,"rb") as file:
        return hashlib.file_digest(file,"sha256").hexdigest()

def run(work):
    if adb("emu","avd","name").splitlines()[0]!="LanDropQA_1225" or shell("getprop ro.boot.qemu")!="1":
        raise RuntimeError("Not the dedicated LanDrop AVD")
    assert shell("getprop ro.product.cpu.abi")=="x86_64"
    assert shell("getprop ro.build.version.sdk")=="34"
    log("Android 14 x86_64 AVD only, host loopback, adb reverse/forward; no physical Wi-Fi throughput measurement")
    log("apk",digest(APK),"lab",digest(LAB))
    assert "Success" in adb("install","-r",str(APK))
    shell("am force-stop "+PACKAGE)
    assert "Status: ok" in shell("am start -W -n "+PACKAGE+"/.MainActivity")
    assert "versionName=0.2.0" in shell("dumpsys package "+PACKAGE+" | grep versionName")
    locate("本机接收端口",contains=True)
    home=ui()
    pin=next(n["text"] for n in home if re.fullmatch(r"\d{6}",n["text"]))
    port=int(next(n["text"].split()[-1] for n in home if n["text"].startswith("本机接收端口")))
    phone=str(uuid.UUID(shell("run-as "+PACKAGE+" cat files/device-id")))
    log("PASS native app started, six-digit code and TCP listener ready")
    lab=subprocess.Popen([LAB],cwd=work,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,encoding="utf-8")
    stop=threading.Event()
    forward=reverse=None
    beacon=None
    try:
        info=json.loads(lab.stdout.readline())
        def ask(cmd,**data):
            lab.stdin.write(json.dumps({"cmd":cmd,**data})+"\n")
            lab.stdin.flush()
            return json.loads(lab.stdout.readline())
        def phase(what,ident=None):
            def check():
                for job in ask("state"):
                    if ident and job["transfer_id"]!=ident: continue
                    if job["phase"]==what: return job
                    if ident and job["phase"] in ("failed","cancelled","completed","rejected"):
                        raise AssertionError((what,job["phase"],job["message"]))
            return until(check,what)
        store=Path(info["store"])
        prefix=info["folder"]
        reverse=int(adb("reverse","tcp:0","tcp:"+str(info["port"])))
        forward=int(adb("forward","tcp:0","tcp:"+str(port)))
        message=f"LANDROP1|{uuid.UUID(info['device'])}|{HOST}|{reverse}|"
        def announce():
            while not stop.is_set():
                shell("printf '%s' '"+message+"' | toybox nc -u -q 1 127.0.0.1 39001")
                stop.wait(1)
        beacon=threading.Thread(target=announce,daemon=True)
        beacon.start()
        locate(HOST)
        capture("home")
        tap(HOST)
        fixture=work/(prefix+".bin")
        fixture.write_bytes(bytes(range(256))*8800+b"QA-EOF")
        original=digest(fixture)
        def put_file():
            adb("push",str(fixture),"/sdcard/Download/"+fixture.name)
            shell("am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file:///sdcard/Download/"+fixture.name)
        put_file()
        tap("选择文件")
        tap(fixture.name)
        locate(fixture.name)
        capture("selected")
        send="发送到 "+HOST
        tap(send)
        pair("111111" if info["pin"]!="111111" else "222222")
        locate("配对失败",contains=True)
        assert not ask("state") and not list(store.iterdir())
        log("PASS SAF selection and wrong PIN: no payload or receive request")
        tap("发送")
        tap(send)
        pair(info["pin"])
        offer=phase("pending")
        first=offer["transfer_id"]
        assert offer["total"]==fixture.stat().st_size and not list(store.iterdir())
        assert offer["completed"]==0 and offer["preview"]==[fixture.name]
        locate("等待对方确认")
        capture("waiting")
        assert ask("reject",id=first)
        phase("rejected",first)
        locate("已拒绝")
        assert not list(store.iterdir())
        log("PASS app -> PC refusal; pending manifest only, no data, original selection retained")
        tap("发送")
        tap(send)
        cancel=phase("pending")["transfer_id"]
        tap("取消传输")
        phase("cancelled",cancel)
        assert not list(store.iterdir())
        log("PASS paired sender can cancel while waiting; no staging")
        tap("发送")
        tap(send)
        waiting=phase("pending")["transfer_id"]
        # Force Activity recreation before acceptance; the same transfer must survive.
        shell("wm user-rotation lock 1")
        time.sleep(1.5)
        shell("wm user-rotation lock 0")
        time.sleep(1.5)
        locate("等待对方确认")
        assert phase("pending",waiting)["completed"]==0 and not list(store.iterdir())
        # Do not adb push over an open SAF grant. That can replace MediaStore's
        # document and invalidate the URI, unlike a same-inode edit.
        source="/sdcard/Download/"+fixture.name
        replacement="/data/local/tmp/"+fixture.name
        def identity():
            stat=shell("stat -c %i:%s "+source)
            row=shell("content query --uri content://media/external/file --projection _id:_display_name | grep -F "+fixture.name)
            return stat,re.search(r"_id=(\d+),",row)[1]
        prior=identity()
        assert shell("sha256sum "+source).split()[0]==original
        fixture.write_bytes(bytes(reversed(range(256)))*8800+b"QA-EOF")
        adb("push",str(fixture),replacement)
        shell("dd if="+replacement+" of="+source+" bs=65536 conv=notrunc && rm "+replacement)
        assert identity()==prior and shell("sha256sum "+source).split()[0]==digest(fixture)
        log("PASS in-place update: inode, length, MediaStore ID unchanged; different SHA256")
        assert digest(fixture)!=original and not list(store.iterdir())
        assert ask("accept",id=waiting)
        phase("completed",waiting)
        locate("已发送")
        assert digest(store/fixture.name)==digest(fixture)
        log("PASS rotate while waiting, same ID, new content read only after approval, SHA256",digest(fixture))
        capture("sent")
        before=shell(f"run-as {PACKAGE} ls -A files/downloads")
        def phone_offer():
            return ask("send",id=phone,port=forward,pin=pin)
        one=phone_offer()
        phase("waiting",one)
        locate("同意接收")
        assert shell(f"run-as {PACKAGE} ls -A files/downloads")==before
        capture("incoming-reject")
        tap("拒绝")
        phase("rejected",one)
        assert shell(f"run-as {PACKAGE} ls -A files/downloads")==before
        log("PASS PC -> app declined, no file created before or after rejection")
        two=phone_offer()
        phase("waiting",two)
        tap("稍后")
        tap("查看请求")
        assert phase("waiting",two)["completed"]==0
        assert shell(f"run-as {PACKAGE} ls -A files/downloads")==before
        tap("同意接收")
        phase("completed",two)
        locate("已接收")
        expected=hashlib.sha256(b"".join(bytes([n])*65536 for n in range(37))+b"LanDrop-EOF").hexdigest()
        path="files/downloads/"+prefix
        assert shell(f"run-as {PACKAGE} sha256sum {path}/from-PC.bin").split()[0]==expected
        assert shell(f"run-as {PACKAGE} stat -c %s {path}/zero.txt")=="0"
        assert shell(f"run-as {PACKAGE} ls -A {path}/empty-dir")==""
        log("PASS PC -> app defer/reopen/approve, directory, empty file, SHA256",expected)
        tap("收件箱")
        locate(prefix)
        nodes=ui()
        target=next(n for n in nodes if n["text"]==prefix)
        y=rect(target)[1]
        tap_node(min((n for n in nodes if n["text"]=="打开"),key=lambda n:abs(y-rect(n)[1])))
        locate("from-PC.bin")
        capture("inbox")
        assert "zero.txt" in texts(ui())
        log("PASS app inbox browsing, Android remains responsive")
        pid=shell("pidof "+PACKAGE)
        assert pid.isdigit()
        assert "FATAL EXCEPTION" not in shell("logcat -d -b crash --pid="+pid)
    except Exception:
        capture("failed")
        log("Failure UI",texts(ui()))
        raise
    finally:
        stop.set()
        if beacon: beacon.join(5)
        if forward: adb("forward","--remove","tcp:"+str(forward))
        if reverse: adb("reverse","--remove","tcp:"+str(reverse))
        shell("wm user-rotation free")
        if lab.poll() is None:
            lab.stdin.write('{"cmd":"quit"}\n')
            lab.stdin.flush()
            assert lab.wait(20)==0

if __name__=="__main__":
    with tempfile.TemporaryDirectory(dir=OUT) as scratch:
        run(Path(scratch))
    log("PASS Android emulator end-to-end")
