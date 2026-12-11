// Verify the explorer's type filter against classified, split and legacy transactions.
const assert=require('node:assert/strict');
const vm=require('node:vm');
const fs=require('node:fs');
const elements=new Map(),handlers={};
function element(selector) {
  if(!elements.has(selector)) elements.set(selector,{innerHTML:'',textContent:'',style:{},classList:{toggle(){}},querySelectorAll:()=>[],replaceChildren(){},setAttribute(){}});
  return elements.get(selector);
}
const host={innerHTML:'',querySelector:element,querySelectorAll(selector){return selector==='[data-sheet-multi="type"]:checked'?[{value:'investment'}]:[];},addEventListener(type,handler){(handlers[type]??=[]).push(handler);}};
const context={window:{},document:{},URL,Blob,console};
vm.runInNewContext(fs.readFileSync('web/sheet-view.js','utf8'),context);
const tx=(id,event_type,classification,allocations=[])=>({id,event_type,classification,allocations,movements:[],effective_date:id==='withdrawal'?'2026-11-30':'2026-12-11',description:id,amount:'10',currency:'INR'});
context.window.finwiseSheet.mount(host,[
  tx('classified','expense',{transaction_type:'investment'}),
  tx('split','expense',{transaction_type:'expense'},[{transaction_type:'investment'},{transaction_type:'expense'}]),
  tx('legacy','expense',null,[{category_id:'invest'}]),
  tx('withdrawal','investment_withdrawal',null),
  tx('ordinary','expense',{transaction_type:'expense'},[{category_id:'food'}]),
  tx('override','expense',{transaction_type:'expense'},[{category_id:'invest',transaction_type:'expense'}])
],[],[{id:'invest',name:'Fund',tracking_type:'investment'},{id:'food',name:'Food'}]);
assert.match(host.innerHTML,/data-sheet-multi="type" value="investment"/);
handlers.change[0]({target:{dataset:{sheetMulti:'type'},matches:()=>false}});
const body=element('tbody').innerHTML;
for(const id of ['classified','split','legacy','withdrawal','override'])assert.match(body,new RegExp(`data-id="${id}"`));
for(const id of ['ordinary'])assert.doesNotMatch(body,new RegExp(`data-id="${id}"`));
assert.equal(element('[data-sheet-count]').textContent,'5 of 6 transactions');
handlers.input[0]({target:{dataset:{sheetFilter:'from'},value:'2026-12-01'}});
handlers.input[0]({target:{dataset:{sheetFilter:'to'},value:'2026-12-12'}});
assert.equal(element('[data-sheet-count]').textContent,'4 of 6 transactions');
assert.match(element('tbody').innerHTML,/data-id="override"/);
assert.doesNotMatch(element('tbody').innerHTML,/data-id="withdrawal"/);
console.log('Data explorer investment type filter passed.');
