"use strict";
const {test}=require("node:test");
const assert=require("node:assert/strict");
const fs=require("node:fs"),path=require("node:path"),vm=require("node:vm");
const read=file=>fs.readFileSync(path.join(__dirname,file),"utf8").replace(/\r\n/g,"\n");
const html=read("../../../docs/personal/River3-Desk.html");
const toolkit=read("../River3-Toolkit.html");
const Desk=vm.runInNewContext(html.match(/<script id="core">([\s\S]+?)<\/script>/)[1]+"\nDesk;");
const R3=vm.runInNewContext(toolkit.match(/<script id="core">([\s\S]+?)<\/script>/)[1]+"\nR3;");
const initial=a=>Object.fromEntries(a.map(([id,,v])=>[id,v]));
const terms=initial(Desk.terms),counters=initial(Desk.counters);
test("243 release checks consult no personal identity and never override the native hold",()=>{
  let n=0,web=0;
  function walk(i,x){
    if(i<Desk.checks.length){
      const [key,,options]=Desk.checks[i];
      for(const [v] of options)walk(i+1,{...x,[key]:v});
      return;
    }
    const d=Desk.distribution(x);n++;
    if(x.incident==="yes" || x.integrity==="mismatch")assert.equal(d.state,"risk");
    if(x.content==="native")assert.notEqual(d.state,"web");
    if(d.state==="web"){
      web++;
      assert.deepEqual(x,{content:"web",source:"verified",release:"approved",integrity:"match",incident:"no"});
      assert.match(d.reply,/无需注册/);
    }
  }
  walk(0,{});assert.equal(n,243);assert.equal(web,1);
  assert.throws(()=>Desk.distribution({content:"SECRET"}));
});
test("free access has no order, registration, activation, analytics or purchase flow",()=>{
  const landing=read("../index.html");
  for(const doc of [html,landing,toolkit]){
    assert.doesNotMatch(doc,/订单|购买|收款|下单|付款|退款|买断|定价|验证码登录|商业试卖|支付截图|localStorage|indexedDB|fetch\(|WebSocket|sendBeacon\(/);
    assert.match(doc,/connect-src 'none'/);
  }
  assert.match(landing,/免费网页可用/);
  assert.match(landing,/安装包待复核/);
  assert.doesNotMatch(landing,/href="[^"]+\.(exe|msi)"/i);
  for(const target of landing.matchAll(/<a\s[^>]*href="([^"]+)"/g)){
    assert.ok(/^#|^River3-Toolkit\.html(#\w+)?$|^https:\/\/github\.com\/HLenu\/River3Monitor(\/issues)?$/.test(target[1]));
  }
});
test("operator tool is local and embeds the buyer decoder",()=>{
  assert.match(html,/connect-src 'none'/);
  assert.doesNotMatch(html,/innerHTML|XMLHttpRequest|localStorage|sessionStorage|indexedDB|WebSocket|fetch\(|sendBeacon\(|https?:\/\//);
  assert.ok(html.includes(toolkit.match(/const sources = [\s\S]*?(?=  return Object\.freeze)/)[0].trimEnd()));
});
test("all 5,376 state combinations agree with the buyer tool",()=>{
  let n=0,ok=0;
  for(const src of "BLAPHU")for(const state of "FCDWSOGR")for(const task of "EMDNTUQ")for(const count of "0123")for(const safety of "OADU"){
    n++;
    const code="R3S1-"+src+state+task+count+safety;
    let result;
    try{result=R3.interpret(code);}catch{assert.throws(()=>Desk.ticket(code));continue;}
    ok++;const t=Desk.ticket(code);
    assert.equal(t.code,code);assert.ok(t.body.includes(result.safety)||t.body.includes("演练模式")||t.body.includes("状态未知"));
    if(safety==="A")assert.ok(!t.body.includes("启用登录自启"));
    if(result.ready && safety==="O")assert.equal(t.priority,"核对完成");
    if(!result.ready)assert.notEqual(t.priority,"核对完成");
    assert.ok(!t.body.includes(t.inside));
  }
  assert.equal(n,5376);assert.ok(ok>1000);
});
test("support triage emphasizes alert, missing startup and no stale reply",()=>{
  for(const c of ["R3S1-BRE3O SECRET","R3S1-<img>","R3-I44","<script>","constructor","__proto__","R3S1-AOE0U"])
   assert.throws(()=>Desk.ticket(c),e=>!e.message.includes(c));
  for(const c of ["alert","digest","missing","offline","again","compat"])assert.ok(Desk.ticket(c,true).body.length>36);
  assert.match(Desk.ticket("alert",true).body,/保留隔离/);
  assert.match(Desk.ticket("r3s1-brm3o").body,/未找到登录自启任务.*启用登录自启/);
  assert.doesNotMatch(Desk.ticket("R3S1-BRM1O").body,/启用登录自启/);
  assert.match(Desk.ticket("R3S1-AOE0O").body,/设备离线/);
  assert.match(Desk.ticket("R3S1-LRE3O").body,/内置电池/);
  for(let i=40;i<=43;i++)assert.equal(Desk.ticket("R3-I"+i).code,"R3-I"+i);
});
test("support capacity counts unresolved issues and backlog without fractional tickets",()=>{
  const e=Desk.capacity(terms);
  assert.equal(e.incoming,50);assert.equal(e.toHandle,20);assert.equal(e.time,6);
  assert.equal(e.available,26);assert.equal(e.left,0);assert.equal(e.cases.length,3);
  assert.equal(Desk.capacity({...terms,self:62.5}).cases.length,4);
  assert.equal(Desk.capacity({...terms,self:100,backlog:7}).toHandle,7);
  assert.equal(Desk.capacity({...terms,hours:0}).left,20);
  assert.equal(Desk.capacity({...terms,self:0}).left,24);
  assert.equal(Desk.capacity({...terms,starts:1,active:0,self:99.9}).toHandle,1);
  for(const change of [{starts:-1},{minutes:0},{active:1.1},{self:101},{hours:-1},{first:""},{minutes:1441},{later:1.234},{hours:"1e3"},{backlog:"<bad>"}])
    assert.throws(()=>Desk.capacity({...terms,...change}));
});
test("500 deterministic support workloads preserve accounting",()=>{
  let seed=51;const rand=()=>((seed=(Math.imul(1664525,seed)+1013904223)>>>0)/4294967296);
  for(let i=0;i<500;i++){
    const a={...terms,starts:Math.round(rand()*500),active:Math.round(rand()*500),minutes:Math.ceil(rand()*70),self:Math.floor(rand()*101),hours:Math.floor(rand()*20),backlog:Math.round(rand()*40)};
    const b=Desk.capacity(a);
    assert.equal(b.available,Math.floor(a.hours*60/a.minutes));
    assert.equal(b.left,Math.max(0,b.toHandle-b.available));
    assert.equal(b.toHandle,Math.ceil((a.starts*40+a.active*5)*(100-a.self)/10000)+a.backlog);
    assert.ok(b.cases[0].toHandle>=b.cases.at(-1).toHandle);
  }
});
test("aggregate only, no phantom activation on zero volume",()=>{
  const empty=Desk.aggregate(counters);
  for(const key of ["active","solved","minutes","self"])assert.equal(empty[key],null);
  const k=Desk.aggregate({...counters,trial:10,live:8,self:7,attempts:5,solved:1,spent:30,tickets:2});
  assert.equal(k.active,80);assert.equal(k.self,70);assert.equal(k.solved,20);assert.equal(k.minutes,15);
  assert.equal(k.unresolved,2);assert.equal(k.manual,1);
  assert.match(Desk.aggregate({...counters,alerts:1}).note,/暂停/);
  for(const change of [{trial:-1},{self:1},{live:1},{spent:1},{solved:1},{trial:.5},{tickets:"NaN"}])
    assert.throws(()=>Desk.aggregate({...counters,...change}));
});
