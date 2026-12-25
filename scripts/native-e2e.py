"""Exercise the release EXE in its own disposable profile. No desktop-wide input or screenshots."""
from pathlib import Path
import ctypes, os, subprocess, sys, time, tempfile, hashlib
import json, http.client, urllib.parse, ipaddress, uuid
import cv2, numpy as np
import win32gui as gui, win32con as con, win32process, win32api
from PIL import Image

user = ctypes.windll.user32
user.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
def wait(fn, what, limit=8):
    until = time.monotonic()+limit
    while time.monotonic()<until:
        result = fn()
        if result:
            return result
        time.sleep(0.06)
    raise AssertionError("Timeout: "+what)

def own_window(pid):
    found=[]
    def visit(hwnd,_):
        if win32process.GetWindowThreadProcessId(hwnd)[1]==pid and gui.GetWindowText(hwnd)=="LanDrop":
            found.append(hwnd)
        return True
    gui.EnumWindows(visit,None)
    return found[0] if found else None

def measure(hwnd):
    _,_,w,h=gui.GetClientRect(hwnd)
    dpi=user.GetDpiForWindow(hwnd)/96
    print("window",w,h,"scale",dpi,"visible",gui.IsWindowVisible(hwnd))
    return w,h,dpi

def resize(hwnd,w,h):
    _,_,oldw,oldh=gui.GetClientRect(hwnd)
    x,y,right,bottom=gui.GetWindowRect(hwnd)
    gui.SetWindowPos(hwnd,0,0,0,w+right-x-oldw,h+bottom-y-oldh,con.SWP_NOZORDER|con.SWP_NOACTIVATE|con.SWP_NOMOVE)
    time.sleep(.6)
    measure(hwnd)

def click(hwnd,x,y):
    loc=win32api.MAKELONG(round(x),round(y))
    gui.PostMessage(hwnd,con.WM_MOUSEMOVE,0,loc)
    time.sleep(.22)
    gui.PostMessage(hwnd,con.WM_MOUSEMOVE,0,loc-1)
    gui.PostMessage(hwnd,con.WM_MOUSEMOVE,0,loc)
    gui.PostMessage(hwnd,con.WM_LBUTTONDOWN,con.MK_LBUTTON,loc)
    gui.PostMessage(hwnd,con.WM_MOUSEMOVE,con.MK_LBUTTON,loc+1)
    gui.PostMessage(hwnd,con.WM_LBUTTONUP,0,loc)
    time.sleep(.65)

def grab(hwnd):
    # PrintWindow on our own client only. Do not use screen or focus fallbacks.
    import win32ui
    w,h=gui.GetClientRect(hwnd)[2:]
    dc=gui.GetDC(hwnd)
    src=win32ui.CreateDCFromHandle(dc)
    dest=src.CreateCompatibleDC()
    bmp=win32ui.CreateBitmap()
    bmp.CreateCompatibleBitmap(src,w,h)
    dest.SelectObject(bmp)
    try:
        assert user.PrintWindow(hwnd,dest.GetSafeHdc(),3)
        im=Image.frombuffer("RGB",(w,h),bmp.GetBitmapBits(True),"raw","BGRX",0,1).copy()
        assert im.convert("L").getextrema()[1]-im.convert("L").getextrema()[0]>50, "empty PrintWindow image"
        return im
    finally:
        dest.DeleteDC()
        src.DeleteDC()
        gui.ReleaseDC(hwnd,dc)
        gui.DeleteObject(bmp.GetHandle())

def decode(panel):
    detector=cv2.QRCodeDetector()
    link,_,_=detector.detectAndDecode(np.array(panel.crop((0,0,panel.width//2,panel.height))))
    if not link:
        link,_,_=detector.detectAndDecode(np.array(panel))
    if not link:
        return None
    url=urllib.parse.urlsplit(link)
    assert url.scheme=='http' and ipaddress.ip_address(url.hostname).is_private
    assert url.port and url.fragment.startswith("join=") and not url.query
    return url

def exercise(hwnd,profile,output,panel):
    w,h,d=measure(hwnd)
    url=decode(panel) or wait(lambda:decode(grab(hwnd)),"initial QR")
    origin='http://'+url.netloc
    cookie=''

    def request(path,payload=None,mime="application/json",auth=None,expected=200,upload_id=None):
        nonlocal cookie
        headers={"Origin":origin,"Connection":"close","User-Agent":"LanDrop Windows integration"}
        if upload_id: headers["X-LanDrop-Upload"]=upload_id
        if cookie:
            headers["Cookie"]=cookie
        if auth:
            headers["Authorization"]="Bearer "+auth
        if payload is not None and not auth:
            headers["Content-Type"]=mime
        conn=http.client.HTTPConnection(url.hostname,url.port,timeout=10)
        try:
            conn.request("GET" if payload is None else "POST",path,body=payload,headers=headers)
            reply=conn.getresponse()
            assert reply.status==expected,(path,reply.status,expected)
            result=json.loads(reply.read())
            if reply.getheader("Set-Cookie"):
                cookie=reply.getheader("Set-Cookie").split(';')[0]
            return result
        finally:
            conn.close()

    def middle(x,y):
        click(hwnd,w/2+x*d,h/2+y*d)
    def state():
        return request('/api/state')
    def connect(q):
        ticket=urllib.parse.parse_qs(q.fragment)['join'][0]
        request('/api/session',b'',auth=ticket)
        request('/api/session',b'',auth=ticket,expected=401)
        assert cookie

    connect(url)
    info=state()
    print("PASS native QR decoded and authenticated once, capacities",info['limits'])
    feed=http.client.HTTPConnection(url.hostname,url.port,timeout=10)
    feed.request("GET","/api/events",headers={"Cookie":cookie,"Origin":origin})
    events=feed.getresponse()
    assert events.status==200 and events.readline().startswith(b'data: ')
    try:
        middle(-125,-204)
        grab(hwnd).save(output/'windows-limits.png')
        middle(219,197)
        path=profile/'config'/'web-limits.json'
        wait(path.is_file,"native save capacity")
        print("PASS native capacity saved",json.loads(path.read_text()))
        middle(282,-204)
        resize(hwnd,round(740*d),round(536*d))
        w,h,d=measure(hwnd)
        grab(hwnd).save(output/'windows-compact.png')
        contents=bytes(range(256))*8192+b'LanDrop-EOF'
        name='Windows-QR.bin'
        for accept in (False,True):
            offer=dict(device_id=info["device_id"],files=[dict(path=name,name=name,size=len(contents))])
            job=request("/api/transfers/offer",json.dumps(offer).encode())['transfer_id']
            key=uuid.uuid4().hex
            data=(f'--{key}\r\nContent-Disposition: form-data; name="relative_path"\r\n\r\n{name}\r\n'
                  f'--{key}\r\nContent-Disposition: form-data; name="files"; filename="{name}"\r\n\r\n').encode()+contents+f'\r\n--{key}--\r\n'.encode()
            def phase(expected):
                return any(t['transfer_id']==job and t['phase']==expected for t in state()['transfers'])
            wait(lambda:phase('waiting'),'offer')
            time.sleep(.75)
            grab(hwnd).save(output/'windows-incoming.png')
            dest=profile/'downloads'/name
            assert not list(dest.parent.iterdir())
            print("PASS manifest only: empty destination before decision")
            middle(58 if accept else -169,138)
            if accept:
                if phase("waiting"): middle(78,138)
                wait(lambda:phase('transferring'),'desktop approval')
                assert request("/api/transfers/upload",data,'multipart/form-data; boundary='+key,upload_id=job)['transfer_id']==job
            wait(lambda:phase('completed' if accept else 'rejected'),'native incoming decision')
            if not accept:
                assert not list(dest.parent.iterdir())
                print("PASS native reject and cleanup")
            else:
                assert dest.read_bytes()==contents
                print("PASS Web -> native accept, bytes",len(contents),"sha256",hashlib.sha256(contents).hexdigest())
        resize(hwnd,round(1040*d),round(736*d))
        w,h,d=measure(hwnd)
        grab(hwnd).save(output/'windows-completed.png')
        click(hwnd,w-80*d,30*d)
        middle(22,101)
        middle(208,101)
        request('/api/state',expected=401)
        print("PASS native reset revoked session")
        connect(wait(lambda:decode(grab(hwnd)),"rotated QR"))
        assert state()['port']==info['port']
        middle(208,101)
        middle(208,101)
        grab(hwnd).save(output/'windows-web-off.png')
        try:
            state()
        except OSError:
            print("PASS stopped HTTP listener")
        else:
            raise AssertionError("old HTTP listener still responds")
        # The service can take a moment to drop its old SSE connections.
        # Wait for the actual start button before sending input.
        def ready_to_start():
            r,g,b=grab(hwnd).getpixel((round(w/2+65*d),round(h/2+27*d)))
            return b>200 and r<100 and g<180
        wait(ready_to_start,"restart button")
        middle(0,27)
        if ready_to_start():
            time.sleep(.5)
            if ready_to_start():
                print("retry click on still-visible start button")
                middle(12,27)
        url=wait(lambda:decode(grab(hwnd)),"QR after Web restart")
        grab(hwnd).save(output/'windows-web-restarted.png')
        origin='http://'+url.netloc
        request('/api/state',expected=401)
        connect(url)
        assert state()['port']==info['port']
        print("PASS Web restarted with original LAN core port")
    finally:
        events.close()
        feed.close()

def run(exe,output):
    print("exe",exe,"sha256",hashlib.sha256(exe.read_bytes()).hexdigest())
    output.mkdir(exist_ok=True,parents=True)
    with tempfile.TemporaryDirectory(prefix="native-test-",dir=output) as temp:
        profile=Path(temp)
        startup=subprocess.STARTUPINFO()
        startup.dwFlags|=subprocess.STARTF_USESHOWWINDOW
        startup.wShowWindow=con.SW_HIDE
        proc=subprocess.Popen([exe],env=dict(os.environ,LANDROP_HOME=temp),cwd=output,startupinfo=startup)
        try:
            hwnd=wait(lambda:own_window(proc.pid),"native window")
            wait(lambda:gui.IsWindowVisible(hwnd),"visible window",15)
            time.sleep(1)
            w,h,d=measure(hwnd)
            assert (profile/"config"/"device-id").is_file()
            assert not user.IsHungAppWindow(hwnd)
            im=grab(hwnd)
            im.save(output/"windows-home.png")
            print("home",im.size, im.getpixel((1,1)),im.getpixel((1,round(100*d))))
            click(hwnd,w-80*d,30*d)
            panel=grab(hwnd)
            panel.save(output/"windows-panel.png")
            print("panel",panel.getpixel((1,round(100*d))))
            assert panel.getpixel((1,round(100*d)))!=im.getpixel((1,round(100*d)))
            exercise(hwnd,profile,output,panel)
        except Exception:
            failure=own_window(proc.pid)
            if failure:
                grab(failure).save(output/'native-failure.png')
            raise
        finally:
            hwnd=own_window(proc.pid)
            if hwnd:
                gui.PostMessage(hwnd,con.WM_CLOSE,0,0)
            try:
                proc.wait(5)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(5)
            print("native exit",proc.returncode)
            assert proc.returncode==0

if __name__=="__main__":
    run(Path(sys.argv[1]).resolve(strict=True),Path(sys.argv[2]).resolve())

