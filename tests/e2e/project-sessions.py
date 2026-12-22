"""Exercise project sessions in a default desktop test build, without a team plugin."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


class FixtureProvider(BaseHTTPRequestHandler):
    def do_POST(self):
        self.server.prompts += 1
        if self.server.panel:
            request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            assert 'panel-test' in str(request['messages'][-1])
            assert [tool['function']['name'] for tool in request['tools']] == ['read']
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            chunk = {'id': 'fixture', 'object': 'chat.completion.chunk', 'model': 'fixture',
                     'choices': [{'index': 0, 'delta': {'role': 'assistant', 'content': 'panel-answer' * 512},
                                  'finish_reason': None}]}
            # Force a flush while the provider remains active for steering tests.
            self.wfile.write(f'data: {json.dumps(chunk)}\n\n'.encode())
            self.wfile.flush()
            self.server.waiting.set()
            self.server.finished.wait(timeout=20)
            return
        self.send_error(400, 'No model request expected')


if __name__ == '__main__':
    panel = sys.argv[3:] == ['--panel']
    test = ('data::plugin_sessions::tests::native_lifecycle' if panel else
            'restricted_session_with_native_ipc' if sys.argv[3:] == ['--ipc'] else
            'data::project_session::tests::project_session_reuse')
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(('127.0.0.1', 0), FixtureProvider) as server:
        root = Path(tmp).resolve()
        agent = root / 'agent'
        agent.mkdir()
        server.prompts = 0
        server.panel = panel
        server.waiting = threading.Event()
        server.finished = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        provider = {'api': 'openai-completions', 'baseUrl': f'http://127.0.0.1:{server.server_port}/v1',
                    'apiKey': 'fixture', 'models': [{'id': key, 'name': key} for key in ('fixture', 'analyst')]}
        (agent / 'models.json').write_text(json.dumps({'providers': {'fixture': provider}}))
        settings = agent / 'settings.json'
        settings.write_text(json.dumps({'defaultProvider': 'fixture', 'defaultModel': 'fixture'}))
        env = dict(PATH=os.environ['PATH'], HOME=str(root), TMPDIR=str(root),
                   PARA_PI_CONFIG_DIR=str(root / 'config'), RPI_CODING_AGENT_DIR=str(agent),
                   PROJECT_FIXTURE_RPI=str(Path(sys.argv[2]).resolve(strict=True)))
        if sys.argv[3:] == ['--ipc'] and 'LIVE_ACCESS_FIXTURE' in os.environ:
            env['LIVE_ACCESS_FIXTURE'] = str(Path(os.environ['LIVE_ACCESS_FIXTURE']).resolve(strict=True))
        for flag in ('SESSION_TOOLS_EXPECTED', 'SESSION_RUN_ID_EXPECTED', 'SESSION_QUEUE_EXPECTED', 'SESSION_RECEIPT_EXPECTED'):
            if flag in os.environ:
                env[flag] = os.environ[flag]
        result = subprocess.run([str(Path(sys.argv[1]).resolve(strict=True)),
                                 test, '--exact', '--ignored'],
                                cwd=root, env=env, text=True, stdout=subprocess.PIPE, timeout=60)
        server.finished.set()
        print(result.stdout)
        result.check_returncode()
        assert '1 passed' in result.stdout and server.prompts == int(panel)
        assert server.waiting.is_set() == panel
        assert json.loads(settings.read_text())['defaultModel'] == 'fixture'
        server.shutdown()
