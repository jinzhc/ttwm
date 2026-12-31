#!/usr/bin/env node
// autotile.mjs — 顺时针螺旋布局引擎（GlazeWM 当窗口后端，本脚本当布局大脑）
//
// 设计：布局是「当前 elyterminal 窗口集合」的纯函数。订阅 GlazeWM 事件，
// 窗口增/减时重算，用 set-floating + position + size 绝对摆位（绕开脆弱的树手术）。
// 满足：①只用 Win+/ 开终端，零多余操作；②关窗自动按创建顺序重排归位。
//
// 运行：node autotile.mjs
// 依赖：glazewm CLI（同机运行中的 WM）。

const GLZ = process.env.GLZ || "C:\\Program Files\\glzr.io\\GlazeWM\\cli\\glazewm.exe";
const PROC = "elyterminal";           // 只管理 ELYTerminal
const DEBOUNCE_MS = 300;              // 等 ELY 窗口创建 + 规则稳定后再摆
const GAP = 0;                        // 窗口间距(px)，需要留缝就改这里
const LOG = process.env.AUTOTILE_LOG === "1";
// 仅摆位指定工作区（逗号分隔名，如 "2"）；空=所有。测试/渐进启用用。
const ONLY = (process.env.AUTOTILE_ONLY || "").split(",").map(s=>s.trim()).filter(Boolean);
const want = name => ONLY.length === 0 || ONLY.includes(String(name));

import { spawn, execFile } from "node:child_process";

function log(...a){ if(LOG) console.error(new Date().toISOString().slice(11,19), ...a); }

function run(args){
  return new Promise((res)=> execFile(GLZ, args, {windowsHide:true}, (e,o)=>res(o)));
}
async function qmonitors(){
  const out = await run(["query","monitors"]);
  try { return JSON.parse(out).data.monitors || []; } catch { return []; }
}

function collect(node, acc){
  if(node.type==="window"){ if(node.processName===PROC && node.state?.type!=="minimized") acc.push(node); }
  for(const c of node.children||[]) collect(c, acc);
}

// —— 创建顺序身份表：谁先被 manage，谁就排前面；关窗后剩下的自动按此序重排 ——
const seq = new Map();
let counter = 0;
const touch   = id => { if(!seq.has(id)) seq.set(id, counter++); };
const untouch = id => { seq.delete(id); };

// —— 顺时针螺旋槽位（R 的归一化分数 [fx,fy,fw,fh]），对应实测形态 ——
function rects(n){
  if(n<=1) return [[0,0,1,1]];
  if(n===2) return [[0,0,.5,1],[.5,0,.5,1]];
  if(n===3) return [[0,0,.5,1],[.5,0,.5,.5],[.5,.5,.5,.5]];
  if(n===4) return [[0,0,.5,.5],[.5,0,.5,.5],[.5,.5,.5,.5],[0,.5,.5,.5]]; // TL,TR,BR,BL
  const r=[[0,0,.5,1]]; for(let k=1;k<n;k++) r.push([.5,(k-1)/(n-1),.5,1/(n-1)]); return r; // 主列+右侧堆叠
}

let busy = false, queued = false;
function schedule(){
  queued = true;
  if(busy) return;
  setTimeout(async ()=>{
    while(queued){ queued=false; busy=true;
      try{ await normalizeAll(); }catch(e){ log("normalize error", e?.message||e); }
      busy=false;
    }
  }, DEBOUNCE_MS);
}

async function place(id, x, y, w, h){
  await run(["command","--id",id,"set-floating"]);
  await run(["command","--id",id,"position","--x-pos",String(x),"--y-pos",String(y)]);
  await run(["command","--id",id,"size","--width",String(w),"--height",String(h)]);
}
const close_enough = (a,b)=>Math.abs(a-b)<=2;
const already = (n,x,y,w,h)=> n.state?.type==="floating" && close_enough(n.x,x) && close_enough(n.y,y) && close_enough(n.width,w) && close_enough(n.height,h);

async function normalizeAll(){
  const monitors = await qmonitors();
  for(const m of monitors){
    for(const ws of (m.children||[]).filter(c=>c.type==="workspace")){
      if(!want(ws.name)) continue;
      const wins=[]; collect(ws, wins);
      if(!wins.length) continue;
      wins.forEach(w=>touch(w.id));                 // 首次见到也登记顺序
      const ordered=[...wins].sort((a,b)=>seq.get(a.id)-seq.get(b.id));
      const rs=rects(ordered.length);
      const rx=ws.x, ry=ws.y, rw=ws.width, rh=ws.height;
      for(let i=0;i<ordered.length;i++){
        const [fx,fy,fw,fh]=rs[i];
        const x=Math.round(rx+fx*rw)+GAP, y=Math.round(ry+fy*rh)+GAP;
        const w=Math.round(fw*rw)-(GAP?GAP*2:0), h=Math.round(fh*rh)-(GAP?GAP*2:0);
        const node=ordered[i];
        if(already(node,x,y,w,h)) continue;              // 已到位则跳过：幂等 + 减闪烁
        await place(node.id, x, y, w, h);
      }
      log(`ws${ws.name}: laid out ${ordered.length} windows`);
    }
  }
}

async function seed(){
  const monitors = await qmonitors();
  for(const m of monitors) for(const ws of (m.children||[]).filter(c=>c.type==="workspace")){
    if(!want(ws.name)) continue;
    const wins=[]; collect(ws, wins); wins.forEach(w=>touch(w.id)); // 按当前树序（≈空间序）登记
  }
}

// —— 事件循环：持续读 GlazeWM 事件，喂给调度 ——
async function main(){
  await seed();
  log("seeded", seq.size, "windows; watching...");
  const sub = spawn(GLZ,
    ["sub","-e","window_managed","-e","window_unmanaged","-e","monitor_updated"],
    {windowsHide:true});
  let buf="";
  sub.stdout.on("data", chunk=>{
    buf+=chunk; let nl;
    while((nl=buf.indexOf("\n"))>=0){
      const line=buf.slice(0,nl).trim(); buf=buf.slice(nl+1);
      if(!line) continue;
      let ev; try{ ev=JSON.parse(line); }catch{ continue; }
      const d=ev.data||{};
      if(d.eventType==="window_managed"){
        const w=d.managedWindow;
        if(w && w.processName===PROC){ touch(w.id); log("managed", w.id.slice(0,8), w.title); }
      } else if(d.eventType==="window_unmanaged"){
        untouch(d.unmanagedId); log("unmanaged", String(d.unmanagedId||"").slice(0,8));
      }
      schedule();
    }
  });
  sub.on("exit", code=>{ console.error("glazewm sub exited:", code); process.exit(code||0); });
}
main().catch(e=>{ console.error(e); process.exit(1); });
