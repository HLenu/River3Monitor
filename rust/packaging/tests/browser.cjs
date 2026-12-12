"use strict";
const {chromium}=require("playwright-core"),assert=require("node:assert/strict"),fs=require("node:fs"),path=require("node:path");
const {pathToFileURL}=require("node:url");
const target=process.argv[3]?path.resolve(process.argv[3],"River3-Toolkit.html"):path.resolve(__dirname,"../River3-Toolkit.html");
const evidence=path.resolve(process.argv[2] || "toolkit-evidence");
fs.mkdirSync(evidence,{recursive:true});
const save=(name,body)=>fs.writeFileSync(path.join(evidence,name),body);
const header="ts,time,device,source,grid,soc,out_w,in_w,remain_min,temp";
const row=(s,dev="PRIVATE-ID",g=0)=>[1700000000+s,"",dev,"ble",g,70,36,38,"",20].join(",");
const table=[header,row(0),row(10),row(45),row(55),row(0,"B",1),row(5,"B",1)].join("\r\n");
const qa=[];
(async()=>{
for(const channel of ["chrome","msedge"]){
 const browser=await chromium.launch({channel,headless:true,chromiumSandbox:true});
 try{
    const ctx=await browser.newContext({viewport:{width:1366,height:900},acceptDownloads:true,locale:"zh-CN",timezoneId:"Asia/Shanghai",offline:true});
    // Test the copy branch without touching the owner's OS clipboard.
    await ctx.addInitScript(() => {
      Object.defineProperty(navigator,"clipboard",{value:{writeText:async text=>{window.__copied=text;}}});
    });
    const page=await ctx.newPage();
    page.setDefaultTimeout(6000);
    const blocked=[],errors=[];
    page.on("pageerror",e=>errors.push(e.message));
    page.on("request",r=>{if(/^https?:/.test(r.url()))blocked.push(r.url());});
    page.on("console",m=>{if(m.type()==="error")errors.push(m.text().slice(0,160));});
    await page.goto(pathToFileURL(target).href);
    const el=id=>page.locator("#"+id);
    const click=async id=>el(id).click();
    const text=async id=>el(id).textContent();
    const go=pageName=>page.locator('[data-page="'+pageName+'"]').click();
    const snap=async name=>{if(channel==="chrome")await page.screenshot({path:path.join(evidence,name+".png"),fullPage:true});};
    const checkWidth=async()=>{
      const {vw,w}=await page.evaluate(()=>({vw:innerWidth,w:document.documentElement.scrollWidth}));
      assert.ok(w<=vw+1,"Width "+w+" > "+vw);
    };
    await checkWidth();await snap("01-guide");
    await el("verify").locator("summary").click();
    const artifact=async (name,body)=>el("packageFile").setInputFiles({name,mimeType:"application/zip",buffer:Buffer.from(body)});
    const hashOfAbc="BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
    await el("expected").fill("PRIVATE-ID");
    await click("compare"); assert.match(await text("hashStatus"),/完整/);
    assert.doesNotMatch(await text("hashStatus"),/PRIVATE-ID/);
    await el("expected").fill(hashOfAbc);
    await artifact("irrelevant.txt","abc");await click("compare");assert.match(await text("hashStatus"),/非空/);
    await artifact("sample.zip","");await click("compare");assert.match(await text("hashStatus"),/非空/);
    await artifact("sample.zip","abd");await click("compare");
    await page.waitForFunction(()=>document.getElementById("hashStatus").textContent.includes("不一致"));
    assert.equal(await el("confirm").isDisabled(),true);
    await artifact("sample.zip","abc");assert.equal(await text("hashStatus"),"");
    await click("compare");
    await page.waitForFunction(()=>document.getElementById("hashStatus").textContent.includes("值一致"));
    assert.equal(await el("confirm").isDisabled(),false);assert.equal(await el("confirm").isChecked(),false);
    await checkWidth();await snap("04-file-check");
    await el("expected").fill("a".repeat(64));assert.equal(await text("hashStatus"),"");
    assert.equal(await el("confirm").isDisabled(),true);
    await click("clearHash");assert.equal(await el("expected").inputValue(),"");assert.equal(await el("packageFile").inputValue(),"");
    await click("resetGuide");
    for(const method of ["cloud","local","ble"]){
      await page.locator('[data-method="'+method+'"]').click();
      await click("resetGuide");assert.equal(await text("count"),"0 / 4");
      assert.equal(await el("next").isDisabled(),true);
      for(let step=0;step<4;step++){
        if(step===2)assert.match(await text("instructions"),method==="ble"?/蓝牙工具/:method==="local"?/Windows 报告/:/账号和密码/);
        await el("confirm").check();
        if(step<3)await click("next");
      }
      assert.equal(await text("count"),"4 / 4");
    }
    await click("next");assert.equal(await el("report").isVisible(),true);
    await go("support");
    await page.getByRole("button",{name:"安全软件拦截"}).click();
    assert.match(await text("resultTitle"),/保留隔离/);
    await el("code").fill("R3S1-BRE3O PRIVATE-ID");await click("read");
    assert.equal(await el("badCode").isVisible(),true);assert.equal(await el("contact").isVisible(),false);
    await page.getByRole("button",{name:"找不到设备"}).click();assert.equal(await el("contact").isVisible(),true);
    for(const n of [40,41,42,43]){
      await el("code").fill("R3-I"+n);await click("read");
      assert.ok((await el("summary").inputValue()).includes("R3-I"+n));
      assert.equal(await text("resultTitle"),["迁移未完成","配置检查未完成","登录自启未确认","后台启动未确认"][n-40]);
    }
    await el("code").fill("R3S1-BRM3A");await click("read");
    assert.doesNotMatch(await text("resultBody"),/启用登录自启/);assert.match(await text("resultBody"),/倒计时/);
    await el("code").fill("R3S1-BRE3O");await click("read");
    assert.match(await text("resultBody"),/登录自启已注册/);
    await el("code").fill("r3s1-brm3o");await el("code").press("Enter");
    assert.match(await text("resultBody"),/未找到登录任务/);assert.match(await text("resultTitle"),/连续/);
    await el("contact").locator("summary").click();
    await el("system").selectOption({label:"Windows 11"});await snap("02-support");
    const wait=page.waitForEvent("download");
    await click("txt");const dl=await wait;const txt=fs.readFileSync(await dl.path(),"utf8").replace(/^\ufeff/,"");
    assert.equal(txt,await el("summary").inputValue());assert.ok(!txt.includes("PRIVATE-ID") && txt.includes("Windows 11"));
    save("sample-support.txt",txt);
    await click("copy");await page.waitForFunction(()=>document.getElementById("copyStatus").textContent.length>0);
    assert.equal(await page.evaluate(()=>window.__copied),txt);
    const copyResult="clipboard stub matches TXT";
    await go("report");await click("demo");assert.match(await text("origin"),/示例/);
    assert.match(await text("metrics"),/29分50秒/);await checkWidth();await snap("03-report");
    if(channel==="chrome")await page.pdf({path:path.join(evidence,"sample-report.pdf"),format:"A4",printBackground:true,preferCSSPageSize:true});
    const select=async data=>{await el("file").setInputFiles({name:"PRIVATE-ID.csv",mimeType:"text/csv",buffer:Buffer.from(data)});};
    const offsets=[-49,-37,0,249,259,269];
    await select([header,...offsets.map(t=>row(t,"PRIVATE-ID",0))].join("\r\n"));
    await page.waitForFunction(()=>document.getElementById("legend").textContent.includes("采样空白 4分46秒"));
    assert.match(await text("legend"),/市电中断 32秒/);
    assert.match(await text("periods"),/4分9秒/);assert.match(await text("periods"),/37秒/);
    await select(table);await page.waitForFunction(()=>document.getElementById("legend").textContent.includes("采样空白 35秒"));
    assert.equal((await text("reportData")).includes("PRIVATE-ID"),false);
    assert.match(await text("legend"),/采样空白 35秒/);assert.match(await text("metrics"),/0.2 Wh/);
    await el("device").selectOption("1");assert.match(await text("legend"),/市电正常 5秒/);
    await el("device").selectOption("0");
    await el("interval").fill("0");assert.ok(await el("print").isDisabled());
    await el("interval").fill("15");assert.match(await text("legend"),/市电中断 55秒/);
    await select("definitely not a CSV PRIVATE-ID");await el("reportError").waitFor();assert.equal(await el("reportData").isVisible(),false);
    await page.evaluate(data=>{
      const dt=new DataTransfer();dt.items.add(new File([data],"report.csv",{type:"text/csv"}));
      document.getElementById("drop").dispatchEvent(new DragEvent("drop",{dataTransfer:dt,bubbles:true,cancelable:true}));
    },table);
    await el("reportData").waitFor();await click("clear");assert.equal(await text("dates"),"");assert.equal(await el("print").isDisabled(),true);
    // The original V3 export can contain several device names but one point each.
    await select([header,row(0,"A"),row(10,"B"),row(20,"C")].join("\n"));
    await el("reportError").waitFor();assert.match(await text("reportError"),/一个采样/);
    assert.equal(await el("print").isDisabled(),true);
    await click("demo");
    for(const width of [1024,768,390,320]){
      await page.setViewportSize({width,height:844});
      for(const tab of ["guide","support","report"]){
        await go(tab);if(tab==="guide") {await click("resetGuide");await el("verify").locator("summary").click();}await checkWidth();
        if(width===390)await snap("mobile-"+tab);
      }
    }
    await page.emulateMedia({colorScheme:"dark"});await page.setViewportSize({width:1280,height:820});await go("report");await snap("dark-report");
    assert.deepEqual(errors,[]);assert.deepEqual(blocked,[]);
    qa.push({channel,version:browser.version(),offline:true,methods:3,hashCheck:"invalid input, type, empty, mismatch, known SHA-256 abc, invalidate, clear",csv:"file chooser, drag and drop, multi-device, interval, invalidation, clear",gapReplay:"relative offsets, 249s and 37s classified as unknown supply (gap)",sampleSupport:"valid, invalid, TXT round trip",copyResult,widths:[1366,1024,768,390,320],httpRequests:blocked.length,errors});
    await ctx.close();console.log("PASS",channel);
 }finally{await browser.close();}
}
save("browser.json",JSON.stringify(qa,null,2)+"\n");
})().catch(e=>{console.error(e);process.exitCode=1;});
