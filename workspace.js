let dragging,shiftAt=0
const sides={bottom:'Alt',right:'Sağ',left:'Sol',top:'Üst',full:'Tam ekran'}
const placement=()=>get('dock'+mode,mode===2?'bottom':'right')

// Keep each xterm mounted while moving between grid and floating views.
function renderTerminals(){
 const docked=sessions.filter(s=>!s.floating)
 const active=docked.includes(current)?current:docked.find(s=>s.p===project&&!s.tile.hidden)||docked.find(s=>s.p===project)
 let visible=mode===1?docked:[active].filter(Boolean)
 if(mode===4){
  const pair=docked.filter(s=>!s.tile.hidden)
  visible=pair.length===2&&pair.includes(active)?pair:[...visible,...docked.filter(s=>s!==active)].slice(0,2)
 }
 for(const [index,s] of sessions.entries()){
  s.tile.style.order=index
  s.tile.hidden=!s.floating&&!visible.includes(s)
  s.tile.classList.toggle('selected',s===current)
  s.label.textContent='⠿  '+s.p.name+'  /  '+s.name+(s.alert?'  · İzin bekliyor?':s.done?'  · Kapandı':'')
  s.label.classList.toggle('warn',s.alert)
 }
 $('tiles').style.gridTemplateColumns=mode===1&&visible.length>1?'repeat(2,minmax(0,1fr))':''
 pairSplit.hidden=mode!==4||visible.length!==2
 $('tiles').classList.toggle('pair',!pairSplit.hidden)
 if(mode===4&&visible.length===1)$('tiles').style.gridTemplateColumns='1fr'
 $('empty').hidden=!!visible.length
}
const clamp=(n,min,max)=>Math.max(min,Math.min(n,max))
let topWindow=10
function fitFloat(s,x,y,width,height){
 const w=clamp(width,320,innerWidth-12),h=clamp(height,160,innerHeight-95)
 Object.assign(s.tile.style,{width:w+'px',height:h+'px',left:clamp(x,4,innerWidth-w-4)+'px',top:clamp(y,55,innerHeight-h-32)+'px'})
}
function rememberFloat(s){
 const {left,top,width,height}=s.tile.getBoundingClientRect()
 save('window:'+s.p.id+':'+s.name,[left,top,width,height])
}
function redock(s){
 if(!s.floating)return
 rememberFloat(s)
 s.floating=false
 s.tile.classList.remove('floating')
 s.tile.removeAttribute('style')
 s.detach.textContent='Ayır'
 s.detach.title='Pencere içinde yüzdür · Alt+Shift+F12'
}
function toggleFloat(s){
 if(s.floating)redock(s)
 else{
  const n=sessions.filter(x=>x.floating).length
  s.floating=true;s.tile.hidden=false
  s.tile.classList.add('floating')
  s.detach.textContent='Yerleştir'
  s.detach.title='Terminal alanına geri taşı · Alt+Shift+F12'
  const rect=get('window:'+s.p.id+':'+s.name,[innerWidth*.25,innerHeight*.18,innerWidth*.52,innerHeight*.48])
  fitFloat(s,rect[0]+n*20,rect[1]+n*20,rect[2],rect[3])
  s.tile.style.zIndex=++topWindow
 }
 focus(s)
}
function floatButton(s){
 s.detach=btn('Ayır',()=>toggleFloat(s),'detach')
 s.detach.title='Pencere içinde yüzdür · Alt+Shift+F12'
 const grip=btn('✥',()=>s.term.focus(),'grip')
 grip.title='Sürükle veya oklarla taşı · Shift + oklarla boyutlandır · Çift tıkla yerleştir'
 grip.setAttribute('aria-label',grip.title)
 let origin
 grip.onpointerdown=e=>{
  if(e.button!==0)return
  grip.setPointerCapture(e.pointerId)
  origin={x:e.clientX-s.tile.offsetLeft,y:e.clientY-s.tile.offsetTop}
 }
 grip.onpointermove=e=>{
  if(grip.hasPointerCapture(e.pointerId))fitFloat(s,e.clientX-origin.x,e.clientY-origin.y,s.tile.offsetWidth,s.tile.offsetHeight)
 }
 grip.onpointerup=()=>rememberFloat(s)
 grip.ondblclick=()=>toggleFloat(s)
 grip.onkeydown=e=>{
  if(!e.key.startsWith('Arrow'))return
  e.preventDefault()
  const dx=e.key==='ArrowLeft'?-16:e.key==='ArrowRight'?16:0
  const dy=e.key==='ArrowUp'?-16:e.key==='ArrowDown'?16:0
  const {left,top,width,height}=s.tile.getBoundingClientRect()
  if(e.shiftKey)fitFloat(s,left,top,width+dx,height+dy)
  else fitFloat(s,left+dx,top+dy,width,height)
  rememberFloat(s)
 }
 const raise=()=>{if(s.floating)s.tile.style.zIndex=++topWindow}
 s.tile.addEventListener('pointerdown',raise)
 s.tile.addEventListener('focusin',raise)
 const actions=document.createDocumentFragment()
 actions.append(grip,s.detach)
 return actions
}
window.addEventListener('resize',()=>{
 for(const s of sessions)if(s.floating)fitFloat(s,s.tile.offsetLeft,s.tile.offsetTop,s.tile.offsetWidth,s.tile.offsetHeight)
})
for(const [id,dir,prop,base] of [['projectResize',1,'--tree',215],['inspectorResize',-1,'--inspector',231]]){
 const rail=$(id)
 function resize(value){
  const n=clamp(Math.round(value),160,420)
  save(prop,n)
  document.body.style.setProperty(prop,n+'px')
  rail.setAttribute('aria-valuenow',n)
 }
 rail.setAttribute('aria-valuemin',160);rail.setAttribute('aria-valuemax',420)
 rail.setAttribute('aria-valuenow',base)
 if(get(prop,0))resize(get(prop))
 rail.onpointerdown=e=>rail.setPointerCapture(e.pointerId)
 rail.onpointermove=e=>{
  if(rail.hasPointerCapture(e.pointerId))resize(dir===1?e.clientX:innerWidth-e.clientX)
 }
 rail.onkeydown=e=>{
  if(!['ArrowLeft','ArrowRight'].includes(e.key))return
  e.preventDefault()
  resize(get(prop,base)+dir*(e.key==='ArrowLeft'?-16:16))
 }
 rail.ondblclick=()=>resize(base)
}
function sizePair(x){
 const pct=Math.round(Math.max(22,Math.min(78,x)))
 save('pairRatio',pct)
 pairSplit.setAttribute('aria-valuenow',pct)
 $('area').style.setProperty('--pair',pct+'%')
}
const pairSplit=$('pairSplit')
pairSplit.onpointerdown=e=>pairSplit.setPointerCapture(e.pointerId)
pairSplit.onpointermove=e=>{
 if(!pairSplit.hasPointerCapture(e.pointerId))return
 const r=$('tiles').getBoundingClientRect()
 sizePair(get('stacked',false)?100*(e.clientY-r.top)/r.height:100*(e.clientX-r.left)/r.width)
}
pairSplit.onkeydown=e=>{
 if(!e.key.startsWith('Arrow'))return
 e.preventDefault()
 sizePair(get('pairRatio',50)+(['ArrowLeft','ArrowUp'].includes(e.key)?-5:5))
}
pairSplit.ondblclick=()=>sizePair(50)
function updateDock(){
 const stacked=get('stacked',false)
 pairSplit.setAttribute('aria-valuenow',get('pairRatio',50))
 $('area').classList.toggle('stacked',stacked)
 pairSplit.ariaOrientation=stacked?'horizontal':'vertical'
 $('area').style.setProperty('--pair',get('pairRatio',50)+'%')
 if(!pairSplit.hidden){
  const box=$('tiles')
  pairSplit.style.left=box.offsetLeft+'px'
  pairSplit.style.top=box.offsetTop+'px'
  pairSplit.style.width=box.clientWidth+'px'
  pairSplit.style.height=box.clientHeight+'px'
 }
 const side=placement()
 $('area').dataset.side=side
 $('area').style.setProperty('--ratio',get('ratio'+side,55)+'%')
 $('splitter').setAttribute('aria-valuenow',get('ratio'+side,55))
 $('splitter').ariaOrientation=['left','right'].includes(side)?'vertical':'horizontal'
 $('dock').textContent='Yerleşim ▾'
}
new ResizeObserver(updateDock).observe($('tiles'))
function dock(side){
 if(current?.floating){redock(current);render()}
 if(side==='full'){$('reader').hidden=true;readSeq++;current?.term.focus();return}
 save('dock'+mode,side);updateDock()
 if($('reader').hidden)openFiles()
}
$('dock').onclick=()=>{
 const choices=Object.entries(sides).map(([key,name])=>btn('Terminal · '+name,()=>{
  $('box').close();dock(key)
 },key===placement()?'active':''))
 if(mode===4)choices.push(btn(get('stacked',false)?'İki terminali yan yana diz':'İki terminali üst üste diz',()=>{
 save('stacked',!get('stacked',false));updateDock();$('box').close()
 }))
 if(current)choices.push(btn(current.floating?'Seçili terminali yerleştir':'Seçili terminali yüzdür',()=>{
  $('box').close();toggleFloat(current)
 }))
 choices.push(btn(document.body.classList.contains('noProjects')?'Projeleri göster':'Projeleri gizle',()=>{
  document.body.classList.toggle('noProjects');$('box').close()
 }))
 if(mode!==1&&mode!==4)choices.push(btn(document.body.classList.contains('noInspector')?'Inspector göster':'Inspector gizle',()=>{
  document.body.classList.toggle('noInspector');$('box').close()
 }))
 dialog('Terminal yerleşimi',...choices,btn('Panelleri eşitle',()=>{sizePair(50);ratio(50);$('box').close()}),btn('Düzeni sıfırla',()=>{
  for(const s of sessions)redock(s)
  for(const key of ['--tree','--inspector']){
   localStorage.removeItem(key);document.body.style.removeProperty(key)
  }
  for(const key of Object.keys(sides))localStorage.removeItem('ratio'+key)
  localStorage.removeItem('dock'+mode)
  document.body.classList.remove('noInspector','noProjects')
  save('stacked',false);sizePair(50);$('box').close();setMode(mode)
 }))
}
function ratio(value){
 const next=Math.min(78,Math.max(22,Math.round(value)))
 save('ratio'+placement(),next);updateDock()
}
$('splitter').onpointerdown=e=>$('splitter').setPointerCapture(e.pointerId)
$('splitter').onpointermove=e=>{
 if(!$('splitter').hasPointerCapture(e.pointerId))return
 const area=$('area').getBoundingClientRect(),side=placement()
 const fromStart=['top','bottom'].includes(side)?(e.clientY-area.top)/area.height:(e.clientX-area.left)/area.width
 ratio(100*(['left','top'].includes(side)?1-fromStart:fromStart))
}
$('splitter').ondblclick=()=>ratio(50)
$('splitter').onkeydown=e=>{
 if(!e.key.startsWith('Arrow'))return
 e.preventDefault()
 ratio(get('ratio'+placement(),55)+(['ArrowLeft','ArrowUp'].includes(e.key)?-5:5)*(['left','top'].includes(placement())?-1:1))
}
function movable(b,s){
 b.draggable=true
 b.title=s.p.name+' / '+s.name+' · Sürükle veya Alt + ← →'
 b.ondragstart=e=>{
  dragging=s;e.dataTransfer.setData('text/plain',String(s.id));e.dataTransfer.effectAllowed='move'
  document.body.classList.add('moving')
 }
 b.ondragend=clearDrag
 dropOn(b,s)
}
function clearDrag(){
 dragging=null;document.body.classList.remove('moving')
 document.querySelectorAll('.over').forEach(e=>e.classList.remove('over'))
}
function swap(a,b){
 if(!a||!b||a===b)return
 const i=sessions.indexOf(a),j=sessions.indexOf(b)
 if(i<0||j<0)return
 sessions[i]=b;sessions[j]=a;render()
 message('Terminallerin yeri değişti')
}
function dropOn(target,session){
 target.ondragover=e=>{
  if(!dragging)return
  e.preventDefault();e.stopPropagation();target.classList.add('over')
 }
 target.ondragleave=()=>target.classList.remove('over')
 target.ondrop=e=>{
  if(!dragging)return
  e.preventDefault();e.stopPropagation()
  const s=dragging;clearDrag()
  if(session==='float'){if(!s.floating)toggleFloat(s)}
  else if(typeof session==='string'){focus(s);dock(session)}
  else if(s!==session){
   if(s.floating)redock(s)
   swap(s,session);focus(s)
  }
 }
}
for(const side of ['left','top','right','bottom']){
 const zone=el('div',sides[side],'zone '+side)
 $('area').append(zone);dropOn(zone,side)
}
const floatZone=el('div','Yüzdür','zone float')
$('area').append(floatZone);dropOn(floatZone,'float')
document.addEventListener('dragend',clearDrag)
function search(onlyFiles=false){
 const p=project
 const results=el('div',null,'results')
 dialog(onlyFiles?'Dosyaya git':'Her yerde ara',field('Dosya, proje veya terminal','query'),results)
 const q=$('query')
 function show(){
  const keyword=q.value.trim().toLowerCase()
  const entries=[]
  function add(label,fn){
   if(entries.length<45&&label.toLowerCase().includes(keyword))entries.push(btn(label,()=>{$('box').close();fn()}))
  }
  if(!onlyFiles){
   for(const s of sessions)add('Terminal / '+s.p.name+' / '+s.name,()=>focus(s))
   for(const x of config.projects)add('Proje / '+x.name,()=>choose(x))
  }
  for(const f of files.get(p.id)||[]){add(f,()=>openFiles(false,f));if(entries.length===45)break}
  results.replaceChildren(...entries)
  if(!entries.length)results.textContent=files.has(p.id)?'Eşleşme yok':'Taranıyor…'
 }
 q.oninput=show;q.onkeydown=e=>{if(e.key==='Enter')results.querySelector('button')?.click();if(e.key==='ArrowDown')results.querySelector('button')?.focus()}
 q.focus();show()
 if(!files.has(p.id))desk.files(p.id).then(list=>{files.set(p.id,list);show()}).catch(fail)
}
$('find').onclick=()=>search()
$('shortcuts').onclick=()=>{
 const keys=[
  ['Her yerde ara','Shift Shift'],['Dosyaya git','Ctrl + Shift + N'],
  ['Projeler','Alt + 1'],['Inspector','Alt + 2'],['Terminale geç','Alt + F12'],
  ['Terminali ayır / yerleştir','Alt + Shift + F12'],['Terminaller arasında geç','Ctrl + Tab'],
  ['Terminal sırası','Alt + ← →'],['Kod bulguları','F2 · Shift + F2'],
  ['Dosyayı kaydet','Ctrl + S'],['Kod tamamlama','Ctrl + Boşluk'],['Tanıma git','Ctrl + B'],
  ['Kullanımları bul','Alt + F7'],['Yerel yeniden adlandırma','Shift + F6']
 ]
 dialog('Klavye kısayolları',...keys.map(([label,key])=>{
  const item=el('div',label,'keyline')
  item.append(el('kbd',key));return item
 }),el('p','Terminal başlığını kenara sürükle. Yüzen paneli ✥ ile taşı, köşesinden boyutlandır.'))
}
document.addEventListener('keydown',e=>{
 if($('box').open||!project)return
 const k=e.key.toLowerCase()
 if(k==='shift'&&!e.repeat&&!e.altKey&&!e.ctrlKey&&!e.metaKey){
  const now=Date.now()
  if(now-shiftAt<370){shiftAt=0;search()}
  else shiftAt=now
  return
 }
 shiftAt=0
 if(k==='f1')$('shortcuts').click()
 else if(e.altKey&&k==='1')document.body.classList.toggle('noProjects')
 else if(e.altKey&&k==='2'&&mode!==1&&mode!==4)document.body.classList.toggle('noInspector')
 else if(e.altKey&&e.shiftKey&&k==='f12'&&current)toggleFloat(current)
 else if(e.altKey&&k==='f12'){if(current)current.term.focus();else $('new').click()}
 else if(e.ctrlKey&&e.shiftKey&&k==='n')search(true)
 else if(e.ctrlKey&&k==='tab'&&sessions.length)focus(sessions[(sessions.indexOf(current)+(e.shiftKey?-1:1)+sessions.length)%sessions.length])
 else if(e.altKey&&current&&['arrowleft','arrowright'].includes(k))swap(current,sessions[sessions.indexOf(current)+(k==='arrowleft'?-1:1)])
 else if(k==='f2'&&!$('checks').hidden){if($('issues').children.length)goIssue(issueIndex+(e.shiftKey?-1:1));else $('analyze').click()}
 else return
 e.preventDefault();e.stopImmediatePropagation()
},true)

desk.init().then(c=>{
 config=c
 project=c.projects.find(p=>p.id===get('project',''))||c.projects.find(p=>p.name==='TrafficYarn')||c.projects[0]
 const empty=el('div',null,'empty');empty.id='empty';$('tiles').append(empty)
 setMode(mode)
}).catch(fail)



