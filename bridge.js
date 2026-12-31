if(window.__TAURI__){
 const {core,event}=window.__TAURI__
 const pending=new Map()
 let deliver
 const ready=event.listen('terminal',e=>deliver?.(...e.payload))
 window.desk={output:f=>deliver=f}
 for(const key of ['init','add','read','check','save','files','comfy','usage','start','input','resize','stop']){
  desk[key]=async(...args)=>{
   await ready
   const run=()=>core.invoke('dispatch',{key,args})
   if(!['start','input','resize','stop'].includes(key))return run()
   const id=args[0]
   const job=(pending.get(id)||Promise.resolve()).then(run,run)
   pending.set(id,job)
   try{return await job}finally{if(pending.get(id)===job)pending.delete(id)}
  }
 }
 window.askExit=()=>{
  if(window.editorDirty?.()||sessions.some(s=>!s.done)){
   dialog('newTerminal kapatılsın mı?',el('p','Çalışan terminaller sonlanacak. Kaydedilmemiş dosya değişiklikleri kaybolacak.'),
    btn('Çalışmaya devam et',()=>$('box').close(),'accent'),btn('Kapat ve çık',()=>core.invoke('quit'),'warn'))
  }else core.invoke('quit')
 }
}
