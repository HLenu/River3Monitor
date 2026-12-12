"use strict";
const {chromium}=require("playwright-core");
const assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const {pathToFileURL}=require("node:url");
const base=process.argv[3]?path.resolve(process.argv[3]):path.resolve(__dirname,"..");
const evidence=path.resolve(process.argv[2]||"toolkit-evidence");
fs.mkdirSync(evidence,{recursive:true});
const home=pathToFileURL(path.join(base,"index.html")).href;
const toolkit=pathToFileURL(path.join(base,"River3-Toolkit.html")).href;
const results=[];
(async()=>{
for(const channel of ["chrome","msedge"]){
 const browser=await chromium.launch({channel,headless:true,chromiumSandbox:true});
 try{
  const ctx=await browser.newContext({viewport:{width:1366,height:890},acceptDownloads:true,locale:"zh-CN",timezoneId:"Asia/Shanghai",offline:true});
  const page=await ctx.newPage();page.setDefaultTimeout(6000);
  const net=[],errors=[];
  page.on("pageerror",e=>errors.push(e.message));
  page.on("console",m=>{if(m.type()==="error")errors.push(m.text().slice(0,160));});
  page.on("request",r=>{if(/^https?:/.test(r.url()))net.push(r.url());});
  const el=id=>page.locator("#"+id),text=async id=>await el(id).textContent();
  const snap=async name=>{if(channel==="chrome")await page.screenshot({path:path.join(evidence,"free-"+name+".png"),fullPage:true});};
  const width=async()=>assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
  const paths=async id=>{await el(id).click();await page.waitForURL(toolkit+"#*");};
  await page.goto(home);await width();await snap("overview");
  assert.equal(await page.locator('a[href$=".exe"],a[href$=".msi"],form,input[type=password]').count(),0);
  assert.match(await text("release"),/安装包待复核/);
  assert.match(await text("saveTool"),/打开单页版/);
  await el("saveTool").click();await page.waitForURL(toolkit);
  assert.equal(await el("guide").isVisible(),true);await page.goto(home);
  // Only the exact two public pages, loopback only, for the duration of one download.
  // No application server is required by either offline page.
  const routes=[];
  const server=require("node:http").createServer((req,res)=>{
    const local=req.url==="/index.html"?"index.html":req.url==="/River3-Toolkit.html"?"River3-Toolkit.html":null;
    if(req.method!=="GET"||!local){res.writeHead(204);res.end();return;}
    routes.push(local);
    res.setHeader("Content-Type","text/html; charset=utf-8");
    res.end(fs.readFileSync(path.join(base,local)));
  });
  const hostCtx=await browser.newContext({acceptDownloads:true});
  try{
    await new Promise((resolve,reject)=>server.once("error",reject).listen(0,"127.0.0.1",resolve));
    const origin="http://127.0.0.1:"+server.address().port;
    const hosted=await hostCtx.newPage();
    await hosted.route("**/*",r=>r.request().url().startsWith(origin+"/")?r.continue():r.abort());
    await hosted.goto(origin+"/index.html");
    assert.match(await hosted.locator("#saveTool").textContent(),/保存离线工具箱/);
    const wait=hosted.waitForEvent("download",{timeout:7500});await hosted.locator("#saveTool").click();
    const download=await wait;
    assert.equal(download.suggestedFilename(),"River3-Toolkit.html");
    assert.equal(await download.failure(),null);
    assert.ok(fs.readFileSync(await download.path()).equals(fs.readFileSync(path.join(base,"River3-Toolkit.html"))));
    assert.deepEqual(routes,["index.html","River3-Toolkit.html"]);
  }finally{
    await hostCtx.close();
    if(server.listening)await new Promise(res=>server.close(res));
  }
  const cases={running:"R3S1-BRE3O",missing:"R3S1-BRM3O",stopped:"R3S1-UDE0U",stale:"R3S1-BSE0O"};
  for(const [key,code] of Object.entries(cases)){
    await page.locator('[data-demo="'+key+'"]').click();assert.equal(await text("token"),code);
    if(key==="missing")await snap("missing");
    await paths("exampleLink");assert.equal(page.url(),toolkit+"#"+key);
    assert.equal(await el("fictional").isVisible(),true);
    assert.equal(await el("contact").isVisible(),false);assert.equal(await el("summary").inputValue(),"");
    assert.ok((await text("resultTag")).includes(code));
    await el("code").fill("R3S1-BRE3O");await el("read").click();
    assert.equal(await el("fictional").isVisible(),false);assert.equal(await el("contact").isVisible(),true);
    await page.goto(home);
  }
  await paths("demo");await el("origin").waitFor();assert.match(await text("origin"),/示例/);await page.goto(home);
  await paths("report");assert.equal(await el("report").isVisible(),true);await page.goto(home);
  const tested=await page.evaluate(()=>{
    const $=id=>document.getElementById(id);let n=0;
    for(const a of $("goal").options)for(const b of $("os").options)for(const c of $("unit").options)for(const d of $("access").options){
       $("goal").value=a.value;$("os").value=b.value;$("unit").value=c.value;$("access").value=d.value;
       $("goal").dispatchEvent(new Event("change"));const history=a.value==="history";
       if(history===$("advice").textContent.includes("待复核"))throw Error("release guard");
       if(!$("adviceLink").href.endsWith(history?"#report":"#guide"))throw Error("local route");
       if(!history&&(b.value!=="windows"||c.value!=="r3"||d.value!==a.value)&&$("adviceTitle").textContent==="可以先了解接入流程")throw Error("unsupported");
       n++;
    }return n;
  });
  assert.equal(tested,180);await paths("adviceLink");assert.equal(await el("guide").isVisible(),true);
  for(const [frag,id,pattern] of [["safety","resultTitle",/隔离/],["redownload","resultTitle",/发布页/],["checkfile","verify",/SHA-256/],["support","supportTitle",/问题/]]){
   await page.goto(home);await page.goto(toolkit+"#"+frag);assert.equal(await el(id).isVisible(),true);assert.match(await text(id),pattern);
  }
  await page.goto(home);await page.goto(toolkit+"#PRIVATE-ID");assert.equal(await el("guide").isVisible(),true);
  assert.equal((await page.locator("body").innerText()).includes("PRIVATE-ID"),false);
  await page.goto(home);
  for(const w of [1200,1024,900,831,768,390,360,320]){
   await page.setViewportSize({width:w,height:844});
   await page.locator('[data-demo="stale"]').click();
   await width();if(w===390||w===831)await snap("width-"+w);
  }
  await page.locator("#faq details").last().locator("summary").click();
  assert.equal(await page.locator('a[href^="https://github.com/HLenu/River3Monitor"]').count(),2);
  await width();assert.deepEqual(net,[]);assert.deepEqual(errors,[]);
  results.push({channel,version:browser.version(),offline:true,compatibilityCases:tested,syntheticStates:4,shareFakeBlocked:true,localSinglePage:true,loopbackDownloadMatchesBytes:true,localRoutes:"report, demo, guide, support, checkfile, redownload, safety",widths:[1366,1200,1024,900,831,768,390,360,320],httpRequests:net.length,errors});
  await ctx.close();console.log("PASS",channel);
 }finally{await browser.close();}
}
fs.writeFileSync(path.join(evidence,"free-browser.json"),JSON.stringify(results,null,2)+"\n");
})().catch(e=>{console.error(e);process.exitCode=1;});
