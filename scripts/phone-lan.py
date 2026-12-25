"""One authorized ARM64 device, one file. USB controls the test; the payload uses LanDrop TCP.
No root, APK, forwarding, system changes or access to other files. Use --smoke first.
"""
import argparse
import concurrent.futures
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import subprocess as sp
import tempfile
import time
import uuid


def digest(file):
    with file.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def check(cond, text):
    if not cond:
        raise RuntimeError(text)


def run():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--transport', type=int, required=True, help='adb transport_id, not a serial number')
    p.add_argument('--model', required=True)
    p.add_argument('--target', type=Path, default=Path(os.environ.get('CARGO_TARGET_DIR','target')))
    p.add_argument('--scratch', type=Path, required=True)
    files=p.add_mutually_exclusive_group(required=True)
    files.add_argument('--smoke', action='store_true')
    files.add_argument('--send', type=Path, help='preserve in /sdcard/Download, refuses existing names')
    args=p.parse_args()
    sender=(args.target/'release/examples/lan_file.exe').resolve(strict=True)
    receiver=(args.target/'aarch64-unknown-linux-musl/release/examples/lan_file').resolve(strict=True)
    print('PC exe',sender, digest(sender))
    print('ARM64 helper',receiver, digest(receiver))
    adb=['adb','-t',str(args.transport)]
    flags=sp.CREATE_NO_WINDOW if os.name=='nt' else 0

    def adb_run(*cmd,timeout=30):
        proc=sp.run(adb+list(cmd),capture_output=True,creationflags=flags,timeout=timeout)
        text=proc.stdout.decode('utf-8','replace').strip()
        err=proc.stderr.decode('utf-8','replace').strip()
        print('adb',*cmd,'exit',proc.returncode,text,err)
        proc.check_returncode()
        return text

    def shell(*cmd,timeout=30):
        return adb_run('shell',*cmd,timeout=timeout)

    check(shell('getprop','ro.product.model')==args.model,'Device changed')
    check(shell('getprop','ro.product.cpu.abi')=='arm64-v8a','Expected ARM64')
    network=shell('ip -4 addr show wlan0 | grep "inet "')
    ip=ipaddress.IPv4Interface(network.strip().split()[1]).ip
    check(ip.is_private and not ip.is_loopback and not ip.is_link_local,'Expected a private Wi-Fi address')
    dest='/sdcard/Download'

    def available():
        return int(shell('df','-k',dest).splitlines()[-1].split()[3])*1024

    with tempfile.TemporaryDirectory(prefix='lan-test-',dir=args.scratch.resolve(strict=True)) as temp:
        host=Path(temp)
        device_id=uuid.uuid4()
        (host/'device-id').write_text(str(device_id),encoding='ascii')
        if args.smoke:
            source=host/('LanDrop-probe-'+device_id.hex+'.bin')
            source.write_bytes(os.urandom((4<<20)+157))
        else:
            source=args.send.resolve(strict=True)
        check(source.is_file() and re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9_.-]{0,159}',source.name),
              'Use a simple ASCII test file name without spaces')
        size=source.stat().st_size
        check(size>0 and available()>size+(3<<30),'Leave more than 3 GiB free on the phone')
        path=dest+'/'+source.name
        check(shell('if [ -e '+path+' ]; then echo EXISTS; else echo FREE; fi')=='FREE','Will not replace existing file')
        print('input',source,size,'bytes; destination',path)
        expected=digest(source)
        print('source SHA-256',expected)
        tmp=shell('mktemp','-d','/data/local/tmp/landrop.XXXXXXXXXX')
        check(re.fullmatch(r'/data/local/tmp/landrop\.[a-zA-Z0-9]{10}',tmp),'Unexpected temporary path')
        remote=tmp+'/lan_file'
        server=None
        try:
            adb_run('push',str(receiver),remote)
            shell('chmod','700',remote)
            check(shell('sha256sum',remote).split()[0].lower()==digest(receiver),'Receiver hash mismatch')
            check(available()>size+(3<<30),'Insufficient safe space')
            receiver_cmd=adb+['shell',remote,'receive',str(ip),tmp,dest,source.name,str(size),str(device_id)]
            print('command:',sp.list2cmdline(receiver_cmd))
            server=sp.Popen(receiver_cmd,stdout=sp.PIPE,stderr=sp.STDOUT,creationflags=flags)
            # The first line is an ephemeral application grant. Pass it to
            # the paired sender over its private stdin, never to a log file.
            hello=server.stdout.readline()
            if not hello.strip().startswith(b'{'):
                raise RuntimeError('No phone listener: '+hello.decode('utf-8','replace'))
            greeting=json.loads(hello)
            check(set(greeting)=={'port','id','code'},'Unexpected handshake')
            print('Ready on phone Wi-Fi',ip, greeting['port'],'pair code omitted')
            def read_status():
                saved=None
                for raw in server.stdout:
                    line=raw.decode('utf-8','replace').strip()
                    if line.startswith('{'):
                        continue
                    print('phone:',line)
                    if line.startswith('SAVED '): saved=line
                return saved
            with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
                status=pool.submit(read_status)
                cmd=[str(sender),'send',str(ip),str(host),str(source)]
                print('command:',sp.list2cmdline(cmd))
                start=time.monotonic()
                with sp.Popen(cmd,stdin=sp.PIPE,stdout=sp.PIPE,stderr=sp.STDOUT,creationflags=flags) as client:
                    client.stdin.write(hello)
                    client.stdin.close()
                    ack=None
                    last=start
                    for raw in client.stdout:
                        line=raw.decode('utf-8','replace').strip()
                        print('PC:',line)
                        if line.startswith('ACK '): ack=line
                        if time.monotonic()-last>30:
                            last=time.monotonic()
                            if available()<(3<<30):
                                client.terminate()
                                raise RuntimeError('Stopped to preserve 3 GiB of free phone space')
                    rc=client.wait(timeout=10)
                print('Windows exit',rc,'wall seconds',round(time.monotonic()-start,3))
                saved=status.result(timeout=100)
                code=server.wait(timeout=10)
                print('phone exit',code)
                check(rc==0 and code==0 and ack and saved and ack.split()[1]==saved.split()[1],
                      'Transfer not acknowledged on both endpoints')
            actual=int(shell('stat','-c','%s',path))
            check(actual==size,'Phone file length mismatch')
            phone_hash=shell('sha256sum',path,timeout=1800).split()[0].lower()
            check(phone_hash==expected,'Phone SHA-256 mismatch')
            print('PASS Wi-Fi LanDrop TCP, size=',actual,'sha256=',phone_hash)
            if args.smoke:
                shell('rm',path)
                check(shell('if [ ! -e '+path+' ]; then echo CLEAN; fi')=='CLEAN','Smoke cleanup failed')
            else:
                print('Retained on phone:',path)
            print('remaining GiB',round(available()/2**30,3))
        finally:
            if server and server.poll() is None:
                try: server.wait(timeout=100)
                except sp.TimeoutExpired: server.terminate();server.wait(timeout=15)
            # Only the three files in our new random test profile. Never remove
            # a directory recursively or touch a pre-existing download.
            shell('rm','-f',remote,tmp+'/device-id',tmp+'/peers.json')
            shell('rmdir',tmp)

if __name__=='__main__':
    run()
