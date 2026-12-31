// Keep each project's unsaved buffers in memory while switching terminals.
const editorTabs=new Map(),lastFile=new Map()
let documentTab,checkId=0,issueIndex=-1,readId=0
window.editorDirty=()=>[...editorTabs.values()].some(tab=>tab.dirty||tab.saving)
const tabBar=el('div',null,'editor-tabs'),pane=el('div',null,'code-pane')
const codeInput=el('textarea'),gutter=el('pre'),source=$('source')
const saveFile=btn('Kaydet',saveCurrent)
saveFile.id='saveFile';saveFile.title='Kaydet · Ctrl+S'
$('hide').before(saveFile)
$('reader').querySelector('.tools').after(tabBar)
source.before(pane)
codeInput.id='codeInput';codeInput.wrap='off';codeInput.spellcheck=false
codeInput.setAttribute('aria-label','Kaynak kodu')
gutter.className='gutter';gutter.setAttribute('aria-hidden','true')
source.tabIndex=-1;source.setAttribute('aria-hidden','true')
pane.append(gutter,source,codeInput)
const tools=btn('Kod araçları',()=>dialog('Roslyn',...[
 ['Tamamla · Ctrl+Boşluk','complete'],['Tanıma git · Ctrl+B','definition'],
 ['Kullanımları bul · Alt+F7','references'],['Yerel değişkeni yeniden adlandır · Shift+F6','rename']
].map(([label,op])=>btn(label,()=>{$('box').close();action(op)}))))
$('analyze').after(tools)
$('analyze').onclick=()=>action('diagnostics')
$('code').onclick=()=>openFiles()
$('hide').onclick=()=>{$('reader').hidden=true;readSeq++;resetCheck()}
const filename=file=>file.split(/[\\/]/).pop()
const tabKey=(id,file)=>id+'\n'+file
const lf=s=>s.replace(/\r\n?/g,'\n')
function resetCheck(){
 checkId++;issueIndex=-1
 $('checks').hidden=true;$('analyze').disabled=false
 $('issues').replaceChildren();$('result').textContent=''
}
function drawTabs(){
 tabBar.replaceChildren()
 saveFile.disabled=!documentTab?.dirty||!!documentTab.saving
 for(const [key,tab] of editorTabs){
  if(tab.id!==project.id)continue
  const item=el('div',null,tab===documentTab?'active':'')
  const open=btn((tab.dirty?'● ':'')+filename(tab.file),()=>openFiles(false,tab.file))
  open.title=tab.file
  const close=btn('×',()=>{
   if(tab.saving)return
   function discard(){
    editorTabs.delete(key)
    if(tab!==documentTab){drawTabs();return}
    const next=[...editorTabs.values()].reverse().find(t=>t.id===tab.id)
    lastFile.delete(tab.id)
    if(next)openFiles(false,next.file)
    else{$('hide').click();documentTab=null;drawTabs()}
   }
   if(!tab.dirty)return discard()
   dialog('Kaydedilmemiş değişiklikler',el('p',tab.file),
    btn('Düzenlemeye dön',()=>$('box').close()),
    btn('Değişiklikleri sil ve kapat',()=>{$('box').close();discard()},'warn'))
  })
  close.setAttribute('aria-label',filename(tab.file)+' sekmesini kapat')
  item.append(open,close);tabBar.append(item)
 }
}
async function saveCurrent(){
 const tab=documentTab
 if(!tab?.dirty||tab.saving||tab.id!==project.id)return
 const buffer=tab.buffer
 const body=tab.original.includes('\r\n')?buffer.replaceAll('\n','\r\n'):buffer
 tab.saving=true;drawTabs()
 try{
  await desk.save(tab.id,tab.file,tab.original,body)
  tab.original=body;tab.dirty=tab.buffer!==buffer
  message(filename(tab.file)+' kaydedildi')
 }catch(e){
  dialog('Dosya kaydedilemedi',el('p',e.message),el('p','Düzenlediğin metin sekmede korundu. Dış değişiklikleri kontrol et.'))
 }finally{tab.saving=false;drawTabs()}
}
function syncScroll(){
 source.scrollTop=gutter.scrollTop=codeInput.scrollTop
 source.scrollLeft=codeInput.scrollLeft
}
function paint(){
 const body=codeInput.value
 const safe=body.replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;')
 source.innerHTML=safe.replace(/\/\/[^\n]*|"(?:\\.|[^"\\\n])*"|\b(public|using|class|namespace|private|new|readonly|static|void|return|if|else|var|const|function|bool|int|string|float|enum|interface|async|await|let|export|import|this|true|false)\b/g,m=>m.startsWith('//')?'<em>'+m+'</em>':m.startsWith('"')?'<i>'+m+'</i>':'<b>'+m+'</b>')+'\n'
 gutter.textContent=body.split('\n').map((_,i)=>i+1).join('\n')+'\n'
 syncScroll()
}
function rememberPosition(){
 if(documentTab)Object.assign(documentTab,{top:codeInput.scrollTop,left:codeInput.scrollLeft,cursor:codeInput.selectionStart})
}
codeInput.onscroll=syncScroll
codeInput.oninput=()=>{
 if(!documentTab)return
 const wasDirty=documentTab.dirty
 documentTab.buffer=codeInput.value
 documentTab.dirty=documentTab.buffer!==lf(documentTab.original)
 if(wasDirty!==documentTab.dirty)drawTabs()
 resetCheck();$('checks').hidden=!documentTab.file.endsWith('.cs')
 paint()
}
function showNotice(text){
 rememberPosition();documentTab=null;resetCheck();drawTabs()
 codeInput.hidden=true;gutter.textContent='';source.textContent=text;source.scrollTop=source.scrollLeft=0
}
async function openFiles(guide=false,selected=''){
 const p=project,token=++readSeq
 $('reader').hidden=false
 showNotice('Dosyalar taranıyor…')
 $('filter').value='';$('files').replaceChildren()
 try{
  if(!files.has(p.id))files.set(p.id,await desk.files(p.id))
  if(token!==readSeq||project!==p)return
  const list=files.get(p.id).slice()
  const desired=guide?'AGENTS.md':selected||lastFile.get(p.id)||list[0]
  if(p.guide)list.unshift('AGENTS.md')
  function filter(wanted){
   const q=$('filter').value.toLowerCase()
   const rows=list.filter(f=>f.toLowerCase().includes(q)).slice(0,400)
   if(wanted&&list.includes(wanted)&&!rows.includes(wanted))rows.unshift(wanted)
   $('files').replaceChildren(...rows.map(f=>new Option(filename(f),f)))
   if(wanted&&rows.includes(wanted))$('files').value=wanted
   return read()
  }
  async function read(){
   const file=$('files').value,key=tabKey(p.id,file),request=++readId
   if(!file)return showNotice('Dosya bulunamadı · Aramayı değiştir')
   showNotice('Okunuyor…')
   $('files').title=file
   try{
    let tab=editorTabs.get(key)
    if(!tab?.dirty&&!tab?.saving){
     const original=await desk.read(p.id,file)
     if(token!==readSeq||request!==readId||project!==p)return
     tab={...tab,id:p.id,file,original,buffer:lf(original),dirty:false}
    }
    documentTab=tab
    editorTabs.set(key,tab);lastFile.set(p.id,file)
    codeInput.hidden=false;codeInput.value=tab.buffer
    codeInput.readOnly=file==='AGENTS.md'
    codeInput.setSelectionRange(tab.cursor||0,tab.cursor||0)
    paint()
    codeInput.scrollTop=tab.top||0;codeInput.scrollLeft=tab.left||0;syncScroll()
    drawTabs()
    tabBar.querySelector('.active')?.scrollIntoView({block:'nearest',inline:'nearest'})
    $('checks').hidden=!file.endsWith('.cs')
   }catch(e){if(token===readSeq&&request===readId)showNotice(e.message)}
  }
  $('files').onchange=read;$('filter').oninput=()=>filter()
  await filter(desired)
 }catch(e){if(token===readSeq)showNotice(e.message)}
}
function jump(loc){
 const offset=codeInput.value.split('\n').slice(0,loc.line-1).reduce((n,line)=>n+line.length+1,0)+loc.column-1
 codeInput.focus();codeInput.setSelectionRange(offset,offset+(loc.length||1))
 codeInput.scrollTop=(loc.line-1)*22-codeInput.clientHeight/2
 codeInput.scrollLeft=Math.max(0,(loc.column-1)*8-codeInput.clientWidth/2)
}
function goIssue(index){
 const rows=$('issues').children
 if(!rows.length)return
 issueIndex=(index+rows.length)%rows.length
 rows[issueIndex].scrollIntoView({block:'nearest'});jump(rows[issueIndex].locationData)
}
function insert(start,end,text){
 codeInput.focus();codeInput.setSelectionRange(start,end)
 if(!document.execCommand('insertText',false,text)){
  codeInput.setRangeText(text,start,end,'end');codeInput.oninput()
 }
}
async function action(op,newName,offset=codeInput.selectionStart){
 const tab=documentTab
 if(!tab?.file.endsWith('.cs')||project.id!==tab.id)return
 if(op==='rename'&&!newName){
  dialog('Yerel değişkeni yeniden adlandır',field('Yeni ad','renameTo'),
   btn('Önizle',()=>{
    const name=$('renameTo').value.trim()
    if(name){$('box').close();action(op,name,offset)}
   },'accent'))
  $('renameTo').focus();return
 }
 resetCheck();$('checks').hidden=false
 const token=checkId
 const valid=()=>token===checkId&&tab===documentTab&&project.id===tab.id
 $('result').textContent='Roslyn çalışıyor…';$('analyze').disabled=true
 try{
  const r=await desk.check(tab.id,tab.file,tab.buffer,op,offset,newName)
  if(!valid())return
  if(r.error){$('result').textContent=r.error;return}
  if(op==='diagnostics'){
   $('result').textContent=(r.semantic?r.project:'Yalnız sözdizimi')+(r.missing?' · '+r.missing+' eksik girdi':'')+' · '+r.issues.length+' bulgu'
   r.issues.forEach((issue,i)=>{
    const b=btn(issue.line+':'+issue.column+'  '+issue.id+'  '+issue.message,()=>goIssue(i),issue.severity)
    b.locationData=issue;$('issues').append(b)
   })
   return
  }
  $('result').textContent=''
  if(op==='complete'){
   if(!r.items.length){$('result').textContent='Öneri yok';return}
   const list=el('div',null,'results')
   for(const item of r.items)list.append(btn(item,()=>{$('box').close();if(valid())insert(r.start,offset,item)}))
   list.onkeydown=e=>{
    if(e.key==='ArrowDown')e.target.nextElementSibling?.focus()
    else if(e.key==='ArrowUp')e.target.previousElementSibling?.focus()
    else return
    e.preventDefault()
   }
   dialog('Tamamla',list);list.firstChild.focus();return
  }
  if(!r.locations.length){$('result').textContent='Bu derlemede kaynak bulunamadı';return}
  const panel=el('div',null,'results')
  if(op==='rename'){
   for(const loc of r.locations)panel.append(el('p',loc.line+'  '+loc.text))
   dialog(r.oldName+' → '+newName,el('p',r.locations.length+' değişiklik · Kaydetmeden önce inceleyebilirsin.'),panel,
    btn('Sekmeye uygula',()=>{$('box').close();if(valid())insert(0,tab.buffer.length,r.buffer)},'accent'))
   return
  }
  async function navigate(loc){
   if(!valid())return
   if(tab.file!==loc.file)await openFiles(false,loc.file)
   if(documentTab?.id===tab.id&&documentTab.file===loc.file)jump(loc)
   else message('Dosya proje kaynak listesinde yok · '+loc.file)
  }
  if(op==='definition'&&r.locations.length===1)return navigate(r.locations[0])
  for(const loc of r.locations)panel.append(btn(loc.file+':'+loc.line+'  '+loc.text,()=>{$('box').close();return navigate(loc)}))
  dialog((op==='definition'?'Tanımlar':'Kullanımlar ve tanım')+' · '+r.locations.length,panel)
 }catch(e){if(valid())$('result').textContent=e.message}
 finally{if(valid())$('analyze').disabled=false}
}
codeInput.onkeydown=e=>{
 if(e.ctrlKey&&e.key.toLowerCase()==='s'){e.preventDefault();saveCurrent();return}
 if($('checks').hidden)return
 const op=e.ctrlKey&&e.code==='Space'?'complete':e.ctrlKey&&e.key.toLowerCase()==='b'?'definition':
  e.altKey&&e.key==='F7'?'references':e.shiftKey&&e.key==='F6'?'rename':null
 if(op){e.preventDefault();action(op)}
}
