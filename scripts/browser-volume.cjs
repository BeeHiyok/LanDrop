// Large real-Edge test. Run from the project root; all temporary data and
// browser profiles are under the supplied scratch volume (use NTFS / exFAT).
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const {createHash} = require('node:crypto');
const {spawn,spawnSync} = require('node:child_process');
const {createInterface} = require('node:readline');
const {once} = require('node:events');
const {chromium} = require('playwright-core');
const sleep = ms => new Promise(r => setTimeout(r,ms));
const log = console.log;
const MiB = 2**20;
const exe = path.resolve(process.argv[2]);
const scratch = path.resolve(process.argv[3]);
const mib = Number(process.argv[4] || 4352);
const count = Number(process.argv[5] || 10000);
assert(Number.isSafeInteger(mib) && mib > 0 && mib <= 16384);
assert(Number.isSafeInteger(count) && count >= 2 && count <= 16384);
assert(fs.statfsSync(scratch).bavail * fs.statfsSync(scratch).bsize > (6*mib+1024)*MiB,'scratch volume needs at least 6x payload + 1 GiB free');
const sha = async file => {
  const h = createHash('sha256');
  for await(const chunk of fs.createReadStream(file)) h.update(chunk);
  return h.digest('hex');
};
const waitFor = async (fn,label,limit=180) => {
  const until = Date.now() + limit*1000;
  do {
    const v = await fn();
    if(v) return v;
    await sleep(120);
  } while (Date.now()<until);
  throw new Error('timeout: ' + label);
};
(async () => {
  const root = fs.mkdtempSync(path.join(scratch,'volume-'));
  const env = {...process.env,TEMP:root,TMP:root,TMPDIR:root};
  const lab = spawn(exe,[],{cwd:root,env,windowsHide:true,stdio:['pipe','pipe','inherit']});
  const replies = createInterface({input:lab.stdout})[Symbol.asyncIterator]();
  const read = async () => {
    const line = await replies.next();
    assert(!line.done,'lab failed');
    return JSON.parse(line.value);
  };
  const ask = (cmd,extra={}) => { lab.stdin.write(JSON.stringify({cmd,...extra})+'\n');return read(); };
  let browser, pg, monitor;
  const errors=[],statuses=[];
  let info;
  const started=Date.now();
  const mark = (s,...args) => log(((Date.now()-started)/1000).toFixed(2)+'s',s,...args);
  try {
    info=await read();
    monitor=spawn('python',['-u','-c',[
      'import psutil,sys,time','proc=psutil.Process(int(sys.argv[1]))','peak=0',
      'try:',' while proc.is_running():','  m=proc.memory_info()','  peak=max(peak,m.rss,getattr(m,"peak_wset",0))','  time.sleep(.02)',
      'except (psutil.NoSuchProcess,ProcessLookupError): pass','print("Rust lab peak RSS MiB", round(peak/1048576,2))'
    ].join('\n'),String(lab.pid)],{windowsHide:true,stdio:['ignore','inherit','inherit']});
    const album=path.join(root,'批量相册');
    fs.mkdirSync(album);
    const source=path.join(album,'主文件.bin');
    const f=fs.openSync(source,'wx');
    const block=Buffer.alloc(MiB);
    for(let i=0;i<block.length;i++)block[i]=i%251;
    try{
      for(let i=0;i<mib;i++){
        block.writeUInt32LE(i,0);
        assert.equal(fs.writeSync(f,block),MiB);
      }
      fs.writeSync(f,Buffer.from('LanDrop-EOF'));
    }finally{fs.closeSync(f);}
    const size=fs.statSync(source).size;
    let totalSize=size;
    for(let i=1;i<count;i++){
      const record='item-'+i;
      fs.writeFileSync(path.join(album,'part-'+i+'.txt'),record);
      totalSize+=Buffer.byteLength(record);
    }
    const expected=await sha(source);
    mark('source', {count,size,totalSize,sha256:expected,build:await sha(exe)});
    browser=await chromium.launch({channel:'msedge',headless:true,env,downloadsPath:path.join(root,'download'),
      args:['--no-proxy-server','--disable-background-networking']});
    const ctx=await browser.newContext({acceptDownloads:true,locale:'zh-CN',viewport:{width:1280,height:850}});
    // Observe the application's actual EventSource, without adding a second
    // subscription or retaining snapshots, credentials, names or URLs.
    await ctx.addInitScript(() => {
      window.feedStats=[];
      window.httpStats=[];
      window.httpResult=null;
      const NativeSource=window.EventSource;
      window.EventSource=class extends NativeSource {
        constructor(...args) {
          super(...args);
          this.addEventListener('message',event=>{
            const jobs=JSON.parse(event.data).transfers;
            const delivery=jobs.find(j=>j.download==='zip');
            if(delivery?.phase==='transferring') {
              window.httpStats.push([performance.now(),delivery.completed,delivery.bytes_per_second>0,
                typeof delivery.eta_seconds==='number']);
            } else if(delivery?.phase==='completed') {
              window.httpResult=delivery.completed;
            }
            const job=jobs.find(j=>!j.download && j.phase==='transferring' && j.local && j.direction==='receive');
            if(!job) return;
            window.feedStats.push([performance.now(),job.completed,job.bytes_per_second>0,
              typeof job.eta_seconds==='number',!!job.current_file]);
          });
        }
      };
    });
    pg=await ctx.newPage();
    pg.setDefaultTimeout(60000);
    pg.on('pageerror',e=>errors.push(e.message));
    pg.on('response',r=>{
      if(r.url().includes('/api/transfers/') || r.url().endsWith('/accept')) statuses.push([r.status(),r.url().split('/').pop()]);
    });
    await pg.goto((await ask('qr')).url);
    await pg.waitForSelector('#connectionStatus.online');
    await pg.click('[data-device-id="'+info.host+'"]');
    mark('Edge '+browser.version(),await pg.innerText('#limits'));
    const storage=path.join(info.dir,'computer');
    if(mib>=512){
      await pg.setInputFiles('#fileInput',source);
      await pg.click('#sendButton');
      const first=await waitFor(async()=> (await ask('state')).host.find(j=>j.phase==='pending'),'offer');
      assert.deepEqual(fs.readdirSync(storage),[]);
      assert(await ask('accept',{id:first.transfer_id,at:'host'}));
      await pg.waitForSelector('#upload button');
      await waitFor(()=>fs.readdirSync(storage).some(n=>n.startsWith('.landrop-in-')),'upload staging',20);
      await pg.click('#upload button');
      await waitFor(()=>!fs.readdirSync(storage).length,'abort cleanup',20);
      assert((await ask('state')).host.every(j=>['failed','cancelled'].includes(j.phase)));
      await pg.click('#clearFilesButton');
      mark('PASS cancel XHR and clean partially staged upload');
    }
    await pg.setInputFiles('#folderInput',album,{timeout:120000});
    await pg.waitForFunction(n=>document.querySelector('#selectionSummary').textContent.startsWith(n+' 个文件'),count);
    assert.equal(await pg.locator('.file-item').count(),Math.min(count,50));
    if(count>50){
      await pg.click('#nextFiles');
      assert.equal(await pg.innerText('#filePageNumber'),'2 / '+Math.ceil(count/50));
      await pg.click('#previousFiles');
    }
    await pg.screenshot({path:path.join(scratch,'web-volume-ready.png'),fullPage:true});
    const t=Date.now();
    await pg.click('#sendButton');
    const job=await waitFor(async()=> (await ask('state')).host.find(j=>j.phase==='pending'),'batch offer');
    assert.deepEqual(fs.readdirSync(storage),[]);
    assert(!await pg.isVisible('#upload progress'));
    assert(await ask('accept',{id:job.transfer_id,at:'host'}));
    mark('PASS no files or upload before consent');
    let ino;

    let samples=0,seenRate=false,seenFile=false,seenRateScreenshot=false;
    await waitFor(async()=>{
      const data=(await ask('state')).host[0];
      if(data?.phase==='failed')throw new Error(data.message);
      if(data?.phase==='completed')return true;
      const temp=fs.readdirSync(storage).find(n=>n.startsWith('.landrop-in-'));
      if(temp && !ino){
        try {ino=fs.statSync(path.join(storage,temp,'批量相册','主文件.bin'),{bigint:true}).ino;} catch {}
      }
      const detail=await pg.locator('#upload').innerText();
      if(detail.includes('主文件.bin')) seenFile=true;
      if(detail.includes('/s')){
        seenRate=true;
        if(seenFile && !seenRateScreenshot){
          await pg.screenshot({path:path.join(scratch,'web-volume-speed.png'),fullPage:true});
          seenRateScreenshot=true;
        }
        samples++;
      }
      return false;
    },'upload completion',360);
    assert.equal(job.files,count);assert.equal(job.total,totalSize);
    assert.equal(job.largest_file,size);
    if(mib>=512){
      assert(seenRate,'rate missing during browser upload');
      assert(seenFile,'actual server-side file name missing in upload');
      mark('PASS server-reported current filename and upload rate');
    }
    mark('approved streaming upload',{MiBps:(totalSize/MiB/((Date.now()-t)/1000)).toFixed(2),samples});
    const saved=path.join(storage,'批量相册');
    const big=path.join(saved,'主文件.bin');
    if(mib>=512)assert.equal(fs.statSync(big,{bigint:true}).ino,ino);
    assert.equal(await sha(big),expected);
    assert.equal(fs.readdirSync(saved).length,count);
    for(let i=1;i<count;i++)assert.equal(fs.readFileSync(path.join(saved,'part-'+i+'.txt'),'utf8'),'item-'+i);
    mark('PASS browser -> host, same file id, full SHA256 and all small files');
    const peer=(await ask('browsers'))[0];
    const id=await ask('return-album',{id:peer.id});
    await pg.waitForSelector('#incomingDialog[open][data-id="'+id+'"]');
    await pg.click('#acceptIncomingButton');
    const rxStart=Date.now();
    if(mib>=1024) {
      await pg.waitForFunction(()=>document.querySelector('#active .progress-meta strong')?.textContent.includes('/s'));
      await pg.screenshot({path:path.join(scratch,'web-volume-receive.png'),fullPage:true});
    }
    await pg.waitForSelector('#downloads .bundle a',{timeout:360000});
    mark('host -> browser core phase',{seconds:(Date.now()-rxStart)/1000,links:await pg.locator('#downloads a').count()});
    const frames=await pg.evaluate(()=>window.feedStats);
    if(mib>=1024){
      assert(frames.length>=3,'expected multiple real SSE updates');
      assert(frames.some(f=>f[2] && f[3] && f[4]),'missing rate/ETA/current file');
      const duration=(frames.at(-1)[0]-frames[0][0])/1000;
      const rate=(frames.length-1)/duration;
      assert(frames.every((f,i)=>f[1]<=totalSize && (!i || f[1]>=frames[i-1][1])),'progress regressed');
      assert(rate<=8.5,'event rate above expected cap');
      mark('PASS live SSE progress, speed, ETA and file',{frames:frames.length,seconds:duration.toFixed(3),avgHz:rate.toFixed(2)});
    }
    const [download]=await Promise.all([pg.waitForEvent('download'),pg.locator('#downloads .bundle a').click()]);
    const archive=path.join(root,'received.zip');
    if(mib>=1024) {
      await pg.waitForFunction(()=>document.querySelector('#active')?.innerText.includes('下载中') &&
        document.querySelector('#active .progress-meta strong')?.textContent.includes('/s'));
      await pg.screenshot({path:path.join(scratch,'web-http-download.png'),fullPage:true});
    }
    await download.saveAs(archive);
    assert.equal(await download.failure(),null);
    await pg.waitForFunction(n=>window.httpResult===n,fs.statSync(archive).size);
    const httpFrames=await pg.evaluate(()=>window.httpStats);
    if(mib>=1024){
      assert(httpFrames.some(f=>f[2] && f[3]),'missing HTTP speed/ETA on SSE');
      assert(httpFrames.every((f,i)=>!i || f[1]>=httpFrames[i-1][1]),'HTTP download progress regressed');
    }
    mark('PASS HTTP ZIP response measured separately',{bytes:fs.statSync(archive).size,frames:httpFrames.length});
    const result=spawnSync('python',['-u','-c',[
      'import sys,zipfile,hashlib','z=zipfile.ZipFile(sys.argv[1])',
      'count=int(sys.argv[2])','assert len(z.infolist())==count+1, len(z.infolist())',
      'assert z.getinfo("批量相册/").is_dir()',
      'with z.open("批量相册/主文件.bin") as f: digest=hashlib.file_digest(f,"sha256").hexdigest()',
      'assert digest==sys.argv[3]','for i in range(1,count): assert z.read(f"批量相册/part-{i}.txt")==f"item-{i}".encode()',
      'print("ZIP members",len(z.infolist()),"large file SHA256",digest)'
    ].join('\n'),archive,String(count),expected],{windowsHide:true,encoding:'utf8',env:{...env,PYTHONUTF8:'1'}});
    log(result.stdout,result.stderr);
    assert.equal(result.status,0);
    await waitFor(()=>fs.readdirSync(storage).length===1,'archive staging cleanup',60);
    assert.equal(await pg.locator('#downloads a').count(),0);
    assert.deepEqual(errors,[]);
    mark('PASS browser download ZIP, all file contents and cleanup',statuses);
  } catch(e) {
    if(pg)mark('error context',statuses,await pg.locator('#toast,#warning:visible,#incomingError:visible,#active,#recent').allTextContents().catch(()=>[]));
    throw e;
  } finally {
    try {
      if(browser)await browser.close();
      if(lab.exitCode===null){
        const done=once(lab,'exit');
        lab.stdin.end('{"cmd":"quit"}\n');
        await done;
      }
      if(monitor && monitor.exitCode===null)await once(monitor,'exit');
      assert.equal(lab.exitCode,0);
      if(info)assert(!fs.existsSync(info.dir),'fixture not cleaned up');
    } finally {
      assert(path.dirname(root)===scratch && path.basename(root).startsWith('volume-'));
      fs.rmSync(root,{recursive:true,force:true,maxRetries:4,retryDelay:500});
    }
  }
})().catch(e=>{console.error(e);process.exitCode=1;});

