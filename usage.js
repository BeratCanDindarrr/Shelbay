// No session text or account credentials cross the native usage bridge.
;(()=>{
 const labels=['Giriş','Önbellek okuma','Önbellek yazma','Çıkış']
 const day=()=>new Date().toISOString().slice(0,10)
 const format=n=>n.toLocaleString('tr-TR')
 const footer=btn('',show)
 footer.id='usageButton'
 footer.title='Etkin süre, proje tokenları ve API maliyet tahmini'
 document.querySelector('footer').append(footer)
 let lastInput=0,previous=Date.now()
 const activeKey=()=> 'usage.active:'+project.id
 function level(){
  const ms=get(activeKey(),0)
  const xp=Math.floor(ms/60000)
  return {ms,xp,rank:1+Math.floor(xp/60)}
 }
 function tick(){
  const now=Date.now(),elapsed=now-previous
  previous=now
  if(!project){footer.textContent='Kullanım';return}
  const focused=document.hasFocus()&&!document.hidden&&now-lastInput<45000
  if(focused&&elapsed>0&&elapsed<2500)save(activeKey(),level().ms+elapsed)
  const {xp,rank,ms}=level()
  const caption='Kullanım  ·  Sv. '+rank+'  ·  '+format(xp)+' XP'
  if(footer.textContent!==caption)footer.textContent=caption
  const meter=$('usageLevel')
  if(meter){
   $('usageDuration').textContent='Seviye '+rank+'  ·  '+format(xp)+' XP'
   $('usageNext').textContent=format(Math.floor(xp/60))+' sa '+xp%60+' dk  ·  '+(60-xp%60)+' dk sonra seviye '+(rank+1)
   meter.value=ms%3600000
  }
 }
 for(const action of ['keydown','pointerdown','wheel','pointermove']){
  window.addEventListener(action,e=>{if(e.isTrusted)lastInput=Date.now()},{passive:true,capture:true})
 }
 setInterval(tick,1000)
 tick()
 const prices=model=>get('usage.rates:'+model,['','','',''])
 // USD per million tokens, six decimals of precision. Keep intermediate values exact.
 function cost({model,tokens}){
  const rates=prices(model)
  let total=0n
  for(const [i,count] of tokens.entries()){
   if(!count)continue
   if(!Number.isSafeInteger(count)||count<0||!rates[i])return null
   const [whole,fraction='']=rates[i].split('.')
   total+=BigInt(count)*BigInt(whole+fraction.padEnd(6,'0'))
  }
  return total
 }
 function money(value){
  if(value===null)return 'Fiyat yok'
  if(value>0n&&value<100000000n)return '< $0,0001'
  const rounded=(value+50000000n)/100000000n
  return '$'+format(rounded/10000n)+','+String(rounded%10000n).padStart(4,'0')
 }
 function line(a,b){
  const row=el('div',null,'usageLine')
  row.append(el('span',a),el('strong',b))
  return row
 }
 function display(report,content){
  content.replaceChildren()
  const rows=report.rows.filter(r=>r.day===day())
  const totals=rows.map(row=>row.tokens.reduce((a,b)=>a+b,0))
  const costs=rows.map(cost)
  const sum=costs.some(v=>v===null)?null:costs.reduce((a,b)=>a+b,0n)
  if(rows.length){
   content.append(line('Bugün · UTC',format(totals.reduce((a,b)=>a+b,0))+' token'),
    line('Tahmini API eşdeğeri',sum===null?'Eksik fiyat':money(sum)))
   for(const [index,row] of rows.entries()){
    const item=el('details',null,'usageItem')
    const title=el('summary')
    title.append(el('span',row.model),el('small',format(totals[index])+'  ·  '+money(costs[index])))
    item.append(title)
    const rate=prices(row.model)
    const fields=el('div',null,'usageRates')
    const inputs=labels.map((label,i)=>{
     const control=field(label+' · '+format(row.tokens[i]),'rate'+index+'_'+i,rate[i])
     const input=control.querySelector('input')
     input.inputMode='decimal'
     input.placeholder='USD / 1M'
     fields.append(control)
     return input
    })
    item.append(el('p','Milyon token başına USD. Fiyatlar model bazında tüm projelere uygulanır.'),fields,
      btn('Fiyatları kaydet',()=>{
       const normalized=inputs.map(i=>i.value.trim().replace(',','.'))
       const wrong=normalized.findIndex(x=>x&&!/^\d{1,9}(\.\d{1,6})?$/.test(x))
       if(wrong!==-1){inputs[wrong].focus();throw Error('Fiyatı 0 veya pozitif bir sayı olarak, en fazla 6 ondalıkla gir.')}
       save('usage.rates:'+row.model,normalized)
       $('error').textContent=''
       display(report,content)
       content.querySelectorAll('summary')[index].focus()
      },'active'))
    content.append(item)
   }
  }else content.append(el('p','Bugün (UTC) bu proje için kayıt bulunamadı.'))
  if(report.skipped)content.append(el('p',format(report.skipped)+' kayıt veya dosya okunamadı. Toplam eksik olabilir.','warn'))
  content.append(el('p','Yalnızca proje kökünde çalışan Codex ve Claude Code oturumlarının yerel kayıtları. Önbellek okuma ve yazma ayrıdır. API eşdeğeri girilen fiyatlarla hesaplanır, gerçek fatura farklı olabilir.'))
 }
 async function show(){
  if(!project)return
  const id=project.id
  const panel=el('div',null,'usagePanel')
  const meter=el('progress')
  meter.id='usageLevel';meter.max=3600000;meter.setAttribute('aria-label','Sonraki seviye')
  const duration=el('strong');duration.id='usageDuration'
  const next=el('span');next.id='usageNext'
  const content=el('div',null,'usageContent')
  content.setAttribute('aria-live','polite')
  const refresh=btn('Yenile',load,'active')
  const header=el('div',null,'usageLine')
  header.append(duration,refresh)
  panel.append(header,next,meter,el('p','Bu projede odakta geçirilen her etkin dakika 1 XP. 45 saniye etkileşim olmazsa sayaç durur.'),content)
  dialog('Kullanım · '+project.name,panel)
  tick()
  async function load(){
   content.textContent='Yerel kullanım kayıtları okunuyor…'
   refresh.disabled=true
   try{
    if(!desk.usage)throw Error('Kullanım kayıtları masaüstü sürümünde açılır.')
    const report=await desk.usage(id)
    if(content.isConnected&&project.id===id)display(report,content)
   }catch(e){content.textContent=e.message||String(e)}
   finally{refresh.disabled=false}
  }
  await load()
 }
})()
