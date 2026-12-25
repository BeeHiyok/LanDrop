const {chromium}=require('playwright-core'),fs=require('fs'),path=require('path'),assert=require('assert/strict');
const {spawn}=require('child_process'), {createInterface}=require('readline');
(async()=>{
const lab=path.resolve(process.argv[2]), scratch=path.resolve(process.argv[4] || 'target/delay');
fs.mkdirSync(scratch,{recursive:true});
console.log('lab SHA256',require('node:crypto').createHash('sha256').update(fs.readFileSync(lab)).digest('hex'));
const old=process.argv[3]==='before',child=spawn(lab,[],{windowsHide:true,cwd:scratch,stdio:['pipe','pipe','inherit']});
const exited=require('node:events').once(child,'exit');
const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]();
const read=async()=>JSON.parse((await lines.next()).value);
const ask=async(cmd,extra={})=>{child.stdin.write(JSON.stringify({cmd,...extra})+'\n');return read()};
let browser;
try {
const info=await read(), store=path.join(info.dir,'computer');
browser=await chromium.launch({channel:'msedge',headless:true,args:['--no-proxy-server']});
const pg=await browser.newPage();
let uploads=0;
pg.on('request',r=>{if(r.url().endsWith('/upload'))uploads++});
await pg.goto((await ask('qr')).url);await pg.waitForSelector('#connectionStatus.online');
await pg.click('[data-device-id="'+info.host+'"]');await pg.setInputFiles('#fileInput',{name:'gate.bin',mimeType:'application/octet-stream',buffer:Buffer.alloc(1024*1024,17)});
await pg.click('#sendButton');await pg.waitForSelector('#active [data-phase=waiting]');
const start=Date.now(), id=(await ask('state')).host[0].transfer_id;
const tcp=await ask('peer-send');
for (const sec of (old ? [1,65,128] : [1,65,128,180])){
 await pg.waitForTimeout(Math.max(0,start+sec*1000-Date.now()));
 const state=await ask('state'), job=state.host.find(t=>t.transfer_id===id), lan=state.peer.find(t=>t.transfer_id===tcp);
 console.log({seconds:(Date.now()-start)/1000,uploads,staged:fs.readdirSync(store).length,phase:job.phase,message:job.message,lan:lan.phase});
 if(!old){assert.equal(uploads,0);assert.equal(fs.readdirSync(store).length,0);assert.equal(job.phase,'pending');assert.equal(lan.phase,'waiting');assert.equal(job.completed+lan.completed,0);}
}
if(old){assert.equal(uploads,1);assert.equal((await ask('state')).host.find(j=>j.transfer_id===id).phase,'rejected');return;}
for(const i of [id,tcp])assert(await ask('accept',{at:'host',id:i}));
for(let n=0;n<100;n++){if((await ask('state')).host.every(j=>j.phase==='completed'))break;await pg.waitForTimeout(100)}
assert((await ask('state')).host.every(j=>j.phase==='completed'));assert.equal(uploads,1);
assert(fs.readFileSync(path.join(store,'gate.bin')).equals(Buffer.alloc(1024*1024,17)));
assert(fs.readFileSync(path.join(store,'工作站资料.txt')).equals(fs.readFileSync(path.join(info.dir,'工作站资料.txt'))));
console.log('PASS after 180 seconds: both late acceptances completed, payload matched');
}finally{await browser?.close();child.stdin.end('{"cmd":"quit"}\n');assert.equal((await exited)[0],0);}
})().catch(e=>{console.error(e);process.exitCode=1});
