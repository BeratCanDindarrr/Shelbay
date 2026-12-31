const fs=require('node:fs')
module.exports=async page=>{
 const screenshots='ShelbayTemp/QA/'
 fs.mkdirSync(screenshots,{recursive:true})
 const run=s=>page.evaluate(s)
 const wait=ms=>new Promise(r=>setTimeout(r,ms))
 async function check(expr){
  for(let i=0;i<50;i++){if(await run('Boolean('+expr+')'))return;await wait(100)}
  throw Error(expr+' '+await run("$('status').textContent"))
 }
 await check('project')
 await check("!$('empty').hidden")
 await page.keyboard.press('Tab')
 await check("document.activeElement.matches('button:focus-visible')")
 await run("settings();$('mcp').value='bad';document.querySelector('#form button').click()")
 await check("$('error').textContent.includes('MCP')")
 await run("$('box').close();$('vote').click();$('note').value='Test';document.querySelector('#form button').click()")
 await check("get('note'+mode,'')==='Test'")
 await run("setMode(2)")
 await check("$('files').options.length>0")
 await run("$('filter').value='no-results-78945';$('filter').oninput()")
 await check("$('source').textContent.includes('bulunamad')")
 await run("choose(config.projects.find(p=>p.name==='TrafficYarn'));setMode(0);start('PowerShell')")
 await wait(850)
 await run("desk.input(current.id,'echo READY42\\r')")
 await check("current.term.buffer.active.getLine(1)?.translateToString().includes('READY42') || current.term.buffer.active.cursorY>=2")
 await run("choose(config.projects.find(p=>p.name==='newTerminal'));start('PowerShell')")
 await wait(800)
 await run("focus(sessions[0]);setMode(1)")
 await check("document.querySelectorAll('.tile:not([hidden])').length===2")
 await page.locator('.tile .tools button').first().dragTo(page.locator('.tile').last())
 await check('sessions[0].p.name==="newTerminal"')
 await page.keyboard.press('Alt+ArrowLeft')
 await check('sessions[0].p.name==="TrafficYarn"')
 await page.keyboard.press('Shift')
 await page.keyboard.press('Shift')
 await check('document.getElementById("query")')
 await page.locator('#query').fill('BoardEvent.cs')
 await page.keyboard.press('Enter')
 await check("!$('checks').hidden")
 await page.locator('#analyze').click()
 await check("$('result').textContent.includes('YarnTraffic.Board.csproj')")
 await run("dock('left');ratio(42)")
 await check("$('area').dataset.side==='left' && $('area').style.getPropertyValue('--ratio')==='42%'")
 await run("setMode(1)")
 await run("settings(project.id);$('memory').value='qa test';document.querySelector('#form button').click()")
 await check("effective(project).context.includes('qa test')&&!effective(sessions[1].p).context")
 for(const [w,h] of [[1440,900],[1050,720]]){
  await page.setViewportSize({width:w,height:h})
  for(let n=0;n<5;n++){
   await run('setMode('+n+')')
   if(n===2){await check("$('files').options.length>1");await run("$('filter').value='BoardEvent.cs';$('filter').oninput()");await check("$('source').textContent.includes('namespace')")}
   if(n===2){
    await page.locator('#analyze').click()
    await check("$('result').textContent.includes('YarnTraffic.Board.csproj')")
   }
   if(n===4){
    await check("!$('pairSplit').hidden")
    await page.locator('#pairSplit').focus()
    await page.keyboard.press('ArrowRight')
    await check("get('pairRatio',50)===55")
    await run("sizePair(50);$('dock').click()")
    await page.locator('#form button').nth(5).click()
    await check("document.querySelectorAll('.tile:not([hidden])')[1].offsetTop>document.querySelectorAll('.tile:not([hidden])')[0].offsetTop")
    await run("$('dock').click()")
    await page.locator('#form button').nth(5).click()
    await check("document.querySelectorAll('.tile:not([hidden])')[1].offsetLeft>document.querySelectorAll('.tile:not([hidden])')[0].offsetLeft")
   }
   await wait(225)
   await check('document.querySelector("header").scrollWidth<=innerWidth && document.body.scrollWidth<=innerWidth')
   const img=await page.screenshot()
   fs.writeFileSync(screenshots+w+'-'+n+'.png',img)
   console.log(n,await run('[innerWidth,innerHeight,document.querySelector("header").scrollWidth]'))
  }
 }
 await run("setMode(0);$('new').focus();$('new').click()")
 await check("$('box').open")
 await run("$('box').close();desk.input(current.id,'echo [y/n]\\r')")
 await check('current.alert')
 await page.screenshot({path:screenshots+'permission.png'})
 await run("Promise.all(sessions.map(s=>desk.input(s.id,'exit\\r')))")
 await check('sessions.every(s=>s.done)')
 console.log('OK')
}



