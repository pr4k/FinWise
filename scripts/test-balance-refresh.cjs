// Chrome acceptance against an isolated database; uses the built-in DevTools protocol.
const fs=require('node:fs/promises'),os=require('node:os'),path=require('node:path'),{spawn}=require('node:child_process'),assert=require('node:assert/strict');
(async()=>{
const root=path.resolve(__dirname,'..'),temp=await fs.mkdtemp(path.join(os.tmpdir(),'finwise-navigation-qa-'));
async function freePort(){const server=require('node:net').createServer();await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));const port=server.address().port;await new Promise(resolve=>server.close(resolve));return port;}
const port=await freePort(),debugPort=await freePort(),origin=`http://127.0.0.1:${port}`;
const server=spawn(path.join(root,'target/debug/finwise-api'),[],{cwd:root,env:{...process.env,FINWISE_BIND:`127.0.0.1:${port}`,FINWISE_DATA_DIR:temp,FINWISE_WEB_DIR:path.join(root,'web'),FINWISE_INSECURE_LOCAL_COOKIES:'true',DATABASE_URL:`sqlite://${temp}/test.sqlite`},stdio:['ignore','ignore','pipe']});
const chrome=spawn(process.env.FINWISE_CHROME_EXECUTABLE||(process.platform==='darwin'?'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome':'chromium'),['--headless=new','--no-first-run','--no-default-browser-check',`--user-data-dir=${temp}/chrome`,`--remote-debugging-port=${debugPort}`,'about:blank'],{stdio:['ignore','ignore','pipe']});
let diagnostics='';server.stderr.on('data',x=>diagnostics+=x);chrome.stderr.on('data',x=>diagnostics+=x);
const pause=ms=>new Promise(r=>setTimeout(r,ms));let ws;
try{
 let tabs;for(let i=0;i<100;i++){try{if((await fetch(origin+'/health/ready')).ok){tabs=await(await fetch(`http://127.0.0.1:${debugPort}/json`)).json();break;}}catch{}await pause(200);}if(!tabs)throw Error(diagnostics);
 ws=new WebSocket(tabs.find(t=>t.type==='page').webSocketDebuggerUrl);await new Promise(r=>ws.addEventListener('open',r,{once:true}));let seq=0;const pending=new Map(),errors=[];
 ws.addEventListener('message',event=>{const msg=JSON.parse(event.data);if(msg.id){const request=pending.get(msg.id);pending.delete(msg.id);if(msg.error)request.reject(Error(msg.error.message));else request.resolve(msg.result);}if(msg.method==='Runtime.exceptionThrown')errors.push(msg.params.exceptionDetails.exception?.description||msg.params.exceptionDetails.text);});
 const cdp=(method,params={})=>new Promise((resolve,reject)=>{const id=++seq;pending.set(id,{resolve,reject});ws.send(JSON.stringify({id,method,params}));});
 const run=async expression=>{const result=await cdp('Runtime.evaluate',{expression,awaitPromise:true,returnByValue:true});if(result.exceptionDetails)throw Error(result.exceptionDetails.exception?.description||result.exceptionDetails.text);return result.result.value;};
 const until=async expression=>{for(let i=0;i<150;i++){if(await run(expression))return;await pause(100);}throw Error('Timed out: '+expression+'\n'+await run('document.body.innerText'));};
 await cdp('Runtime.enable');await cdp('Page.enable');await cdp('Page.navigate',{url:origin});await until('!!document.querySelector("#auth-form")');
 await run(`(async()=>{const value=await window.finwiseAPI.request('auth/bootstrap',{method:'POST',body:{owner:{name:'Planner Tester',email:'planner@example.test',password:'planner-test-password-123'},household:{name:'Planner QA',timezone:'Asia/Kolkata',base_currency:'INR'}}});window.finwiseAPI.setCsrf(value.csrf_token);await signedIn();})()`);
 await until('!!document.querySelector(".dashboard-page")');
 await run(`(async()=>{
  const account=await finwiseAPI.request('accounts',{method:'POST',body:{name:'Savings',subtype:'bank',currency:'INR',visibility:'private',opening_balance:{amount:'1000.00',as_of:'2026-11-01T00:00:00+05:30'}}});
  window.qaAccount=account;
  await finwiseAPI.request('accounts/'+account.id+'/balance-checks',{method:'POST',revision:account.revision,body:{amount:'900.00',basis:'posted',as_of:'2026-11-02T23:00:00+05:30',timezone:'Asia/Kolkata'}});
  const form=new FormData(); form.append('manifest',JSON.stringify({files:[{source_kind:'bank_statement',mapping:{account_id:account.id,currency:'INR',date_locale:'DMY'}}]}));
  form.append('files[]',new File(['Date,Description,Debit,Credit,Balance\\n2026-11-03,Store,10.00,,890.00\\n'],'bank.csv',{type:'text/csv'}));
  const batch=await finwiseAPI.request('imports',{method:'POST',body:form}); window.qaBatch=batch.id;window.qaFile=batch.files[0].id;
  for(let i=0;i<80;i++){const f=await finwiseAPI.request('imports/'+qaBatch+'/files/'+qaFile);if(!['uploaded','parsing'].includes(f.state))break;await new Promise(r=>setTimeout(r,100));}
  const current=await finwiseAPI.request('imports/'+qaBatch);await finwiseAPI.request('imports/'+qaBatch+'/commit',{method:'POST',body:{expected_revision:current.revision}});
  setMonth('2026-11');location.hash='transactions/all';
 })()`);
 await until('!!document.querySelector(".reference-records .tx-evidence")&&!document.querySelector("#view-root").hasAttribute("aria-busy")');
 await run(`(async()=>{
  const form=new FormData();form.append('manifest',JSON.stringify({files:[{source_kind:'bank_statement',mapping:{account_id:qaAccount.id,currency:'INR',date_locale:'DMY'}}]}));
  form.append('files[]',new File(['Date,Description,Debit,Credit,Balance\\n2026-11-03,Other,20.00,,880.00\\n'],'other.csv',{type:'text/csv'}));
  const batch=await finwiseAPI.request('imports',{method:'POST',body:form});
  for(let i=0;i<80;i++){const f=await finwiseAPI.request('imports/'+batch.id+'/files/'+batch.files[0].id);if(!['uploaded','parsing'].includes(f.state))break;await new Promise(r=>setTimeout(r,100));}
  const latest=await finwiseAPI.request('imports/'+batch.id);await finwiseAPI.request('imports/'+batch.id+'/commit',{method:'POST',body:{expected_revision:latest.revision}});await renderRoute({inPlace:true});
 })()`);
 await run(`(async()=>{
  const form=new FormData();form.append('manifest',JSON.stringify({files:[{source_kind:'bank_statement',mapping:{account_id:qaAccount.id,currency:'INR',date_locale:'DMY'}}]}));
  form.append('files[]',new File(['Date,Description,Debit,Credit,Balance\\n2026-10-03,October,10.00,,990.00\\n'],'october.csv',{type:'text/csv'}));
  const batch=await finwiseAPI.request('imports',{method:'POST',body:form});
  for(let i=0;i<80;i++){const f=await finwiseAPI.request('imports/'+batch.id+'/files/'+batch.files[0].id);if(!['uploaded','parsing'].includes(f.state))break;await new Promise(r=>setTimeout(r,100));}
  const latest=await finwiseAPI.request('imports/'+batch.id);await finwiseAPI.request('imports/'+batch.id+'/commit',{method:'POST',body:{expected_revision:latest.revision}});await renderRoute({inPlace:true});
 })()`);
 const initial=await run(`Array.from(document.querySelectorAll('.reference-records .tx-evidence')).map(e=>e.textContent.trim())`);
 assert.equal(initial.length,5,JSON.stringify(initial));
 await run(`(async()=>{const t=await finwiseAPI.request('transactions',{method:'POST',body:{event_type:'expense',amount:'50.00',currency:'INR',effective_date:'2026-11-02',description:'New',movements:[{account_id:qaAccount.id,amount:'-50.00'}],allocations:[{category_id:null,amount:'50.00',scope:'personal'}]}});await refreshAfterTransactionCreated(t)})()`);
 const after=await run(`Array.from(document.querySelectorAll('.reference-records .tx-evidence')).map(e=>e.textContent.trim())`);
 assert.equal(after.length,5,JSON.stringify(after));
 assert.ok(after.some(text=>text.includes('2026-10-03')));
 assert.ok(after.some(text=>text.includes('2026-11-03')));
 await run(`location.hash='transactions'`);
 await until('location.hash==="#transactions"&&!document.querySelector("#view-root").hasAttribute("aria-busy")');
 const defaultRows=await run(`Array.from(document.querySelectorAll('.reference-records .tx-evidence')).map(e=>e.textContent)`);
 assert.ok(defaultRows.some(text=>text.includes('2026-10-03')));
 assert.ok(defaultRows.some(text=>text.includes('2026-11-03')));
 await run(`location.hash='transactions/month'`);
 await until('location.hash==="#transactions/month"&&!document.querySelector("#view-root").hasAttribute("aria-busy")');
 await run(`(async()=>{const t=await finwiseAPI.request('transactions',{method:'POST',body:{event_type:'expense',amount:'5.00',currency:'INR',effective_date:'2026-12-02',description:'Another month',movements:[{account_id:qaAccount.id,amount:'-5.00'}],allocations:[{category_id:null,amount:'5.00',scope:'personal'}]}});await refreshAfterTransactionCreated(t)})()`);
 assert.equal(await run('state.month'),'2026-11');
 assert.equal(await run(`document.querySelectorAll('.reference-records .tx-evidence').length`),4);
 console.log('PASS: balance records survive refresh including overlapping statements and transactions in a different month');
}catch(error){console.error(error.stack);process.exitCode=1;}finally{ws?.close();chrome.kill();server.kill();await pause(500);await fs.rm(temp,{recursive:true,force:true,maxRetries:5,retryDelay:200});}
})();
