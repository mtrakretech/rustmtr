const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const script = fs.readFileSync('src/viola_notifications.js', 'utf8');
(async () => {
  let items = [{id:1,title:'old'}], now = 15000, subscription = null, account = 42;
  const shown = [], storage = new Map();
  class Notification { static permission = 'granted'; constructor(title, options) { shown.push({title,options}); } }
  const ctx = {location:{origin:'https://workspace.violakrd.com'}, Notification, document:{addEventListener(){}},
    navigator:{serviceWorker:{getRegistration:async()=>({pushManager:{getSubscription:async()=>subscription}})}},
    Date:{now:()=>now}, console, localStorage:{getItem:k=>storage.get(k),setItem:(k,v)=>storage.set(k,v)},
    fetch:async path=>({ok:true,json:async()=>path.endsWith('/session')?{user:account?{id:account}:null}:{items}})};
  ctx.window=ctx; ctx.top=ctx; vm.runInNewContext(script,ctx);
  const poll=async()=>{now+=15000; await ctx.__rpViolaPoll();};
  await poll(); assert.equal(shown.length,0);
  items=[{id:2,title:'Reminder',body:'Preview'},...items]; await poll();
  assert.equal(shown.length,1); assert.equal(shown[0].options.body,'Preview');
  await poll(); assert.equal(shown.length,1);
  subscription={}; items=[{id:3,title:'Native push'},...items]; await poll(); assert.equal(shown.length,1);
  subscription=null; await poll(); assert.equal(shown.length,1);
  Notification.permission='denied'; items=[{id:4,title:'Denied'},...items]; await poll(); assert.equal(shown.length,1);
  Notification.permission='granted'; await poll(); assert.equal(shown.length,1);
  account=43; items=[{id:5,title:'Another account'}]; await poll(); assert.equal(shown.length,1);
  storage.set('viola_device_alerts_off_43','1'); items=[{id:6,title:'Opted out'},...items]; await poll(); assert.equal(shown.length,1);
  console.log('Viola notification fallback tests passed');
})().catch(e=>{console.error(e);process.exitCode=1;});
