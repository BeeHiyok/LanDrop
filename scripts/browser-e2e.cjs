// Development-only. This launches a clean, headless Edge and the browser_lab
// example. No application credentials, user profiles or personal files are used.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { pathToFileURL } = require('node:url');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const { createInterface } = require('node:readline');
const { chromium } = require('playwright-core');
const output = path.resolve(process.argv[3] || 'target/browser-e2e');
fs.mkdirSync(output,{recursive:true});
const scratch = fs.mkdtempSync(path.join(output,'probe-'));
const exe = path.resolve(process.argv[2] || 'target/release/examples/browser_lab.exe');
const hash = (file) => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const delay = (ms) => new Promise((ok) => setTimeout(ok,ms));
const log = (...args) => console.log(...args);
async function until(fn, desc, seconds = 12) {
  const limit = Date.now() + seconds * 1000;
  do {
    const result = await fn();
    if (result) return result;
    await delay(40);
  } while (Date.now() < limit);
  throw new Error('timed out: ' + desc);
}
(async () => {
  const child = spawn(exe,[],{windowsHide:true, cwd:scratch,stdio:['pipe','pipe','inherit']});
  const replies = createInterface({input:child.stdout})[Symbol.asyncIterator]();
  const read = async () => {
    const {done, value} = await replies.next();
    assert(!done,'browser_lab exited unexpectedly');
    return JSON.parse(value);
  };
  const ask = (cmd,extra={}) => {child.stdin.write(JSON.stringify({cmd,...extra}) + '\n'); return read();};
  const errors = [];
  let browser, page;
  let info = await read();
  const ip = () => 'http://127.0.0.1:' + info.port;
  const online = async (p) => {
    await p.waitForSelector('#connectionStatus.online');
    await p.waitForSelector('[data-device-id="' + info.peer + '"]');
  };
  const waitJob = (side,phase,id) => until(async () => (await ask('state'))[side].find((j) =>
    j.phase === phase && (!id || j.transfer_id === id)),side + ': ' + phase);
  const fixture = (name,text) => ({name,mimeType:'text/plain',buffer:Buffer.from(text)});
  const saved = path.join(scratch,'saved');
  const take = async (which, p = page, fullPage = true) => {
    const metrics = await p.evaluate(() => ({
      width: innerWidth, documentWidth: document.documentElement.scrollWidth,
      layout: [...document.querySelectorAll('.card')].map((node) => {
        const rect = node.getBoundingClientRect();
        return [rect.x,rect.y,rect.width,rect.height].map(Math.round);
      }),
      horizontalOverflow: [...document.querySelectorAll('button,dialog[open],.card,.drop,.progress-meta,.row,.workspace')].filter((e) =>
        e.getBoundingClientRect().width > 0 && e.scrollWidth > e.clientWidth + 1).map((e) => e.id || e.className),
    }));
    log(which, JSON.stringify(metrics));
    await p.screenshot({path:path.join(output,which+'.png'),fullPage,animations:'disabled'});
    assert.equal(metrics.width,metrics.documentWidth);
    assert.deepEqual(metrics.horizontalOverflow,[]);
  };
  const observe = (p) => {
    p.setDefaultTimeout(9000);
    p.on('pageerror',(e) => {errors.push(e.message);log('pageerror:',e.message);});
    p.on('console',(msg) => {
      if(msg.type()==='error' && !msg.text().startsWith('Failed to load resource')) {
        errors.push(msg.text());log('console error:',msg.text().slice(0,160));
      }
    });
    p.on('request', (req) => {
      if (req.url().includes('?token=')) errors.push('token in query');
    });
  };
  const saveDownload = async (link, name, content) => {
    const destination = path.join(saved,name);
    const [download] = await Promise.all([page.waitForEvent('download'),link.click()]);
    assert.equal(download.suggestedFilename(),name);
    await download.saveAs(destination);
    assert.deepEqual(fs.readFileSync(destination),Buffer.from(content));
    log('downloaded',name,hash(destination));
  };
  try {
    browser=await chromium.launch({channel:'msedge',headless:true,args:['--no-proxy-server','--disable-background-networking']});
    log('Edge',browser.version(),'lab SHA256',hash(exe));
    const ctx=await browser.newContext({viewport:{width:1366,height:900},acceptDownloads:true,locale:'zh-CN'});
    page=await ctx.newPage();observe(page);
    await page.goto(ip());
    await page.waitForSelector('#connectionDialog[open]');
    await take('web-login');
    await page.fill('#accessToken','invalid');
    await page.click('#connectionSubmit');
    await page.waitForSelector('#connectionError:not([hidden])');
    assert.match(await page.innerText('#connectionError'),/不正确|失效/);
    await page.fill('#accessToken',info.token);
    await page.click('#connectionSubmit');
    await online(page);
    assert.equal(await page.evaluate(() => document.cookie),'');
    assert.equal(await page.evaluate(() => localStorage.length),0);
    const cookie = (await ctx.cookies()).find((it) => it.name.startsWith('landrop_'));
    assert(cookie && cookie.httpOnly && cookie.sameSite==='Strict' && cookie.value !== info.token);
    await take('web-desktop');
    await page.click('[data-device-id="' + info.host + '"]');
    await page.setInputFiles('#fileInput',[fixture('带 空格的记录.txt','甲乙丙'),fixture('待移除.txt','abc')]);
    await page.click('[aria-label="移除 待移除.txt"]');
    await page.locator('#dropZone').evaluate((drop) => {
      const store = new DataTransfer();
      store.items.add(new File(['hello'],'拖放.txt',{type:'text/plain'}));
      drop.dispatchEvent(new DragEvent('drop',{dataTransfer:store,bubbles:true,cancelable:true}));
    });
    await page.waitForFunction(() => document.querySelectorAll('.file-item').length === 2);
    await take('web-ready');
    // Match a local settings change without HTTP privileges or a page reload.
    const changeLimits=async files=>{
      const limits={file_gib:256,batch_gib:1024,files};
      assert.deepEqual(await ask('capacity',{limits}),limits);
      await page.waitForFunction(n=>document.getElementById('limits').innerText
        .includes('· '+n.toLocaleString('zh-CN')+' 个文件'),files);
    };
    await changeLimits(1);
    assert(await page.isDisabled('#sendButton'),'over-limit selection still sendable after live settings update');
    assert.match(await page.innerText('#selectionError'),/1 个文件/);
    await take('web-capacity-change');
    await changeLimits(10000);
    assert(await page.isEnabled('#sendButton'));
    assert(!await page.isVisible('#selectionError'));
    assert.equal(await page.locator('.file-item').count(),2);
    log('PASS live limit reduction and recovery preserve selection and session');
    let uploads=0;
    page.on('request',req=>{if(req.url().endsWith('/api/transfers/upload'))uploads++;});
    const noPayload=async()=>{
      await delay(300);
      assert.equal(uploads,0);
      assert.deepEqual(fs.readdirSync(path.join(info.dir,'computer')),[]);
    };
    await page.click('#sendButton');
    const rejected=await waitJob('host','pending');
    await page.waitForSelector('#active [data-phase=waiting]');
    await noPayload();
    assert(await ask('reject',{at:'host',id:rejected.transfer_id}));
    await waitJob('host','rejected',rejected.transfer_id);
    await page.waitForSelector('#recent [data-phase=rejected]');
    await noPayload();
    assert.equal(await page.locator('.file-item').count(),2);
    log('PASS refusal: zero upload requests, no staged files, selection retained');
    await page.click('#sendButton');
    const local = await waitJob('host','pending');
    assert.equal(local.files,2);
    await page.waitForSelector('#active [data-phase=waiting]');
    await noPayload();
    assert(await ask('accept',{at:'host',id:local.transfer_id}));
    await waitJob('host','completed',local.transfer_id);
    await page.waitForSelector('#recent [data-phase=completed]');
    assert.equal(fs.readFileSync(path.join(info.dir,'computer','带 空格的记录.txt'),'utf8'),'甲乙丙');
    assert.equal(fs.readFileSync(path.join(info.dir,'computer','拖放.txt'),'utf8'),'hello');
    assert.equal(uploads,1);
    log('PASS files, drag/drop, one upload only after consent, browser -> Windows');
    const webPeer=(await ask('browsers'))[0];
    const directId=await ask('desktop-send',{id:webPeer.id});
    await page.waitForSelector('#incomingDialog[open]');
    await take('web-incoming',page,false);
    await page.reload();
    await online(page);
    await page.waitForSelector('#incomingDialog[open]');
    await page.click('#acceptIncomingButton');
    await waitJob('host','completed',directId);
    await page.waitForSelector('#downloads a');
    assert.match(await page.innerText('#recent'),/已备好/);
    assert.doesNotMatch(await page.innerText('#recent'),/响应已输出/);
    await page.reload();await online(page);
    await saveDownload(page.locator('#downloads a').first(),'项目说明.txt','LanDrop · 本机验证\n');
    await page.waitForSelector('#downloads a',{state:'detached'});
    await page.waitForFunction(()=>document.querySelector('#recent').textContent.includes('响应已输出'));
    log('PASS desktop -> browser, reload while pending / complete, one-time download');

    const folder=path.join(scratch,'演示文件夹');
    fs.mkdirSync(path.join(folder,'子目录'),{recursive:true});
    const fixturePath=path.join(folder,'子目录','说明书.txt');
    fs.writeFileSync(fixturePath,'This is a nested UTF-8 fixture. 中文');
    fs.writeFileSync(path.join(folder,'空文件.txt'),'');
    await page.setInputFiles('#folderInput',folder);
    const peerSelector='[data-device-id="'+info.peer+'"]';
    await page.click(peerSelector);
    await page.click('#sendButton');
    await page.fill('#pairingCode',info.pin==='111111'?'222222':'111111');
    await page.click('#pairingSubmit');
    await page.waitForSelector('#recent [data-phase=failed]');
    assert.match(await page.innerText('#recent'),/配对失败/);
    await page.click('#sendButton');
    await page.fill('#pairingCode',info.pin);
    await page.click('#pairingSubmit');
    const peerOffer=await waitJob('peer','pending');
    assert.equal(uploads,1);
    assert(await ask('accept',{at:'peer',id:peerOffer.transfer_id}));
    await waitJob('peer','completed',peerOffer.transfer_id);
    const remotePath=path.join(info.dir,'workstation','演示文件夹','子目录','说明书.txt');
    assert.equal(hash(remotePath),hash(fixturePath));
    assert.equal(fs.statSync(path.join(info.dir,'workstation','演示文件夹','空文件.txt')).size,0);
    await page.waitForSelector('#selectedFiles',{state:'hidden'});
    await page.waitForFunction(() => document.querySelector('.device.selected .meta')?.innerText.startsWith('已配对'));
    log('PASS wrong PIN, correct PIN, directory upload, remote SHA256',hash(remotePath));

    await page.setInputFiles('#fileInput',fixture('不接收.txt','pending transfer'));
    await page.click('#sendButton');
    const cancelOffer=await waitJob('peer','pending');
    await page.click('#active button:has-text("取消")');
    await waitJob('peer','cancelled',cancelOffer.transfer_id);
    assert(!fs.existsSync(path.join(info.dir,'workstation','不接收.txt')));
    assert.equal(uploads,2);
    const rejectId=await ask('peer-send');
    await page.waitForSelector('#incomingDialog[open]');
    await page.click('#rejectIncomingButton');
    await waitJob('peer','rejected',rejectId);
    log('PASS automatic trust, cancel, reject');
    const inbound=await ask('peer-send');
    await page.waitForSelector('#incomingDialog[open][data-id="' + inbound + '"]');
    await page.click('#acceptIncomingButton');
    await waitJob('peer','completed',inbound);
    await page.waitForFunction(() => document.querySelectorAll('#downloads .download-row:not(.bundle) a').length===2);
    await take('web-history');
    await saveDownload(page.locator('#downloads a').filter({hasText:'空文件.txt'}),'空文件.txt','');
    await saveDownload(page.locator('#downloads a').filter({hasText:'工作站资料.txt'}),'工作站资料.txt','LanDrop · 本机验证\n');
    await page.waitForSelector('#downloads a',{state:'detached'});
    log('PASS real peer -> Web, two downloads including zero bytes');

    const mobile=await browser.newContext({viewport:{width:390,height:844},isMobile:true,hasTouch:true,locale:'zh-CN',deviceScaleFactor:1,
      userAgent:'Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 Chrome/140.0.0.0 Mobile Safari/537.36'});
    const phone=await mobile.newPage();observe(phone);
    const ticket=await ask('qr',{endpoint:0});
    await phone.goto(ticket.url);
    await online(phone);
    assert.equal(new URL(phone.url()).hash,'');
    log('PASS one-time QR handoff on',new URL(phone.url()).hostname.startsWith('127.')?'loopback':'LAN interface');
    await take('web-mobile',phone);
    await phone.click(peerSelector);
    await phone.setInputFiles('#fileInput',fixture('很长的中文名字'.repeat(10)+'.txt','1234'));
    for (const width of [320,360,390,720,768,840,1024]) {
      await phone.setViewportSize({width,height:844});
      await take('web-width-'+width,phone);
    }
    await phone.setViewportSize({width:390,height:844});
    await phone.click('#settingsButton');
    assert.match(await phone.innerText('#browserName'),/Android/);
    await phone.click('#settingsDialog .close');
    const two=await ask('browsers');
    const phoneDevice=two.find((dev) => dev.name.includes('Android'));
    assert(phoneDevice && two.length===2);
    const phoneId=await ask('desktop-send',{id:phoneDevice.id});
    await phone.waitForSelector('#incomingDialog[open]');
    await take('web-mobile-incoming',phone,false);
    assert(!(await page.isVisible('#incomingDialog')));
    await phone.click('#rejectIncomingButton');
    await waitJob('host','rejected',phoneId);
    log('PASS mobile layout, direct offer visible only to its recipient');
    await phone.click('#settingsButton');await phone.click('#logout');
    await phone.waitForSelector('#connectionDialog[open]');
    await mobile.close();
    info=await ask('rotate');
    await page.waitForSelector('#connectionDialog[open]');
    await page.fill('#accessToken',info.token);await page.click('#connectionSubmit');
    await online(page);
    await ask('stop');
    await page.waitForSelector('#connectionStatus.offline');
    assert.equal(await page.isVisible('#preview'),false);
    const restarted=await ask('start');assert.notEqual(restarted.token,info.token);
    log('PASS logout, token rotation, live SSE disconnect, no fake peers after outage');
    await ctx.close();
    const staticPage=await browser.newPage({viewport:{width:1100,height:850}});
    observe(staticPage);
    await staticPage.goto(pathToFileURL(path.join(__dirname,'../apps/web/static/index.html')).href);
    assert(await staticPage.isVisible('#preview'));
    await staticPage.click('#refreshButton');assert(await staticPage.isVisible('#deviceEmpty'));
    await staticPage.click('#previewIncoming');
    await staticPage.click('#acceptIncomingButton');
    await staticPage.waitForSelector('progress');
    await staticPage.click('#active button');
    assert.equal(await staticPage.locator('#recent .tag').first().textContent(),'已取消');
    await staticPage.close();
    assert.deepEqual(errors,[]);
    log('PASS file: preview, no JS exceptions or rendering errors');
  } catch (error) {
    if (child.exitCode===null) {
      const failed=await ask('state');
      log('last states',Object.entries(failed).map(([who,tasks]) => [who,tasks.slice(0,4).map((t)=>[t.phase,t.direction,t.message])]));
    }
    if (page && !page.isClosed()) {
      log('last status:', await page.locator('#connectionStatus').innerText({timeout:1000}).catch(()=>'n/a'));
      log('visible errors:',await page.locator('.error:visible,#warning:visible').allTextContents().catch(()=>[]));
      await page.screenshot({path:path.join(output,'error.png'),fullPage:true}).catch(()=>{});
    }
    throw error;
  } finally {
    await browser?.close();
    if (child.exitCode===null) {
      child.stdin.end('{"cmd":"quit"}\n');
      const [exit]=await once(child,'exit');
      assert.equal(exit,0,'test fixture exit');
    }
    assert(!fs.existsSync(info.dir),'test fixture did not clean its own files');
    assert(path.dirname(scratch)===output && path.basename(scratch).startsWith('probe-'));
    fs.rmSync(scratch,{recursive:true,force:true,maxRetries:3});
  }
})().catch((e) => {
  console.error(String(e.stack || e).replace(/[0-9a-f]{32,}/g,'[redacted]'));
  process.exitCode=1;
});
