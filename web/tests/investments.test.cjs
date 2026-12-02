const test=require('node:test');
const assert=require('node:assert/strict');
const vm=require('node:vm');
const fs=require('node:fs');
const source=fs.readFileSync(require('node:path').join(__dirname,'../app.js'),'utf8');
function workspace() {
  const calls={charts:0,activity:0,network:[]};
  const state={month:'2026-10',scope:'combined',view:'investments',investmentTab:'holdings',investmentFilter:'all',me:{user:{id:'u'},household:{base_currency:'INR'}},categories:[],accounts:[],members:[]};
  const holding={id:'h',name:'Fund',owner_id:'u',currency:'INR',type:'investment',records:[{month:'2026-10',contribution:'7.77',withdrawal:'0',value:'100.00',net_contributions:'90.00',gain_loss:'10.00'}]};
  state.investmentViewData={holdings:[holding],taggedTransactions:[],goals:[],report:{}};
  const root={innerHTML:'',querySelectorAll:()=>[],getAttribute:()=> 'false'};
  const context={state,root,Intl,URLSearchParams,Date,Map,Set,Number,BigInt,
    h:String,id:encodeURIComponent,householdDate:()=> '2026-10-24',
    amount:value=>{if(value==='7.77')calls.activity++;return String(value);},responsiveAmount:String,
    button:()=>'',heading:()=>'',table:(_headers,rows)=>JSON.stringify(rows),
    trackedCategoryRows:()=>[],investmentGainTone:()=>'',investmentSipForMonth:()=>null,sipDueDate:()=>null,
    subscriptionBrands:{hydrate:()=>{}},window:{finwiseReference:{parkControls(){},mountControls(){},page:html=>html}},
    analyticsView:{sumMoney:values=>values.reduce((sum,value)=>sum+Number(value),0).toFixed(2),difference:(a,b)=>(Number(a)-Number(b)).toFixed(2),moneyLines:()=>{calls.charts++;return '<chart>';},hydrateCharts:()=>{}},
    api:{collection:async path=>{calls.network.push(path);return {data:[{id:path}]};}}
  };
  vm.createContext(context);
  vm.runInContext(source.slice(source.indexOf("const familyControlsEnabled ="),source.indexOf("const accountOptions =")),context);
  vm.runInContext(source.slice(source.indexOf('function investmentAllocationTotal('),source.indexOf('function trackedCategoryPanel(')),context);
  vm.runInContext(source.slice(source.indexOf('function investmentSnapshot('),source.indexOf('function updateLinkedInvestmentView(')),context);
  return {context,state,calls,root};
}
test('investment tabs render loaded data without requests or building hidden activity/charts',()=>{
  const {context,state,calls,root}=workspace();
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Holdings/);
  assert.equal(calls.activity,0);
  assert.equal(calls.charts,0);
  state.investmentTab='activity';
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Monthly activity/);
  assert.equal(calls.activity,1);
  assert.equal(calls.charts,0);
  state.investmentTab='overview';
  context.renderInvestmentTab();
  assert.equal(calls.charts,1);
  assert.equal(calls.network.length,0);
});
test('historical funding stays available on demand outside the selected month',async()=>{
  const {context,calls}=workspace();
  const transactions=await context.investmentFundingHistory();
  assert.deepEqual(calls.network,['transactions?event_type=expense','transactions?event_type=refund']);
  assert.equal(transactions.length,2);
});
test('investment workspace initially requests the selected month',async()=>{
  const calls=[];
  const context={state:{month:'2026-10',scope:'personal',me:{household:{base_currency:'INR'}}},
    period:()=>({from:'2026-10-01',to:'2026-11-01'}),URLSearchParams,
    allInvestments:async()=>[],api:{collection:async path=>{calls.push(path);return {data:[]};},request:async()=>({data:[]})},investmentContent:()=> 'workspace'};
  vm.createContext(context);
  vm.runInContext(source.slice(source.indexOf("const familyControlsEnabled ="),source.indexOf("const accountOptions =")),context);
  const start=source.indexOf('  async investments() {');
  const end=source.indexOf('\n  async imports(',start);
  vm.runInContext('var view={'+source.slice(start,end)+'};',context);
  assert.equal(await context.view.investments(),'workspace');
  assert.deepEqual(calls,['transactions?from=2026-10-01&to=2026-11-01']);
});

test('standalone and split tagged investments appear in overview and activity',()=>{
  const {context,state,root}=workspace();
  state.categories=[{id:'invest',tracking_type:'investment'}];
  const transaction={id:'tagged',description:'Independent fund',event_type:'expense',currency:'INR',effective_date:'2026-10-12',amount:'150.00',allocations:[{category_id:'invest',scope:'personal',amount:'100.00'},{category_id:'food',scope:'personal',amount:'50.00'}]};
  state.investmentViewData.taggedTransactions=[transaction];
  context.trackedCategoryRows=()=>[{transaction,allocation:transaction.allocations[0]}];
  context.trackedCategoryPanel=(rows,title)=>title+rows.map(row=>row.transaction.description).join('');
  const funding=context.investmentFunding([], [transaction], [], state.month,'INR');
  assert.equal(funding.pending[0].amount,'100.00');
  for(const tab of ['overview','activity']) {
    state.investmentTab=tab;
    context.renderInvestmentTab();
    assert.match(root.innerHTML,/Tagged investment transactions · Combined householdIndependent fund/);
  }
  state.investmentTab='overview';
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Unlinked net funding<\/dt><dd>100.00/);
});

test('monthly investment headline uses the shared report total and breakdown',()=>{
  const {context,state,root}=workspace();
  state.investmentTab='overview';
  state.investmentViewData.report={contributed:'65768.00',withdrawn:'0.00',unassigned_net:'27430.54',net_invested:'93198.54'};
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Net invested[\s\S]*?investment-stat-value">93198.54<\/strong>/);
  assert.match(root.innerHTML,/Contributions<\/dt><dd>65768.00[\s\S]*?Withdrawals<\/dt><dd>0.00[\s\S]*?Unlinked net funding<\/dt><dd>27430.54/);
});

test('personal investment activity uses payer, including family-scoped payments',()=>{
  const {context,state,root}=workspace();
  state.categories=[{id:'invest',tracking_type:'investment'}];
  state.accounts=[{id:'bank',owner_id:'u'}];
  const entries=[['other','25000.00','personal'],['u','2430.54','family']].map(([payer,value,scope])=>({id:payer,event_type:'expense',description:payer==='u'?'My payment':'Other member payment',paid_by_user_id:payer,entered_by:'u',movements:[{account_id:'bank'}],effective_date:'2026-10-03',currency:'INR',amount:value,allocations:[{category_id:'invest',scope,amount:value}]}));
  state.investmentViewData.taggedTransactions=entries;
  context.trackedCategoryRows=()=>entries.map(transaction=>({transaction,allocation:transaction.allocations[0]}));
  context.trackedCategoryPanel=(rows,title)=>title+rows.map(row=>row.transaction.description).join(' ');
  state.investmentTab='activity';
  state.scope='personal';
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/My payment/);
  assert.doesNotMatch(root.innerHTML,/Other member payment/);
  assert.equal(context.investmentFunding([],entries,state.accounts,state.month,'INR').pending[0].amount,'2430.54');
  assert.equal(context.investmentFunding([],entries,state.accounts,state.month,'INR').pending.length,1);
  state.scope='combined';
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Other member payment/);
  state.investmentTab='overview';
  state.investmentViewData.report={net_invested:'27430.54',unassigned_net:'27430.54',personal_net_invested:'2430.54',personal_unassigned_net:'2430.54'};
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Net invested[\s\S]*?investment-stat-value">27430.54/);
  assert.match(root.innerHTML,/Paid by you, net<\/dt><dd>2430.54[\s\S]*?Your unlinked funding<\/dt><dd>2430.54/);
});

test('tagged investment table identifies the payer',()=>{
  const {context,state}=workspace();
  context.payerName=()=> 'Other member';
  context.payerId=()=> 'other';
  context.categoryName=()=> 'Investing';
  context.panel=(title,body)=>title+body;
  context.table=(headers,rows)=>JSON.stringify({headers,rows});
  vm.runInContext(source.slice(source.indexOf('function investmentAllocationTotal('),source.indexOf('function unlinkedSubscriptionRows(')),context);
  const row={transaction:{effective_date:'2026-10-03',event_type:'expense',currency:'INR',description:'Payment'},category:{id:'invest'},allocation:{amount:'25000.00'}};
  const html=context.trackedCategoryPanel([row],'Tagged',state.month,null,true);
  assert.match(html,/Paid by/);
  assert.match(html,/Other member/);
  assert.doesNotMatch(html,/Other member · You/);
});

test('Add money preselects an emergency fund and limits the source account currency',async()=>{
  const fund={id:'cc',name:'CC emergency',type:'emergency_fund',owner_id:'u',currency:'INR'};
  const panels={'#investment-transaction-new':{},'#investment-transaction-hint':{}};
  const form={elements:{holding_id:{value:''},investment_name:{},account_id:{value:''},amount:{focus:()=>{}}},querySelector:selector=>panels[selector]};
  const rendered=[];
  const context=vm.createContext({
    state:{view:'investments',month:'2026-10',me:{user:{id:'u'}},transactionFilters:{},accounts:[{id:'bank',name:'Bank',currency:'INR',owner_id:'u'},{id:'usd',name:'Dollar bank',currency:'USD',owner_id:'u'}]},
    allInvestments:async()=>[fund,{...fund,id:'archived',archived:true},{...fund,id:'other',owner_id:'someone-else'}],
    dialog:{querySelector:()=>form},document:{querySelector:()=>form},
    h:String,option:(value,label)=>`<option value="${value}">${label}</option>`,field:(_label,html)=>html,input:()=>'',moneyInput:()=>'',
    localDate:()=> '2026-10-24',lastTransactionAccount:()=>'',editor:(...args)=>rendered.push(args)
  });
  vm.runInContext(source.slice(source.indexOf('const familyControlsEnabled ='),source.indexOf('const accountOptions =')),context);
  vm.runInContext(source.slice(source.indexOf('async function investmentTransactionEditor('),source.indexOf('function planEditor(')),context);
  await context.investmentTransactionEditor('cc');
  assert.equal(rendered[0][0],'Add money to emergency fund');
  assert.equal(form.elements.holding_id.value,'cc');
  assert.equal(panels['#investment-transaction-new'].hidden,true);
  assert.equal(form.elements.investment_name.required,false);
  assert.match(form.elements.account_id.innerHTML,/Bank/);
  assert.doesNotMatch(form.elements.account_id.innerHTML,/Dollar bank/);
  assert.match(panels['#investment-transaction-hint'].textContent,/without counting as an expense/);
  assert.equal(form.investmentHoldings.length,1);
});

test('emergency fund submission posts a contribution rather than an expense',async()=>{
  const requests=[];
  const context=vm.createContext({
    state:{accounts:[{id:'bank',currency:'INR'}]},
    form:{closest:()=>null},data:{holding_id:'cc',account_id:'bank',amount:'2000.00',transaction_date:'2026-10-24',value:'3000.00'},
    id:encodeURIComponent,notify:()=>{},
    api:{request:async(path,options)=>{requests.push({path,options});return {id:'cc',type:'emergency_fund',currency:'INR',revision:3};}}
  });
  const start=source.indexOf("    } else if(form.id==='investment-transaction-form') {")+"    } else if(form.id==='investment-transaction-form') {".length;
  const end=source.indexOf("    } else if(form.id==='investment-goal-form') {",start);
  await vm.runInContext('(async()=>{'+source.slice(start,end)+'})()',context);
  assert.equal(requests.length,2);
  assert.equal(requests[1].path,'investments/cc/contributions');
  assert.equal(requests[1].options.body.account_id,'bank');
  assert.equal(requests[1].options.body.amount,'2000.00');
  assert.equal(requests[1].options.body.value,'3000.00');
});

test('emergency fund holdings are separate from the regular investment value',()=>{
  const {context,state,root}=workspace();
  state.investmentTab='overview';
  state.investmentViewData.holdings.push({id:'emergency',name:'CC emergency',owner_id:'u',type:'emergency_fund',currency:'INR',records:[{month:'2026-10',contribution:'5000.00',withdrawal:'0',value:'5000.00',net_contributions:'5000.00',gain_loss:'0'}]});
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Portfolio value[\s\S]*?investment-stat-value">100.00<\/strong>/);
  assert.match(root.innerHTML,/emergency fund/);
  assert.match(root.innerHTML,/CC emergency/);
});

test('regular holdings expose Add money while shared, archived, and full-history holdings stay protected',()=>{
  const {context,state,root}=workspace();
  context.button=(label,action,attrs='')=>`<button data-action="${action}" ${attrs}>${label}</button>`;
  const original=state.investmentViewData.holdings[0];
  state.investmentViewData.holdings=[original,{...original,id:'other',owner_id:'other',visibility:'shared'},{...original,id:'archived',archived:true,archived_at:'2026-11-01'},{...original,id:'full',tracking_mode:'full_history'}];
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/investment-add-money.*?data-id=\\"h\\"/);
  for(const id of ['other','archived','full'])assert.doesNotMatch(root.innerHTML,new RegExp('investment-add-money[^>]*data-id=\\\\"'+id+'\\\\"'));
});

test('SIP manual recording is available before a debit is matched and unavailable after processing',()=>{
  const {context,state,root}=workspace();
  context.button=(label,action)=>`[${action}:${label}]`;
  context.investmentSipForMonth=()=>({amount:'100',status:'active'});
  context.sipDueDate=()=> '2026-10-12';
  state.investmentTab='sips';
  const holding=state.investmentViewData.holdings[0];
  holding.records=[];
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/investment-process-sip:Record investment/);
  holding.sip_occurrences=[{month:state.month,status:'payment_found'}];
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/investment-process-sip:Record allotment/);
  for(const status of ['skipped','failed','cancelled']){
    holding.sip_occurrences[0].status=status;
    context.renderInvestmentTab();
    assert.doesNotMatch(root.innerHTML,/investment-process-sip/);
  }
  holding.sip_occurrences=[];
  for(const record of [{contribution:'100',sip_processed:true},{contribution:'50'},{withdrawal:'25'}]){
    holding.records=[{month:state.month,...record}];
    context.renderInvestmentTab();
    assert.doesNotMatch(root.innerHTML,/investment-process-sip/);
  }
  holding.records=[];holding.owner_id='other';holding.visibility='shared';
  context.renderInvestmentTab();
  assert.doesNotMatch(root.innerHTML,/investment-process-sip/);
});


test('family controls expose management for another member’s shared holding and SIP',()=>{
  const {context,state,root}=workspace();
  context.button=(label,action)=>`[${action}:${label}]`;
  context.investmentSipForMonth=()=>({amount:'100',status:'active'});
  context.sipDueDate=()=> '2026-10-12';
  const holding=state.investmentViewData.holdings[0];
  holding.owner_id='other';holding.visibility='shared';holding.records=[];
  context.renderInvestmentTab();
  assert.doesNotMatch(root.innerHTML,/investment-add-money/);
  state.me.household.family_member_controls=true;
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/investment-add-money/);
  state.investmentTab='sips';
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/investment-process-sip:Record investment/);
  state.me.household.family_member_controls=false;
  context.renderInvestmentTab();
  assert.doesNotMatch(root.innerHTML,/investment-process-sip|investment-sip:Edit SIP/);
  assert.match(root.innerHTML,/View only/);
});

test('portfolio history carries earlier valuations forward when holdings update in different months',()=>{
  const {context,state}=workspace();
  state.investmentTab='overview';
  state.investmentViewData.holdings=[
    {id:'a',name:'A',owner_id:'u',currency:'INR',type:'investment',records:[{month:'2026-09',value:'100',net_contributions:'90',contribution:'90',withdrawal:'0'}]},
    {id:'b',name:'B',owner_id:'u',currency:'INR',type:'investment',records:[{month:'2026-09',value:'200',net_contributions:'180',contribution:'180',withdrawal:'0'},{month:'2026-10',value:'220',net_contributions:'180',contribution:'0',withdrawal:'0'}]}
  ];
  let series;
  context.analyticsView.moneyLines=(_labels,lines)=>{series=lines;return '<chart>';};
  context.renderInvestmentTab();
  assert.equal(series[0].values[1],'320.00');
  assert.equal(series[1].values[1],'270.00');
});

test('tagged investment history displays all linked holdings and unlink actions',()=>{
  const {context,state}=workspace();
  context.payerName=()=> 'You'; context.payerId=()=> 'u'; context.categoryName=()=> 'Investment';
  context.panel=(_title,body)=>body; context.empty=()=>'';
  context.button=(label)=>label; context.canManageFinance=()=>true;
  vm.runInContext(source.slice(source.indexOf('function investmentAllocationTotal('),source.indexOf('function unlinkedSubscriptionRows(')),context);
  const transaction={id:'t',effective_date:'2026-10-01',currency:'INR',event_type:'expense',description:'Payment',amount:'100',allocations:[{category_id:'c',amount:'100',transaction_type:'investment'}]};
  const rows=[{transaction,category:{id:'c'},allocation:{amount:'100'}}];
  const holdings=['One','Two'].map(name=>({id:name,name,records:[{linked_transaction_ids:['t']}]}));
  const html=context.trackedCategoryPanel(rows,'Investments',state.month,holdings,true);
  assert.match(html,/One, Two/);
  assert.match(html,/Unlink One/);
  assert.match(html,/Unlink Two/);
});

test('investment transaction choice requires and lists only investment categories',()=>{
  const nodes=Object.fromEntries(['#transfer-target','#allocation-fields','#paid-by-field','#transaction-category-results','#transaction-category-hint'].map(key=>[key,{}]));
  const form={elements:{event_type:{value:'investment'},category_id:{value:''},category_search:{value:''},destination:{},account_id:{value:'bank'}},categoryChoices:[
    {id:'fund',kind:'expense',tracking_type:'investment',name:'Fund',path:'Fund',rootId:'fund',rootName:'Fund',depth:0},
    {id:'food',kind:'expense',tracking_type:'regular',name:'Food',path:'Food',rootId:'food',rootName:'Food',depth:0},
    {id:'salary',kind:'income',name:'Salary',path:'Salary',rootId:'salary',rootName:'Salary',depth:0}
  ],querySelector:key=>nodes[key]};
  const context={document:{querySelector:()=>form},state:{accounts:[]},option:(id,label)=>`[${id}:${label}]`,h:String,syncIncomeMemberChoices:()=>{},syncInvestmentAssignment:()=>{}};
  vm.createContext(context);
  vm.runInContext(source.slice(source.indexOf('function renderTransactionCategoryGrid('),source.indexOf('function quickPanel(')),context);
  vm.runInContext(source.slice(source.indexOf('function updateCategories()'),source.indexOf('function updateDescriptionSuggestions(')),context);
  context.updateCategories();
  assert.equal(form.elements.category_id.required,true);
  assert.match(form.elements.category_id.innerHTML,/Fund/);
  assert.doesNotMatch(form.elements.category_id.innerHTML,/Food|Salary/);
  assert.match(nodes['#transaction-category-results'].innerHTML,/Fund/);
  assert.doesNotMatch(nodes['#transaction-category-results'].innerHTML,/Food|Uncategorized/);
});

test('remaining investment amount includes trade evidence and legacy split allocations',()=>{
  const {context}=workspace();
  vm.runInContext(source.slice(source.indexOf('function investmentAllocationTotal('),source.indexOf('function trackedCategoryPanel(')),context);
  const tx={id:'t',currency:'INR',amount:'150.00',allocations:[{amount:'100.00',transaction_type:'investment'},{amount:'50.00',transaction_type:'expense'}]};
  assert.equal(context.investmentUnallocated([{records:[{linked_transaction_ids:['t'],linked_allocations:[{transaction_id:'t',amount:'30.00'}]}],events:[{funding_allocations:[{transaction_id:'t',amount:'20.00'}]}]}],tx),'50.00');
  assert.equal(context.investmentUnallocated([{records:[{linked_transaction_ids:['t']}]}],tx),'0.00');
});

test('activity uses historical transactions while keeping private linked holdings visible',()=>{
  const {context,state,root}=workspace();
  state.scope='family'; state.investmentTab='activity';
  const tx={id:'old',currency:'INR',event_type:'expense',effective_date:'2026-09-01',description:'Earlier payment',amount:'100',allocations:[{amount:'100',transaction_type:'investment',scope:'family',category_id:'c'}]};
  state.investmentViewData.activityHistory=[tx];
  state.investmentViewData.holdings=[{id:'private',name:'Private fund',owner_id:'u',visibility:'private',type:'investment',currency:'INR',records:[{month:'2026-09',linked_transaction_ids:['old'],linked_allocations:[{transaction_id:'old',amount:'100'}]}]}];
  context.trackedCategoryRows=transactions=>transactions.map(transaction=>({transaction,allocation:transaction.allocations[0],category:{id:'c'}}));
  context.trackedCategoryPanel=(rows,_title,_month,holdings)=>rows.map(row=>row.transaction.description).join('')+holdings.map(holding=>holding.name).join('');
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Earlier paymentPrivate fund/);
});

test('holdings outside the selected family scope remain findable without entering the scoped portfolio',()=>{
  const {context,state,root}=workspace();
  state.scope='family'; state.investmentTab='holdings';
  state.investmentViewData.holdings=[{id:'private',name:'New private holding',visibility:'private',owner_id:'u',currency:'INR',type:'investment',records:[]}];
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Other accessible holdings/);
  assert.match(root.innerHTML,/New private holding/);
  assert.match(root.innerHTML,/outside the selected scope/);
  state.investmentTab='overview';
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/0 of 0 INR holdings valued/);
});

test('out-of-scope holdings display recorded valuations without adding them to family totals',()=>{
  const {context,state,root}=workspace();
  state.scope='family'; state.investmentTab='holdings';
  state.investmentViewData.holdings=[
    {id:'a',name:'Private fund',visibility:'private',owner_id:'u',currency:'INR',type:'investment',records:[{month:'2026-09',value:'45678.00',net_contributions:'40000.00',gain_loss:'5678.00',contribution:'40000',withdrawal:'0',valuation_date:'2026-09-30'}]},
    {id:'b',name:'Unvalued fund',visibility:'private',owner_id:'u',currency:'INR',type:'investment',records:[]}
  ];
  context.renderInvestmentTab();
  assert.match(root.innerHTML,/Private fund[\s\S]*40000\.00[\s\S]*45678\.00[\s\S]*5678\.00[\s\S]*2026-09-30/);
  assert.match(root.innerHTML,/Unvalued fund[\s\S]*Missing value/);
  state.investmentTab='overview'; context.renderInvestmentTab();
  assert.match(root.innerHTML,/0 of 0 INR holdings valued/);
});
