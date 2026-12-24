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
const files = {'':'index.html','index.html':'index.html','app.js':'app.js','style.css':'style.css','node.css':'node.css','favicon.svg':'favicon.svg','catalog.json':'catalog.json'};
const mimes = {'html':'text/html','js':'text/javascript','css':'text/css','svg':'image/svg+xml','json':'application/json'};
const errors = [];
const server = createServer((req,res)=>{
  const path = new URL(req.url,'http://127.0.0.1').pathname;
  const route = path.startsWith('/rust-blueprint/') ? path.slice(16) : '/';
  const file = files[route] || (/^nodes\/[a-z0-9-]+\/$/.test(route) ? route+'index.html' : null);
  if (file) { try {readFileSync(new URL('../docs/'+file,import.meta.url));} catch {return res.writeHead(404).end();} }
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
  const ready = async (path='',js=true)=>{
    const deep=path.startsWith('nodes/');
    for(let i=0;i<90;i++){
      await wait(60);
      try{if(await evaluate('location.href === '+JSON.stringify(base+path)+' && document.readyState === "complete" && '+(deep?'!!document.querySelector(".node-art")':'!!document.querySelector("#nodes")'+(js?' && !document.querySelector("#controls").hidden':''))))return;}catch{}
    }
    throw new Error('Page never became ready: '+path);
  };
  const nav = async (path='',js=true)=>{await cmd('Page.navigate',{url:base+path}); await ready(path,js);};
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
  const response=await fetch(base+'catalog.json');
  assert(response.ok);
  const catalogue=await response.json();
  const {nodes,groups,types,commit}=catalogue;
  assert.equal(nodes.length,await count());
  assert(nodes.length>=163 && groups.length>=16 && types.length>=25);
  assert.equal(new Set(nodes.map(n=>n.href)).size,nodes.length);
  assert.equal(await evaluate('document.querySelectorAll(".node-card").length'),nodes.length);
  await input('цикл'); assert(await count()>=3);
  await input('parse json'); assert(await count()>=1);
  await reset(); await changeGroup('Collections'); assert(await count()>12 && await count()<nodes.length);
  await input('исключённое совпадение'); assert.equal(await count(),0);
  assert.match(await evaluate('document.querySelector("#results").textContent'),/Ничего не найдено/);
  await nav('?q=tuple&group=Collections'); assert.equal(await count(),1);
  await evaluate('document.querySelector(".node:not([hidden]) .node-card").click()');
  await ready('nodes/collections-tuple/');
  assert.equal(await evaluate('document.querySelector("main h1").textContent'),'Tuple');
  assert.equal(await evaluate('document.querySelectorAll(".draw-input li").length'),2);
  await screenshot('desktop-detail');

  const pendingRoutes=[...nodes];
  await Promise.all(Array.from({length:10},async ()=>{
    while(pendingRoutes.length){
      const n=pendingRoutes.pop();
      const r=await fetch(base+n.href);
      assert.equal(r.status,200,'Missing deep page '+n.href);
      assert.equal(r.url,base+n.href,'Deep page unexpectedly redirects '+n.href);
      const page=await r.text();
      assert(page.includes('id="pins-title"')&&page.includes('id="example-title"')&&page.includes('id="related-title"'),n.href);
      assert(!/уточняйте на полотне|смотрите в редакторе/i.test(page),n.href);
      assert.equal((page.match(/class="draw-pin /g)||[]).length,n.ins.length+n.outs.length,n.href);
      const links=[...page.matchAll(/href="\.\.\/\.\.\/(nodes\/[^/]+\/)"/g)].map(([,v])=>v);
      assert(links.length>=1&&links.every(link=>nodes.some(x=>x.href===link)),n.href);
    }
  }));
  for(const group of groups){
    const n=nodes.find(x=>x.group===group);
    await nav(n.href); await scrollFits();
    const check=await evaluate('({title:document.querySelector("main h1").textContent,ins:document.querySelectorAll(".draw-input li").length,outs:document.querySelectorAll(".draw-output li").length,styles:getComputedStyle(document.querySelector(".draw-ports")).display})');
    assert.deepEqual(check,{title:n.title,ins:n.ins.length,outs:n.outs.length,styles:'grid'});
  }
  await setViewport(390,844,true); await nav('nodes/option-result-match-result/'); await scrollFits(); await screenshot('mobile-detail');
  assert.equal(await evaluate('document.querySelectorAll(".draw-output li").length'),5);
  await setViewport(320,736,true); await nav('nodes/json-objects-get-string-field/'); await scrollFits();
  await nav(); await scrollFits(); await screenshot('mobile-catalogue');
  await cmd('Emulation.setScriptExecutionDisabled',{value:true});
  await nav('?fallback=1',false);
  assert.equal(await count(),nodes.length);
  assert(await evaluate('document.querySelector("#controls").hidden'));
  await nav('nodes/execution-branch/',false);
  assert.equal(await evaluate('document.querySelectorAll(".draw-output li").length'),3);
  assert.deepEqual(errors,[]);
  console.log(JSON.stringify({base,nodes:nodes.length,pins:nodes.reduce((a,n)=>a+n.ins.length+n.outs.length,0),groups:groups.length,types:types.length,commit,
    checks:['all static node routes and related links','desktop diagrams from every group','mobile 390 and 320','Russian and English search','group and no-results','search to a child page','independence from JavaScript','relative asset URLs'],screenshots:output}));
} finally {
  socket?.close(); processBrowser.kill(); server.close();
}
