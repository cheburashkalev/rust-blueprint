import {execFileSync} from 'node:child_process';
import {readFileSync, mkdirSync, writeFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import assert from 'node:assert/strict';
import {loadNodePages,emitPages} from './node-pages.mjs';
const local = (path)=>fileURLToPath(new URL(path,import.meta.url));
const cwd = process.argv[2];
if (!cwd) throw new Error('Usage: node tools/build.mjs <source checkout> [published commit]');
const git = (...args) => execFileSync('git',['-C',cwd,...args],{encoding:'utf8',maxBuffer:2**23}).replace(/\r\n/g,'\n');
const commit = git('rev-parse','--verify',(process.argv[3] ?? 'origin/master')+'^{commit}').trim();
git('merge-base','--is-ancestor',commit,'origin/master');
const get = path => git('show',commit+':'+path);
const prefix = 'https://github.com/cheburashkalev/rust-blueprint';
const source = prefix+'/blob/'+commit;
const esc = s => String(s).replace(/[&<>"']/g, c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const slug = s=>s.toLowerCase().replace(/[^a-z0-9]+/g,'-').replace(/^-|-$/g,'');
const conventionalGroup = s=>({'EXECUTION':'Execution','LITERALS':'Literals','OPERATORS':'Operators','RUST':'Rust','OPTION & RESULT':'Option & Result'}[s] ?? s);
const templates = JSON.parse(get('src/graph/node_templates.json'));
const lookup = new Map(templates.map(entry => [entry.group+'/'+entry.label,entry]));
assert.equal(lookup.size,templates.length);
const matcher = get('src/graph/pins.rs');
const matchTemplates = get('src/graph/templates.rs');
assert.match(matcher,/return 1 \+ self\.match_arms\.len\(\) \+ if self\.result_binding\(3\)\.is_some\(\) \{ 2 \} else \{ 0 \}/);
assert.match(matchTemplates,/\["Some\(value\)", "None"\]/);
assert.match(matchTemplates,/\["Ok\(value\)", "Err\(error\)"\]/);
const computedOutputs = new Map([['Match Option',3],['Match Result',5]]);
const docs = get('docs/bp09/catalog.md');
const searchHints = new Map([...get('src/gpui_editor/action_search.rs').matchAll(/^\s*"([^"]+)"\s*=>\s*"([^"]+)"/gm)].map(([,name,hint])=>[name,hint]));
const glossary = {
  Text:'строка текст string literal',Integer:'целое число integer int',Boolean:'булево истина ложь',Print:'вывод печать консоль',
  'println!':'вывод печать консоль',Branch:'ветка условие если if',Sequence:'последовательность поток',
  Select:'выбор условие',While:'цикл пока',For:'цикл перебор',Loop:'цикл',Field:'поле структура',Tuple:'кортеж пара',
  Array:'массив',Cast:'приведение преобразование тип',Borrow:'ссылка заимствование', 'Borrow mutable':'изменяемая ссылка мутабельная',
  'Get Number Field':'числовое поле ключ json', 'Decode JSON':'парсинг разобрать parse json', 'Encode JSON':'запись сериализация json',
  'Match Option':'ветвление наличие some none', 'Match Result':'ветвление ошибка ok err'
};
const nodes = [...docs.matchAll(/^\| (.*?) \| (.*?) \| (\d+) \| (\d+) \|$/gm)].map(([,rawGroup,rawTitle,inCount,outCount])=>{
  const title = rawTitle.replaceAll('&#124;','|');
  const group = conventionalGroup(rawGroup);
  const template = lookup.get(rawGroup+'/'+title);
  const inputCount = Number(inCount);
  const outputCount = computedOutputs.get(title) ?? Number(outCount);
  const namedInputs = (template?.inputs ?? []).map((name,i)=>({name,type:template?.input_types?.[i] || null}));
  const outputType = template?.rust_type || null;
  const namedOutputs = ({
    'Match Option':['Then','Some(value)','None'],
    'Match Result':['Then','Ok(value)','Err(error)','value','error']
  })[title] ?? [];
  assert(namedInputs.length <= inputCount);
  assert(namedOutputs.length <= outputCount);
  return {
    id:'node-'+slug(group)+'-'+slug(title),
    title,group,inputCount,outputCount,namedInputs,namedOutputs,outputType,
    variadic:Boolean(template?.variadic),
    hints:[searchHints.get(title),glossary[title]].filter(Boolean).join(' ')
  };
});
const declared = Number(docs.match(/Всего позиций — (\d+)\./)?.[1]);
assert.equal(nodes.length,declared);
assert.equal(new Set(nodes.map(n=>n.id)).size,nodes.length);
assert(nodes.length >= 150 && templates.every(t=>nodes.some(n=>n.group===t.group && n.title===t.label)));
const groups = [...new Set(nodes.map(n=>n.group))];
const order = ['Execution','Literals','Operators','Collections','Option & Result','Values','Expressions','Calls','Macros','Rust','HTTP API','JSON::Objects','JSON::Arrays','JSON::Values','JSON::Serialization','Nightly Rust'];
nodes.sort((a,b)=>(order.indexOf(a.group) < 0 ? 999 : order.indexOf(a.group)) - (order.indexOf(b.group) < 0 ? 999 : order.indexOf(b.group)));
groups.sort((a,b)=>a.localeCompare(b,'en'));
const ruType = {
  bool:'Истина или ложь',u8:'Беззнаковое число, 8 бит',i32:'Знаковое число, 32 бита',i64:'Знаковое число, 64 бита',f32:'Число с плавающей точкой, 32 бита',f64:'Число с плавающей точкой, 64 бита',
  String:'Владеющая строка UTF-8','&str':'Заимствованный текст UTF-8',char:'Скаляр Unicode','()':'Единичный тип, или пустой кортеж',
  u8:'Беззнаковое число, 8 бит',u16:'Беззнаковое число, 16 бит',u32:'Беззнаковое число, 32 бита',u64:'Беззнаковое число, 64 бита',u128:'Беззнаковое число, 128 бит',
  i8:'Знаковое число, 8 бит',i16:'Знаковое число, 16 бит',i128:'Знаковое число, 128 бит',
  isize:'Знаковое число размера указателя',usize:'Беззнаковое число размера указателя',
  'Vec<String>':'Динамический массив строк','std::slice::Iter':'Итератор по ссылкам на элементы среза',
  Vec:'Динамический массив',Option:'Значение или отсутствие',Result:'Успех или ошибка','serde_json::Value':'Значение JSON; появляется при использовании JSON или соответствующей зависимости',
};
const picker = get('src/gpui_editor/picker/types.rs');
const builtins = picker.split('fn builtins(')[1].split('pub(super) fn const_parameters')[0];
const types = [...builtins.matchAll(/\("([^"]+)", "([^"]+)"\)/g)].map(([,name,hint])=>({
  name,display:name,group:/^[iu](?:\d+|size)$/.test(name)?'Целые числа':['f32','f64','bool','()'].includes(name)?'Простые значения':'Строки и символы',description:ruType[name] ?? hint
}));
const extras = [...picker.matchAll(/\badd\(\s*"([^"]+)",\s*Some\("(?:Collections|JSON|Generic types)"\),\s*"([^"]+)"/g)];
for (const [,name,hint] of extras) types.push({name,display:name==='std::slice::Iter'?"std::slice::Iter<'a, T>":name,group:name==='serde_json::Value'?'По условию':'Коллекции и обобщения',description:ruType[name] ?? hint});
const generics = picker.split('for (name, params, hint) in [')[1].split('] {')[0];
for (const [,name,args,hint] of generics.matchAll(/\("([^"]+)", vec!\[([^\]]+)\], "([^"]+)"\)/g))
  types.push({name,display:name+'<'+args.replaceAll('"','')+'>',group:'Коллекции и обобщения',description:ruType[name] ?? hint});
assert(types.length >= 25 && new Set(types.map(t=>t.name)).size===types.length);
const pages = loadNodePages(nodes,local,commit);
const rows = pages.map(n=>{
  return '<article class="node" id="'+n.id+'" data-group="'+esc(n.group)+'" data-search="'+esc([n.title,n.group,n.hints,n.what,...n.ins.flatMap(p=>[p.name,p.type]),...n.outs.flatMap(p=>[p.name,p.type])].filter(Boolean).join(' '))+'">'+
    '<a class="node-card" href="./'+n.href+'"><span class="node-group">'+esc(n.group)+'</span><strong>'+esc(n.title)+'</strong><span class="counts">Входы: '+n.ins.length+' · выходы: '+n.outs.length+'</span>'+
    '<span class="node-teaser">'+esc(n.what)+'</span><span class="read-node">Порты и пример ↗</span></a></article>';
}).join('\n');
const typeCards = [...new Set(types.map(t=>t.group))].map(group=>'<article class="type-group"><h3>'+esc(group)+'</h3><dl>'+
  types.filter(t=>t.group===group).map(t=>'<div id="type-'+slug(t.name)+'"><dt><code>'+esc(t.display)+'</code></dt><dd>'+esc(t.description)+'</dd></div>').join('')+
  '</dl></article>').join('\n').replace('id="type-"','id="type-unit"');
const template = readFileSync(local('./index.html'),'utf8');
const fields = {NODE_COUNT:nodes.length,GROUP_COUNT:groups.length,TYPE_COUNT:types.length,
  OPTIONS:groups.map(g=>'<option value="'+esc(g)+'">'+esc(g)+'</option>').join(''),
  NODES:rows,TYPES:typeCards,REV_URL:prefix+'/commit/'+commit,SHORT:commit.slice(0,7),SOURCE:source};
const html = template.replace(/\{\{([A-Z_]+)\}\}/g, (_,key)=>{assert(Object.hasOwn(fields,key));return fields[key];});
const ids = new Set();
for (const [,id] of html.matchAll(/\bid="([^"]+)"/g)) { assert(!ids.has(id),'Duplicate '+id); ids.add(id); }
for (const [,id] of html.matchAll(/href="#([^"]+)"/g)) assert(ids.has(id),'Broken internal link '+id);
const out = local('../docs/');
mkdirSync(out,{recursive:true});
const hrefById = new Map(pages.map(n=>[n.id,n.href]));
const linked = html.replace(/href="#(node-[^"]+)"/g,(_,id)=>'href="./'+hrefById.get(id)+'"');
writeFileSync(out+'index.html',linked.trimEnd()+'\n');
const incoming = [...html.matchAll(/<a class="node-card" href="\.\/(nodes\/[^/]+\/)"/g)].map(([,href])=>href);
assert.equal(incoming.length,nodes.length,'One primary catalogue link per entry');
assert.equal(new Set(incoming).size,nodes.length);
assert(pages.every(d=>incoming.includes(d.href)));
emitPages(pages,out,esc,source,commit.slice(0,7),readFileSync(local('./node.html'),'utf8'));
writeFileSync(out+'catalog.json',JSON.stringify({schema:2,commit,groups,nodes:pages.map(n=>({id:n.id,title:n.title,group:n.group,href:n.href,what:n.what,inputCount:n.ins.length,outputCount:n.outs.length,ins:n.ins,outs:n.outs})),types},null,2)+'\n');
writeFileSync(out+'.nojekyll','');
console.log(JSON.stringify({commit,nodes:nodes.length,groups:groups.length,types:types.length,pages:pages.length,pins:pages.reduce((a,n)=>a+n.ins.length+n.outs.length,0)}));
