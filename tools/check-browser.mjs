import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdtempSync,readFileSync,writeFileSync} from 'node:fs';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {setTimeout as wait} from 'node:timers/promises';
const browser = process.argv[2];
const live = process.argv[3];
if (!browser) throw new Error('Usage: node --experimental-websocket tools/check-browser.mjs <chromium executable> [deployed URL]');
const output = mkdtempSync(join(tmpdir(),'rust-blueprint-pages-qa-'));
const files = {'':'index.html','index.html':'index.html','app.js':'app.js','style.css':'style.css','favicon.svg':'favicon.svg','catalog.json':'catalog.json'};
const mimes = {'html':'text/html','js':'text/javascript','css':'text/css','svg':'image/svg+xml','json':'application/json'};
const errors = [];
const server = createServer((req,res)=>{
  const path = new URL(req.url,'http://127.0.0.1').pathname;
  const file = path.startsWith('/rust-blueprint/') && files[path.slice(16)];
  if (!file) {res.writeHead(path==='/favicon.ico'?204:404).end(); if(path!=='/favicon.ico') errors.push(path); return;}
  res.writeHead(200,{'Content-Type':mimes[file.split('.').at(-1)]+'; charset=utf-8'}).end(readFileSync(new URL('../docs/'+file,import.meta.url)));
});
await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
const base = live || 'http://127.0.0.1:'+server.address().port+'/rust-blueprint/';
const processBrowser = spawn(browser,['--headless=new','--remote-debugging-port=0','--no-first-run','--no-default-browser-check','--disable-background-networking','--disable-gpu','--user-data-dir='+join(output,'headless'),'about:blank'],{windowsHide:true,stdio:'ignore'});
let socket;
try {
  let port;
  for(let i=0;i<80&&!port;i++) { try {port=Number(readFileSync(join(output,'headless','DevToolsActivePort'),'utf8').split(/\r?\n/)[0]);} catch {await wait(150);} }
  assert(port,'Browser did not start');
  const targets = await (await fetch('http://127.0.0.1:'+port+'/json/list')).json();
  socket = new WebSocket(targets.find(page=>page.type==='page').webSocketDebuggerUrl);
  await new Promise((resolve,reject)=>{socket.addEventListener('open',resolve,{once:true});socket.addEventListener('error',reject,{once:true});});
  let next = 0;
  const pending = new Map();
  socket.addEventListener('message',ev=>{const m=JSON.parse(ev.data);if(m.id&&pending.has(m.id)){pending.get(m.id)(m);pending.delete(m.id);}});
  const cmd = (method,params={})=>new Promise((resolve,reject)=>{
    const id = ++next;
    const timer=setTimeout(()=>{pending.delete(id);reject(new Error('Timeout '+method));},15000);
    pending.set(id,m=>{clearTimeout(timer);if(m.error)reject(new Error(JSON.stringify(m.error)));else resolve(m.result);});
    socket.send(JSON.stringify({id,method,params}));
  });
  const evaluate = async expression=>{
    const r=await cmd('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true});
    if(r.exceptionDetails)throw new Error(JSON.stringify(r.exceptionDetails));
    return r.result.value;
  };
  const nav = async (path='',js=true)=>{
    await cmd('Page.navigate',{url:base+path});
    for(let i=0;i<70;i++){
      await wait(80);
      try{if(await evaluate('location.href === '+JSON.stringify(base+path)+' && document.readyState === "complete" && !!document.querySelector("#nodes")'+(js?' && !document.querySelector("#controls").hidden':'')))return;}catch{}
    }
    throw new Error('Page never became ready: '+path);
  };
  const setViewport = (width,height,mobile)=>cmd('Emulation.setDeviceMetricsOverride',{width,height,deviceScaleFactor:1,mobile});
  const scrollFits = async ()=>assert(await evaluate('document.documentElement.scrollWidth <= window.innerWidth'),'Document has horizontal overflow');
  const screenshot = async name=>writeFileSync(join(output,name+'.png'),Buffer.from((await cmd('Page.captureScreenshot',{format:'png'})).data,'base64'));
  const count = ()=>evaluate('document.querySelectorAll(".node:not([hidden])").length');
  const input = value=>evaluate('document.querySelector("#search").value='+JSON.stringify(value)+';document.querySelector("#search").dispatchEvent(new Event("input"))');
  const changeGroup = value=>evaluate('document.querySelector("#group").value='+JSON.stringify(value)+';document.querySelector("#group").dispatchEvent(new Event("change"))');
  const reset = ()=>evaluate('document.querySelector("#reset").click()');
  await cmd('Page.enable');
  await setViewport(1440,1000,false);
  await nav();
  await screenshot('desktop');
  await scrollFits();
  const catalog = await evaluate('fetch("./catalog.json").then(r=>{if(!r.ok)throw Error(r.status);return r.json()}).then(({nodes,groups,types,commit})=>({nodes:nodes.length,groups:groups.length,types:types.length,commit}))');
  assert.equal(catalog.nodes,await count());
  assert(catalog.nodes>=163 && catalog.groups>=16 && catalog.types>=25);
  await input('цикл'); assert(await count()>=3);
  await input('parse json'); assert(await count()>=1);
  await reset(); await changeGroup('Collections'); assert(await count()>12 && await count()<catalog.nodes);
  await input('исключённое совпадение'); assert.equal(await count(),0);
  assert.match(await evaluate('document.querySelector("#results").textContent'),/Ничего не найдено/);
  await reset(); await input('JSON');
  await evaluate('document.querySelector("a[href=\\"#node-collections-tuple\\"]").click()');
  await wait(200); assert(await evaluate('document.getElementById("node-collections-tuple").open && !document.getElementById("node-collections-tuple").hidden'));
  await nav('?q=tuple&group=Collections'); assert.equal(await count(),1);
  await setViewport(390,844,true); await nav(); await scrollFits(); await screenshot('mobile');
  await nav('#node-option-result-match-result');
  assert.match(await evaluate('document.querySelector("#node-option-result-match-result").textContent'),/выходы: 5/);
  assert(await evaluate('document.querySelector("#node-option-result-match-result").open'));
  await setViewport(320,736,true); await nav(); await scrollFits();
  await cmd('Emulation.setScriptExecutionDisabled',{value:true});
  await nav('?fallback=1',false);
  assert.equal(await count(),catalog.nodes);
  assert(await evaluate('document.querySelector("#controls").hidden'));
  assert.deepEqual(errors,[]);
  console.log(JSON.stringify({base,catalog,checks:['desktop 1440','mobile 390 and 320','Russian and English search','group and no-results','bookmarked selection','link reveal','no-JS fallback','relative asset URLs'],screenshots:output}));
} finally {
  socket?.close(); processBrowser.kill(); server.close();
}
