// Every page and every window, with real long names and a shop that is not a VAT payer:
// nothing may stick out of its box, lie over other text, leave the screen, be too small for a finger or be an emoji.
// A page that only "does not scroll sideways" is not enough: goods once stuck out of the settings page unnoticed.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const H = require("./helpers.cjs");

const N=["Bunda zimní s kapucí a kožíškem velká","Nealkoholické pivo světlé v láhvi 0,5 l","Rychlovarná konvice nerezová 1,7 litru","Dětské punčocháče","Ponožky","Láhev sirup malinový","Tenisky","Rohlík"];
const AUDIT=()=>{const bad=[];const vis=e=>{const r=e.getBoundingClientRect();return r.width>1&&r.height>1&&getComputedStyle(e).visibility!=="hidden"&&!e.closest(".sr-only,[inert]")};const nm=e=>(e.id?"#"+e.id:e.tagName.toLowerCase()+"."+String(e.className).split(" ").slice(0,2).join("."));
 const top=[...document.querySelectorAll(".modal:not(.hidden),.checkout-overlay:not(.hidden),.sui.layer:not(.hidden)")].filter(vis).pop()?.closest("*");const root=[...document.querySelectorAll(".dim")].filter(vis).pop()||[...document.querySelectorAll(".modal,.checkout-overlay")].filter(vis).pop()||document.body;
 const leaves=[];const tw=document.createTreeWalker(root,NodeFilter.SHOW_TEXT);while(tw.nextNode()){const t=tw.currentNode;if(!t.data.trim())continue;const p=t.parentElement;if(!p||!vis(p)||p.closest("script,style,option,select,svg,#splash,#toast"))continue;const r=document.createRange();r.selectNodeContents(t);let cl=null;for(let a=p,i=0;a&&i<6;a=a.parentElement,i++){const c=getComputedStyle(a);if(c.textOverflow==="ellipsis"||c.webkitLineClamp!=="none"){cl=a.getBoundingClientRect();break}}for(const q of r.getClientRects()){const b=cl?{left:Math.max(q.left,cl.left),right:Math.min(q.right,cl.right),top:Math.max(q.top,cl.top),bottom:Math.min(q.bottom,cl.bottom)}:q;if(b.right>b.left&&b.bottom>b.top)leaves.push({t,p,b})}}
 for(const {t,p,b} of leaves){const s=t.data.trim().slice(0,28);if(b.right>innerWidth+1||b.left<-1)bad.push("OFF SCREEN "+nm(p)+" "+s);
  for(let a=p,i=0;a&&i<5&&a!==document.body;a=a.parentElement,i++){const cs=getComputedStyle(a),r=a.getBoundingClientRect();const boxy=cs.borderTopWidth!=="0px"||cs.backgroundColor!=="rgba(0, 0, 0, 0)";const clip=cs.overflowX!=="visible";if(clip){if(cs.textOverflow!=="ellipsis"&&cs.webkitLineClamp==="none"&&b.right>r.right+2&&cs.overflowX==="hidden")bad.push("CUT "+nm(a)+" "+s);break}if(boxy&&(b.right>r.right+1||b.left<r.left-1)&&cs.display!=="inline"){bad.push("STICKS OUT OF "+nm(a)+" "+s);break}}
  const el=p.closest("[style*=ellipsis],*");if(p.scrollWidth>p.clientWidth+2&&getComputedStyle(p).textOverflow==="ellipsis"&&p.clientWidth<60)bad.push("SQUEEZED "+nm(p)+" "+s+" "+p.clientWidth+"px")}
 for(let i=0;i<leaves.length;i++)for(let j=i+1;j<leaves.length;j++){const A=leaves[i],B=leaves[j];if(A.t===B.t||A.p.contains(B.p)||B.p.contains(A.p))continue;const a=A.b,b=B.b;if(a.left<b.right-2&&b.left<a.right-2&&a.top<b.bottom-4&&b.top<a.bottom-4){const m=document.elementFromPoint((Math.max(a.left,b.left)+Math.min(a.right,b.right))/2,(Math.max(a.top,b.top)+Math.min(a.bottom,b.bottom))/2);if(!m||!root.contains(m))continue;const fix=e=>{for(;e;e=e.parentElement)if(["fixed","sticky"].includes(getComputedStyle(e).position))return true;return false};if(fix(A.p)!==fix(B.p))continue;const clipd=(e,r)=>{for(e=e;e&&e!==document.body;e=e.parentElement){const c=getComputedStyle(e);if(c.overflowY!=="visible"){const q=e.getBoundingClientRect();if(r.top>q.bottom-2||r.bottom<q.top+2)return true}}return false};if(clipd(A.p,a)||clipd(B.p,b))continue;bad.push("OVERLAP "+nm(A.p)+" '"+A.t.data.trim().slice(0,18)+"' / "+nm(B.p)+" '"+B.t.data.trim().slice(0,18)+"'")}}
 for(const e of root.querySelectorAll("button,a[href],select,input:not([type=file]):not([type=hidden])")){if(!vis(e))continue;const r=e.getBoundingClientRect();if(r.right>innerWidth+1)bad.push("BUTTON OFF SCREEN "+nm(e));if((r.height<43.5||r.width<43.5)&&!(e.type==="checkbox"))bad.push(`SMALL ${nm(e)} ${Math.round(r.width)}x${Math.round(r.height)}`)}
 for(const e of root.querySelectorAll("input.sw")){if(vis(e)&&e.offsetWidth!==80)bad.push(`SQUASHED SWITCH ${nm(e)} ${e.offsetWidth}px`)}
 const par=e=>e.parentElement?.getBoundingClientRect();for(const e of root.querySelectorAll(".g,.pill,.card,.it,.seg>button,.sku-tile,.btn,.row>*")){if(!vis(e))continue;const r=e.getBoundingClientRect(),q=par(e);if(!q.width)continue;if(r.right>q.right+2||r.left<q.left-2)bad.push("OUT OF PARENT "+nm(e)+" "+e.textContent.trim().slice(0,20)+" +"+Math.round(r.right-q.right))}
 for(const {t,p} of leaves)if(/\p{Extended_Pictographic}/u.test(t.data.replace(/[✓✕×←→▲▼©®]/gu,"")))bad.push("EMOJI "+nm(p)+" "+t.data.trim().slice(0,24));
 return [...new Set(bad)]};
const sweep=async(w,h,lang)=>{const a=await H.startApp({scannerMode:"keyboard_wedge"});try{const ok=r=>{if(r.status!==200)throw Error(JSON.stringify(r));return r};
 const d=ok(await a.post("/api/admin/addons",{name:"Záloha na vratnou skleněnou láhev 0,5 l",price_czk:"3",vat_rate:0})).addon;ok(await a.post("/api/admin/addons",{name:"Recyklační příspěvek elektro",price_czk:"12,50",vat_rate:21,included_in_price:true}));
 const {buttons}=await a.get("/api/admin/buttons");ok(await a.post("/api/admin/buttons",{buttons:buttons.map((b,i)=>({...b,label:((i>7?i+" ":"")+N[i%8]).slice(0,40).trim(),vat_rate:[21,21,21,12,21,12,21,0][i%8],group:["Oblečení a obuv","Domácnost","Elektro","Potraviny","Drogerie","Hračky"][i%6],addon_id:i%5===1?d.id:null}))}));
 for(let i=0;i<6;i++)ok(await a.post("/api/admin/barcodes",{code:"859000000001"+i,label:N[i],vat_rate:21,price_czk:"1249,90",button_position:i+1,addon_id:i%2?d.id:null}));
 ok(await a.post("/api/admin/shop",{name:"Večerka a smíšené zboží Nguyen Thi Lan",address:"Hlavní třída 1234/56, 110 00 Praha 1",ico:"12345679",dic:"",bank_account:"19-2000145399/0800"}));
 const c=await H.openCashier(a,{lang,viewport:{width:w,height:h}});const p=c.page;p.setDefaultTimeout(5000);let n=0,res={};const snap=async name=>{await p.waitForTimeout(650);n++;const b=await p.evaluate(AUDIT);if(b.length)res[name]=b};const step=async(name,f)=>{try{await f();await snap(name)}catch(e){res[name]=["SCRIPT "+e.message.split("\n")[0].slice(0,120)]}};const esc=async()=>{for(let i=0;i<3;i++){await p.keyboard.press("Escape");await p.waitForTimeout(120)}};
 await p.evaluate(()=>sessionStorage.setItem("splashSeen","1"));const home=async()=>{await p.goto(a.url);await p.waitForSelector("#grid button");await p.waitForFunction(()=>state.config);await p.waitForTimeout(500)};await home();
 await step("sales-empty",async()=>{});
 await step("auto-update-notice",async()=>{await p.evaluate(()=>openAutoUpdateCountdown("v0.5.7",28))});await esc();
 await step("sales-cart",async()=>{for(const k of [1,0,3,2])await c.scan("859000000001"+k);await p.evaluate(()=>document.getElementById("toast").classList.add("hidden"))});
 await step("discount",async()=>{await p.click(".row-disc");await p.fill("#disc-value","10")});await step("sales-discounted",async()=>{await p.click("#disc-apply")});await step("qty",async()=>{await p.click(".row-qty-pill >> nth=0")});await esc();
 await step("pay-cash",async()=>{await p.click("#btn-pay");if(await c.visible("firm-modal"))await p.click("#firm-no")});await step("pay-cash-keypad",async()=>{await p.click("#btn-rcv-keypad")});await p.click("#btn-rcv-keypad");await step("pay-qr",async()=>{await p.click("#pm-qr")});await step("pay-card",async()=>{await p.click("#pm-card")});
 await step("sale-done",async()=>{await p.waitForSelector("#pay-confirm:not(.no-tap)");await p.click("#pay-confirm");await c.shown("sale-done")});await p.click("#done-ok").catch(()=>{});await p.waitForTimeout(700);
 await step("return-cart",async()=>{await p.click('.gk-keypad button[data-k="-"]');await p.click('.gk-keypad button[data-k="1"]');await p.click('.gk-keypad button[data-k="0"]');await p.click('.gk-keypad button[data-k="0"]');await p.click('#grid button[data-pos="1"]')});
 await step("return-pay",async()=>{await p.click("#btn-pay");await c.shown("pay-modal")});
 await step("return-done",async()=>{await p.waitForSelector("#pay-confirm:not(.no-tap)");await p.click("#pay-confirm");await c.shown("sale-done")});await p.waitForSelector("#pay-modal:not(.no-tap)");await p.click("#done-ok").catch(()=>{});await p.waitForTimeout(700);
 await step("undo",async()=>{await c.scan("8590000000011");await p.click(".row-del")});await step("unknown-barcode",async()=>{await c.scan("4000000000009")});await esc();
 await step("firm-question",async()=>{await p.evaluate(()=>{state.price="12500";addItemForButton(state.buttons[0])});if(await c.visible("modal"))await p.click("#modal-yes");await p.click("#btn-pay");await c.shown("firm-modal")});await step("firm-form",async()=>{await p.click("#firm-yes")});await esc();await p.click("#firm-back").catch(()=>{});await esc();
 await step("parked",async()=>{await p.click("#btn-park");await p.waitForTimeout(300);if(!(await c.visible("parked-modal")))await p.click("#btn-park")});await esc();await step("storno-list",async()=>{await p.click("#btn-storno")});await step("storno-preview",async()=>{await p.fill("#storno-input","1");await p.click("#storno-show");await c.shown("storno-preview");await p.click("#storno-part summary")});await step("refund",async()=>{await p.click("#storno-show");await p.waitForFunction(()=>!document.getElementById("storno-confirm").disabled);await p.click("#storno-confirm");await c.shown("refund-modal")});await p.click("#refund-ok").catch(()=>{});
 await p.evaluate(()=>localStorage.removeItem("pos_draft_cart"));
 const folds=()=>p.evaluate(()=>document.querySelectorAll("details").forEach(x=>{if(x.getClientRects().length||x.parentElement.getClientRects().length)x.open=true}));
 const full=async name=>{await p.waitForTimeout(500);n++;const b=await p.evaluate(AUDIT);if(b.length)res[name]=b};
 for(const v of ["dnes","nastaveni","firma","eet","dph","zbozi","carove","priplatky","tiskarna","qr","ucetni","zalohy","technik"]){await p.goto(a.url+"/admin#"+v);await p.reload();await p.waitForLoadState("networkidle").catch(()=>{});await folds();await full("admin-"+v);
  if(v==="dnes")await step("receipt-window",async()=>{await p.evaluate(()=>{[...document.querySelectorAll(".z-rcpt-actions button")].find(b=>b.getClientRects().length)?.click()})});
  if(v==="zbozi"){await step("goods-window",async()=>{await p.click('#goods-list button[data-pos="2"]');await folds()});await esc()}
  if(v==="carove"){await step("barcode-window",async()=>{await p.click("#btn-bc-add");await folds()});await esc()}
  if(v==="priplatky"){await step("addon-window",async()=>{await p.click("#addons-list .btn")});await step("confirm-delete",async()=>{await p.click("#btn-addon-delete")});await esc()}
  if(v==="tiskarna")for(const k of ["printer","drawer","pole","scanner"]){await p.reload();await p.waitForTimeout(700);await step("device-"+k,async()=>{await p.click("#hw-row-open-"+k);await folds()})}}
 for(const v of ["","#firma","#eet","#tiskarna"]){await p.goto(a.url+"/setup"+v);await p.reload();await p.waitForTimeout(600);await folds();await full("setup"+v.replace("#","-"))}
 await c.browser.close();return {res,n,errors:c.errors};}finally{await a.stop()}};

// The list of goods to return scrolls under the buttons of its window.
const SCROLLS_UNDER = /^OVERLAP (button\.ghost|div\.refund-row) .*#storno-(confirm|cancel)/;
for (const [w, h, lang] of [[800, 600, "vi"], [1280, 800, "cs"]]) {
  test(`every page and window is clean at ${w}x${h} in ${lang}`, { timeout: 240000 }, async () => {
    const { res, n, errors } = await sweep(w, h, lang);
    const bad = Object.entries(res).flatMap(([screen, list]) => list.filter((b) => !SCROLLS_UNDER.test(b)).map((b) => `${screen}: ${b}`));
    assert.deepEqual(bad, []);
    assert.ok(n >= 43, `only ${n} screens were reached`);
    assert.deepEqual(errors, []);
  });
}
