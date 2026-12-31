const $=id=>document.getElementById(id)
const layouts=['Hierarchy','Mozaik','Console','Sekmeler','Karşılaştır']
const hints=['Proje · Terminal · Inspector','Tüm projelerin canlı terminalleri','Üstte kaynak, altta terminal','Yatay proje şeridi','İki terminal yan yana']
const get=(key,fallback)=>JSON.parse(localStorage.getItem(key)??'null')??fallback
const save=(k,v)=>localStorage.setItem(k,JSON.stringify(v))
let mode=get('mode',0),project,config,current,seq=0,readSeq=0
const sessions=[],files=new Map()
function el(tag,text,cls){
 const e=document.createElement(tag)
 if(text!=null)e.textContent=text
 if(cls)e.className=cls
 return e
}
function message(text){$('status').textContent=text}
function fail(e){($('box').open?$('error'):$('status')).textContent=e.message||String(e)}
function btn(text,fn,cls){
 const b=el('button',text,cls)
 b.onclick=async()=>{try{await fn()}catch(e){fail(e)}}
 return b
}
function row(icon,name,end,fn,cls=''){
 const b=btn('',fn,'row '+cls)
 b.append(el('i',icon),el('span',name),el('small',end))
 b.title=name+' '+end
 return b
}
function dialog(title,...children){
 $('heading').textContent=title
 $('form').replaceChildren(...children)
 $('error').textContent=''
 if(!$('box').open)$('box').showModal()
}
$('close').onclick=()=>$('box').close()
function field(title,id,val='',tag='input',options=[]){
 const label=el('label',title),input=el(tag)
 input.id=id
 for(const x of options)input.add(new Option(x,x))
 input.value=val
 label.append(input)
 return label
}
const profile=p=>get('kind'+p.id,p.kind)
function settings(scope=project.id){
 const type=profile(project),v=get('cfg'+scope,{})
 const list=['Genel ayarlar',type,project.name],keys=['*',type,project.id]
 dialog('Profil ve hafıza',
 field('Proje profili','kind',type,'select',['Unity','Web','Genel']),
 field('Düzenlenen katman','scope',list[keys.indexOf(scope)],'select',list),
 field('Kurallar','rules',v.rules,'textarea'),field('Hafıza · yalnızca bu katman','memory',v.memory,'textarea'),
 field('CLI · her satıra bir tam dosya yolu','custom',v.custom,'textarea'),
 field('Codex MCP · ad = tam yol | argüman | argüman','mcp',v.mcp,'textarea'),
 field('ComfyUI · localhost portu','port',v.port),
 el('p','Boş alanlar üst katmanı korur. MCP yeni Codex oturumunda yüklenir. Kurallar ve hafıza yalnızca sen yapıştırınca paylaşılır. Parola veya anahtar kaydetme.'),
 btn('Kaydet',()=>{
  const data={}
  for(const k of ['rules','memory','custom','mcp','port'])data[k]=$(k).value.trim()
  parse(data)
  save('cfg'+scope,data)
  $('box').close();render();message('Ayarlar kaydedildi · '+list[keys.indexOf(scope)])
 },'accent'))
 $('kind').onchange=()=>{save('kind'+project.id,$('kind').value);settings();render()}
 $('scope').onchange=()=>settings(keys[$('scope').selectedIndex])
 $('mcp').placeholder='orchestra = '+config.orchestra+' | -m | orchestra.mcp_fastmcp'
 $('port').placeholder='8188'
}
function parse(v){
 const tools={},mcp={}
 for(const file of (v.custom||'').split('\n').filter(Boolean)){
  if(!/^[A-Za-z]:\\.+\.(exe|cmd|bat)$/i.test(file))throw Error('CLI için tam .exe, .cmd veya .bat yolu gir.')
  tools[file.split('\\').pop()]=file
 }
 for(const line of (v.mcp||'').split('\n').filter(Boolean)){
  const match=line.match(/^([\w-]+)\s*=\s*(.+)$/)
  if(!match)throw Error('MCP biçimi: ad = tam yol | argüman')
  const [command,...args]=match[2].split('|').map(x=>x.trim())
  if(!/^[A-Za-z]:\\/.test(command))throw Error('MCP için tam yol gerekli.')
  mcp[match[1]]={command,args}
 }
 if(v.port&&!/^\d+$/.test(v.port))throw Error('Geçersiz port')
 return {tools,mcp}
}
function effective(p){
 const tools={},mcp={},context=[]
 let port=8188
 for(const key of ['*',profile(p),p.id]){
  const v=get('cfg'+key,{}),a=parse(v)
  Object.assign(tools,a.tools);Object.assign(mcp,a.mcp)
  if(v.port)port=Number(v.port)
  if(v.rules||v.memory)context.push([key===p.id?p.name:key==='*'?'Genel':key,v.rules,v.memory].filter(Boolean).join('\n'))
 }
 return {tools,mcp,port,context:context.join('\n\n')}
}
$('settings').onclick=()=>settings()
$('vote').onclick=()=>{
 const k='note'+mode
 dialog('Düzen '+(mode+1)+' · '+layouts[mode],el('p',hints[mode]),field('Revizyon notu','note',get(k,''),'textarea'),
 btn('Seçimi ve notu bu bilgisayarda sakla',()=>{
 save('choice',mode);save(k,$('note').value);$('box').close();render();message('Yerel seçim kaydedildi · '+layouts[mode]+' · Notu sohbette de paylaş.')
 },'accent'))
}
function setMode(i){
 mode=i;save('mode',mode);document.body.classList.remove('noProjects')
 if(i===2&&$('reader').hidden)openFiles()
 else if(i!==2)$('reader').hidden=true
 render()
}
function choose(p,s){
 if(project!==p){
  resetCheck()
  project=p;save('project',p.id);$('reader').hidden=true;readSeq++
  if(mode===2)openFiles()
 }
 current=s||sessions.find(x=>x.p===p)
 render()
}
function focus(s){
 choose(s.p,s)
 s.tile.scrollIntoView({block:'nearest'})
 s.term.focus()
}
function render(){
 document.body.dataset.mode=mode
 $('layouts').replaceChildren(...layouts.map((l,i)=>btn((i+1)+' '+l,()=>setMode(i),mode===i?'active':'')))
 $('vote').textContent=get('choice',-1)===mode?'✓ Seçili · Revize':'Seç / Revize'
 $('layoutInfo').textContent=hints[mode]
 $('crumb').textContent=profile(project)+'  /  '+project.name
 $('title').textContent=mode===1?'Tüm terminaller':project.name
 $('projects').replaceChildren(...config.projects.map(p=>row(profile(p)==='Unity'?'◇':'⌘',p.name,String(sessions.filter(s=>s.p===p).length||''),()=>choose(p),p===project?'active':'')))
 $('count').textContent=sessions.length
 $('sessions').replaceChildren(...sessions.map(s=>row(s.alert?'!':s.done?'○':'●',s.name,s.alert?'İzin?':s.p.name,()=>focus(s),(s.alert?'warn ':'')+(s===current?'active':''))))
 Array.from($('sessions').children).forEach((b,i)=>movable(b,sessions[i]))
 const v=effective(project)
 $('details').replaceChildren(el('strong',project.name),el('small',profile(project)+' '+project.version),el('small',Object.keys(v.mcp).length+' ek MCP · '+(v.context?'Hafıza var':'Varsayılan')))
 if(project.guide)$('details').append(btn('AGENTS.md ↗',()=>openFiles(true)))
 $('launch').replaceChildren(...buttons())
 $('context').disabled=!v.context||!current||current.done
 renderTerminals()
 updateDock()
 $('empty').replaceChildren(el('h2',project.name),el('p','Bu klasörde bir terminal aç'),...['PowerShell','Codex','Antigravity'].filter(n=>config.commands[n]).map(n=>btn(n,()=>start(n),n==='PowerShell'?'accent':'')))
}
function buttons(){
 const v=effective(project)
 return ['PowerShell','Codex','Antigravity','Gemini','Ollama','ComfyUI','Orchestra','Claude',...Object.keys(v.tools)].map(name=>{
  const enabled=config.commands[name]||v.tools[name]||name==='ComfyUI'
  const b=row('›',name,enabled?name==='ComfyUI'?'↗':'+':'Yok',async()=>{
   $('box').close()
   if(name==='ComfyUI'){
    try{await desk.comfy(v.port);message('ComfyUI açıldı')}
    catch{message('ComfyUI erişilemiyor · Yerel sunucuyu başlat veya portu değiştir · '+v.port)}
   }else if(name==='Ollama'||name==='Orchestra'){
    const model=name==='Ollama'
    dialog(name,field(model?'Model adı · boş bırakırsan listele':'Orchestra supervise · görev','task',model?get('model',''):'','textarea'),
    btn('Çalıştır',()=>{
     const val=$('task').value.trim()
     if(model)save('model',val)
     return start(name,val?[model?'run':'supervise',val]:[model?'list':'--help'])
    },'accent'))
   }else await start(name,[],v.tools[name])
  })
  b.disabled=!enabled;return b
 })
}
$('new').onclick=()=>dialog('Terminal · '+project.name,...buttons(),btn('Profil ve hafıza',()=>settings()))
$('add').onclick=async()=>{
 try{const p=await desk.add();if(!p)return
 let found=config.projects.find(x=>x.id===p.id)
 if(!found)config.projects.push(p)
 choose(found||p)
 }catch(e){fail(e)}
}
$('context').onclick=()=>{
 const s=current
 if(!s||s.p!==project)return
 dialog('Terminale gönderilecek metin',field('Önizle ve düzenle','paste',effective(project).context,'textarea'),btn('Tek satır yapıştır · Enter göndermeden',()=>{
 s.term.paste($('paste').value.replace(/[\x00-\x1f\x7f-\x9f]/g,' '));$('box').close();s.term.focus()
 },'accent'))
}
async function start(name,args=[],custom){
 $('box').close()
 const p=project,id=++seq
 if(name==='Codex'){
  for(const [key,v] of Object.entries(effective(p).mcp)){
   args.push('-c','mcp_servers.'+key+'={command='+JSON.stringify(v.command)+',args='+JSON.stringify(v.args)+'}')
  }
 }
 const tile=el('div',null,'tile'),bar=el('div',null,'tools'),screen=el('div',null,'screen')
 const term=new Terminal({fontFamily:'Consolas,monospace',fontSize:14,scrollback:4000,theme:{background:'#111417',foreground:'#e1e5e7',cursor:'#8fe1bf'}})
 const fit=new FitAddon.FitAddon()
 const s={id,p,name:name+(args[0]==='run'?' '+args[1]:''),tile,term}
 s.label=btn('',()=>focus(s),'space')
 movable(s.label,s);dropOn(tile,s)
 bar.append(s.label,floatButton(s),btn('Büyüt',()=>{redock(s);focus(s);setMode(0)}),btn('Kapat',()=>remove(s)))
 tile.append(bar,screen);$('tiles').append(tile)
 sessions.push(s);current=s;render()
 term.loadAddon(fit);term.open(screen)
 screen.addEventListener('pointerdown',()=>{if(current!==s)choose(s.p,s)})
 term.onData(data=>{
  if(s.done)return
  if(s.alert&&/[\r\n\x1b]/.test(data)){s.alert=false;render()}
  desk.input(s.id,data).catch(fail)
 })
 term.onResize(({cols,rows})=>desk.resize(id,cols,rows).catch(fail))
 s.observer=new ResizeObserver(()=>{if(screen.clientWidth>80&&screen.clientHeight>50)fit.fit()})
 s.observer.observe(screen)
 try{
  await desk.start(id,p.id,name,args,custom)
  fit.fit();await desk.resize(id,term.cols,term.rows)
  if(s===current)term.focus()
  message(p.name+' · '+s.name)
 }catch(e){s.done=true;term.writeln(e.message);fail(e);render()}
}
async function remove(s,confirmed=false){
 if(!s.done&&!confirmed)return dialog('Oturumu sonlandır?',el('p',s.p.name+' / '+s.name),btn('Sonlandır',()=>{$('box').close();return remove(s,true)},'warn'))
 if(!s.done)await desk.stop(s.id)
 s.observer.disconnect();s.term.dispose();s.tile.remove()
 sessions.splice(sessions.indexOf(s),1)
 choose(project,current===s?null:current)
}
desk.output((id,data)=>{
 const s=sessions.find(x=>x.id===id)
 if(!s)return
 if(data===null){s.done=true;s.alert=false;render();return}
 s.term.write(data)
 // shortcut: prompts vary by CLI, use structured events when adapters expose them.
 if(!s.alert&&/allow once|would you like to|approve this|do you want to|izin ver|\[y\/n\]|yes, proceed/i.test(data.replace(/\x1b\[[0-9;?]*[A-Za-z]/g,''))){
  s.alert=true;message(s.p.name+' · '+s.name+' izin istiyor olabilir');render()
 }
})
