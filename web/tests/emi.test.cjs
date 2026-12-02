const test=require('node:test');
const assert=require('node:assert/strict');
const {schedule}=require('../emi.js');
test('EMI schedule applies recorded allocations and projects a reducing balance',()=>{
  const terms={category_id:'loan',currency:'INR',principal:'1000',annual_rate:'12',monthly_payment:'300',start_date:'2026-01-01'};
  const transactions=[{event_type:'expense',currency:'INR',effective_date:'2026-01-05',allocations:[{category_id:'loan',amount:'300'},{category_id:'other',amount:'50'}]}];
  const result=schedule(terms,transactions,'2026-01-31');
  assert.equal(result.paid,300);assert.equal(result.remaining,710);
  assert.equal(result.repaid,290);assert.equal(result.progress,29);
  assert.equal(result.rows[0].interest,10);assert.equal(result.rows[1].payment,300);
  assert.equal(result.rows.at(-1).balance,0);
});
test('missing payments accrue interest and unrelated or void transactions are excluded',()=>{
  const terms={category_id:'loan',currency:'INR',principal:'1000',annual_rate:'12',monthly_payment:'300',start_date:'2026-01-01'};
  const rows=[{voided:true,event_type:'expense',currency:'INR',effective_date:'2026-01-05',allocations:[{category_id:'loan',amount:'300'}]}];
  const result=schedule(terms,rows,'2026-02-28');
  assert.equal(result.paid,0);assert.equal(result.remaining,1020.10);
  assert.equal(result.repaid,0);assert.equal(result.progress,0);
});

test('progress reaches 100% only after the principal is repaid',()=>{
  const terms={category_id:'loan',currency:'INR',principal:'1000',annual_rate:'0',monthly_payment:'1000',start_date:'2026-01-01'};
  const payment=amount=>({event_type:'expense',currency:'INR',effective_date:'2026-01-05',allocations:[{category_id:'loan',amount}]});
  assert.equal(schedule(terms,[],'2026-01-31').progress,0);
  assert.equal(schedule(terms,[payment('1000')],'2026-01-31').progress,100);
});

test('confirmed missing months contribute to repayment and recorded payments take precedence',()=>{
  const terms={category_id:'loan',currency:'INR',principal:'1000',annual_rate:'0',monthly_payment:'200',start_date:'2026-01-05',confirmed_paid_months:['2026-01','2026-02','2026-04']};
  const transactions=[{event_type:'expense',currency:'INR',effective_date:'2026-02-05',allocations:[{category_id:'loan',amount:'150'}]}];
  const result=schedule(terms,transactions,'2026-03-31');
  assert.equal(result.paid,350); assert.equal(result.recordedPaid,150); assert.equal(result.confirmedPaid,200);
  assert.equal(result.remaining,650); assert.equal(result.progress,35);
  assert.deepEqual(result.rows.slice(0,4).map(row=>row.status),['confirmed','recorded','missing','projected']);
  assert.equal(schedule({...terms,confirmed_paid_months:[]},transactions,'2026-03-31').progress,15);
});

test('a future or not yet due month cannot be counted as confirmed paid',()=>{
  const terms={category_id:'loan',currency:'INR',principal:'1000',annual_rate:'0',monthly_payment:'200',start_date:'2026-01-15',confirmed_paid_months:['2026-01']};
  const result=schedule(terms,[],'2026-01-10');
  assert.equal(result.paid,0);assert.equal(result.progress,0);assert.equal(result.rows[0].status,'projected');
});
