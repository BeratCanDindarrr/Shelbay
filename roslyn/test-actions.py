"""Run from project root after building Check.dll."""
from pathlib import Path
import json, subprocess, tempfile, sys
dll = Path(sys.argv[1] if len(sys.argv)>1 else '.local/check/Check.dll').resolve()
with tempfile.TemporaryDirectory(dir='.local') as tmp:
    root = Path(tmp).resolve()
    source = root/'Board.cs'
    source.write_text('class Original {}')
    (root/'Unity.cs').write_text('''
namespace UnityEngine {
 public class Object {}
 public class Component : Object {}
 public class Transform : Component { public Vector3 position; public Vector3 localPosition; }
 public struct Vector3 {
   public float x, y, z;
   public Vector3(float x, float y) : this(x,y,0) {}
   public Vector3(float x, float y, float z) { this.x=x; this.y=y; this.z=z; }
 }
 public struct Vector2 {}
 public abstract class VectorBase {}
 public class VectorClosed { private VectorClosed() {} }
 namespace UI { public class Button : Component {} public class Example {} }
 public class MonoBehaviour : Object { public Transform transform => default; public T GetComponent<T>() => default; public GameObject gameObject => default; }
 public class GameObject : Object {
   [System.Obsolete] public string animation;
   public static GameObject Find(string name) => default;
   public T GetComponent<T>() => default;
   public Object GetComponent(string name) => default;
   public string tag => "Hero";
   public bool CompareTag(string value) => false;
   public void Act(int number, string value) {}
 }
 public class SerializeField : System.Attribute {}
 namespace Serialization {
   public class FormerlySerializedAsAttribute : System.Attribute {
      public FormerlySerializedAsAttribute(string name) {}
   }
 }
}''')
    runtime = [r for r in subprocess.check_output(['dotnet','--list-runtimes'],text=True).splitlines() if r.startswith('Microsoft.NETCore.App 11.')][-1]
    lib = Path(runtime.split('[')[1].rstrip(']'))/runtime.split()[1]/'System.Private.CoreLib.dll'
    (root/'Board.csproj').write_text(f'<Project><ItemGroup><Compile Include="Unity.cs"/><Compile Include="Board.cs"/><Reference><HintPath>{lib}</HintPath></Reference></ItemGroup></Project>')
    board = '''using UnityEngine;
using System;
class Board : MonoBehaviour {
 [SerializeField] private GameObject hero;
 void FixedUpdate() {}
 void Update(){ GetComponent<GameObject>(); }
 void Run(GameObject other) {
   if (hero.tag == "Hero") hero.Act(1, "hi");
   hero?.Act(2,"a");
   var player = hero ?? other;
 }
}
'''
    with subprocess.Popen(['dotnet',dll,'--server'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,encoding='utf8') as proc:
        def run(op, key='', text=board, offset=None):
            req = dict(op=op,buffer=text,offset=text.index(key) if offset is None else offset,newName='avatar')
            print(json.dumps(dict(root=str(root),file=source.name,request=req)),file=proc.stdin,flush=True)
            result = json.loads(proc.stdout.readline())
            assert 'result' in result and not result['result'].get('error'),result
            return result['result']
        def expect(key, val, text=board):
            result = run('fixes',key,text)
            assert any(val==x['replacement'] for x in result['locations']),result
        def complete(expr, template=board.replace('var player = hero ?? other;', '/*😀*/ MARK;')):
            text = template.replace('MARK',expr)
            offset = len(text[:text.index('|')].encode('utf-16-le'))//2
            response = run('complete',text=text.replace('|',''),offset=offset)
            assert len(response['items'])==len(response['details'])
            assert response['start']<=offset<=response['end']
            return response
        assert complete('unknownReceiver.po|')['unresolved']
        assert 'unresolved' not in complete('hero.po|')
        assert not complete('// transform.po|')['unresolved']
        assert complete('transform.po|')['items']==['position']
        assert complete('transform?.localP|')['items']==['localPosition']
        assert complete('transform.position.|')['items'][:3]==['x','y','z']
        for expr in ('transform.position = new |','Vector3 target = new ve|','transform.position = new vector3|'):
            response=complete(expr)
            assert response['items'][0]=='Vector3' and response['snippets']['Vector3']=='Vector3($0)',response
            assert 'float z' in response['details'][0]
        assert complete('new vec|')['items']==['Vector2','Vector3']
        assert complete('new vector3|()')['snippets']['Vector3']=='Vector3'
        assert complete('new UnityEngine.vec|')['snippets']['Vector3']=='Vector3($0)'
        assert complete('new exam|')['snippets']['Example']=='UnityEngine.UI.Example($0)'
        assert complete('butt|')['snippets']['Button']=='UnityEngine.UI.Button'
        assert complete('new vector3|','class A { void M(){ MARK; } }')['snippets']['Vector3']=='UnityEngine.Vector3($0)'
        assert not complete('new transform|')['items']
        assert complete('GetComponent<but|>()')['snippets']['Button']=='UnityEngine.UI.Button'
        assert complete('gameObject.AddComponent<tran|')['items']==['Transform']
        assert not complete('GetComponent<vector|>()')['items']
        params=run('parameters','42',board.replace('var player = hero ?? other;', 'var point = new Vector3(1,42);'))
        labels=[v['text'] for v in params['locations']]
        assert any('float z' in s for s in labels) and any('float y)' in s for s in labels),labels
        instance = complete('gameObject.|')
        assert 'GetComponent' in instance['items'] and 'Find' not in instance['items'] and 'animation' not in instance['items'],instance
        label=instance['details'][instance['items'].index('GetComponent')]
        assert '(+1)' in label and 'GetComponent' in label
        assert 'GetComponent' in complete('GetComp|')['items']
        assert 'GetComponent' in complete('hero?.getco|')['items']
        assert complete('GameObject.|')['items'].count('Find')==1
        assert 'GetComponent' not in complete('GameObject.|')['items']
        mid=complete('hero.ge|tComp')
        assert mid['end']-mid['start']==7 and mid['items'][0]=='GetComponent',mid
        short=complete('get.|')
        assert short['items']==['GetComponent'] and short['end']-short['start']==4,short
        for expr in ('// GetComp|','/* GetComp| */','"GetComp|"','$"GetComp|"','unknownReceiver.|'):
            assert not complete(expr)['items'],expr
        assert not complete('Aw|').get('snippets')
        callbacks=board.replace(' void FixedUpdate() {}',' MARK\n void FixedUpdate() {}')
        assert '$0' in complete('Aw|',callbacks)['snippets']['Awake']
        assert 'Update' not in complete('Upd|',callbacks)['snippets']
        assert not complete('Aw|',callbacks.replace(': MonoBehaviour','')).get('snippets')
        assert {'NTU01','NTU02','NTU03','NTU04'} <= {i['id'] for i in run('diagnostics')['issues']}
        assert 'FormerlySerializedAsAttribute("hero")' in run('rename','hero')['buffer']
        assert len(run('selection','hero')['spans'])>2
        assert any('Update' in x['text'] for x in run('structure')['locations'])
        assert 'int' in run('parameters','1,')['locations'][0]['text']
        assert 'class Board' in run('format')['locations'][0]['replacement']
        assert any(i['id']=='CS8019' for i in run('diagnostics')['issues'])
        expect('hero.Act',';',board.replace('hero.Act(1, "hi");','hero.Act(1, "hi")'))
        expect('hreo','hero',board.replace('hero.tag','hreo.tag'))
        expect('hero.act','Act',board.replace('hero.Act','hero.act'))
        expect('FixedUpdate','')
        expect('using System','')
        expect('hero.tag','hero.CompareTag("Hero")')
        expect('hero?.','{ if (hero != null) { hero.Act(2,"a"); } }')
        expect('hero ??','(hero != null ? hero : other)')
        expect('List','using System.Collections.Generic;\n','class A { List<int> x; }')
        expect('GameObject','using UnityEngine;\n','class A { GameObject x; }')
        assert not run('fixes','FixedUpdate',board.replace('FixedUpdate() {}','FixedUpdate() { /* keep */ }'))['locations']
        assert source.read_text()=='class Original {}'
        proc.stdin.close()
print('Roslyn actions OK')
