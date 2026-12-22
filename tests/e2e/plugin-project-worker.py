"""Launch the real project script through GPUI, with a private CLI registry and node."""
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading
import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile

cli, desktop, tests, runtime = [Path(item).resolve(strict=True) for item in sys.argv[1:]]
example = Path(__file__).resolve().parents[2] / 'examples/work-plugin-project-watch'
class Provider(BaseHTTPRequestHandler):
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        assert data['stream'] and data['max_completion_tokens'] == 32 and not data.get('tools')
        assert data['messages'] == [{'role':'user','content':'worker model fixture'}]
        self.server.calls += 1
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        frame = {'choices':[{'delta':{'content':'test answer','reasoning_content':'not public'}}],
                 'usage':{'prompt_tokens':4,'completion_tokens':2}}
        self.wfile.write(f'data: {json.dumps(frame)}\n\ndata: [DONE]\n\n'.encode())

with tempfile.TemporaryDirectory() as temp, ThreadingHTTPServer(('127.0.0.1', 0), Provider) as provider:
    provider.calls = 0
    threading.Thread(target=provider.serve_forever, daemon=True).start()
    tools = os.environ.get('SESSION_TOOLS_EXPECTED','0')
    root = Path(temp).resolve()
    agent = root / 'agent'
    agent.mkdir()
    (agent / 'models.json').write_text(json.dumps({'providers': {'fixture': {
        'api':'openai-completions', 'baseUrl':f'http://127.0.0.1:{provider.server_port}/v1', 'apiKey':'offline-fixture',
        'models':[{'id':'fixture','name':'fixture'}]}}}))
    (agent / 'settings.json').write_text(json.dumps({'defaultProvider':'fixture','defaultModel':'fixture'}))
    env = dict(PATH=os.environ['PATH'], HOME=str(root), TMPDIR=str(root), USERPROFILE=str(root),
               PARA_PI_CONFIG_DIR=str(root / 'config'), PARA_PI_DATA_DIR=str(root / 'node'),
               RPI_CODING_AGENT_DIR=str(agent), WORKER_DESKTOP=str(desktop), PROJECT_FIXTURE_RPI=str(runtime), SESSION_TOOLS_EXPECTED=tools)
    def install(path, manifest):
        args = [cli, 'install', path]
        for permission in manifest['background']['permissions']:
            args.extend(['--grant-background', permission])
        subprocess.run(args, check=True, cwd=root, env=env)
    first = root / 'example.tar'
    subprocess.run([sys.executable, example / 'build.py', first], check=True)
    manifest = json.loads((example / 'plugin.json').read_text())
    install(first, manifest)
    manifest['version'] = '1.1.0'
    manifest['limits']['directTools'] = ['read']
    manifest['limits']['models'] = [{'provider':'fixture','id':'fixture'}]
    manifest['background']['permissions'].extend('background.host.' + action for action in ['tools.call','tools.list','tools.status','models.list','models.stream','models.read','models.cancel'])
    manifest['background']['permissions'].extend(['background.host.sessions.create', 'background.host.sessions.observe',
                                                    'background.host.sessions.release', 'background.host.sessions.resources',
                                                    'background.host.sessions.acquire', 'background.host.sessions.releaseControl'])
    script = b'''work.on('activate', async ctx => {
      const [initial, file] = await Promise.all([ctx.state.get({key:'counter'}),ctx.files.read({path:'README.md'})])
      if (file.content !== 'fixture') throw new Error('wrong project')
      for (const denied of [()=>ctx.files.read({path:'private.txt'}),()=>ctx.call('desktop.files.save',{}),
                           ()=>ctx.sessions.observe({handle:'foreign'}),()=>ctx.sessions.create({tools:'edit',projectId:'other'})]) {
        let refused = false
        try { await denied() } catch { refused = true }
        if (!refused) throw new Error('unexpected grant')
      }
      await ctx.sleep(75)
      const {handle} = await ctx.sessions.create({tools:'read'})
      if (!(await ctx.sessions.acquire({handle,seconds:30})).acquired) throw new Error('missing lease')
      const resources = await ctx.sessions.resources({handle})
      if (resources.tools.join() !== 'read') throw new Error('tool policy')
      await ctx.sessions.observe({handle})
      const catalog = await ctx.tools.list({handle})
      if (catalog.supported !== EXPECT_TOOLS) throw new Error('runtime negotiation')
      if (catalog.supported) {
        if (catalog.tools.length !== 1 || catalog.tools[0].name !== 'read') throw new Error('catalog leak')
        const input = {handle,schemaId:catalog.tools[0].schemaId,generation:catalog.generation,
                       requestId:'f55fa4ff-2bdd-46c3-a601-dcb8fcb9c3a8',arguments:{path:'README.md'}}
        const completed = new Promise(resolve => ctx.onEvent(event=>{
          if (event.field === 'toolResult') resolve(event.value.result)
        }))
        const {callId}=await ctx.tools.call('read',input)
        const result=await completed
        if (result.callId!==callId || !result.text.includes('fixture')) throw new Error('tool reply')
        if ((await ctx.tools.call('read',input)).callId!==callId) throw new Error('duplicate')
        if ((await ctx.tools.status({handle,callId})).state!=='completed') throw new Error('receipt')
      }
      if (!(await ctx.sessions.releaseControl({handle})).released) throw new Error('failed to release lease')
      await ctx.sessions.release({handle})
      const {revision,models}=await ctx.models.list({})
      let answer=''
      for await(const frame of ctx.models.streamText({model:models[0],revision,prompt:'worker model fixture',maxOutputTokens:32,maxTotalTokens:512})) answer+=frame.delta
      if (answer!=='test answer') throw new Error('incorrect text')
      await ctx.state.set({key:'counter',value:(initial.value || 0)+1,revision:initial.revision})
      ctx.log('worker verified')
      await ctx.sleep(60000)
    })'''
    script = script.replace(b'EXPECT_TOOLS', b'true' if tools=='1' else b'false')
    archive = root / 'test.tar'
    with tarfile.open(archive, 'x', format=tarfile.USTAR_FORMAT) as output:
        for name, data in [('plugin.json', json.dumps(manifest).encode()), ('background/project.js',script)]:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            output.addfile(info, io.BytesIO(data))
    install(archive, manifest)
    test = 'shell::desktop_plugins::ui::interactive::background::tests::live_project_worker'
    result = subprocess.run([tests, test, '--exact','--ignored','--nocapture'], env=env, cwd=root,
                            timeout=60, stdout=subprocess.PIPE, text=True)
    print(result.stdout)
    result.check_returncode()
    assert '1 passed' in result.stdout
    states = (root / 'config/plugin-project-state-v1').glob('*/state.json')
    assert sorted(json.loads(p.read_text())['values']['counter'] for p in states) == [1,3]
    provider.shutdown()
    assert provider.calls == 2
