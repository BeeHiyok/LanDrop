// Run against a clean browser_lab and a new ephemeral Edge profile, never a user's server.
const {chromium} = require('playwright-core');
const {spawn} = require('node:child_process');
const {createInterface} = require('node:readline');
const {once} = require('node:events');
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const {createHash} = require('node:crypto');

const sleep = (ms) => new Promise(ok => setTimeout(ok, ms));
async function wait(fn, label, ms=10000) {
  const end = Date.now() + ms;
  do {
    const value = await fn();
    if (value) return value;
    await sleep(100);
  } while (Date.now() < end);
  throw Error('timeout: ' + label);
}
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
(async()=>{
  const lab = path.resolve(process.argv[2]);
  const root = path.resolve(process.argv[3]);
  const before = process.argv[4] === 'before';
  fs.mkdirSync(root,{recursive:true});
  console.log('lab SHA256',hash(fs.readFileSync(lab)));
  const child = spawn(lab,[],{windowsHide:true,cwd:root,stdio:['pipe','pipe','inherit']});
  const done = once(child,'exit');
  const input = createInterface({input:child.stdout})[Symbol.asyncIterator]();
  const read = async () => JSON.parse((await input.next()).value);
  const ask = async (cmd,extra={}) => { child.stdin.write(JSON.stringify({cmd,...extra})+'\n'); return read(); };
  let browser;
  try {
    const info = await read();
    const origin = 'http://127.0.0.1:'+info.port;
    const destination = path.join(info.dir,'computer');
    browser = await chromium.launch({channel:'msedge',headless:true,args:['--no-proxy-server','--disable-background-networking']});
    const ctx = await browser.newContext({locale:'zh-CN'});
    const pages = [], statuses = [], files = new Map(), errors = [], ids = [];
    const upload = [];
    const job = async(id) => (await ask('state')).host.find(j=>j.transfer_id===id);
    const phase = (id,p,ms) => wait(async()=> (await job(id))?.phase===p,id+' '+p,ms);
    const open = async (name, skipClose=false) => {
      const pg = await ctx.newPage();
      pg.setDefaultTimeout(12000);
      pg.on('pageerror',e=>errors.push(e.message));
      pg.on('request',req=>{if(req.url().endsWith('/upload'))upload.push(req.headers()['x-landrop-upload']);});
      if(skipClose) await pg.addInitScript(()=>addEventListener('pagehide',e=>e.stopImmediatePropagation(),true));
      await pg.goto(origin);
      if(!pages.length){
        await pg.waitForSelector('#connectionDialog[open]');
        await pg.fill('#accessToken',info.token); await pg.click('#connectionSubmit');
      }
      await pg.waitForSelector('#connectionStatus.online');
      await pg.click('[data-device-id="'+info.host+'"]');
      const buffer = Buffer.alloc(1024*1024 + name.length,name.charCodeAt(0)%250);
      files.set(name,buffer);
      await pg.setInputFiles('#fileInput',[
        {name, mimeType:'application/octet-stream',buffer},
        {name:name+'.empty',mimeType:'application/octet-stream',buffer:Buffer.alloc(0)}
      ]);
      const [offer] = await Promise.all([pg.waitForResponse(r=>r.url().endsWith('/offer')),pg.click('#sendButton')]);
      statuses.push(offer.status());
      pages.push(pg);
      if(!offer.ok()) return null;
      const id = (await offer.json()).transfer_id;
      await phase(id,'pending');
      ids.push(id);
      return id;
    };
    for(const name of ['A.bin','B.bin','C.bin']) await open(name);
    console.log('Three independent manifests before consent:',statuses,'uploads',upload.length,'destination',fs.readdirSync(destination));
    assert.deepEqual(upload,[]);assert.deepEqual(fs.readdirSync(destination),[]);
    if(before){
      assert.deepEqual(statuses,[200,200,429]);
      for(const id of ids) assert(await ask('reject',{id}));
      console.log('REPRO third manifest denied despite zero active uploads');
      return;
    }
    assert.deepEqual(statuses,[200,200,200]);
    for(const id of [...ids].reverse()) assert(await ask('accept',{id}));
    for(const id of ids) await phase(id,'completed');
    assert.deepEqual([...upload].sort(),[...ids].sort());
    for(const [name,buf] of files) {
      assert.equal(hash(fs.readFileSync(path.join(destination,name))),hash(buf));
      assert.equal(fs.statSync(path.join(destination,name+'.empty')).size,0);
    }
    console.log('PASS concurrent approvals, exact upload IDs, empty files and SHA256');
    for(const p of pages.slice(1)) await p.close();
    const pending = await open('reload.bin');
    await pages.at(-1).reload();
    await phase(pending,'cancelled');
    assert.equal(upload.length,3);assert(!fs.existsSync(path.join(destination,'reload.bin')));
    console.log('PASS sender reload cancels only its own unfinished manifest');
    await pages.at(-1).close();
    const orphan = await open('lost.bin',true);
    const lost = pages.at(-1);
    const alive = await open('live.bin');
    const active = pages.at(-1);
    const started = Date.now();
    await lost.close();
    await phase(orphan,'cancelled',75000);
    assert.equal((await job(alive)).phase,'pending');
    assert.equal(upload.length,3);
    assert(!fs.existsSync(path.join(destination,'lost.bin')));
    console.log('PASS missing pagehide cleanup after actual tab disconnect; live sibling still pending after', (Date.now()-started)/1000, 's');
    assert(await ask('accept',{id:alive}));
    await phase(alive,'completed');
    assert.equal(hash(fs.readFileSync(path.join(destination,'live.bin'))),hash(files.get('live.bin')));
    assert.deepEqual(upload.slice(3),[alive]);
    await active.close();
    assert.deepEqual(errors,[]);
    console.log('PASS surviving sender completed after delayed approval, no JS errors');
  } finally {
    await browser?.close();
    child.stdin.end('{"cmd":"quit"}\n');
    assert.equal((await done)[0],0);
  }
})().catch(error => { console.error(error);process.exitCode=1; });
