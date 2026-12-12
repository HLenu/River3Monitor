"use strict";
const {test} = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs"),path=require("node:path"),vm=require("node:vm");
const file=path.join(__dirname,"../River3-Toolkit.html");
const html=fs.readFileSync(file,"utf8");
const R3=vm.runInNewContext(html.match(/<script id="core">([\s\S]+?)<\/script>/)[1]+"\nR3;");
const row=(time,grid,watts=60,dev="UPS",source="ble",soc=95)=>[1700000000+time,"",dev,source,grid,soc,watts,71,"",26].join(",");
const parse=(...lines)=>R3.csv([R3.header,...lines].join("\n"));
const sum=(...lines)=>R3.summary(parse(...lines)[0]);
test("Windows recorder time gaps cannot turn into invented outage or energy",()=>{
  // Relative integer-second offsets around five observed gaps. Device, epoch,
  // supply state, readings and power are synthetic. No personal history in this fixture.
  const windows=[[-34,-11,0,93,104,114],[-21,-10,0,262,272,305],[-272,-10,0,33,45,82],[-45,-12,0,37,286,296],[-49,-37,0,249,259,269]];
  for(const offsets of windows){
    let idle=0,defined=0;
    for(let i=1;i<offsets.length;i++){
      const dt=offsets[i]-offsets[i-1];if(dt>30)idle+=dt;else defined+=dt;
    }
    for(const grid of [0,1,""]){
      const s=sum(...offsets.map(t=>row(t,grid,360)));
      assert.equal(s.gap,idle);
      const durations=offsets.slice(1).map((t,i)=>t-offsets[i]).filter(dt=>dt>30);
      assert.deepEqual(Array.from(s.periods).filter(p=>p.state==="gap").map(p=>p.end-p.start),durations);
      assert.equal(s.off,grid===0?defined:0);
      assert.equal(s.online,grid===1?defined:0);
      assert.equal(s.unknown,grid===""?defined:0);
      assert.equal(s.wSeconds,defined);
      assert.ok(Math.abs(s.wh-defined/10)<1e-9);
    }
  }
});
test("native V3 header and UTF-8 BOM, quoted comma, double quote and CRLF",()=>{
  const report=R3.csv("\uFEFF"+R3.header+"\r\n"+row(0,1,70,'"A,\r\n""B"""')+"\r\n"+row(10,0,90,'"A,\r\n""B"""')+"\r\n");
  assert.equal(report.length,1);
  const s=R3.summary(report[0]);
  assert.equal(s.unknown,10);assert.equal(s.online+s.off,0);
  assert.ok(Math.abs(s.wh-80/360)<1e-10);
});
test("sort and collapse duplicates, conflicting seconds and source changes never bridge",()=>{
 const s=sum(row(50,1,40,"UPS","cloud"),row(20,0),row(20,1),row(10,1),row(0,1),row(10,1),row(30,1),row(40,1));
 assert.equal(s.duplicates,2);assert.equal(s.conflicts,1);assert.equal(s.online,20);
 assert.equal(s.unknown,30);assert.equal(s.wSeconds,20);assert.equal(s.off,0);
});
test("blank grid and watts are not a power cut or zero watts",()=>{
 const s=sum(row(0,"",""),row(20,0,""),row(40,0,""));
 assert.equal(s.off,20);assert.equal(s.unknown,20);assert.equal(s.peak,null);
 assert.equal(s.wh,null);assert.equal(s.wSeconds,0);
});
test("long hole cannot inflate interruption or energy",()=>{
 const s=sum(row(0,0),row(10,0),row(3610,0),row(3620,0),row(3630,1),row(3640,1));
 assert.equal(s.gap,3600);assert.equal(s.outages,2);assert.equal(s.longest,10);
 assert.equal(s.online,10);assert.equal(s.off,20);assert.equal(s.unknown,10);
 assert.equal(s.wSeconds,40);assert.equal(s.online+s.off+s.unknown+s.gap,s.span);
 assert.ok(Math.abs(s.wh-2/3)<1e-10);
});
test("gap threshold, separate devices and no raw device name in output",()=>{
 const sets=parse(row(0,1,40,"PRIVATE-ID"),row(40,1,50,"PRIVATE-ID"),row(5,0,42,"B"));
 assert.equal(sets.length,2);assert.ok(!JSON.stringify(sets).includes("PRIVATE-ID"));
 assert.throws(()=>R3.summary(sets[1]));assert.equal(R3.summary(sets[0]).gap,40);
 assert.equal(R3.summary(sets[0],15).online,40);
 for(const poll of [0,1.5,3601,Infinity,NaN])assert.throws(()=>R3.summary(sets[0],poll));
});
test("reject malformed and oversized data with generic error",()=>{
 for(const line of [row(0,"bad"),row(10,1,"NaN"),row(0,0,"=1+2"),row(0,1,4,"","ble"),row(0,1,4,"a".repeat(700)),row(2,0,60,'a"b'),row(0,1,3,"a","ble",101),"a,b","1,2,\"private","private\0\n"]){
  assert.throws(()=>parse(line),error=>!error.message.includes("private"));
 }
 assert.throws(()=>R3.csv(""),/列名|没有/);
 assert.throws(()=>R3.csv("wrong\n"+row(20,1)));assert.throws(()=>parse(...Array.from({length:25},(_,i)=>row(i,0,1,"n"+i))));
});
test("demo has two battery intervals with a separate ten-minute hole",()=>{
 const d=R3.summary(R3.demo()[0]);assert.equal(d.gap,600);assert.equal(d.off,1790);
 assert.equal(d.span,21600);assert.equal(d.outages,2);assert.equal(d.unknown,140);
 assert.ok(d.wh>0 && d.coverage<1);
});
test("support codes split startup, reading and shutdown; no user text echoed",()=>{
 assert.equal(R3.interpret("r3s1-bre3o").ready,true);
 assert.equal(R3.interpret("R3S1-BRE1O").ready,false);
 assert.equal(R3.interpret("R3S1-URE3O").ready,false);
 assert.equal(R3.interpret("R3S1-LSU0D").taskTitle,"无法核实自启");
 assert.equal(R3.interpret("R3S1-UFM0U").title,"尚未配置");
 for(const code of ["R3S1-BRE3A","R3S1-BRE3O","R3S1-LGU0D","R3S1-LON0O","R3S1-BWT0O","R3S1-UDQ0U","R3S1-PCE0A"]){
  assert.ok(R3.interpret(code).text.includes(code));
 }
 for(const code of ["R3S1-BRE3O SECRET","R3S1-XYZ12","R3S1-BRM3U","R3S1-BDM3U","R3S1-UDD0A","<html>","R3S1-BRE9O","R3S1-ＢRE3O"]){
  assert.throws(()=>R3.interpret(code),error=>!error.message.includes(code));
 }
});
test("all startup modes and gaps, sampled invariants across randomized data",()=>{
 for(const t of "EMDNTUQ") assert.equal(R3.interpret("R3S1-BR"+t+"3O").ready,t==="E");
 let seed=9;const rand=()=>((seed=(Math.imul(1664525,seed)+1013904223)>>>0)/4294967296);
 for(let k=0;k<80;k++){
  let t=0,rows=[];
  for(let i=0;i<150;i++){t+=Math.floor(rand()*45);rows.push(row(t,["",0,1][Math.floor(rand()*3)],rand()<0.2?"":Math.round(rand()*100)));}
  const s=sum(...rows);
  assert.equal(s.online+s.off+s.unknown+s.gap,s.span);assert.ok(s.coverage<=1 && s.coverage>=0);
  assert.ok(s.wSeconds<=s.span-s.gap);assert.ok(s.wh===null || s.wh<=s.wSeconds*100/3600+1e-6);
  assert.equal(s.periods[0].start,s.start);assert.equal(s.periods.at(-1).end,s.end);
  assert.equal(s.periods.filter(p=>p.state==="off").length,s.outages);
 }
});
