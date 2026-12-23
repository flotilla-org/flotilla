import {deepStrictEqual} from 'node:assert';
// Freeze the local design's generator, profile tables and reference queries before the first tick.
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
const html=readFileSync(new URL('../../docs/design/presentations-prototype.html',import.meta.url),'utf8');
const code=html.slice(html.indexOf('const $='),html.indexOf('// Layouts. Rows'));
const snapshot=runInNewContext(code+`
const named=Object.values(NAMED['built-in']);
const references=named.map(p=>{
  P=p;RES.clear();
  return runStructure(ITEMS,p.structure).groups.map(g=>[g.key,g.clusters.map(c=>[c.key,c.entries.map(e=>e.it.id)])]);
});
const expected=named.map(p=>{
 P=p;RES.clear();
 return {groups:groupsSettings(),members:membersOf(null),metrics:runStructure(ITEMS,p.structure).groups.map(g=>g.agg)};
});
P=clone(BASE_P); P.profiles.members={profile:'Review'};
P.profiles.instances['item:test']={profile:'Compact',edits:{labels:true}};
RES.clear();
const inherited=resolve('item',{family:'vessel',id:'test'}).values;
const facts=ITEMS.map(({id,kind,title,project,convoyId,hosts,status,prs,spend})=>
  ({id,kind,title,project,convoy:convoyId,hosts,status,prs,spend,revenue:PROJ[project]?.revenue??null}));
const catalog={defs:PROFILE_DEFS,defaults:DEFAULTS,order:Object.fromEntries(Object.entries(LEVEL_KEYS).map(([k,v])=>[k,v.order]))};
const documents=named.map(p=>{
  const {name,structure,profiles}=p;
  const levels=structure.levels.filter(l=>l.by!=='none').map(({by,many,none},i)=>({by,many,none,profile:i===0?profiles.groups.profile:profiles.members.profile}));
  return {name,levels,members:profiles.members.profile,kinds:structure.filter.kinds};
});
if (!live) {
  for(const fact of facts) {delete fact.title;}
}
// Retain only changes from the design's seeded activity stream.
const changes=[];
const previous=facts.map(f=>f.status);
for(let step=1; live && step<=600; step++){
  tick();
  ITEMS.forEach(({id,status},i)=>{
    if(previous[i]!==status) changes.push([step*600,id,status]);
    previous[i]=status;
  });
}
JSON.stringify({changes,facts,expected,inherited,references,book:{selected:0,presentations:documents,catalog}})
`,{live:process.argv.includes("--live"),setInterval(){},location:{search:''},URLSearchParams},{timeout:3000});
if (process.argv.includes("--live")) {
  process.stdout.write(snapshot);
} else {
// Regenerate the CI oracle from wheelhouse with
// node tools/prism-overview/fourth.mjs > crates/wheelhouse-core/src/overview/fourth-reference.json
const {book, changes, ...reference} = JSON.parse(snapshot);
const source = new URL('../../crates/wheelhouse-core/examples/fourth.json', import.meta.url);
deepStrictEqual(book, JSON.parse(readFileSync(source, 'utf8')), 'Update examples/fourth.json to match the prototype');
process.stdout.write(JSON.stringify(reference) + '\n');
}
