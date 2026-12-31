const fs=require('node:fs')
const {execFileSync}=require('node:child_process')
const assert=require('node:assert/strict')
const dir=fs.mkdtempSync('.local/roslyn-')
const runtime=execFileSync('dotnet',['--list-runtimes'],{encoding:'utf8'}).split(/\r?\n/).filter(s=>s.startsWith('Microsoft.NETCore.App ')).pop().match(/App (\S+) \[(.+)\]/)
const lib=runtime[2]+'\\'+runtime[1]+'\\System.Private.CoreLib.dll'
const file=dir+'/Probe.cs'
function request(buffer,op,offset,newName){
 return JSON.parse(execFileSync('dotnet',['.local/check/Check.dll',dir,'Probe.cs','--stdin'],{
  input:JSON.stringify({buffer,op,offset,newName}),encoding:'utf8'
 }))
}
function check(){return JSON.parse(execFileSync('dotnet',['.local/check/Check.dll',dir,'Probe.cs'],{encoding:'utf8'}).trim())}
try {
 fs.writeFileSync(file,'public class Probe { public int Count = ; }')
 const syntax=check()
 assert.equal(syntax.semantic,false)
 assert(syntax.issues.some(x=>x.id==='CS1525'))
 fs.writeFileSync(dir+'/Other.cs','class Other { public int Length; public static int Get(Probe p) => p.Count; }')
 fs.writeFileSync(dir+'/Probe.csproj','<Project><ItemGroup><Compile Include="Probe.cs"/><Compile Include="Other.cs"/><Reference><HintPath>'+lib+'</HintPath></Reference></ItemGroup></Project>')
 fs.writeFileSync(file,'public class Probe {\n public int Count = "bad";\n}')
 const report=check()
 assert(report.semantic)
 assert(report.issues.some(x=>x.line===2&&x.id==='CS0029'))
 fs.writeFileSync(file,'public class Probe { public int Count = 123; }')
 assert.deepEqual(check().issues,[])
 const buffer='public class Probe { public int Count; int Get(Other p){ int value = p.Length; return value; } }'
 const at=buffer.indexOf('value')
 assert(request(buffer,'complete',buffer.indexOf('Length')+2).items.includes('Length'))
 assert.equal(request(buffer,'definition',buffer.indexOf('Length')).locations[0].file,'Other.cs')
 assert.equal(request(buffer,'references',buffer.indexOf('Count')).locations.length,2)
 assert.equal(request(buffer,'rename',at,'total').buffer,buffer.replaceAll('value','total'))
 assert(request(buffer,'rename',at,'p').error)
 assert(request(buffer,'rename',at,'public').error)
 assert(request(buffer,'rename',buffer.indexOf('Count'),'score').error)
 assert(request('class Probe { public int Count = ; }','diagnostics').issues.some(x=>x.id==='CS1525'))
 assert.equal(fs.readFileSync(file,'utf8'),'public class Probe { public int Count = 123; }')
 console.log('Roslyn CS1525, CS0029 and valid file OK')
} finally {
 fs.rmSync(dir+'/Other.cs',{force:true});fs.rmSync(file,{force:true});fs.rmSync(dir+'/Probe.csproj',{force:true});fs.rmdirSync(dir)
}
