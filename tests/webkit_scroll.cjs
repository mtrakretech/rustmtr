const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
class Element {
  constructor(top = 0) {
    Object.assign(this, {scrollTop: top, scrollHeight: 1000, clientHeight: 200, overflowY: 'auto', overscrollBehaviorY: 'auto'});
  }
  scrollTo(options) { assert.equal(options.behavior, 'instant'); this.scrollTop = options.top; }
}
const root = new Element();
let wheel;
vm.runInNewContext(fs.readFileSync('src/webkit_scroll.js', 'utf8'), {
  location: {origin: 'https://workspace.violakrd.com'},
  HTMLElement: Element, innerHeight: 200, getComputedStyle: el => el,
  document: {readyState: 'complete', scrollingElement: root},
  window: {addEventListener: (name, handler) => { assert.equal(name, 'wheel'); wheel = handler; }},
});
function send(overrides = {}, path = [root]) {
  const event = {cancelable: true, deltaY: 10, deltaX: 0, deltaMode: 0,
    composedPath: () => path, preventDefault() { this.defaultPrevented = true; }, ...overrides};
  wheel(event);
  return event;
}
assert.equal(send().defaultPrevented, true);
assert.equal(root.scrollTop, 10);
for (const ignored of [{ctrlKey:true}, {shiftKey:true}, {defaultPrevented:true}, {cancelable:false}, {deltaX:20}]) send(ignored);
assert.equal(root.scrollTop, 10);
send({deltaMode:1}); assert.equal(root.scrollTop, 410);
send({deltaMode:2,deltaY:1}); assert.equal(root.scrollTop, 610);
const child = new Element(800);
send({}, [child]); assert.equal(root.scrollTop, 620);
child.overscrollBehaviorY = 'contain';
send({}, [child]); assert.equal(root.scrollTop, 620);
child.scrollTop = 100;
send({deltaY:-500}, [child]); assert.equal(child.scrollTop, 0);
assert.equal(root.scrollTop, 620);
console.log('WebKit wheel regression checks passed');
