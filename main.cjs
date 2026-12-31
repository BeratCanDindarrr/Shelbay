// Browser-based UI tests use the same Rust dispatch and PTYs as the desktop shell.
const {chromium}=require('playwright-core')
const {spawn}=require('node:child_process')
const path=require('node:path')
const file=require('node:url').pathToFileURL(__dirname+'/index.html').href
async function run(){
 if(!process.argv.includes('--smoke'))throw Error('Launch with start.cmd')
 const browser=await chromium.launchPersistentContext('',{channel:'chrome',headless:!process.argv.includes('--headed'),viewport:null})
 const page=browser.pages()[0]||await browser.newPage()
 const child=spawn(path.resolve('target/debug/newTerminal.exe'),['--bridge-test'],{windowsHide:true})
 const jobs=new Map()
 let serial=0
 require('node:readline').createInterface({input:child.stdout}).on('line',line=>{
  const {event,id,data,error}=JSON.parse(line)
  if(event){
   if(page.url()===file)page.evaluate(([id,d])=>window.receive(id,d),event).catch(()=>{})
   return
  }
  const job=jobs.get(id)
  if(error)job.reject(Error(error));else job.resolve(data)
  jobs.delete(id)
 })
 child.on('exit',()=>{for(const j of jobs.values())j.reject(Error('Rust core stopped'))})
 await browser.route('**/*',route=>{
  const req=route.request()
  if(req.isNavigationRequest()?req.url()===file:req.url().startsWith(file.slice(0,-10)))return route.continue()
  return route.abort()
 })
 await page.exposeBinding('invokeDesk',({frame},key,...args)=>{
  if(frame.url()!==file||frame!==page.mainFrame())throw Error('Erişim yok')
  return new Promise((resolve,reject)=>{
   jobs.set(++serial,{resolve,reject})
   child.stdin.write(JSON.stringify([serial,key,args])+'\n')
  })
 })
 await page.addInitScript(()=>{
  window.desk={output:f=>window.receive=f}
  for(const k of ['init','start','input','resize','stop','add','read','check','save','usage','files','comfy'])window.desk[k]=(...args)=>window.invokeDesk(k,...args)
 })
 page.on('pageerror',e=>console.error(e.message))
 try{
  await page.goto(file)
  await require('./qa/smoke.cjs')(page)
 }finally{child.stdin.end();await browser.close()}
}
run().catch(e=>{console.error(e);process.exit(1)})
