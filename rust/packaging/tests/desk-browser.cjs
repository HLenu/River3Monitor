"use strict";
const {chromium}=require("playwright-core");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const {pathToFileURL}=require("node:url");
const target=process.argv[3]?path.resolve(process.argv[3],"River3-Desk.html"):path.resolve(__dirname,"../../../docs/personal/River3-Desk.html");
const evidence=path.resolve(process.argv[2]||"toolkit-evidence");
fs.mkdirSync(evidence,{recursive:true});
const results=[];
(async()=>{
for(const channel of ["chrome","msedge"]){
 const browser=await chromium.launch({channel,headless:true,chromiumSandbox:true});
 try{
  const ctx=await browser.newContext({viewport:{width:1366,height:895},acceptDownloads:true,locale:"zh-CN",timezoneId:"Asia/Shanghai",offline:true});
  await ctx.addInitScript(()=>{
   Object.defineProperty(navigator,"clipboard",{value:{writeText:async text=>{
     if(window.__fail)throw Error("blocked");
     window.__clip=text;
   }}});
  });
  const page=await ctx.newPage();
  page.setDefaultTimeout(6000);
  const net=[],errors=[];
  page.on("pageerror",e=>errors.push(e.message));
  page.on("console",m=>{if(m.type()==="error")errors.push(m.text().slice(0,100));});
  page.on("request",r=>{if(/^https?:/.test(r.url()))net.push(r.url());});
  const el=id=>page.locator("#"+id),text=async id=>await el(id).textContent(),click=async id=>el(id).click();
  const go=n=>page.locator('[data-tab="'+n+'"]').click(),enter=(id,val)=>el(id).fill(String(val));
  const snap=async name=>{if(channel==="chrome")await page.screenshot({path:path.join(evidence,"desk-"+name+".png"),fullPage:true});};
  const width=async()=>assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
  await page.goto(pathToFileURL(target).href);
  await width();assert.equal(await el("idle").isVisible(),true);
  await page.locator('[data-example="R3S1-BRM3O"]').click();
  assert.match(await text("body"),/登录自启/);await snap("support");
  await click("copy");
  assert.equal(await page.evaluate(()=>window.__clip),await text("body"));
  assert.equal((await text("body")).includes(await text("inside")),false);
  await enter("code","R3S1-BRE3O PRIVATE");
  assert.equal(await text("body"),"");await click("read");
  assert.equal(await el("code").inputValue(),"");assert.equal(await el("invalid").isVisible(),true);
  assert.equal(await el("result").isVisible(),false);
  await enter("code","R3S1-AOE0O");await el("code").press("Enter");assert.match(await text("title"),/离线/);
  await enter("code","r3-i43");await click("read");assert.match(await text("title"),/响应/);
  for(const type of ["again","compat","missing","offline","digest","alert"]){
    await page.locator('[data-manual="'+type+'"]').click();assert.ok((await text("body")).length>36);
  }
  await page.evaluate(()=>{window.__fail=true;});await click("copy");
  assert.equal(await page.evaluate(()=>getSelection().toString()),await text("body"));
  assert.match(await text("body"),/隔离/);await snap("alert");
  await click("reset");assert.equal(await text("body"),"");
  await enter("code","R3S1-BRE3O");await click("read");assert.equal(await text("priority"),"核对完成");
  await go("delivery");assert.match(await text("orderTitle"),/来源/);
  for(const [id,v] of Object.entries({content:"web",source:"verified",release:"approved",integrity:"match",incident:"no"}))await el("order-"+id).selectOption(v);
  assert.match(await text("orderTitle"),/免费工具箱/);
  await el("order-content").selectOption("native");assert.match(await text("orderTitle"),/仍在复核/);
  await el("order-incident").selectOption("yes");assert.match(await text("orderTitle"),/告警/);await snap("hold");
  await click("resetOrder");assert.match(await text("orderTitle"),/来源/);
  await go("capacity");assert.match(await text("cards"),/20 件/);assert.match(await text("cards"),/6.0 小时/);
  await width();await snap("capacity");
  await enter("terms-hours",0);assert.match(await text("cards"),/预计月末积压20 件/);
  await enter("terms-self",45);assert.equal(await page.locator("#rows tr").count(),4);
  await enter("terms-minutes",0);assert.equal(await el("numbers").isVisible(),false);
  await click("defaults");assert.equal(await el("terms-self").inputValue(),"60");assert.equal(await el("numbers").isVisible(),true);
  await go("trial");assert.match(await text("rates"),/暂无数据/);
  await enter("counters-live",8);assert.equal(await el("results").isVisible(),false);
  for(const [id,v] of Object.entries({trial:10,self:7,attempts:5,solved:1,tickets:2,spent:30,alerts:1}))await enter("counters-"+id,v);
  assert.match(await text("rates"),/70.0%/);assert.match(await text("suggest"),/暂停/);await width();await snap("review-fictional");
  const download=page.waitForEvent("download");await click("export");const dl=await download;
  const report=fs.readFileSync(await dl.path(),"utf8");
  assert.ok(report.includes("70.0%")&&report.includes("暂停")&&!report.includes("R3S1")&&!report.includes("PRIVATE"));
  await click("zero");assert.match(await text("rates"),/暂无数据/);
  for(const w of [1024,768,390,320]){
   await page.setViewportSize({width:w,height:844});
   for(const name of ["support","delivery","capacity","trial"]){await go(name);await width();if(w===390)await snap("mobile-"+name);}
  }
  await page.setViewportSize({width:1260,height:860});await page.emulateMedia({colorScheme:"dark"});await go("capacity");await snap("capacity-dark");
  await page.reload();assert.equal(await text("body"),"");assert.equal(await el("code").inputValue(),"");
  assert.deepEqual(net,[]);assert.deepEqual(errors,[]);
  results.push({channel,version:browser.version(),offline:true,delivery:"web, native, security stop, reset",answers:"manual x6, code, installer, malformed input, reset",clipboard:"draft only, stub and denied permission",capacity:"base, custom scenario, backlog, invalid duration, reset",pilot:"empty, invalid, synthetic alert, export, zero",widths:[1366,1024,768,390,320],httpRequests:net.length,errors});
  await ctx.close();console.log("PASS",channel);
 }finally{await browser.close();}
}
fs.writeFileSync(path.join(evidence,"desk-browser.json"),JSON.stringify(results,null,2)+"\n");
})().catch(e=>{console.error(e);process.exitCode=1;});
