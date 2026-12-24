import assert from 'node:assert/strict';
import {readFileSync,writeFileSync,mkdirSync,existsSync,readdirSync} from 'node:fs';
const parts=['json','flow','operators','expr','collections'];
const sources = {
  'HTTP API':'src/graph/api_nodes.rs',Operators:'src/graph/operators.rs',Execution:'src/graph/kinds.rs',
  Literals:'src/graph/kinds.rs',Rust:'src/graph/kinds.rs',Collections:'src/graph/node_templates.json',
  'Option & Result':'src/graph/templates.rs','Nightly Rust':'src/graph/node_templates.json',
};
const genericSource='src/graph/node_templates.json';
const banned=/(уточняйте на полотне|см\. на полотне|смотрите в редакторе|tbd|todo|placeholder text|тип определяется редактором)/i;
export const pagePath = id => 'nodes/'+id.replace(/^node-/,'')+'/';
export const machineNodes = (local) => JSON.parse(readFileSync(local('./content/engine-pins.json'),'utf8'));
function pinName(pin,index) {
  return pin.name || 'Без подписи · '+(index+1);
}
function kind(pin) {
  return pin.signal==='Flow'?'exec':(['Bool','Int','Float','Text','Json','JsonInput'].includes(pin.signal)?pin.signal.toLowerCase():'data');
}
const meaningful = (s,min=10) => typeof s==='string' && s.trim().length>=min && !banned.test(s);
const canonical = s => (s??'').trim().replace(/\s+/g,' ').toLowerCase();
export function loadNodePages(nodes, local, commit) {
  const specs=new Map();
  for(const part of parts) {
    const data=JSON.parse(readFileSync(local('./content/'+part+'.json'),'utf8'));
    for(const [title,spec] of Object.entries(data))
      { assert(!specs.has(title),'Duplicate editorial documentation '+title); specs.set(title,spec); }
  }
  const engine=machineNodes(local);
  assert.equal(engine.commit,commit,'Regenerate the pin snapshot when changing public source revision');
  assert.equal(engine.nodes.length,nodes.length);
  assert.equal(specs.size,nodes.length,'One editorial entry per node is required');
  const ids = new Map(nodes.map(n=>[n.title,n.id]));
  assert.equal(ids.size,nodes.length,'Duplicate title: assign an explicit group-qualified ID before regenerating');
  const expected=new Map(engine.nodes.map(e=>[e.title,e]));
  const stale = [];
  const validate =(label, p, enginePin) => {
    assert(p&&meaningful(p.meaning,10),label+': describe what this pin does');
    assert(meaningful(p.type,1),label+': supply a Rust type or an explicit type rule');
    assert(!/^(rust|value|data|любой тип|зависит|тип|tbd|n\/a)$/i.test(p.type.trim()),label+': generic type rule missing');
    assert((p.type==='Exec')===(enginePin.signal==='Flow'),label+': execution/value mismatch');
    if (canonical(p.name)!==canonical(enginePin.name))
      stale.push(label+' draft='+JSON.stringify(p.name)+' actual='+JSON.stringify(enginePin.name));
    assert(!p.default||meaningful(p.default,1),label+': invalid default');
    return {...p,...enginePin,type:p.type,meaning:p.meaning,default:p.default||enginePin.default};
  };
  const docs = nodes.map(n=>{
    const d=specs.get(n.title);
    const pinset=expected.get(n.title);
    assert(d,'Missing documentation: '+n.title);
    assert(pinset,'Missing editor pin schema: '+n.title);
    assert(meaningful(d.what,30)&&meaningful(d.result,15)&&meaningful(d.warning,18),'Missing substantive description, result or pitfall: '+n.title);
    assert(Array.isArray(d.steps)&&d.steps.length>=2&&d.steps.every(s=>meaningful(s,20)),'Missing workable example: '+n.title);
    assert(new Set(d.steps).size===d.steps.length,'Duplicate example instructions: '+n.title);
    assert(Array.isArray(d.related)&&d.related.length>0&&d.related.every(r=>r!==n.title&&ids.has(r)),'Broken related node: '+n.title+' → '+d.related);
    assert(d.ins.length===pinset.inputs.length&&d.outs.length===pinset.outputs.length,
      n.title+' uses wrong pin counts: draft '+d.ins.length+'/'+d.outs.length+', editor '+pinset.inputs.length+'/'+pinset.outputs.length);
    return {...n,...pinset,...d,group:n.group,href:pagePath(n.id),
      ins:pinset.inputs.map((e,i)=>validate(n.title+' input '+i,d.ins[i],e)),
      outs:pinset.outputs.map((e,i)=>validate(n.title+' output '+i,d.outs[i],e)),
      links:[...new Set(d.related)].map(title=>({title,href:pagePath(ids.get(title))}))
    };
  });
  if (stale.length) throw new Error('Use exact editor port labels (case-insensitive comparison):\n'+stale.join('\n'));
  assert.equal(new Set(docs.map(d=>d.href)).size,nodes.length);
  assert.equal(new Set(docs.map(d=>d.what)).size,nodes.length,'Node descriptions must be distinct');
  assert.equal(new Set(docs.map(d=>d.steps.join('\n'))).size,nodes.length,'Worked examples must be distinct');
  return docs;
}
export function emitPages(docs,out,esc,source,short,shell) {
  const routes = new Set(docs.map(d=>d.href));
  for (const d of docs) {
    const ports=(list,display)=>list.length?'<ul class="draw-pins">'+list.map((p,i)=>
      '<li class="draw-pin '+kind(p)+'"><i class="socket" aria-hidden="true"></i><span><b>'+esc(pinName(p,i))+'</b><small>'+esc(p.type)+'</small></span></li>').join('')+'</ul>':
      '<p class="draw-none">'+(display==='inputs'?'Нет входов':'Нет выходов')+'</p>';
    const descriptions=(list,word)=>list.length?'<dl class="pin-list">'+list.map((p,i)=>
      '<div class="pin-item"><dt><b>'+esc(pinName(p,i))+'</b> <code>'+esc(p.type)+'</code></dt><dd>'+esc(p.meaning)+
      (p.default?'<span class="small-detail">'+(word==='входных портов'?'Без провода':'Начальное значение')+': <code>'+esc(p.default)+'</code></span>':'')+'</dd></div>').join('')+'</dl>':
      '<p class="muted">У новой ноды нет '+word+'.</p>';
    const secondary=[];
    if(d.variadic)secondary.push('В новой ноде показан начальный набор аргументов. Аргументы можно добавлять и удалять через меню ноды.');
    if(d.initialValue)secondary.push('Исходное содержимое поля ноды: <code>'+esc(d.initialValue)+'</code>. Это настройка ноды, не отдельный пин.');
    if(d.httpStatus!=null)secondary.push('Начальный HTTP-статус: <code>'+esc(d.httpStatus)+'</code>.');
    const glyph='<figure class="node-figure"><div class="node-labels" aria-hidden="true"><span>Входы</span><span>Выходы</span></div>'+
      '<div class="node-art"><header><span class="node-art-group">'+esc(d.group)+'</span><strong>'+esc(d.editorTitle)+'</strong></header>'+
      '<div class="draw-ports"><div class="draw-input" aria-label="Входы">'+ports(d.ins,'inputs')+
      '</div><div class="draw-output" aria-label="Выходы">'+ports(d.outs,'outputs')+'</div></div></div>'+
      '<figcaption>Новая нода до настройки. <span class="legend-exec">◆ Исполнение</span> <span class="legend-data">● Данные</span></figcaption></figure>';
    const links=d.links.map(link=>'<a href="../../'+link.href+'">'+esc(link.title)+'</a>').join('');
    const sourceFile=d.group.startsWith('JSON::')?'src/graph/json_ops.rs':sources[d.group]??genericSource;
    const fields={TITLE:esc(d.title),GROUP:esc(d.group),INFO:esc(d.what),ID:esc(d.id),DRAW:glyph,
      INPUTS:descriptions(d.ins,'входных портов'),OUTPUTS:descriptions(d.outs,'выходных портов'),
      EXTRA:secondary.length?'<ul class="node-settings">'+secondary.map(s=>'<li>'+s+'</li>').join('')+'</ul>':'',
      STEPS:d.steps.map(s=>'<li>'+esc(s)+'</li>').join(''),RESULT:esc(d.result),WARNING:esc(d.warning),RELATED:links,
      SOURCE:source+'/'+sourceFile,SHORT:esc(short)};
    const html=shell.replace(/\{\{([A-Z_]+)\}\}/g,(_,k)=>{assert(Object.hasOwn(fields,k),'Unbound page field '+k);return fields[k];});
    assert(!banned.test(html),'Forbidden fallback on '+d.title);
    const anchors = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map(([,id])=>id));
    for(const [,href] of html.matchAll(/(?:href|src)="([^"]+)"/g)) {
      if(/^https:\/\//.test(href))continue;
      if(href[0]==='#') {assert(anchors.has(href.slice(1)),'Broken local anchor: '+href);continue;}
      const match=href.match(/^\.\.\/\.\.\/(nodes\/[^/]+\/)$/);
      if(match){assert(routes.has(match[1]),'Broken related page: '+href);continue;}
      const root=href.match(/^\.\.\/\.\.\/(?:#([^#]+)|([^#]+))?$/);
      assert(root,'Unexpected route '+href);
      if(root[1])assert(['catalog',d.id].includes(root[1]),'Unknown catalogue anchor '+href);
      if(root[2])assert(existsSync(out+root[2]),'Missing asset '+href);
    }
    const dir=out+d.href;
    mkdirSync(dir,{recursive:true});
    writeFileSync(dir+'index.html',html.trimEnd()+'\n');
  }
  const entries=readdirSync(out+'nodes',{withFileTypes:true});
  assert(entries.length===docs.length&&entries.every(e=>e.isDirectory()&&routes.has('nodes/'+e.name+'/')&&
    readdirSync(out+'nodes/'+e.name).join()==='index.html'),'Exactly one file per expected node page; check for stale output');
}
